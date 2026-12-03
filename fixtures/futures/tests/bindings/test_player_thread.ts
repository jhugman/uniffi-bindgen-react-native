/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// Async bodies run on one native thread, off the JS thread, and their results
// still reach JS on the JS thread, in batches.
//
// To run:
//   cargo test -p uniffi-fixture-futures -- jsi2::test_player_thread

import myModule, {
  alwaysReady,
  AsyncParser,
  bodyThreads,
  bodyThreadsAroundJs,
  currentThreadLabel,
  echoReady,
  fallibleMe,
  greet,
  Listener,
  MyError,
  notifyThenReturn,
  recordProgress,
  releaseSpinner,
  resetSpinner,
  sayAfter,
  spinnerStarted,
  spinUntilReleased,
} from "@/generated/futures";
import nativeModule from "@/generated/futures-ffi";
import { asyncTest } from "@/asserts";
import "@/polyfills";

// This script imports the generated module directly, so registering the
// callback vtables is its job.
myModule.initialize();

const inFlight = () =>
  (nativeModule() as any).$uniffiFuturesInFlight() as number;

// Only `delay` is called.
class JsParser implements AsyncParser {
  async asString(_delayMs: number, _value: number): Promise<string> {
    throw new Error("unused");
  }
  async tryFromString(_delayMs: number, _value: string): Promise<number> {
    throw new Error("unused");
  }
  async delay(delayMs: number): Promise<void> {
    await new Promise((resolve) => setTimeout(resolve, delayMs));
  }
  async tryDelay(_delayMs: string): Promise<void> {
    throw new Error("unused");
  }
}

// About 13 bytes a call over 20,000 calls. Measured on the Hermes runner: a
// correct build grew about 2 KB in all, and a lift that never deleted its call
// about 3.8 MB, so this sits over 100 times above the first and over 14 times
// below the second.
const LEAK_BOUND = 256 * 1024;

