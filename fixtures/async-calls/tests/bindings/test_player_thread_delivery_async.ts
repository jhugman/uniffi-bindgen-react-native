/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// Under asyncDelivery, jsi2 runs every call on its player thread, in the order
// JS made the calls, and settles each Promise from the JS thread.
//
// To run:
//   cargo test -p uniffi-fixture-async-calls -- async_jsi2::test_player_thread_delivery_async

import {
  blockMs,
  bodyThreadLabel,
  currentThreadLabel,
  echoBytes,
  echoU32,
  failSync,
  greet,
  mark,
  marked,
  Megaphone,
  MyError,
  newMegaphone,
  sayAfter,
  setStep,
  setStepSlowly,
  stepAsync,
  stepSeenAtLift,
  stepIs,
  touchMegaphone,
} from "@/generated/futures";
import nativeModule from "@/generated/futures-ffi";
import { asyncTest } from "@/asserts";
import { collectGarbage } from "@/gc";
import "@/polyfills";

// No initialize(): the AsyncJsi2 bootstrap awaited uniffiInitAsync() before it
// imported this script.

// Posted task structs and lifts not yet run: the native half of a posted call,
// which the Hermes heap does not see.
const postedLive = () => (nativeModule() as any).$uniffiPostedLive() as number;
// Futures core is driving. A posted call is never counted: it rises only once
// an async call's start has run and been handed to core.
const inFlight = () =>
  (nativeModule() as any).$uniffiFuturesInFlight() as number;
// AsyncJsi2 only, so always the Hermes runner, which installs the counter.
const posts = () => (globalThis as any).__invokeAsyncCount() as number;
const heap = () => {
  const g = globalThis as any;
  g.__hermesGc();
  return g.__hermesHeapInfo().hermes_allocatedBytes as number;
};

// As fixtures/futures' player-thread test: a correct build grows a few KB over
// 20,000 settled calls, and a lift that keeps its call several MB.
const LEAK_BOUND = 256 * 1024;

// A synchronous `postedLive()` delta is exact only while the player thread is
// still in a block posted ahead of the calls it counts. CI runs this in debug
// on a shared runner, where a preemption of 100 ms between a post and its check
// would fail a correct build; so blocks that a synchronous check depends on
// last 500 ms. The length is for the assertion, not the ordering.
const BUSY_MS = 500;

// Not async, so the copy it lowers is unreachable once it returns: at the
// bundle's es5 target an async function would keep it alive until it settled.
// The factory's object is a Megaphone; its type says only MegaphoneLike, which
// has no uniffiDestroy.
const makeMegaphone = async () => (await newMegaphone()) as Megaphone;

function sendCopy(src: ArrayBuffer): Promise<ArrayBuffer> {
  return echoBytes(src.slice(0));
}

