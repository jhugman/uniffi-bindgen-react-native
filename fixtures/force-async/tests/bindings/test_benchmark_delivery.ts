/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// What a trivial awaited call costs on jsi2 under forceAsync (the call runs on
// the JS thread) and under asyncDelivery (it runs on the player thread). Run it
// in release:
//
//   UBRN_PROFILE=release cargo test -p uniffi-fixture-force-async -- test_benchmark_delivery --nocapture --test-threads=1

import myModule, { addU32, noop } from "@/generated/uniffi_force_async";
import { asyncTest } from "@/asserts";

const WARMUP = 1_000;
const ITERS = 10_000;
const RUNS = 3;
const TIMEOUT_MS = 1_000_000;

async function timeRow(label: string, fn: () => Promise<unknown>) {
  for (let i = 0; i < WARMUP; i++) await fn();
  let best = Infinity;
  for (let r = 0; r < RUNS; r++) {
    const start = performance.now();
    for (let i = 0; i < ITERS; i++) await fn();
    best = Math.min(best, performance.now() - start);
  }
  console.log(
    `  ${label} x${ITERS}: ${best.toFixed(1)}ms (~${((best * 1000) / ITERS).toFixed(3)} µs/call)`,
  );
}

(async () => {
  await asyncTest(
    "bench: noop",
    async (t) => {
      // `--nocapture` output carries no test name, so the header names the
      // mode, found from whether the call went through the runner's invoker.
      // Under asyncDelivery it settles only that way, so this runs inside an
      // asyncTest, whose timer keeps the runner's loop open.
      const before = (globalThis as any).__invokeAsyncCount();
      await noop();
      const posted = (globalThis as any).__invokeAsyncCount() > before;
      if (!posted) {
        // Plain jsi2 bundles no bootstrap; asyncDelivery's has already
        // awaited uniffiInitAsync().
        myModule.initialize();
      }
      const mode = posted ? "asyncDelivery" : "forceAsync";
      console.log(`\n--- jsi2 ${mode}: a trivial call, awaited ---`);
      await timeRow("noop", () => noop());
      t.end();
    },
    TIMEOUT_MS,
  );

  await asyncTest(
    "bench: addU32",
    async (t) => {
      t.assertEqual(await addU32(1, 2), 3);
      await timeRow("addU32(1, 2)", () => addU32(1, 2));
      t.end();
    },
    TIMEOUT_MS,
  );
})();
