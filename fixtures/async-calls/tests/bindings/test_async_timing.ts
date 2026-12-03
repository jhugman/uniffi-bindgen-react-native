/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// To run:
//   cargo test -p uniffi-fixture-async-calls -- napi::test_async_timing
//   cargo test -p uniffi-fixture-async-calls -- jsi2::test_async_timing
//   cargo test -p uniffi-fixture-async-calls -- wasm2::test_async_timing

import myModule, { alwaysReady, wakeItself } from "@/generated/futures";
import nativeModule from "@/generated/futures-ffi";
import { asyncTest } from "@/asserts";
import "@/polyfills";

// Initialize the callbacks for the module.
// This will be hidden in the installation process.
myModule.initialize();

(async () => {
  await asyncTest(
    "a ready future resolves before a timer queued just before the call",
    async (t) => {
      const order: string[] = [];
      setTimeout(() => order.push("timer"), 0);
      await alwaysReady();
      order.push("future");
      await new Promise((r) => setTimeout(r, 10));
      t.assertEqual(order.join(","), "future,timer");
      // A player that runs the poll loop in core builds no trampoline for
      // this module, which registers no vtable. Wasm2 runs its loop in
      // TypeScript and hands Rust a continuation, which is a trampoline; it is
      // told apart by having no `$uniffiFuturesInFlight`.
      const native = nativeModule() as any;
      if (typeof native.$uniffiFuturesInFlight === "function") {
        t.assertEqual(native.$uniffiTrampolineCount(), 0);
      }
      t.end();
    },
  );

  // Polling inline until the future stops waking itself would run all 50
  // polls before another microtask, leaving the counter at about 1.
  await asyncTest(
    "a future that wakes itself lets other microtasks run between its polls",
    async (t) => {
      let done = false;
      const p = wakeItself(50).finally(() => {
        done = true;
      });
      // Bounded, so a call that needs the event loop fails here rather than
      // spinning.
      let ticks = 0;
      while (!done && ticks < 10_000) {
        ticks++;
        await null;
      }
      t.assertTrue(done, "the call needed the event loop to settle");
      t.assertEqual(await p, 50);
      t.assertTrue(ticks >= 25, `only ${ticks} microtasks ran beside 50 polls`);
      // Wasm2 has no such diagnostic.
      const native = nativeModule() as any;
      if (typeof native.$uniffiFuturesInFlight === "function") {
        t.assertEqual(native.$uniffiFuturesInFlight(), 0);
      }
      t.end();
    },
  );
})();
