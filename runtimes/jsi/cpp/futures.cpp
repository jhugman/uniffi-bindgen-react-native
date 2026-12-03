/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
#include "futures.h"

#include <ReactCommon/CallInvoker.h>

#include <atomic>
#include <cstdint>
#include <cstring>
#include <exception>
#include <functional>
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

std::atomic<int64_t> g_postedLive{0};

} // namespace

int64_t postedLive() { return g_postedLive.load(std::memory_order_relaxed); }

PostedLiveToken::PostedLiveToken() {
  g_postedLive.fetch_add(1, std::memory_order_relaxed);
}

PostedLiveToken::~PostedLiveToken() {
  g_postedLive.fetch_sub(1, std::memory_order_relaxed);
}

namespace {

const char *const kAbandoned =
    "uniffi: the library was unloaded while this call was in flight";

// One call in flight. An async call's only owner is core, which holds it as
// `call_data` from a successful drive until it hands it back, once, to
// on_complete; a posted call's is its task, then its completion.
struct AsyncCall {
  std::shared_ptr<jsi::Function> resolve, reject;
  // The `{ code, errorBuf }` object the call's status is written into. Null
  // for an export that takes no status, such as a checksum.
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
  PostedLiveToken live;
  AsyncCall *call = nullptr;
  const FutureHostState *host = nullptr;
  // Non-empty when the call never ran: the Promise rejects with it.
  std::string failure;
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
    if (call.status != nullptr) {
      ubrn_call::writeStatus(rt, call.module, *call.status, status);
    }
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
  if (!cc.failure.empty()) {
    rejectWithMessage(rt, call, cc.failure);
    return;
  }
  if (cc.outcome != UBRN_FUTURE_COMPLETED) {
    rejectWithMessage(rt, call, kAbandoned);
    return;
  }
  try {
    if (call.status != nullptr && !cc.hasStatus) {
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

std::string callFailed(int rc) {
  return "uniffi jsi player: ubrn_jsi_call failed, code " + std::to_string(rc);
}

// Queues a finished call's lift for the JS thread, from the player thread, or
// drops it once the host's runtime has been aborted. A dropped entry leaks its
// call rather than deleting it, because deleting it would release its JS values
// into a runtime that may be gone, from the wrong thread. A RustBuffer in its
// result or status, which the player owns, leaks with it.
//
// The abort check is a filter, not a barrier: the lock is released before the
// push, because a push to an empty queue calls drainSoon on this thread, which
// takes the same lock. A lift that races the abort is dropped by the drain's
// own check.
void queueLift(const FutureHostState *host, std::unique_ptr<CompletedCall> cc) {
  if (isAborted(host->abortState)) {
    return;
  }
  ubrn_jsi_completion_queue_push(host->completions, liftCompletion,
                                 cc.release());
}

// Reports a finished call, on the player thread. Copies the result out, since
// `status` and `ret` die with this call, and queues its lift for the JS thread;
// it never touches JS itself.
extern "C" void futureOnComplete(void *callData, uint8_t outcome,
                                 const void *status, const uint8_t *ret,
                                 size_t retLen, const void *hostData) {
  try {
    const auto *host = static_cast<const FutureHostState *>(hostData);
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
    // A call driven after disarm is still reported, as abandoned, and by then
    // the runtime may be gone: queueLift drops it whatever its outcome.
    queueLift(host, std::move(cc));
  } catch (...) {
  }
}

// One sync export's call, posted to the player thread under `asyncDelivery`. It
// copies everything it reads there from the export's FnInfo, and holds no
// pointer to it, to the module's callback info or to any JS value: those live
// in a host-function closure that dies with the runtime, and the task can run
// after that. `args` is moved in, never copied: its pointers point into its
// own storage.
struct PostedCall {
  PostedLiveToken live;
  std::string name;
  bool hasRcs = false;
  size_t retSize = 0;
  size_t nArgs = 0;
  ubrn_call::MarshalledArgs args;
  UbrnJsiModule *module = nullptr;
  const FutureHostState *host = nullptr;
  // Owned by this task once posted. Never deleted here, off the JS thread: it
  // holds the runtime's JS values, so it goes on to the completion, whose
  // lift deletes it on the JS thread.
  AsyncCall *call = nullptr;
};

// Makes a posted call, on the player thread. The player thread calls this
// through Rust's extern "C" task pointer, so nothing may unwind out of it.
extern "C" void runPostedCall(void *data) {
  std::unique_ptr<PostedCall> task(static_cast<PostedCall *>(data));
  try {
    // The watchdog copies the name, so the task may free it before it returns.
    ubrn_jsi_player_thread_label_task(task->name.c_str());
    ubrn_cb::RustCallStatus status{};
    alignas(8) uint8_t ret[sizeof(UbrnRustBuffer)] = {};
    int rc =
        ubrn_jsi_call(task->module, task->name.c_str(), task->args.ptrs.data(),
                      task->args.sizes.data(), task->nArgs,
                      task->hasRcs ? &status : nullptr, ret, task->retSize);
    // Made only now, so a call the player thread is running counts once in
    // `postedLive()`, by its task, not twice.
    auto cc = std::make_unique<CompletedCall>();
    cc->call = task->call;
    cc->host = task->host;
    // Every path settles as completed: `failure` carries a call that never
    // ran, and an abandoned outcome would reject it as an unload.
    cc->outcome = UBRN_FUTURE_COMPLETED;
    memcpy(cc->ret, ret, sizeof(ret));
    if (rc != 0) {
      // Code 5 is also what core answers once the runtime's teardown has
      // disarmed the module: a call queued behind it never reaches the
      // library. The abort comes first, so queueLift drops this lift. The
      // refusals balance: a refused clone's increment never lands, but the
      // dead runtime's free of that handle is refused too. Argument buffers
      // the call adopted leak with the old runtime.
      cc->failure = callFailed(rc);
    } else if (task->hasRcs) {
      cc->hasStatus = true;
      cc->status = status;
    }
    const FutureHostState *host = task->host;
    // Released before the lift is queued, so once JS has seen the result
    // nothing of this call is left on the player thread.
    task.reset();
    queueLift(host, std::move(cc));
  } catch (...) {
    // The call is leaked, not deleted: its JS values belong to the JS thread.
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

// Makes the Promise `call` settles, recording its resolvers on `call`.
jsi::Value makePromise(jsi::Runtime &rt, AsyncCall &call) {
  AsyncCall *raw = &call;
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
  if (call.resolve == nullptr || call.reject == nullptr) {
    throw jsi::JSError(
        rt, "uniffi jsi player: the Promise constructor gave no resolvers");
  }
  return promise;
}

// The id core gives a posted async call at its drive, 0 until then or if the
// start failed. Written by the start task and read by the cancel tasks its
// abort listener posts, all on the player thread.
using CallIdSlot = std::shared_ptr<std::atomic<uint64_t>>;

// An async function's start, posted to the player thread under `asyncDelivery`:
// it calls the start export and hands the future to core. Like a PostedCall, it
// copies what it reads from the FnInfo and moves its arguments in.
struct PostedStart {
  PostedLiveToken live;
  std::string name;
  size_t nArgs = 0;
  ubrn_call::MarshalledArgs args;
  UbrnJsiModule *module = nullptr;
  FutureHostState *host = nullptr;
  CallIdSlot id;
  // Owned by this task once posted, then by core after a successful drive,
  // or by the failure's completion. Never deleted here, for a PostedCall's
  // reason.
  AsyncCall *call = nullptr;
};

// Starts a posted async call, on the player thread, through Rust's extern "C"
// task pointer, so nothing may unwind out of it.
extern "C" void runPostedStart(void *data) {
  std::unique_ptr<PostedStart> task(static_cast<PostedStart *>(data));
  try {
    // As in runPostedCall: the watchdog copies the name.
    ubrn_jsi_player_thread_label_task(task->name.c_str());
    uint8_t handle[sizeof(uint64_t)] = {};
    std::string failure;
    int rc = ubrn_jsi_call(task->module, task->name.c_str(),
                           task->args.ptrs.data(), task->args.sizes.data(),
                           task->nArgs, nullptr, handle, sizeof(handle));
    if (rc == 0) {
      uint64_t rustFuture = 0;
      memcpy(&rustFuture, handle, sizeof(rustFuture));
      UbrnFutureHost hooks = futureHost(task->host);
      char err[512] = {0};
      uint64_t id =
          ubrn_jsi_future_drive(task->module, task->name.c_str(), rustFuture,
                                &hooks, task->call, err, sizeof(err));
      if (id != 0) {
        // Core owns the call now. Its first poll is queued behind this task,
        // so on_complete cannot run before the id is recorded.
        task->id->store(id);
        return;
      }
      failure = std::string("uniffi jsi player: ") + err;
    } else {
      // Code 5 after a teardown, as for a PostedCall: queueLift drops it.
      failure = callFailed(rc);
    }
    auto cc = std::make_unique<CompletedCall>();
    cc->call = task->call;
    cc->host = task->host;
    cc->outcome = UBRN_FUTURE_COMPLETED;
    cc->failure = std::move(failure);
    const FutureHostState *host = task->host;
    // Released before the lift is queued, as a PostedCall is.
    task.reset();
    queueLift(host, std::move(cc));
  } catch (...) {
    // The call is leaked, not deleted: its JS values belong to the JS thread.
  }
}

struct PostedCancel {
  PostedLiveToken live;
  UbrnJsiModule *module = nullptr;
  CallIdSlot id;
};

// Cancels a posted async call, on the player thread. It runs after the call's
// start task, which the FIFO ran first, so the id it reads is the one the start
// recorded.
extern "C" void runPostedCancel(void *data) {
  std::unique_ptr<PostedCancel> task(static_cast<PostedCancel *>(data));
  try {
    // This task only hands the cancel to core, whose own task names the call.
    ubrn_jsi_player_thread_label_task("a posted cancel");
    uint64_t id = task->id->load();
    if (id != 0) {
      ubrn_jsi_future_cancel(task->module, id);
    }
  } catch (...) {
  }
}

void postCancel(UbrnJsiModule *m, const CallIdSlot &id) {
  auto task = std::make_unique<PostedCancel>();
  task->module = m;
  task->id = id;
  ubrn_jsi_player_thread_schedule(runPostedCancel, task.release(), nullptr);
}

// Adds an `abort` listener to `signalValue`, an object, that calls `cancel`,
// recording both on `call` once added, so only a listener that was added is
// removed. If that throws, it cancels before rethrowing, rather than leave the
// call running unseen; the call still settles, and is freed, through its lift,
// and its Promise, orphaned by the throw, may surface as an unhandled
// rejection.
void listenForAbort(jsi::Runtime &rt, AsyncCall &call,
                    const jsi::Value &signalValue,
                    const std::function<void()> &cancel) {
  try {
    jsi::Object signal = signalValue.getObject(rt);
    // Captures how to cancel, never the call: a late abort finds the call
    // already reported, and cancelling it does nothing.
    auto listener = jsi::Function::createFromHostFunction(
        rt, jsi::PropNameID::forAscii(rt, "uniffiAbortFuture"), 0,
        [cancel](jsi::Runtime &, const jsi::Value &, const jsi::Value *,
                 size_t) -> jsi::Value {
          cancel();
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
      cancel();
    }
  } catch (...) {
    cancel();
    throw;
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
  jsi::Value promise = makePromise(rt, *call);
  const bool hasSignal =
      count > nDeclared + 1 && args[nDeclared + 1].isObject();

  if (cbInfo.asyncDelivery) {
    // Posted, not started here: the start lifts every argument, and an
    // object's posted clone must land first. A start that lifted it sooner
    // could free an object JS still holds, on a later argument's failed lift,
    // or on any lift of a trait object.
    auto task = std::make_unique<PostedStart>();
    task->name = info.name;
    task->nArgs = nDeclared;
    task->module = m;
    task->host = host;
    task->id = std::make_shared<std::atomic<uint64_t>>(0);
    task->args = ubrn_call::marshalArgs(rt, m, info, cbInfo, args);
    CallIdSlot id = task->id;
    // From here the task owns the call, and nothing on this thread deletes it.
    // `raw` stays live below: whatever the player thread does with the call,
    // its lift runs on this thread in a later task.
    task->call = call.release();
    ubrn_jsi_player_thread_schedule(runPostedStart, task.release(), nullptr);
    if (hasSignal) {
      // The listener is added after the post, but the player thread never reads
      // the call's signal or listener, so writing them here is no race.
      listenForAbort(rt, *raw, args[nDeclared + 1],
                     [m, id]() { postCancel(m, id); });
    }
    return promise;
  }

  auto marshalled = ubrn_call::marshalArgs(rt, m, info, cbInfo, args);
  int rc = ubrn_jsi_call(m, info.name.c_str(), marshalled.ptrs.data(),
                         marshalled.sizes.data(), nDeclared, nullptr, handle,
                         sizeof(handle));
  if (rc != 0) {
    throw jsi::JSError(rt, callFailed(rc));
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

  if (hasSignal) {
    listenForAbort(rt, *raw, args[nDeclared + 1],
                   [m, id]() { ubrn_jsi_future_cancel(m, id); });
  }
  return promise;
}

jsi::Value postCall(jsi::Runtime &rt, UbrnJsiModule *m,
                    const ubrn_call::FnInfo &info,
                    const ubrn_cb::ModuleCallbackInfo &cbInfo,
                    FutureHostState *host, const jsi::Value *args,
                    size_t count) {
  const size_t nDeclared = info.args.size();
  // Checked before anything is lowered, so a bad call throws with nothing to
  // clean up, as the synchronous entry does.
  if (count < nDeclared) {
    throw jsi::JSError(rt, "uniffi jsi player: " + info.name + " expects " +
                               std::to_string(nDeclared) + " args, got " +
                               std::to_string(count));
  }
  if (host == nullptr) {
    throw jsi::JSError(rt, "uniffi jsi player: " + info.name +
                               " was registered without a future host");
  }
  // As for an async entry: only the invoker can post the drain that settles
  // this call.
  if (host->callInvoker == nullptr) {
    throw jsi::JSError(rt, "uniffi jsi player: " + info.name +
                               " needs a CallInvoker, and the player was "
                               "installed without one");
  }
  if (info.retSize > sizeof(UbrnRustBuffer)) {
    throw jsi::JSError(rt, "uniffi jsi player: return wider than RustBuffer "
                           "for " +
                               info.name);
  }

  auto call = std::make_unique<AsyncCall>();
  if (info.hasRcs && count > nDeclared && args[nDeclared].isObject()) {
    call->status = std::make_shared<jsi::Object>(args[nDeclared].getObject(rt));
  }
  call->retTag = info.retTag;
  call->module = m;
  // Made before lowering, because lowering adopts argument buffers: once it
  // has, nothing may throw before the task owns them.
  jsi::Value promise = makePromise(rt, *call);

  auto task = std::make_unique<PostedCall>();
  task->name = info.name;
  task->hasRcs = info.hasRcs;
  task->retSize = info.retSize;
  task->nArgs = nDeclared;
  task->module = m;
  task->host = host;
  task->args = ubrn_call::marshalArgs(rt, m, info, cbInfo, args);
  // From here the task owns the call, and nothing on this thread deletes it.
  task->call = call.release();
  ubrn_jsi_player_thread_schedule(runPostedCall, task.release(), nullptr);
  return promise;
}

} // namespace ubrn_futures
