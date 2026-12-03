/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Cases a flavour is known to fail, by case id, each with its reason and text
// its failure contains. A todo case that fails some other way, or passes,
// fails the rung, as does an entry that names no case, so this list cannot go
// stale.
import type { TodoList } from "@/conformance";

// jsi2's table lists each future-starting export as an ordinary function, so
// calling one as an async entry finds no thenable.
const NO_ASYNC_ENTRIES = {
  reason: "jsi2 has no async entries until the native async poll loop lands",
  failsWith: "returned no thenable",
};

export const TODO: TodoList = {
  napi: {},
  wasm2: {},
  jsi2: {
    "r08.resolves": NO_ASYNC_ENTRIES,
    "r08.buffer-result-freeable": NO_ASYNC_ENTRIES,
    "r08.error-status": NO_ASYNC_ENTRIES,
    "r08.in-flight-out-of-order": NO_ASYNC_ENTRIES,
    "r08.async-object": NO_ASYNC_ENTRIES,
    "r08.callback-widths": NO_ASYNC_ENTRIES,
    "r08.callback-buffers": NO_ASYNC_ENTRIES,
    "r08.callback-error": NO_ASYNC_ENTRIES,
    "r08.callback-freed-once": NO_ASYNC_ENTRIES,
    "r08.panic": NO_ASYNC_ENTRIES,
    "r09.abort-mid-flight": NO_ASYNC_ENTRIES,
    "r09.abort-one-of-two": NO_ASYNC_ENTRIES,
    "r09.abort-after-completion": NO_ASYNC_ENTRIES,
    "r09.abort-while-awaiting-callback": NO_ASYNC_ENTRIES,
    "r09.rust-drops-callback": NO_ASYNC_ENTRIES,
    "r10.woken-out-of-order": NO_ASYNC_ENTRIES,
    "r12.free-while-call-in-flight": NO_ASYNC_ENTRIES,
  },
  "async-wasm": {},
  "async-napi": {},
};
