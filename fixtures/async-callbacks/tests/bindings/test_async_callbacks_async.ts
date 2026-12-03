/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// To run:
//   cargo test -p uniffi-fixture-async-callbacks -- async_wasm
//   cargo test -p uniffi-fixture-async-callbacks -- async_napi
//   cargo test -p uniffi-fixture-async-callbacks -- async_jsi2

import {
  asStringUsingTrait,
  AsyncListener,
  AsyncParser,
  cancelDelayUsingTrait,
  delayUsingTrait,
  notifyThenReturn,
  ParserError,
  recordProgress,
  tryDelayUsingTrait,
  tryFromStringUsingTrait,
} from "@/generated/async_callbacks";
import { asyncTest, Asserts } from "@/asserts";
import { uniffiForeignFutureHandleCount } from "@ubjs/core";
import "@/polyfills";

function delayPromise(delayMs: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, delayMs));
}

function cancellableDelayPromise(
  delayMs: number,
  abortSignal: AbortSignal,
): Promise<void> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(resolve, delayMs);
    abortSignal.addEventListener("abort", () => {
      clearTimeout(timer);
      reject(abortSignal.reason);
    });
  });
}

function checkRemainingFutures(t: Asserts) {
  // No Rust future count: the player drives the poll loop (in the Worker, or in
  // core on AsyncJsi2), so it is always 0 here. Foreign futures live in this
  // runtime in every async flavour, so their count is a real check.
  t.assertEqual(
    0,
    uniffiForeignFutureHandleCount(),
    "Number of remaining foreign futures should be zero",
  );
}

