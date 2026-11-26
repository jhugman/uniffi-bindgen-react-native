/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// A runtime destroyed with an async call in flight must leave the next one
// running.
//
// The test-runner evaluates every script against two runtimes in one process.
// Each run ends by starting a call that a Rust thread wakes 300 ms later, and
// does not await it, so iteration 1's runtime is destroyed with that call in
// flight. Its wake lands while iteration 2 waits at its start. Only the
// player's abort checks keep that wake from reaching the runtime that has
// gone.
//
// To run:
//   cargo test -p uniffi-fixture-futures -- jsi2::test_reload_in_flight
import myModule, { sleep } from "@/generated/futures";
import nativeModule from "@/generated/futures-ffi";
import { asyncTest } from "@/asserts";
import "@/polyfills";

myModule.initialize();

const iteration = (): number =>
  ((globalThis as any).uniffi.$teardownCount as number) + 1;
const inFlight = (): number =>
  (nativeModule() as any).$uniffiFuturesInFlight() as number;

(async () => {
  await asyncTest(
    "a wake for a call the previous runtime left in flight lands harmlessly",
    async (t) => {
      // Longer than the wake below, so iteration 1's lands during this wait.
      await new Promise((resolve) => setTimeout(resolve, 500));
      t.assertEqual(
        inFlight(),
        0,
        `iteration ${iteration()}: this module has no call in flight yet`,
      );

      // The poll loop still serves this runtime after the earlier one's wake.
      t.assertEqual(await sleep(1), true);
      t.assertEqual(
        inFlight(),
        0,
        `iteration ${iteration()}: an awaited call leaves nothing in flight`,
      );
      t.end();
    },
  );

  // Never awaited, so this runtime is destroyed with the call in flight.
  void sleep(300);
})();
