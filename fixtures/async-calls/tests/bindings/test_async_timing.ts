/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// To run:
//   cargo test -p uniffi-fixture-async-calls -- napi::test_async_timing
//   cargo test -p uniffi-fixture-async-calls -- jsi2::test_async_timing
//   cargo test -p uniffi-fixture-async-calls -- wasm2::test_async_timing

import myModule, { alwaysReady } from "@/generated/futures";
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
      // The player runs the poll loop, so this module, which registers no
      // vtable, builds no trampoline. Wasm2 has no such diagnostic.
      const native = nativeModule() as any;
      if (typeof native.$uniffiTrampolineCount === "function") {
        t.assertEqual(native.$uniffiTrampolineCount(), 0);
      }
      t.end();
    },
  );
})();