(async () => {
  await asyncTest(
    "sync calls run on the player thread, where async bodies run",
    async (t) => {
      const body = await bodyThreadLabel();
      t.assertEqual(
        await currentThreadLabel(),
        body,
        "a sync call ran on another thread than async bodies",
      );
      t.assertEqual(await currentThreadLabel(), body, "a second call moved");
      t.end();
    },
  );

  await asyncTest("calls run in the order JS made them", async (t) => {
    const checks: Promise<boolean>[] = [];
    const sets: Promise<void>[] = [];
    for (let i = 1; i <= 200; i++) {
      // The slow setters make an executor that runs calls concurrently fail
      // every run, not only some.
      sets.push(i % 10 === 0 ? setStepSlowly(i) : setStep(i));
      checks.push(stepIs(i));
    }
    await Promise.all(sets);
    const results = await Promise.all(checks);
    const outOfOrder = results.filter((ok) => !ok).length;
    t.assertEqual(outOfOrder, 0, `${outOfOrder} calls ran out of order`);
    t.end();
  });

  await asyncTest(
    "a burst of posted calls settles each with its own outcome, in few JS tasks",
    async (t) => {
      const N = 500;
      const postsBefore = posts();
      const liveBefore = postedLive();
      const t0 = Date.now();
      // A number, a RustBuffer and a status error, interleaved: a lift into the
      // wrong call, or a status or return read after the player thread's copy
      // went stale, turns one into another.
      const results = await Promise.allSettled(
        Array.from({ length: N }, (_, i): Promise<unknown> => {
          switch (i % 3) {
            case 0:
              return echoU32(i);
            case 1:
              return greet(`n${i}`);
            default:
              return failSync(true);
          }
        }),
      );
      const elapsed = Date.now() - t0;
      let checked = 0;
      results.forEach((r, i) => {
        const what = () => `call ${i}: ${JSON.stringify(r)}`;
        switch (i % 3) {
          case 0:
            t.assertTrue(r.status === "fulfilled" && r.value === i, what);
            break;
          case 1:
            t.assertTrue(
              r.status === "fulfilled" && r.value === `Hello, n${i}`,
              what,
            );
            break;
          default:
            t.assertTrue(
              r.status === "rejected" && MyError.Foo.instanceOf(r.reason),
              what,
            );
        }
        checked++;
      });
      t.assertEqual(checked, N);
      const drains = posts() - postsBefore;
      console.info(`${N} posted calls settled in ${drains} JS tasks`);
      t.assertTrue(drains >= 1, "no invokeAsync: nothing was posted");
      t.assertTrue(drains < N, `${drains} JS tasks for ${N} calls`);
      t.assertTrue(elapsed < 5000, `${N} calls took ${elapsed} ms`);
      // A barrier: it runs, and settles, after every call above.
      await echoU32(0);
      t.assertEqual(
        postedLive(),
        liveBefore,
        "a posted task or its lift was not freed",
      );
      t.end();
    },
  );

  await asyncTest(
    "clone, free and the no-status init calls are posted too",
    async (t) => {
      // The generated code ignores the results of clone and free and only
      // awaits the rest, so a shim that answered them on the JS thread would
      // pass every other test here.
      const m = await makeMegaphone();
      const start = postedLive();
      const busy = blockMs(BUSY_MS);
      const p = touchMegaphone(m);
      t.assertEqual(
        postedLive() - start,
        3,
        "the block, the argument's clone and the call were not all posted",
      );
      m.uniffiDestroy();
      t.assertEqual(postedLive() - start, 4, "the free was not posted");
      t.assertEqual(await p, 1);
      await busy;
      await echoU32(0);
      t.assertEqual(postedLive(), start, "a posted task was not freed");

      // The contract-version check and the checksums take no status, as do
      // vtable registrations (this fixture has none). Behind a busy player
      // thread, so a call answered on the JS thread and wrapped in a Promise
      // cannot pass.
      const mod = nativeModule() as any;
      const busy2 = blockMs(BUSY_MS);
      const s = postedLive();
      const rv = mod.ffi_uniffi_async_calls_uniffi_contract_version();
      const rc = mod.uniffi_uniffi_async_calls_checksum_func_say_after();
      t.assertEqual(postedLive() - s, 2, "a no-status call was not posted");
      for (const r of [rv, rc]) {
        t.assertTrue(typeof r?.then === "function", "not a Promise");
        t.assertEqual(typeof (await r), "number");
      }
      await busy2;
      await echoU32(0);
      t.assertEqual(postedLive(), start, "a no-status call was not freed");
      t.end();
    },
  );

  await asyncTest(
    "an argument buffer adopted at lowering survives GC while its call waits on a busy player thread",
    async (t) => {
      // Large enough that a freed block is not a small-zone block that keeps
      // its bytes.
      const pattern = new Uint8Array(65536);
      for (let i = 0; i < pattern.length; i++) {
        pattern[i] = (i * 31 + 7) & 0xff;
      }
      const b = await echoBytes(pattern.slice().buffer);
      const busy = blockMs(300);
      const p = sendCopy(b);
      // Its first collection runs now, while the call still waits.
      await collectGarbage();
      await busy;
      const got = new Uint8Array(await p);
      t.assertEqual(got.length, pattern.length);
      let differing = 0;
      for (let i = 0; i < got.length; i++) {
        if (got[i] !== pattern[i]) differing++;
      }
      t.assertEqual(differing, 0, `${differing} bytes changed in flight`);
      t.end();
    },
  );

  await asyncTest(
    "settled posted calls leave nothing behind",
    async (t) => {
      const m = await makeMegaphone();
      // Every way a posted call settles: a number with a status, void, a
      // RustBuffer, a status error, and a clone (whose result the generated
      // code drops) ahead of a call.
      const rotate = (mm: Megaphone, i: number): Promise<unknown> => {
        switch (i % 5) {
          case 0:
            return echoU32(i);
          case 1:
            return setStep(i);
          case 2:
            return greet("x");
          case 3:
            return failSync(true).catch(() => {});
          default:
            return touchMegaphone(mm);
        }
      };
      for (let i = 0; i < 1000; i++) await rotate(m, i); // warm-up
      const before = heap();
      const liveBefore = postedLive();
      for (let batch = 0; batch < 40; batch++) {
        await Promise.all(Array.from({ length: 500 }, (_, i) => rotate(m, i)));
      }
      m.uniffiDestroy();
      // A barrier, so the posted free has settled too.
      await echoU32(0);
      const grown = heap() - before;
      console.info(`heap grew ${grown} bytes over 20,000 posted calls`);
      t.assertTrue(
        grown < LEAK_BOUND,
        `${grown} bytes left after 20,000 posted calls: a lift leaks its call on one settle path`,
      );
      t.assertEqual(
        postedLive(),
        liveBefore,
        "a posted task struct or its completion leaked",
      );
      t.end();
    },
    60_000,
  );

  await asyncTest(
    "an async call's start waits behind the calls made before it",
    async (t) => {
      const p0 = postedLive();
      const busy = blockMs(BUSY_MS);
      const before = inFlight();
      const p = sayAfter(1, "a");
      t.assertEqual(
        inFlight(),
        before,
        "the start ran on the JS thread, ahead of the block",
      );
      // The block and the start task: sayAfter's arguments post nothing.
      t.assertEqual(postedLive() - p0, 2, "the start was not posted");
      t.assertEqual(await p, "Hello, a!");
      await busy;
      await echoU32(0);
      t.assertEqual(inFlight(), 0);
      t.assertEqual(postedLive(), p0, "the start task was not freed");
      t.end();
    },
  );

  await asyncTest(
    "an abort before the start has run still cancels the call",
    async (t) => {
      // This checks the rejection and the cleanup, not that the body never
      // ran: the start task queues the body's first poll ahead of core's own
      // cancel task, so the body runs up to its first await.
      const p0 = postedLive();
      const busy = blockMs(BUSY_MS);
      const c = new AbortController();
      const t0 = Date.now();
      const p = sayAfter(5000, "x", { signal: c.signal });
      const a = postedLive();
      c.abort();
      t.assertEqual(postedLive() - a, 1, "the cancel was not posted");
      await t.assertThrowsAsync(
        (e: any) => e instanceof Error && e.name === "AbortError",
        () => p,
      );
      const elapsed = Date.now() - t0;
      t.assertTrue(elapsed < 2000, `the abort took ${elapsed} ms`);
      await busy;
      // A barrier behind the start and the cancel. Without it, a shim that
      // rejected on the JS abort without cancelling in Rust could pass by
      // reading inFlight() before the start had run.
      await echoU32(0);
      t.assertEqual(inFlight(), 0, "the cancelled call is still in flight");
      t.assertEqual(postedLive(), p0, "the start or cancel task leaked");
      t.end();
    },
  );

  await asyncTest(
    "an async body sees the sync calls made before it",
    async (t) => {
      setStep(42);
      t.assertEqual(await stepAsync(), 42);
      t.end();
    },
  );

  await asyncTest(
    "an async call's start runs on the player thread, after the calls made before it",
    async (t) => {
      // A StepProbe lifts in the start export, so it records the step at the
      // moment the start ran. Started on the JS thread, it would see 0, while
      // setStep(9) still waited behind the block.
      await setStep(0);
      const busy = blockMs(100);
      setStep(9);
      t.assertEqual(await stepSeenAtLift(0), 9);
      await busy;
      t.end();
    },
  );

  // Always last: the runner tears the runtime down once no timer is pending,
  // so a test after this one would let the block finish first. Every test
  // above must destroy the objects it makes: a FinalizationRegistry free
  // queued as the runtime goes would leave its lift stranded in the dead
  // runtime's queue, and hold `postedLive()` at 1 in the next.
  await asyncTest(
    "a call posted as its runtime goes does not stop the next runtime",
    async (t) => {
      const iteration = (globalThis as any).uniffi.$teardownCount as number;
      if (iteration === 0) {
        await mark(1);
        // Running at teardown, with three calls queued behind it, an async
        // start among them. The block is long enough that a debug build on a
        // loaded runner tears down first.
        blockMs(1000).catch(() => {});
        mark(77).catch(() => {});
        echoBytes(new Uint8Array([4, 5, 6]).buffer).catch(() => {});
        stepAsync().catch(() => {});
      } else if (iteration === 1) {
        // 1: the first runtime's calls reached the queue, and core refused
        // the queued mark(77) once its runtime had gone.
        t.assertEqual(await marked(), 1, "a queued call outlived its runtime");
        // The old runtime's four tasks ran, or were refused, and freed
        // their data.
        t.assertEqual(postedLive(), 0, "a posted task outlived its runtime");
        t.assertEqual(await echoU32(7), 7);
      } else {
        t.fail(`unexpected teardown count ${iteration}`);
      }
      t.end();
    },
  );
})();