(async () => {
  await asyncTest("an async body runs off the JS thread", async (t) => {
    resetSpinner();
    const spun = spinUntilReleased(5000);
    // No yield: a body that needs this thread cannot start while JS holds it.
    const deadline = Date.now() + 2000;
    while (!spinnerStarted() && Date.now() < deadline) {}
    const started = spinnerStarted();
    releaseSpinner();
    t.assertTrue(
      started,
      "the body never started while JS held its thread: it runs on the JS thread",
    );
    t.assertTrue(await spun, "the body was not released");
    t.end();
  });

  await asyncTest(
    "async bodies run on one thread that is not the JS thread",
    async (t) => {
      const jsThread = currentThreadLabel();
      const [first, afterWake] = await bodyThreads();
      // Labels, not names: the fixture's std cannot see the player thread's
      // name, which core's and the C ABI's tests pin instead.
      t.assertTrue(
        first !== jsThread,
        `a body ran on the JS thread (${first})`,
      );
      t.assertEqual(
        afterWake,
        first,
        "a poll after a cross-thread wake ran elsewhere",
      );
      t.assertEqual(
        (await bodyThreads())[0],
        first,
        "one thread serves every call",
      );
      const [beforeJs, afterJs] = await bodyThreadsAroundJs(new JsParser());
      t.assertEqual(beforeJs, first, "a first poll ran elsewhere");
      t.assertEqual(
        afterJs,
        first,
        "a poll after a wake from the JS thread ran elsewhere",
      );
      t.end();
    },
  );

  await asyncTest(
    "a burst of calls all settle, each with its own value",
    async (t) => {
      const N = 500;
      // Jsi2 only, so always the Hermes runner, which installs the counter.
      const posts = () => (globalThis as any).__invokeAsyncCount() as number;
      const before = posts();
      const t0 = Date.now();
      // A third ready at once (a u32), a third a RustBuffer, a third an error:
      // a lift into the wrong call, or a ret or status read after the player
      // thread's copy went stale, fails here. The errors land among successes
      // on the player thread's same stack, so a stale status turns some into
      // the other.
      const results = await Promise.allSettled(
        Array.from({ length: N }, (_, i) =>
          i % 3 === 0
            ? echoReady(i)
            : i % 3 === 1
              ? sayAfter(0, String(i))
              : fallibleMe(true),
        ),
      );
      const elapsed = Date.now() - t0;
      results.forEach((r, i) => {
        if (i % 3 === 2) {
          t.assertTrue(
            r.status === "rejected" && MyError.Foo.instanceOf(r.reason),
            `call ${i}: ${JSON.stringify(r)}`,
          );
        } else {
          t.assertTrue(
            r.status === "fulfilled" &&
              r.value === (i % 3 === 0 ? i : `Hello, ${i}!`),
            `call ${i}: ${JSON.stringify(r)}`,
          );
        }
      });
      const made = posts() - before;
      t.assertTrue(
        made < N,
        `${made} invokeAsync posts for ${N} calls: completions are not batched`,
      );
      // The burst makes no callbacks, so every post is a drain. None means the
      // player thread lifted the results itself, off the JS thread.
      t.assertTrue(
        made >= 1,
        "completions reached JS without an invokeAsync: lifted off the JS thread",
      );
      // A completion that arrives only when a timer wakes the loop (no post,
      // or a post with no notify) shows up at the 10 s asyncTest timeout.
      t.assertTrue(
        elapsed < 5000,
        `the burst took ${elapsed} ms: completions waited for a timer`,
      );
      t.assertEqual(inFlight(), 0);
      t.end();
    },
  );

  await asyncTest(
    "a listener a body is blocked on can call back into Rust",
    async (t) => {
      let inner: Promise<boolean> | undefined;
      const listener: Listener = {
        onProgress: (_value: number) => {
          recordProgress();
        },
        onEvent: (value: number) => {
          t.assertEqual(greet("x"), "Hello, x");
          inner = alwaysReady(); // its first poll queues behind the blocked body
          return value;
        },
      };
      t.assertEqual((await notifyThenReturn(listener, 1)).replySum, 1);
      t.assertTrue(
        await inner!,
        "an async call started from the listener did not settle",
      );
      t.assertEqual(inFlight(), 0);
      t.end();
    },
  );

  await asyncTest(
    "aborting a call from the listener it is blocked on settles it",
    async (t) => {
      const controller = new AbortController();
      const listener: Listener = {
        onProgress: (_value: number) => {
          recordProgress();
        },
        // The cancel task queues behind the body this listener is blocking.
        onEvent: (value: number) => {
          controller.abort();
          return value;
        },
      };
      const outcome = await notifyThenReturn(listener, 1, {
        signal: controller.signal,
      }).then(
        (v) => `fulfilled ${v.replySum}`,
        (e) => (e?.name === "AbortError" ? "aborted" : `rejected ${e}`),
      );
      // Always fulfilled: the cancel task runs after the body has produced its
      // value, and uniffi's `complete` returns a stored result even after a
      // cancel. "aborted" here means the shim rejected on the JS abort without
      // waiting for Rust.
      t.assertEqual(outcome, "fulfilled 1");
      t.assertEqual(inFlight(), 0);
      t.end();
    },
  );

  // Last: asyncTest rethrows, so a failure ends the script.
  await asyncTest(
    "settled calls leave nothing behind in the JS heap",
    async (t) => {
      const g = globalThis as any;
      const heap = () => {
        g.__hermesGc();
        return g.__hermesHeapInfo().hermes_allocatedBytes as number;
      };
      for (let i = 0; i < 1000; i++) await alwaysReady(); // warm-up
      const before = heap();
      for (let batch = 0; batch < 40; batch++) {
        await Promise.all(Array.from({ length: 500 }, () => alwaysReady()));
      }
      const grown = heap() - before;
      console.info(`heap grew ${grown} bytes over 20,000 settled calls`);
      // A lift that skips `delete call` keeps each call's resolve, reject and
      // status object alive, so the heap grows with every call.
      t.assertTrue(
        grown < LEAK_BOUND,
        `${grown} bytes left after 20,000 settled calls: the lift leaks its call`,
      );
      t.end();
    },
    60_000,
  );
})();
