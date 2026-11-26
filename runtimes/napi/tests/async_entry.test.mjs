/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// The native async entries: `(...args, status, signal) => Promise` per async function.
//
// What an async entry resolves with (a value, a RustBuffer result, an error's status and
// buffer) is the conformance suite's rung 8, an abort is its rung 9, and a future woken from
// another thread is its rung 10, all in fixtures/conformance, which runs on every player. What
// stays here: the count of calls in flight, which only this player reports; two registrations
// of one native library, which the suite never makes; and when this player's host runs a poll.
import { test } from "node:test";
import assert from "node:assert";
import lib from "../lib.js";
const { UniffiNativeModule } = lib;
import { libPath } from "./helpers/lib-path.mjs";
import { asyncDefinitions } from "./helpers/test-lib-futures.mjs";

const LIB = libPath("uniffi_napi_test_lib");

const register = () =>
  UniffiNativeModule.open(LIB).register(asyncDefinitions());

const nm = register();
const liveFutures = () => nm.uniffi_test_live_future_count({ code: 0 });

test("the count of calls in flight rises when an entry starts and falls when it is aborted", async () => {
  const inFlightBefore = nm.$uniffiFuturesInFlight();
  const status = { code: 0 };
  const c = new AbortController();
  const p = nm.uniffi_test_fn_future_parked(status, c.signal);
  // Read now, assert after the abort: a failed assertion must not leave the future parked.
  const inFlight = nm.$uniffiFuturesInFlight();
  c.abort();
  await p;
  assert.strictEqual(inFlight, inFlightBefore + 1);
  assert.strictEqual(status.code, 3);
  assert.strictEqual(nm.$uniffiFuturesInFlight(), inFlightBefore);
  assert.strictEqual(liveFutures(), 0);
});

test("two registrations of one library each drive their own futures", async () => {
  const other = register();
  const values = await Promise.all([
    nm.uniffi_test_fn_future_from_thread(1, 3, { code: 0 }, undefined),
    other.uniffi_test_fn_future_from_thread(2, 1, { code: 0 }, undefined),
  ]);
  assert.deepStrictEqual(values, [1, 2]);
  assert.strictEqual(liveFutures(), 0);
});

test("a future ready on its first poll resolves before a timer queued just before the call", async () => {
  const order = [];
  const timer = new Promise((resolve) =>
    setTimeout(() => {
      order.push("timer");
      resolve();
    }, 0),
  );
  const value = await nm.uniffi_test_fn_future_u32(3, { code: 0 }, undefined);
  order.push("future");
  await timer;
  assert.strictEqual(value, 3);
  assert.deepStrictEqual(order, ["future", "timer"]);
});

// Polling inline until the future stops waking itself would run all 50 polls before another
// microtask, leaving the counter at about 1.
test("a future that wakes itself lets other microtasks run between its polls", async () => {
  const status = { code: 0 };
  let done = false;
  const p = nm.uniffi_test_fn_future_yield(50, status, undefined).finally(() => {
    done = true;
  });
  let ticks = 0;
  while (!done) {
    ticks++;
    await null;
  }
  assert.strictEqual(await p, 50);
  assert.strictEqual(status.code, 0);
  assert.ok(ticks >= 25, `only ${ticks} microtasks ran beside 50 polls`);
  assert.strictEqual(liveFutures(), 0);
});
