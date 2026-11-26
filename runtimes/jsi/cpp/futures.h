/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// futures.h — the host the JSI player gives core's poll loop, and the entry
// for an async function.
//
// Core runs every poll, complete and free on the JS thread, through the
// host's schedule hook. Called on the JS thread, schedule queues a microtask,
// so a future that is ready to progress polls again, and resolves, inside the
// caller's task, before any timer or posted work. Called from any other thread
// it posts through the module's CallInvoker, as a cross-thread callback does.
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
// bound to its runtime. Leaked: a continuation that passed core's checks just
// before the runtime went away can still reach schedule afterwards, and
// everything schedule reads must still be there.
//
// Probes the runtime's microtask queue once. Async calls need it, so an entry
// on a runtime without one throws rather than starting a future.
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
