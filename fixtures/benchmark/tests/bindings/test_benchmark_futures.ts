/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// Where an async call polls: a future ready on its first poll, and one that
// is woken from another thread and ready on its second. Run it in release:
//
//   UBRN_PROFILE=release cargo test -p uniffi-fixture-benchmark -- jsi2::test_benchmark_futures --nocapture

import { noopAsync, wokenAsync } from "@/generated/uniffi_benchmark";
import { asyncTest } from "@/asserts";
import { benchAsync, fmtMs, RUNS, TIMEOUT_MS } from "./bench_helpers";

const ITERS = 10_000;

async function row(heading: string, fn: () => Promise<unknown>) {
  console.log(`\n--- ${heading} ---`);
  await benchAsync(fn, 1_000, 1);
  const ms = await benchAsync(fn, ITERS, RUNS);
  console.log(
    `  x${ITERS}: ${fmtMs(ms)}ms  (~${((ms * 1000) / ITERS).toFixed(3)} µs/call)`,
  );
}

(async () => {
  await asyncTest(
    "bench: noopAsync (a future ready at once)",
    async (t) => {
      await row("noopAsync: a future ready at once", () => noopAsync());
      t.end();
    },
    TIMEOUT_MS,
  );

  await asyncTest(
    "bench: wokenAsync (a future woken from another thread)",
    async (t) => {
      t.assertEqual(await wokenAsync(), 1);
      await row("wokenAsync: a future woken from another thread", () =>
        wokenAsync(),
      );
      t.end();
    },
    TIMEOUT_MS,
  );
})();
