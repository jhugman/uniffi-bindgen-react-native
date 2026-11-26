/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
#include "futures.h"

#include <ReactCommon/CallInvoker.h>

#include <cstdint>
#include <cstring>
#include <exception>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <utility>
#include <vector>

namespace ubrn_futures {

struct FutureHostState {
  // For writeStatus, which frees the error buffer, and returnToJs, which
  // builds the aliased RustBuffer. Core owns it and never frees it.
  UbrnJsiModule *module = nullptr;
  // Valid on the JS thread while the module is not aborted: the root sets the
  // abort flag as this runtime is destroyed.
  jsi::Runtime *rt = nullptr;
  std::thread::id jsThreadId;
  // Copied off the module, as a trampoline's are, so a task posted from
  // another thread never reads the module's callback info, which dies with the
  // runtime.
  std::shared_ptr<facebook::react::CallInvoker> callInvoker;
  std::shared_ptr<ubrn_cb::AbortState> abortState;
  // Guards the queue and drainQueued, both only touched on the JS thread. Never
  // held while a task runs: a poll can wake its own future inline and call
  // schedule again on this thread.
  std::mutex mtx;
  // Tasks scheduled on the JS thread that no drain has taken yet.
  std::vector<std::pair<UbrnFutureTaskFn, void *>> queue;
  // Whether a drain is already on its way, by microtask or by post, so the
  // queue needs no other.
  bool drainQueued = false;
  // The JS function queueMicrotask is given. Leaked with the state, so it is
  // never released into a runtime that has gone.
  std::shared_ptr<jsi::Function> drain;
  // Whether this runtime accepted a microtask when the host was made. Without
  // a queue, every poll would wait for a posted task, after timers and UI work,
  // so the async entry refuses to start a call instead.
  bool hasMicrotaskQueue = false;
};

namespace {

const char *const kNeedsMicrotasks =
    "uniffi: async calls need React Native's microtask queue (React Native "
    "0.77 or later, new architecture)";

const char *const kAbandoned =
    "uniffi: the library was unloaded while this call was in flight";

// One call in flight. Its only owner is core, which holds it as `call_data`
// from a successful drive until it hands it back, once, to on_complete.
struct AsyncCall {
  std::shared_ptr<jsi::Function> resolve, reject;
  // The `{ code, errorBuf }` object complete's status is written into.
  std::shared_ptr<jsi::Object> status;
  // The signal and the `abort` listener added to it, removed when the call
  // settles. Both null when no listener was added.
  std::shared_ptr<jsi::Object> signal;
  std::shared_ptr<jsi::Function> listener;
  uint8_t retTag = UBRN_TY_VOID;
  UbrnJsiModule *module = nullptr;
};

bool isAborted(const std::shared_ptr<ubrn_cb::AbortState> &state) {
  std::lock_guard<std::mutex> lk(state->mtx);
  return state->aborted;
}

// Core requires each task to run exactly once, so one that throws must not
// skip the tasks after it, nor escape into whatever is draining.
void runTask(UbrnFutureTaskFn task, void *taskData) {
  try {
    task(taskData);
  } catch (...) {
  }
}

// Runs the tasks queued before it started. A task they schedule lands in a
// fresh microtask, so other JS microtasks run between the polls of a future
// that keeps waking itself.
void drainTasks(FutureHostState *s) {
  std::vector<std::pair<UbrnFutureTaskFn, void *>> tasks;
  {
    std::lock_guard<std::mutex> lk(s->mtx);
    // Cleared with the swap, so a task scheduled after it always queues a
    // drain.
    s->drainQueued = false;
    tasks.swap(s->queue);
  }
  for (const auto &t : tasks) {
    runTask(t.first, t.second);
  }
}

// The drain as a posted task, for a runtime that refused the microtask. The
// entry checks for a microtask queue before it starts a call, so this is only
// reached if the runtime refuses one later.
void postDrain(FutureHostState *s) {
  try {
    if (s->callInvoker != nullptr) {
      auto abortState = s->abortState;
      s->callInvoker->invokeAsync([s, abortState](jsi::Runtime &) {
        try {
          // As for a posted task: a runtime torn down since the post is not
          // touched.
          if (isAborted(abortState)) {
            return;
          }
          drainTasks(s);
        } catch (...) {
        }
      });
      return;
    }
  } catch (...) {
  }
  // No drain is on its way. Left set, drainQueued would stop every later task
  // on this thread queueing one, and the module's calls would wedge; cleared,
  // the next schedule tries again and takes these tasks with its own.
  std::lock_guard<std::mutex> lk(s->mtx);
  s->drainQueued = false;
}

// Runs task(taskData) soon on the JS thread, and never before returning. Each
// task ends up in exactly one place: the queue, on the JS thread, or a posted
// task, from any other. Once the module is aborted it goes nowhere, and its
// call never settles, because no JS is left to hear about it.
extern "C" void futureSchedule(UbrnFutureTaskFn task, void *taskData,
                               const void *hostData) {
  try {
    auto *s = static_cast<FutureHostState *>(const_cast<void *>(hostData));
    if (isAborted(s->abortState)) {
      return;
    }
    if (std::this_thread::get_id() != s->jsThreadId) {
      if (s->callInvoker == nullptr) {
        return;
      }
      // A filter, not a barrier, as in cb_dispatch: an abort between this
      // check and the post still queues the task, which re-reads the flag
      // before it runs. Holding the mutex across the post would call into the
      // host's scheduler under one of our own locks.
      auto abortState = s->abortState;
      s->callInvoker->invokeAsync([task, taskData, abortState](jsi::Runtime &) {
        try {
          if (isAborted(abortState)) {
            return;
          }
          task(taskData);
        } catch (...) {
        }
      });
      return;
    }
    bool queueDrain = false;
    {
      std::lock_guard<std::mutex> lk(s->mtx);
      s->queue.emplace_back(task, taskData);
      queueDrain = !s->drainQueued;
      s->drainQueued = true;
    }
    if (!queueDrain) {
      return;
    }
    try {
      s->rt->queueMicrotask(*s->drain);
    } catch (...) {
      // Hermes throws when the runtime has no microtask queue. drainQueued
      // stays set until the posted drain runs, so no second one is queued
      // before it.
      postDrain(s);
    }
  } catch (...) {
  }
}

jsi::Value makeError(jsi::Runtime &rt, const std::string &message) {
  return rt.global()
      .getPropertyAsFunction(rt, "Error")
      .callAsConstructor(rt, jsi::String::createFromUtf8(rt, message));
}

// Settling must never throw out of on_complete, so a failing reject is
// dropped: the Promise then stays pending, which no retry could change.
void rejectWith(jsi::Runtime &rt, const AsyncCall &call,
                const jsi::Value &reason) {
  try {
    call.reject->call(rt, reason);
  } catch (...) {
  }
}

void rejectWithMessage(jsi::Runtime &rt, const AsyncCall &call,
                       const std::string &message) {
  try {
    rejectWith(rt, call, makeError(rt, message));
  } catch (...) {
  }
}

// Writes complete's status into the call's status object, and converts its
// return.
jsi::Value completedValue(jsi::Runtime &rt, const AsyncCall &call,
                          const void *status, const uint8_t *ret,
                          size_t retLen) {
  if (status == nullptr) {
    throw jsi::JSError(rt, "uniffi: a completed call had no status");
  }
  // `ret` is valid only during on_complete, so it is copied out first.
  uint8_t out[sizeof(UbrnRustBuffer)] = {};
  if (retLen > sizeof(out)) {
    throw jsi::JSError(rt, "uniffi jsi player: an async return is wider than "
                           "a RustBuffer");
  }
  if (ret != nullptr && retLen > 0) {
    memcpy(out, ret, retLen);
  }
  ubrn_cb::RustCallStatus rcs{};
  memcpy(&rcs, status, sizeof(rcs));

  std::exception_ptr writeFailed;
  try {
    ubrn_call::writeStatus(rt, call.module, *call.status, rcs);
  } catch (...) {
    writeFailed = std::current_exception();
  }
  // Converted even when the status could not be written, so a returned
  // RustBuffer still belongs to a JS view, which frees it when collected.
  jsi::Value value = ubrn_call::returnToJs(rt, call.module, call.retTag, out);
  if (writeFailed) {
    std::rethrow_exception(writeFailed);
  }
  return value;
}

// Resolves or rejects the call's Promise, whatever goes wrong on the way.
void settle(jsi::Runtime &rt, const AsyncCall &call, uint8_t outcome,
            const void *status, const uint8_t *ret, size_t retLen) {
  if (outcome != UBRN_FUTURE_COMPLETED) {
    rejectWithMessage(rt, call, kAbandoned);
    return;
  }
  try {
    jsi::Value value = completedValue(rt, call, status, ret, retLen);
    call.resolve->call(rt, value);
  } catch (const jsi::JSError &e) {
    rejectWith(rt, call, e.value());
  } catch (const std::exception &e) {
    rejectWithMessage(rt, call, std::string("uniffi jsi player: ") + e.what());
  } catch (...) {
    rejectWithMessage(rt, call,
                      "uniffi jsi player: an async call failed to complete");
  }
}

// Calls `signal.removeEventListener("abort", listener)`. A failure is
// ignored: the call has settled, and a late abort only cancels a call core no
// longer has.
void removeListener(jsi::Runtime &rt, const AsyncCall &call) {
  if (call.signal == nullptr || call.listener == nullptr) {
    return;
  }
  try {
    auto remove = call.signal->getPropertyAsFunction(rt, "removeEventListener");
    remove.callWithThis(rt, *call.signal,
                        jsi::String::createFromAscii(rt, "abort"),
                        *call.listener);
  } catch (...) {
  }
}

// Reports a finished call to JS, from a task core runs on the JS thread.
extern "C" void futureOnComplete(void *callData, uint8_t outcome,
                                 const void *status, const uint8_t *ret,
                                 size_t retLen, const void *hostData) {
  try {
    const auto *host = static_cast<const FutureHostState *>(hostData);
    // Checked before the outcome: a call driven after disarm is still
    // reported, as abandoned, and by then the runtime may be gone. The call
    // is leaked rather than deleted, because deleting it would release its
    // JS values into that runtime.
    if (isAborted(host->abortState)) {
      return;
    }
    auto *call = static_cast<AsyncCall *>(callData);
    jsi::Runtime &rt = *host->rt;
    settle(rt, *call, outcome, status, ret, retLen);
    removeListener(rt, *call);
    delete call;
  } catch (...) {
  }
}

// Adds an `abort` listener to `signal` that cancels call `id`, recording both
// on `call` once added, so only a listener that was added is removed.
void listenForAbort(jsi::Runtime &rt, UbrnJsiModule *m, uint64_t id,
                    AsyncCall &call, jsi::Object signal) {
  // Captures the module and the id, never the call: a late abort finds the
  // call already reported, and cancelling it does nothing.
  auto listener = jsi::Function::createFromHostFunction(
      rt, jsi::PropNameID::forAscii(rt, "uniffiAbortFuture"), 0,
      [m, id](jsi::Runtime &, const jsi::Value &, const jsi::Value *,
              size_t) -> jsi::Value {
        ubrn_jsi_future_cancel(m, id);
        return jsi::Value::undefined();
      });
  auto add = signal.getPropertyAsFunction(rt, "addEventListener");
  add.callWithThis(rt, signal, jsi::String::createFromAscii(rt, "abort"),
                   listener);
  call.signal = std::make_shared<jsi::Object>(std::move(signal));
  call.listener = std::make_shared<jsi::Function>(std::move(listener));
  // A sync callback reached during the first poll may have aborted the signal
  // before the listener existed, and events don't replay.
  auto aborted = call.signal->getProperty(rt, "aborted");
  if (aborted.isBool() && aborted.getBool()) {
    ubrn_jsi_future_cancel(m, id);
  }
}

} // namespace

FutureHostState *createFutureHost(jsi::Runtime &rt,
                                  const ubrn_cb::ModuleCallbackInfo &info) {
  auto state = std::make_unique<FutureHostState>();
  state->module = info.module;
  state->rt = &rt;
  state->jsThreadId = info.jsThreadId;
  state->callInvoker = info.callInvoker;
  state->abortState = info.abortState;
  // The drain finds the state through a raw pointer: the state is leaked, so
  // the pointer outlives every function that captures it.
  FutureHostState *raw = state.get();
  state->drain =
      std::make_shared<jsi::Function>(jsi::Function::createFromHostFunction(
          rt, jsi::PropNameID::forAscii(rt, "uniffiRunFutureTasks"), 0,
          [raw](jsi::Runtime &, const jsi::Value &, const jsi::Value *,
                size_t) -> jsi::Value {
            try {
              drainTasks(raw);
            } catch (...) {
            }
            return jsi::Value::undefined();
          }));
  // Hermes throws when the runtime has no microtask queue; a runtime that has
  // one runs this no-op with its next microtasks. JSC with microtasks off
  // accepts the probe and never drains it, which no probe can tell apart.
  try {
    rt.queueMicrotask(jsi::Function::createFromHostFunction(
        rt, jsi::PropNameID::forAscii(rt, "uniffiProbeMicrotasks"), 0,
        [](jsi::Runtime &, const jsi::Value &, const jsi::Value *,
           size_t) -> jsi::Value { return jsi::Value::undefined(); }));
    state->hasMicrotaskQueue = true;
  } catch (...) {
    state->hasMicrotaskQueue = false;
  }
  return state.release();
}

UbrnFutureHost futureHost(FutureHostState *state) {
  UbrnFutureHost host{};
  host.schedule = futureSchedule;
  host.on_complete = futureOnComplete;
  host.host_data = state;
  return host;
}

jsi::Value callAsyncEntry(jsi::Runtime &rt, UbrnJsiModule *m,
                          const ubrn_call::FnInfo &info,
                          const ubrn_cb::ModuleCallbackInfo &cbInfo,
                          FutureHostState *host, const jsi::Value *args,
                          size_t count) {
  const size_t nDeclared = info.args.size();
  // Checked before the future starts, so a bad call throws with nothing to
  // clean up.
  if (count <= nDeclared || !args[nDeclared].isObject()) {
    throw jsi::JSError(rt, "uniffi jsi player: async function " + info.name +
                               " expects " + std::to_string(nDeclared) +
                               " args and a status object, got " +
                               std::to_string(count) + " values");
  }
  // UniFFI's start functions take none, and an unwritten status slot would be
  // a null write.
  if (info.hasRcs) {
    throw jsi::JSError(rt, "uniffi jsi player: async function " + info.name +
                               " is declared with a RustCallStatus");
  }
  if (host == nullptr) {
    throw jsi::JSError(rt, "uniffi jsi player: async function " + info.name +
                               " was registered without a future host");
  }
  if (!host->hasMicrotaskQueue) {
    throw jsi::JSError(rt, kNeedsMicrotasks);
  }
  uint8_t handle[sizeof(uint64_t)] = {};
  if (info.retSize != sizeof(handle)) {
    throw jsi::JSError(rt, "uniffi jsi player: async function " + info.name +
                               " does not return a future handle");
  }

  // The Promise and its call are made before the future starts, so once it
  // has started only the drive can fail.
  auto call = std::make_unique<AsyncCall>();
  call->status = std::make_shared<jsi::Object>(args[nDeclared].getObject(rt));
  call->retTag = info.asyncRetTag;
  call->module = m;
  AsyncCall *raw = call.get();
  // The Promise constructor calls its executor once, before it returns, so the
  // raw pointer is live whenever the executor runs.
  auto executor = jsi::Function::createFromHostFunction(
      rt, jsi::PropNameID::forAscii(rt, "uniffiAsyncExecutor"), 2,
      [raw](jsi::Runtime &rt, const jsi::Value &, const jsi::Value *args,
            size_t count) -> jsi::Value {
        if (count >= 2 && args[0].isObject() && args[1].isObject()) {
          raw->resolve = std::make_shared<jsi::Function>(
              args[0].getObject(rt).getFunction(rt));
          raw->reject = std::make_shared<jsi::Function>(
              args[1].getObject(rt).getFunction(rt));
        }
        return jsi::Value::undefined();
      });
  jsi::Value promise = rt.global()
                           .getPropertyAsFunction(rt, "Promise")
                           .callAsConstructor(rt, executor);
  if (raw->resolve == nullptr || raw->reject == nullptr) {
    throw jsi::JSError(
        rt, "uniffi jsi player: the Promise constructor gave no resolvers");
  }

  auto marshalled = ubrn_call::marshalArgs(rt, m, info, cbInfo, args);
  int rc = ubrn_jsi_call(m, info.name.c_str(), marshalled.ptrs.data(),
                         marshalled.sizes.data(), nDeclared, nullptr, handle,
                         sizeof(handle));
  if (rc != 0) {
    throw jsi::JSError(rt, "uniffi jsi player: ubrn_jsi_call failed, code " +
                               std::to_string(rc));
  }
  uint64_t rustFuture = 0;
  memcpy(&rustFuture, handle, sizeof(rustFuture));

  UbrnFutureHost hooks = futureHost(host);
  char err[512] = {0};
  uint64_t id = ubrn_jsi_future_drive(m, info.name.c_str(), rustFuture, &hooks,
                                      raw, err, sizeof(err));
  if (id == 0) {
    // Core kept nothing, so `call` is still the only owner and frees it.
    throw jsi::JSError(rt, std::string("uniffi jsi player: ") + err);
  }
  // Core owns the call now. It reports the call only from a task, which runs
  // on this thread after this entry has returned, so `raw` stays live below.
  call.release();

  if (count > nDeclared + 1 && args[nDeclared + 1].isObject()) {
    try {
      listenForAbort(rt, m, id, *raw, args[nDeclared + 1].getObject(rt));
    } catch (...) {
      // Cancelled rather than left running unseen; the call still settles,
      // and is freed, through on_complete.
      ubrn_jsi_future_cancel(m, id);
      throw;
    }
  }
  return promise;
}

} // namespace ubrn_futures
