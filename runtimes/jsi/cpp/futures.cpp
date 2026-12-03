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
#include <utility>

namespace ubrn_futures {

struct FutureHostState {
  // Valid on the JS thread while the module is not aborted: the root sets the
  // abort flag as this runtime is destroyed.
  jsi::Runtime *rt = nullptr;
  // Copied off the module, as a trampoline's are, so the player thread never
  // reads the module's callback info, which dies with the runtime.
  std::shared_ptr<facebook::react::CallInvoker> callInvoker;
  std::shared_ptr<ubrn_cb::AbortState> abortState;
  // Finished calls waiting to be lifted on the JS thread. Never freed, like
  // this state: the player thread can push to it after the runtime has gone.
  UbrnCompletionQueue *completions = nullptr;
};

namespace {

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

// A finished call, copied out on the player thread, where on_complete's
// `status` and `ret` are valid only for the length of the call, and lifted on
// the JS thread.
struct CompletedCall {
  AsyncCall *call = nullptr;
  const FutureHostState *host = nullptr;
  uint8_t outcome = UBRN_FUTURE_ABANDONED;
  bool hasStatus = false;
  ubrn_cb::RustCallStatus status{};
  alignas(8) uint8_t ret[sizeof(UbrnRustBuffer)] = {};
  bool retTooWide = false;
};

bool isAborted(const std::shared_ptr<ubrn_cb::AbortState> &state) {
  std::lock_guard<std::mutex> lk(state->mtx);
  return state->aborted;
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
                          const ubrn_cb::RustCallStatus &status,
                          const uint8_t *ret) {
  std::exception_ptr writeFailed;
  try {
    ubrn_call::writeStatus(rt, call.module, *call.status, status);
  } catch (...) {
    writeFailed = std::current_exception();
  }
  // Converted even when the status could not be written, so a returned
  // RustBuffer still belongs to a JS view, which frees it when collected.
  jsi::Value value = ubrn_call::returnToJs(rt, call.module, call.retTag, ret);
  if (writeFailed) {
    std::rethrow_exception(writeFailed);
  }
  return value;
}

// Resolves or rejects the call's Promise, whatever goes wrong on the way.
void settle(jsi::Runtime &rt, const AsyncCall &call, const CompletedCall &cc) {
  if (cc.outcome != UBRN_FUTURE_COMPLETED) {
    rejectWithMessage(rt, call, kAbandoned);
    return;
  }
  try {
    if (!cc.hasStatus) {
      throw jsi::JSError(rt, "uniffi: a completed call had no status");
    }
    if (cc.retTooWide) {
      throw jsi::JSError(rt, "uniffi jsi player: an async return is wider "
                             "than a RustBuffer");
    }
    jsi::Value value = completedValue(rt, call, cc.status, cc.ret);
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

// Settles a finished call's Promise, on the JS thread, from a drain of its
// module's completion queue. Rust runs the drain and calls this through an
// extern "C" pointer, so nothing may unwind out of it, and the drain has
// already taken this whole batch: an escape would lose every entry after this
// one.
extern "C" void liftCompletion(void *data) {
  // Both freed on every path, here on the thread that owns the call's JS
  // values.
  std::unique_ptr<CompletedCall> cc(static_cast<CompletedCall *>(data));
  std::unique_ptr<AsyncCall> call(cc->call);
  try {
    jsi::Runtime &rt = *cc->host->rt;
    settle(rt, *call, *cc);
    removeListener(rt, *call);
  } catch (...) {
  }
}

// Reports a finished call, on the player thread. Copies the result out, since
// `status` and `ret` die with this call, and queues its lift for the JS thread;
// it never touches JS itself.
extern "C" void futureOnComplete(void *callData, uint8_t outcome,
                                 const void *status, const uint8_t *ret,
                                 size_t retLen, const void *hostData) {
  try {
    const auto *host = static_cast<const FutureHostState *>(hostData);
    // Checked before the outcome: a call driven after disarm is still
    // reported, as abandoned, and by then the runtime may be gone. The call
    // is leaked rather than deleted, because deleting it would release its
    // JS values into that runtime, from the wrong thread. A RustBuffer in
    // `ret` or in the status, which this hook owns, leaks with it.
    if (isAborted(host->abortState)) {
      return;
    }
    auto cc = std::make_unique<CompletedCall>();
    cc->call = static_cast<AsyncCall *>(callData);
    cc->host = host;
    cc->outcome = outcome;
    cc->hasStatus = status != nullptr;
    if (status != nullptr) {
      memcpy(&cc->status, status, sizeof(cc->status));
    }
    cc->retTooWide = retLen > sizeof(cc->ret);
    if (ret != nullptr && retLen > 0 && !cc->retTooWide) {
      memcpy(cc->ret, ret, retLen);
    }
    ubrn_jsi_completion_queue_push(host->completions, liftCompletion,
                                   cc.release());
  } catch (...) {
  }
}

// The completion queue's "drain soon", called on the player thread when the
// queue goes from empty to non-empty: posts one drain for the whole burst. Rust
// calls this through an extern "C" pointer, and building the posted function
// can throw, so nothing may escape.
extern "C" void drainSoon(const void *hostData) {
  try {
    const auto *s = static_cast<const FutureHostState *>(hostData);
    // A filter, not a barrier, as in cb_dispatch: an abort between this check
    // and the post still posts, and the drain re-reads the flag before it
    // touches the runtime.
    if (isAborted(s->abortState) || s->callInvoker == nullptr) {
      return;
    }
    auto abortState = s->abortState;
    s->callInvoker->invokeAsync([s, abortState](jsi::Runtime &) {
      try {
        if (isAborted(abortState)) {
          return;
        }
        ubrn_jsi_completion_queue_drain(s->completions);
      } catch (...) {
      }
    });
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
  // The generated wrapper normally rejects an already-aborted signal before
  // the call starts. Abort events don't replay, so a signal aborted before
  // the listener existed would otherwise never cancel.
  auto aborted = call.signal->getProperty(rt, "aborted");
  if (aborted.isBool() && aborted.getBool()) {
    ubrn_jsi_future_cancel(m, id);
  }
}

} // namespace

FutureHostState *createFutureHost(jsi::Runtime &rt,
                                  const ubrn_cb::ModuleCallbackInfo &info) {
  auto state = std::make_unique<FutureHostState>();
  state->rt = &rt;
  state->callInvoker = info.callInvoker;
  state->abortState = info.abortState;
  // The queue finds the state through a raw pointer: the state is leaked, so
  // the pointer outlives the queue's every use of it.
  state->completions = ubrn_jsi_completion_queue_new(drainSoon, state.get());
  return state.release();
}

UbrnFutureHost futureHost(FutureHostState *state) {
  UbrnFutureHost host{};
  host.schedule = ubrn_jsi_player_thread_schedule;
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
  // Only the invoker can post the drain that settles this call, so without
  // one its Promise would stay pending for ever.
  if (host->callInvoker == nullptr) {
    throw jsi::JSError(rt, "uniffi jsi player: async function " + info.name +
                               " needs a CallInvoker, and the player was "
                               "installed without one");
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
  // Core owns the call now. on_complete runs on the player thread, possibly
  // before drive returned, but only queues a lift, which runs on this thread in
  // a later task, so `raw` stays live below.
  call.release();

  if (count > nDeclared + 1 && args[nDeclared + 1].isObject()) {
    try {
      listenForAbort(rt, m, id, *raw, args[nDeclared + 1].getObject(rt));
    } catch (...) {
      // Cancelled rather than left running unseen; the call still settles,
      // and is freed, through its lift.
      ubrn_jsi_future_cancel(m, id);
      throw;
    }
  }
  return promise;
}

} // namespace ubrn_futures
