/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// The harness runs this script on a Hermes runtime without a microtask queue,
// as an older React Native host builds. The player's async calls need one, so
// each must fail with an error that says so rather than settle late or never;
// sync calls are unaffected.
//
// To run:
//   cargo test -p uniffi-fixture-async-calls -- jsi2::test_async_no_microtasks
import myModule, { alwaysReady, greet } from "@/generated/futures";
import nativeModule from "@/generated/futures-ffi";
import { asyncTest } from "@/asserts";
import "@/polyfills";

myModule.initialize();

(async () => {
  await asyncTest(
    "an async call without a microtask queue throws a clear error",
    async (t) => {
      t.assertEqual(greet("sync"), "Hello, sync");
      await t.assertThrowsAsync(
        (e: any) => String(e?.message ?? e).includes("microtask queue"),
        async () => alwaysReady(),
      );
      t.assertEqual((nativeModule() as any).$uniffiFuturesInFlight(), 0);
      t.end();
    },
  );
})();
