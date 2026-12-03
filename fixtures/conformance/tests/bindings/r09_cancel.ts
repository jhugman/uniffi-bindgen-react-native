/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 9: cancel and abort. A case aborts a future only once it is parked:
// a future cancelled before its first poll never runs its body, so it would
// never reach its gate or its callback.
import type { CallStatus, CaseContext } from "@/conformance";
import { defineCase, runRung } from "@/conformance";
import type { AsyncCall } from "@/conformance-support";
import { futureOk, same, sameList } from "@/conformance-support";
import { host } from "@/generated/conformance-host";
import {
  AsyncTrait,
  begin,
  fn,
  gateNew,
  gateOpen,
  initVtableFn,
  LEAK_COUNTER,
  liveFutures,
  parked,
} from "./support";
import { TODO } from "./todo";

const ALL = ["sync", "async"] as const;

const trait = new AsyncTrait(initVtableFn("R09Awaited"), (futures) => ({
  wait: futures.method("wait", 0),
}));
const awaited = trait.objects;
const futures = trait.futures;

// Rust's cancelled status carries an empty buffer, which a player may report
// as absent or as empty.
function cancelled(t: CaseContext, status: CallStatus, what: string) {
  same(t, status.code, 3, `${what}: status`);
  same(
    t,
    status.errorBuf ? status.errorBuf.byteLength : 0,
    0,
    `${what}: errorBuf's byteLength`,
  );
}

/** Takes Rust's next call, and checks it reached `wait` on `object`. */
async function nextWait(
  t: CaseContext,
  object: bigint,
  args: unknown[],
): Promise<AsyncCall> {
  const call = await futures.calls.next();
  same(t, call.method, "wait", "the method Rust called");
  same(t, call.object, object, "the call's object");
  sameList(t, call.args, args, "the call's args");
  return call;
}

defineCase({
  id: "r09.abort-mid-flight",
  rule: "An abort while a future is parked resolves the entry with status 3, and the future is dropped.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { start, end } = await trait.begin(t);
    const g = await gateNew(t);
    const controller = new AbortController();
    const started = t.startAsync(fn("r09_parked"), [g], controller.signal);
    try {
      await parked(t, start + 1, "a parked future");
    } finally {
      // Even after a failure, so that no future stays parked.
      controller.abort();
    }
    await started.result;
    cancelled(t, started.status, "aborted");
    same(t, await gateOpen(t, g), false, "the gate went with the future");
    await end();
  },
});

defineCase({
  id: "r09.abort-one-of-two",
  rule: "An abort cancels only the call it was given to, even when it is neither the oldest nor the newest call, and lands straight after the calls.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { start, end } = await trait.begin(t);
    const g1 = await gateNew(t);
    const g2 = await gateNew(t);
    const g3 = await gateNew(t);
    const parkedOn = (g: number, signal?: AbortSignal) =>
      t.startAsync<number>(fn("r09_parked"), [g], signal);
    // One synchronous block: the abort lands before any call has settled.
    const controller = new AbortController();
    const a = parkedOn(g1);
    const b = parkedOn(g2, controller.signal);
    const c = parkedOn(g3);
    controller.abort();
    try {
      await b.result;
      cancelled(t, b.status, "b");
      await parked(t, start + 2, "a and c parked");
      // `b`'s body may never have run, so its gate may still be there.
      await gateOpen(t, g2);
      same(t, await gateOpen(t, g1), true, "open g1");
      same(t, await a.result, g1, "a");
      same(t, a.status.code, 0, "a: status");
      same(t, await gateOpen(t, g3), true, "open g3");
      same(t, await c.result, g3, "c");
      same(t, c.status.code, 0, "c: status");
    } finally {
      // After a failure, so that no future stays parked. A gate already
      // removed returns false.
      await gateOpen(t, g1);
      await gateOpen(t, g2);
      await gateOpen(t, g3);
    }
    await end();
  },
});

defineCase({
  id: "r09.abort-after-completion",
  rule: "An abort after the entry has resolved changes nothing, and in particular cancels no later future.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { start, end } = await trait.begin(t);
    // Both up front, so the first allocation after the first future's free
    // is the follow-up's own future, which then likely reuses its address.
    const g = await gateNew(t);
    const g2 = await gateNew(t);
    const controller = new AbortController();
    try {
      const first = t.startAsync<number>(
        fn("r09_parked"),
        [g],
        controller.signal,
      );
      await parked(t, start + 1, "the first future parked");
      same(t, await gateOpen(t, g), true, "open g");
      same(t, await first.result, g, "first");
      same(t, first.status.code, 0, "first: status");

      const followUp = t.startAsync<number>(fn("r09_parked"), [g2]);
      await parked(t, start + 1, "the follow-up parked");
      controller.abort();
      same(t, await gateOpen(t, g2), true, "open g2");
      same(t, await followUp.result, g2, "the follow-up");
      same(t, followUp.status.code, 0, "the follow-up: status");
      // A stale abort listener would act asynchronously, so look once the
      // follow-up has settled.
      same(t, first.status.code, 0, "first: status after the abort");
    } finally {
      await gateOpen(t, g);
      await gateOpen(t, g2);
    }
    await end();
  },
});

defineCase({
  id: "r09.abort-while-awaiting-callback",
  rule: "An abort while Rust awaits an async callback drops the foreign future: Rust frees it once, and a completion that arrives afterwards is harmless.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { end } = await trait.begin(t);
    const h = awaited.insert("awaited");
    const controller = new AbortController();
    const started = t.startAsync(fn("r09_await"), [h, 5], controller.signal);
    const call = await nextWait(t, h, [5]);
    // A round trip, so that on a channel any early free has arrived.
    await liveFutures(t);
    sameList(t, futures.frees, [], "frees before the abort");
    controller.abort();
    await started.result;
    cancelled(t, started.status, "aborted");
    sameList(t, futures.frees, [call.handle], "frees after the abort");
    // A late completion carries no RustBuffer: uniffi would lose it.
    call.settle(futureOk(5));
    // The port is first in, first out, so on a channel the late completion
    // has reached Rust once this returns.
    await liveFutures(t);
    await end();
  },
});

defineCase({
  id: "r09.rust-drops-callback",
  rule: "When Rust drops a foreign future it no longer awaits, it frees it once, even before the method's reply reaches a channel's receiver, and the call that dropped it succeeds.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { end } = await trait.begin(t);
    const g = await gateNew(t);
    const h = awaited.insert("awaited");
    // Opened first, so Rust calls the method and drops its future in one
    // poll: on a channel the free reaches the receiver before the client's
    // reply.
    same(t, await gateOpen(t, g), true, "open g");
    const started = t.startAsync<number>(fn("r09_await_or_gate"), [h, g]);
    same(t, await started.result, 1, "the gate won");
    same(t, started.status.code, 0, "status");
    const call = await nextWait(t, h, [0]);
    // On a channel, lets the receiver forward the free it held back.
    await liveFutures(t);
    sameList(t, futures.frees, [call.handle], "frees");
    call.settle(futureOk(0));
    await liveFutures(t);
    await end();
  },
});

runRung(9, host, TODO, { leakCounter: LEAK_COUNTER });