(async () => {
  // AsyncParser.
  class TsAsyncParser implements AsyncParser {
    constructor(public completedDelays: number = 0) {}
    async asString(delayMs: number, value: number): Promise<string> {
      await this.doDelay(delayMs);
      return value.toString();
    }
    async tryFromString(delayMs: number, value: string): Promise<number> {
      if (value == "force-panic") {
        throw new Error("force-panic");
      }
      if (value == "force-unexpected-exception") {
        throw new ParserError.UnexpectedError();
      }
      const v = this.parseInt(value);
      await this.doDelay(delayMs);
      return v;
    }
    async delay(delayMs: number): Promise<void> {
      await this.doDelay(delayMs);
    }
    async tryDelay(delayMs: string): Promise<void> {
      await this.doDelay(this.parseInt(delayMs));
    }

    toString(): string {
      return "TsAsyncParser";
    }

    private async doDelay(ms: number): Promise<void> {
      await delayPromise(ms);
      this.completedDelays += 1;
    }

    private parseInt(value: string): number {
      const num = Number.parseInt(value);
      if (Number.isNaN(num)) {
        throw new ParserError.NotAnInt();
      }
      return num;
    }
  }

  await asyncTest("Async callbacks", async (t) => {
    const traitObj = new TsAsyncParser();

    const result = await asStringUsingTrait(traitObj, 1, 42);
    t.assertEqual(result, "42");

    const result2 = await tryFromStringUsingTrait(traitObj, 1, "42");
    t.assertEqual(result2, 42);

    await delayUsingTrait(traitObj, 1);
    await tryDelayUsingTrait(traitObj, "1");
    checkRemainingFutures(t);
    t.end();
  });

  await asyncTest("Async callbacks with errors", async (t) => {
    const traitObj = new TsAsyncParser();

    try {
      await tryFromStringUsingTrait(traitObj, 1, "force-panic");
      t.fail("No error detected");
    } catch (e: any) {
      // OK
      t.assertTrue(ParserError.UnexpectedError.instanceOf(e));
    }

    try {
      await tryFromStringUsingTrait(traitObj, 1, "fourty-two");
      t.fail("No error detected");
    } catch (e: any) {
      t.assertTrue(ParserError.NotAnInt.instanceOf(e));
    }

    await t.assertThrowsAsync(
      ParserError.NotAnInt.instanceOf,
      async () => await tryFromStringUsingTrait(traitObj, 1, "fourty-two"),
    );
    await t.assertThrowsAsync(
      ParserError.UnexpectedError.instanceOf,
      async () =>
        await tryFromStringUsingTrait(
          traitObj,
          1,
          "force-unexpected-exception",
        ),
    );

    await t.assertThrowsAsync(
      () => true,
      () => tryDelayUsingTrait(traitObj, "one"),
    );
    checkRemainingFutures(t);
    t.end();
  });

  class CancellableTsAsyncParser extends TsAsyncParser {
    /**
     * Each async callback method has an additional optional argument
     * `asyncOptions_`. This contains an `AbortSignal`.
     *
     * If the Rust task is cancelled, then this abort signal is
     * told, which can be used to co-operatively cancel the
     * async callback.
     *
     * @param delayMs
     * @param asyncOptions_
     */
    async delay(
      delayMs: number,
      asyncOptions_?: { signal: AbortSignal },
    ): Promise<void> {
      await this.doCancellableDelay(delayMs, asyncOptions_?.signal);
    }

    private async doCancellableDelay(
      ms: number,
      signal?: AbortSignal,
    ): Promise<void> {
      if (signal) {
        await cancellableDelayPromise(ms, signal);
      } else {
        await delayPromise(ms);
      }
      this.completedDelays += 1;
    }
  }

  /**
   * Rust supports task cancellation, but it's not automatic. It is rather like
   * Javascript's.
   *
   * In Javascript, an `AbortController` is used to make an `AbortSignal`.
   *
   * The task itself periodically checks the `AbortSignal` (or listens for an `abort` event),
   * then takes abortive actions. This usually happens when the `AbortController.abort` method
   * is called.
   *
   * In Rust, an `AbortHandle` is analagous to the `AbortController`.
   *
   * This test checks if that signal is being triggered by a Rust.
   */
  await asyncTest("cancellation of async JS callbacks", async (t) => {
    const traitObj = new CancellableTsAsyncParser();

    // #JS_TASK_CANCELLATION
    const completedDelaysBefore = traitObj.completedDelays;
    // This method calls into the async callback to sleep (in Javascript) for 100 seconds.
    // On a different thread, in Rust, it cancels the task. This sets the `AbortSignal` passed to the
    // callback function.
    await cancelDelayUsingTrait(traitObj, 10000);
    // If the task was cancelled, then completedDelays won't have increased.
    t.assertEqual(
      traitObj.completedDelays,
      completedDelaysBefore,
      "Delay should have been cancelled",
    );

    // Rust aborts after 1 ms, and the foreign future's free may still be on its
    // way to this thread when the outer result arrives, so wait for it to land.
    for (let i = 0; i < 20 && uniffiForeignFutureHandleCount() !== 0; i++) {
      await delayPromise(10);
    }

    // Test that all handles here cleaned up
    checkRemainingFutures(t);
    t.end();
  });

  // The listener's effects, its pushes and a call it posts, land in JS order
  // and before the body resumes, on every async flavour. On AsyncJsi2 the
  // posted `complete` queues behind the listener's `recordProgress()` on the
  // player thread; over a port the port keeps the order.
  await asyncTest(
    "a listener's effects land before the call that made it settles",
    async (t) => {
      const seen: string[] = [];
      const listener: AsyncListener = {
        async onProgress(value: number): Promise<void> {
          seen.push(`p${value}`);
          recordProgress();
        },
        async onEvent(value: number): Promise<number> {
          seen.push(`e${value}`);
          return value * 10;
        },
      };
      const out = await notifyThenReturn(listener, 5);
      t.assertEqual(seen.join(" "), "p1 e1 p2 e2 p3 e3 p4 e4 p5 e5");
      t.assertEqual(out.replySum, 150);
      t.assertEqual(out.progressLagged, 0, "a posted call landed late");
      t.end();
    },
  );
})();
