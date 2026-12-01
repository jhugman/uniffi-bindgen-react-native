/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// futures.h — the host the JSI player gives core's poll loop, and the entry
// for an async function.
//
// The JS thread starts each future; core then runs every poll, complete and
// free on its `ubrn-player` thread, so async bodies never run on the JS thread.
// The player thread copies each result out and queues its lift on the module's
// completion queue, which asks the module's CallInvoker for one drain per
// burst; the drain settles the Promises on the JS thread.
#pragma once
#include <jsi/jsi.h>

#include <cstddef>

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
// for the length of the call, and hands it to core's poll loop. The Promise
// settles once core reports the call.
jsi::Value callAsyncEntry(jsi::Runtime &rt, UbrnJsiModule *m,
                          const ubrn_call::FnInfo &info,
                          const ubrn_cb::ModuleCallbackInfo &cbInfo,
                          FutureHostState *host, const jsi::Value *args,
                          size_t count);

} // namespace ubrn_futures
