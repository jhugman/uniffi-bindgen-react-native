/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// futures.h — everything a call hands to core's `ubrn-player` thread and gets
// back through the module's completion queue: the host core's poll loop runs
// async functions with, the entry for an async function, and, under
// `asyncDelivery`, the entry that posts a sync export's call.
//
// The JS thread lowers each call's arguments, and starts each future unless the
// module has `asyncDelivery`, when the player thread starts it; the player
// thread runs every poll, complete and free, and every posted call, so neither
// async bodies nor posted calls run on the JS thread. The player thread copies
// each result out and queues its lift on the module's completion queue, which
// asks the module's CallInvoker for one drain per burst; the drain settles the
// Promises on the JS thread.
#pragma once
#include <jsi/jsi.h>

#include <cstddef>
#include <cstdint>

#include "call.h"
#include "callbacks.h"
#include "ubrn_jsi.h"

namespace jsi = facebook::jsi;

namespace ubrn_futures {

struct FutureHostState;

// The host for one registered module, made on its JS thread once `info` is
// bound to its runtime, with its own completion queue. Leaked, queue and all: a
// call the player thread finishes just as the runtime goes away can still reach
// on_complete and the queue afterwards, and everything they read must still be
// there.
FutureHostState *createFutureHost(jsi::Runtime &rt,
                                  const ubrn_cb::ModuleCallbackInfo &info);

// The hooks core drives `state`'s calls with.
UbrnFutureHost futureHost(FutureHostState *state);

// An async function's entry, `(...args, status, signal?) => Promise`. Starts
// the future before returning, because lowered arguments may alias memory only
// for the length of the call, and hands it to core's poll loop. Under
// `asyncDelivery` it instead posts the start with the call's owned arguments,
// so it returns before the future exists, and an abort's cancel follows the
// start through the player thread. The Promise settles once core reports the
// call.
jsi::Value callAsyncEntry(jsi::Runtime &rt, UbrnJsiModule *m,
                          const ubrn_call::FnInfo &info,
                          const ubrn_cb::ModuleCallbackInfo &cbInfo,
                          FutureHostState *host, const jsi::Value *args,
                          size_t count);

// A sync export's entry under `asyncDelivery`, `(...args, status?) => Promise`.
// Lowers the arguments on the JS thread into owned storage, posts the Rust call
// to the player thread, and returns at once; the Promise settles from the
// completion queue once the player thread has made the call. Posts run in the
// order JS made them, because the player thread runs one FIFO.
jsi::Value postCall(jsi::Runtime &rt, UbrnJsiModule *m,
                    const ubrn_call::FnInfo &info,
                    const ubrn_cb::ModuleCallbackInfo &cbInfo,
                    FutureHostState *host, const jsi::Value *args,
                    size_t count);

// Posted task structs and completions not yet lifted, across every module and
// runtime in the process. Backs the `$uniffiPostedLive()` diagnostic.
int64_t postedLive();

// Held by every posted task and every completion, so the count above rises
// and falls with them on every path.
struct PostedLiveToken {
  PostedLiveToken();
  ~PostedLiveToken();
  PostedLiveToken(const PostedLiveToken &) = delete;
  PostedLiveToken &operator=(const PostedLiveToken &) = delete;
};

} // namespace ubrn_futures
