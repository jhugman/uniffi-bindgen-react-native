/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// An async body on the player thread, parked in a JS callback when its runtime
// dies.
//
// Every library's async bodies share the one ubrn-player thread, so a body left
// waiting on a dead runtime's JS thread would stall every later async call in
// the process. Teardown's abort releases it: greet() answers "" and the body
// returns. The thread survives and serves the next runtime.
//
// With `returns: "object"` the callback hands back an object instead. A handle
// has no empty value, so the released call must fail: answered with a zero and
// a success, the body would drop a null Arc and take the process with it.
//
// The callback spends a few milliseconds on purpose, so that when the runtime
// dies the body is parked in the rendezvous rather than briefly between calls.
//
// What this does not see:
// - The released body ends within microseconds, long before iteration 2
//   registers the library again. A body still running after the next
//   registration (one in a long CPU-bound poll, or one that abort released
//   but that keeps going without reaching an await) is a known crash that
//   nothing here exercises. Registration re-points UniFFI's process-wide
//   foreign-trait vtable, and each runtime's handle maps restart at 1, so the
//   old body's callbacks and foreign Arc drops reach the new runtime's armed
//   trampolines with stale handles. Disarm and abort cannot stop that; it
//   needs a handle epoch (#470) or a change to UniFFI's vtable.
// - What happens to the call itself: it is abandoned and never reported. Each
//   runtime registers a fresh module, so iteration 2 cannot see the old
//   module's count. Core pins it, in future_driver.rs's
//   disarm_racing_the_player_thread_reports_at_most_one_call_after_it_returns
//   and disarm_with_a_cancel_task_queued_reports_nothing.
// - The shim's abort guards on the completion path (the future's on_complete,
//   the drain request and the drain itself), and the rendezvous waiting for a
//   task already running. In this runner the old iteration's invoker is never
//   drained, and nothing runs on the JS thread while the runtime dies, so
//   removing any of them changes nothing a test can see.
import { asyncTest } from "@/asserts";
import theModule, {
  type Greeter,
  type TokenSource,
  Token,
  asyncBodyThread,
  asyncPingerReturned,
  asyncPingerStarted,
  currentThreadLabel,
  firstAsyncBodyThread,
  noteIteration,
  pingFromAsyncBody,
  takeTokensFromAsyncBody,
  tokenTakerReturned,
  tokenTakerStarted,
} from "@/generated/reload_safety";
import nativeModule from "@/generated/reload_safety-ffi";

const BUSY_MS = 3;

export function parkedPlayerThreadCase(opts: {
  tearDownOffThread: boolean;
  returns?: "string" | "object";
}) {
  theModule.initialize();

  let pings = 0;
  const answer = () => {
    pings += 1;
    const until = Date.now() + BUSY_MS;
    while (Date.now() < until) {
      // Hold the JS thread, so the body is parked and not spinning.
    }
  };
  const pinger: Greeter = {
    greet: () => {
      answer();
      return "pong";
    },
  };
  const source: TokenSource = {
    nextToken: () => {
      answer();
      return new Token();
    },
  };
  const body =
    opts.returns === "object"
      ? {
          start: () => void takeTokensFromAsyncBody(source),
          started: tokenTakerStarted,
          returned: tokenTakerReturned,
        }
      : {
          start: () => void pingFromAsyncBody(pinger),
          started: asyncPingerStarted,
          returned: asyncPingerReturned,
        };

  const delay = (ms: number): Promise<void> =>
    new Promise((resolve) => setTimeout(resolve, ms));

  const inFlight = () =>
    (nativeModule() as any).$uniffiFuturesInFlight() as number;

  (async () => {
    await asyncTest(
      `a body parked in a JS callback${
        opts.returns === "object" ? " that returns an object" : ""
      } on the player thread is released at teardown${
        opts.tearDownOffThread ? " off the JS thread" : ""
      }`,
      async (t) => {
        const iteration = noteIteration();

        if (iteration === 1) {
          t.assertTrue(
            (await asyncBodyThread()) !== currentThreadLabel(),
            "an async body ran on the JS thread",
          );
          body.start();
          // Wait for pings, not for a fixed time. The runner's timers count
          // from the last timer to run, not from now, and this line runs from
          // an async call's result rather than from a timer, so a first delay
          // can end at once.
          for (let i = 0; i < 40 && pings <= 5; i++) {
            await delay(50);
          }
          t.assertTrue(
            pings > 5,
            `the body only reached JS ${pings} times, so this test proves nothing`,
          );
          t.assertFalse(
            body.returned(),
            "the body stopped while its own runtime was still alive",
          );
          t.assertEqual(
            inFlight(),
            1,
            "the call is in flight on the module that is about to die",
          );
          if (opts.tearDownOffThread) {
            // As React Native on Android does.
            (globalThis as any).__tearDownOffThread();
          }
          t.end();
          // The runtime goes with the body parked in the callback.
          return;
        }

        t.assertTrue(body.started(), "iteration 1 started the body");
        // The body wakes on the player thread, so give it a moment to record
        // that it got out.
        for (let i = 0; i < 40 && !body.returned(); i++) {
          await delay(50);
        }
        t.assertTrue(
          body.returned(),
          "the body parked on the player thread never woke: nothing released its wait",
        );
        const now = await asyncBodyThread();
        t.assertTrue(
          now !== currentThreadLabel(),
          "an async body ran on the JS thread",
        );
        t.assertEqual(
          now,
          firstAsyncBodyThread(),
          "the next runtime is served by the same player thread",
        );
        t.end();
      },
      10000,
    );
  })();
}
