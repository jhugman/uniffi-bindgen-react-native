/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// When one task holds jsi2's player thread past the watchdog's threshold, the
// line names the call and counts the tasks queued behind it.
//
// To run:
//   cargo test -p uniffi-fixture-async-calls -- async_jsi2::test_player_thread_watchdog_async

import { blockBodyMs, blockMs, greet } from "@/generated/futures";
import { asyncTest } from "@/asserts";
import "@/polyfills";

// The shim's process-wide root, which carries the watchdog's test seam.
const uniffi = () => (globalThis as any).uniffi;
// The seam, called later, for assertThrows.
function lower(...ms: number[]) {
  return () => uniffi().$playerThreadWatchdogForTesting(...ms);
}
const TAIL =
  ' If this never clears, Rust code on ubrn-player is waiting for work queued behind it; see the jsi2 guide, "Every call off the JS thread".';
// With nothing queued, the line points at the JS thread instead.
const TAIL_NOTHING_QUEUED =
  ' If this never clears, Rust code on ubrn-player may be waiting for the JS thread; see the jsi2 guide, "Where async work runs".';

// Thresholds of 300 ms against 900 ms blocks: `greet` is posted well inside
// the first 300 ms, even on a slow runner, and the lines still read `0 s`.
(async () => {
  await asyncTest(
    "the watchdog names a blocking export and counts the call behind it",
    async (t) => {
      // Reachable from production JS, so numbers that do not convert to
      // uint64_t throw, in either place, and so does one argument alone.
      for (const bad of [NaN, -1, Infinity, 2 ** 53]) {
        t.assertThrows(() => true, lower(bad, 1));
        t.assertThrows(() => true, lower(1, bad));
      }
      t.assertThrows(() => true, lower(300));
      uniffi().$playerThreadWatchdogForTesting(300, 60_000);
      uniffi().$playerThreadWatchdogLines(); // drop anything earlier
      await Promise.all([blockMs(900), greet("behind")]);
      t.assertEqual(
        JSON.stringify(uniffi().$playerThreadWatchdogLines()),
        JSON.stringify([
          "ubrn-player: uniffi_uniffi_async_calls_fn_func_block_ms has run for 0 s with 1 task queued behind it." +
            TAIL,
        ]),
      );
      t.end();
    },
  );
  // Straight after a task reported once, the monitor may still be in a timed
  // wait rather than parked; the core test each_task_is_reported_from_its_own_start
  // pins that case exactly.
  await asyncTest(
    "the watchdog names an async call whose body blocks, and not an idle player thread",
    async (t) => {
      uniffi().$playerThreadWatchdogLines();
      await blockBodyMs(900);
      t.assertEqual(
        JSON.stringify(uniffi().$playerThreadWatchdogLines()),
        JSON.stringify([
          "ubrn-player: uniffi_uniffi_async_calls_fn_func_block_body_ms has run for 0 s with 0 tasks queued behind it." +
            TAIL_NOTHING_QUEUED,
        ]),
      );
      // Nothing is posted after the call settles, so the player thread idles
      // past the 300 ms threshold: a record opened outside a task would be
      // reported here. The runner dates a timer from the last one that fired,
      // and none fired during the call, so a zero timer first brings its clock
      // to now; without it the 400 ms timer fires at once.
      await new Promise((resolve) => setTimeout(resolve, 0));
      await new Promise((resolve) => setTimeout(resolve, 400));
      t.assertEqual(
        JSON.stringify(uniffi().$playerThreadWatchdogLines()),
        "[]",
      );
      t.end();
    },
  );
  // The seam changes the whole process, so it must be possible to undo.
  await asyncTest(
    "the seam called with no arguments restores the 5 s threshold",
    async (t) => {
      uniffi().$playerThreadWatchdogForTesting();
      await blockMs(900);
      t.assertEqual(
        JSON.stringify(uniffi().$playerThreadWatchdogLines()),
        "[]",
      );
      t.end();
    },
  );
})();
