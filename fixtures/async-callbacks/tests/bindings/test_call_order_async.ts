/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// Calls reach Rust in the order JS made them: on AsyncJsi2 because every call,
// a foreign future's `complete` included, runs on one player thread in that
// order; over a port because the port keeps it. An object's `clone` is one of
// those calls, so it lands before any call that uses the handle.
//
// To run:
//   cargo test -p uniffi-fixture-async-callbacks -- async_jsi2::test_call_order_async
//   cargo test -p uniffi-fixture-async-callbacks -- async_napi::test_call_order_async

import {
  blockMs,
  consumeToken,
  consumeTokenAndRejecting,
  countWhileHeld,
  makeToken,
  setStep,
  setStepSlowly,
  stepIs,
  takeTokenOnAnotherThread,
  Token,
  TokenLike,
  tokenCount,
  TokenSource,
} from "@/generated/async_callbacks";
import nativeModule from "@/generated/async_callbacks-ffi";
import { asyncTest } from "@/asserts";
import { collectGarbage } from "@/gc";
import "@/polyfills";

// Posted task structs and lifts not yet run. Only jsi2 has the diagnostic, so
// on the port flavours the checks that use it are skipped.
const postedLive = (): number | undefined => {
  const m = nativeModule() as any;
  return typeof m.$uniffiPostedLive === "function"
    ? (m.$uniffiPostedLive() as number)
    : undefined;
};

// The factory's object is a Token; its type says only TokenLike, which has no
// uniffiDestroy.
const newToken = async (id: number) => (await makeToken(id)) as Token;

// Not async, so nothing in the caller's frame holds the token: at the bundle's
// es5 target an async function would keep it alive until it settled.
function consumeFresh(id: number): Promise<number> {
  return makeToken(id).then((tok) => consumeToken(tok));
}

const sleep = (ms: number) =>
  new Promise<void>((resolve) => setTimeout(resolve, ms));

// Keeps the player thread (or the Worker) busy while it lowers a returned
// object, so the object's `clone` waits in the queue when `complete` is made.
class HeldTokenSource implements TokenSource {
  constructor(private held: TokenLike) {}
  async make(): Promise<TokenLike> {
    blockMs(50);
    return this.held;
  }
}

(async () => {
  await asyncTest("f(); g(); run in the order JS made them", async (t) => {
    const sets: Promise<void>[] = [];
    const checks: Promise<boolean>[] = [];
    for (let i = 1; i <= 200; i++) {
      // The slow setters make an executor that runs calls concurrently fail
      // every run, not only some.
      sets.push(i % 10 === 0 ? setStepSlowly(i) : setStep(i));
      checks.push(stepIs(i));
    }
    await Promise.all(sets);
    const outOfOrder = (await Promise.all(checks)).filter((ok) => !ok).length;
    t.assertEqual(outOfOrder, 0, `${outOfOrder} calls ran out of order`);
    t.end();
  });

  await asyncTest(
    "an object passed straight after it is made keeps its reference",
    async (t) => {
      const tok = await newToken(7);
      const ids = await Promise.all(
        Array.from({ length: 50 }, () => consumeToken(tok)),
      );
      t.assertEqual(ids.filter((id) => id !== 7).length, 0, "a wrong id");
      t.assertEqual(await tokenCount(7), 1, "the calls dropped JS's count");
      t.assertEqual(await tok.id(), 7);
      tok.uniffiDestroy();
      t.assertEqual(await tokenCount(7), 0, "the free did not land");
      t.end();
    },
  );

  await asyncTest(
    "an object destroyed straight after a call that uses it is freed after the call",
    async (t) => {
      const tmp = await newToken(8);
      const busy = blockMs(100);
      const p = countWhileHeld(tmp, 8);
      // Queued behind the call's clone and the call, while the block runs.
      tmp.uniffiDestroy();
      // A free that ran first was the legitimate last decrement: it leaves a
      // correct-looking 0 at the end, and the late clone and drop touch freed
      // memory. Only the count the call reads while it holds the token tells.
      t.assertEqual(await p, 1, "the free ran before the call that held it");
      await busy;
      t.assertEqual(await tokenCount(8), 0, "the free did not land");
      t.end();
    },
  );

  await asyncTest(
    "an object JS drops after a call is freed once, afterwards",
    async (t) => {
      // Node runs here without --expose-gc, so no collection can be forced.
      if (typeof (globalThis as any).__hermesGc !== "function") {
        t.end();
        return;
      }
      t.assertEqual(await consumeFresh(10), 10);
      await collectGarbage();
      let count = await tokenCount(10);
      for (let waited = 0; count !== 0 && waited < 2000; waited += 10) {
        t.assertTrue(count >= 0, `freed more than once: ${count}`);
        await sleep(10);
        count = await tokenCount(10);
      }
      t.assertEqual(count, 0, "the token was never freed");
      t.end();
    },
  );

  await asyncTest(
    "an object's clone lands before an async start whose later argument fails to lift",
    async (t) => {
      const tok = await newToken(11);
      const busy = blockMs(100);
      // The start lifts `tok`, fails on the second argument and drops `tok`:
      // run before the clone landed, that drop would free a token JS holds.
      const p = consumeTokenAndRejecting(tok, 0);
      await t.assertThrowsAsync(
        () => true,
        () => p,
      );
      await busy;
      t.assertEqual(
        await tokenCount(11),
        1,
        "the failed start freed JS's token",
      );
      t.assertEqual(await tok.id(), 11);
      tok.uniffiDestroy();
      t.assertEqual(await tokenCount(11), 0, "the free did not land");
      t.end();
    },
  );

  await asyncTest(
    "an async trait method's returned object reaches Rust after its clone",
    async (t) => {
      const held = await newToken(9);
      const source = new HeldTokenSource(held);
      const live0 = postedLive();
      for (let round = 0; round < 10; round++) {
        t.assertEqual(await takeTokenOnAnotherThread(source), 9);
        // The Rust thread dropped its copy; JS still holds the token.
        t.assertEqual(
          await tokenCount(9),
          1,
          `round ${round}: complete reached Rust before the clone`,
        );
      }
      // Also a barrier behind every posted complete.
      t.assertEqual(await held.id(), 9);
      // Only this fixture's foreign trait makes function-pointer calls, so a
      // leaked complete task shows only here.
      t.assertEqual(postedLive(), live0, "a posted task was not freed");
      held.uniffiDestroy();
      t.assertEqual(await tokenCount(9), 0, "the free did not land");
      t.end();
    },
  );
})();
