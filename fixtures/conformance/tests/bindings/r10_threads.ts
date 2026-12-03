/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 10: futures woken from another thread, and async callbacks awaited
// from one. A case starts a Rust thread only once its futures are parked, so
// the wake lands on the posted path: the waker runs on the Rust thread, and
// the player must post the continuation to the JS thread rather than wait for
// it. The callback cases start their thread from a sync export, which awaits
// the method with its own executor, so no async entry is involved. Every case
// joins its thread, and `end()` checks that no future, gate or thread is left
// behind.
import type { CaseContext } from "@/conformance";
import { defineCase, runRung } from "@/conformance";
import type { AsyncCall, ThreadJob } from "@/conformance-support";
import {
  allocated,
  bytesOf,
  awaitThread,
  futureFail,
  futureOk,
  holdParked,
  joined,
  same,
  sameList,
  sorted,
  spinUntilFinished,
  THREAD_TRIES,
  waitUntil,
} from "@/conformance-support";
import { host } from "@/generated/conformance-host";
import {
  after,
  AsyncTrait,
  begin,
  fn,
  fromUtf8,
  gateNew,
  gateOpen,
  initVtableFn,
  LEAK_COUNTER,
  liftR08Error,
  parked,
  serializeU32s,
  text,
  utf8,
} from "./support";
import { TODO } from "./todo";

const ALL = ["sync", "async"] as const;

const R10_JOB: ThreadJob = {
  finished: fn("r10_finished"),
  join: fn("r10_join"),
};

/** Starts a thread that opens `gates` in order, and returns its job id. */
function openOnThread(t: CaseContext, gates: number[]): Promise<number> {
  return t.call<number>(
    fn("r10_open_on_thread"),
    allocated(t, serializeU32s(gates)),
  );
}

defineCase({
  id: "r10.woken-out-of-order",
  rule: "Futures that another thread wakes in a different order from their start each resolve with their own value.",
  profiles: ALL,
  needs: ["threads"],
  leakCheck: true,
  async run(t) {
    const { start, end } = await begin(t);
    const g1 = await gateNew(t);
    const g2 = await gateNew(t);
    const g3 = await gateNew(t);
    try {
      const a = after(t, g1, "alpha");
      const b = after(t, g2, "beta");
      const c = after(t, g3, "gamma");
      await parked(t, start + 3, "three parked futures");
      const job = await openOnThread(t, [g2, g3, g1]);
      // All three continuations are queued before JS takes any.
      spinUntilFinished(t, R10_JOB, job, "the wakes");
      same(t, await joined(t, R10_JOB, job, "the wakes"), "3", "gates opened");
      // Which resolves first is not pinned, only that each gets its own.
      same(t, await text(t, a, "a"), "alpha", "a");
      same(t, await text(t, b, "b"), "beta", "b");
      same(t, await text(t, c, "c"), "gamma", "c");
    } finally {
      await gateOpen(t, g1);
      await gateOpen(t, g2);
      await gateOpen(t, g3);
    }
    await end();
  },
});

// Frees from another thread are posted, so `end()` waits for them.
const trait = new AsyncTrait(
  initVtableFn("R10Awaited"),
  (futures) => ({
    echo_string: futures.method("echo_string", new Uint8Array(0)),
  }),
  true,
);
const awaited = trait.objects;
const futures = trait.futures;

/** Starts a thread that awaits `object.echo_string(s)`, and returns its job id. */
function awaitOnThread(
  t: CaseContext,
  object: bigint,
  s: string,
): Promise<number> {
  return t.call<number>(
    fn("r10_await_on_thread"),
    object,
    allocated(t, utf8(s)),
  );
}

/** Takes Rust's next call, and checks it reached `echo_string` with one argument. */
async function nextEcho(
  t: CaseContext,
): Promise<{ call: AsyncCall; arg: string }> {
  const call = await futures.calls.next();
  same(t, call.method, "echo_string", "the method Rust called");
  same(t, call.args.length, 1, "echo_string: argument count");
  return { call, arg: fromUtf8(call.args[0] as Uint8Array) };
}

defineCase({
  id: "r10.callback-from-thread",
  rule: "Rust can await an async callback method from another thread: the call reaches JS with its object and its argument's bytes, its completion reaches that thread, and the foreign future and the callback object are each freed once.",
  profiles: ALL,
  needs: ["threads"],
  leakCheck: true,
  async run(t) {
    const { end } = await trait.begin(t);
    // Above 2^53, so a handle that crosses as a Number is caught.
    const h = awaited.insert("awaited", BigInt("18446744073709551613"));
    const held = awaited.size();
    const job = await awaitOnThread(t, h, "a€");
    // The method's out-return blocks, so its call can't arrive while JS holds.
    holdParked(t, R10_JOB, job, () => futures.calls.size(), "the call");
    const { call, arg } = await nextEcho(t);
    same(t, call.object, h, "the call's object");
    same(t, arg, "a€", "the call's argument");
    call.settle(futureOk(allocated(t, utf8("a€b"))));
    // The thread drops the future and the object, posting both frees, and
    // finishes without JS.
    spinUntilFinished(t, R10_JOB, job, "the frees");
    if (t.profile === "sync") {
      // JS hasn't yielded since the settle, so a posted free can't have run.
      t.assert.assertTrue(
        futures.frees.length === 0 && awaited.size() === held,
        () =>
          `frees ran before the JS thread yielded: ${futures.frees.length} futures, ${held - awaited.size()} objects`,
      );
    }
    same(
      t,
      await joined(t, R10_JOB, job, "the call"),
      "a€b",
      "the thread's result",
    );
    await end();
    sameList(t, futures.frees, [call.handle], "frees");
  },
});

defineCase({
  id: "r10.callback-error-from-thread",
  rule: "An async method's failure, completed on the JS thread, reaches the Rust thread awaiting it: code 1 as the method's error, and code 2 converted to it.",
  profiles: ALL,
  needs: ["threads"],
  leakCheck: true,
  async run(t) {
    const { end } = await trait.begin(t);
    const rejected = [0, 0, 0, 1, 0, 0, 0, 7];
    const h1 = awaited.insert("awaited");
    const one = await awaitOnThread(t, h1, "one");
    const first = await nextEcho(t);
    same(t, first.call.object, h1, "code 1: the call's object");
    same(t, first.arg, "one", "code 1: the call's argument");
    first.call.settle(
      futureFail(1, allocated(t, new Uint8Array(rejected)), new Uint8Array(0)),
    );
    const r1 = await awaitThread(t, R10_JOB, one, "code 1");
    same(t, r1.status.code, 1, "code 1: status");
    t.assert.assertEqual(
      bytesOf(r1.status.errorBuf),
      rejected,
      "code 1: errorBuf",
    );

    const h2 = awaited.insert("awaited");
    const two = await awaitOnThread(t, h2, "two");
    const second = await nextEcho(t);
    same(t, second.call.object, h2, "code 2: the call's object");
    same(t, second.arg, "two", "code 2: the call's argument");
    second.call.settle(
      futureFail(2, allocated(t, utf8("r10 unexpected")), new Uint8Array(0)),
    );
    const r2 = await awaitThread(t, R10_JOB, two, "code 2");
    same(t, r2.status.code, 1, "code 2: status");
    t.assert.assertEqual(
      r2.status.errorBuf && liftR08Error(r2.status.errorBuf),
      { variant: 2, reason: "r10 unexpected" },
      "code 2: the error",
    );
    await end();
  },
});

defineCase({
  id: "r10.callbacks-from-threads-at-once",
  rule: "Several threads awaiting async methods at once each get their own completion, and each frees its own foreign future.",
  profiles: ALL,
  needs: ["threads"],
  leakCheck: true,
  async run(t) {
    const { end } = await trait.begin(t);
    const args = ["t0", "t1", "t2", "t3"];
    const objects: bigint[] = [];
    const jobs: number[] = [];
    for (let i = 0; i < args.length; i++) {
      objects.push(awaited.insert("awaited"));
      jobs.push(await awaitOnThread(t, objects[i], args[i]));
    }
    // In arrival order, which is not pinned.
    const taken: { call: AsyncCall; i: number }[] = [];
    for (let k = 0; k < args.length; k++) {
      const { call, arg } = await nextEcho(t);
      const i = args.indexOf(arg);
      same(t, call.object, objects[i], `${arg}: the call's object`);
      taken.push({ call, i });
    }
    sameList(
      t,
      taken.map((c) => c.i).sort((a, b) => a - b),
      [0, 1, 2, 3],
      "the calls' arguments",
    );
    // In reverse order of arrival. A thread whose out-return was crossed with
    // another's frees a future not yet settled, and fails the frees check.
    const settled: bigint[] = [];
    for (let k = taken.length - 1; k >= 0; k--) {
      const { call, i } = taken[k];
      call.settle(futureOk(allocated(t, utf8(`${args[i]}!`))));
      same(
        t,
        await joined(t, R10_JOB, jobs[i], args[i]),
        `${args[i]}!`,
        `${args[i]}: the thread's result`,
      );
      settled.push(call.handle);
      await waitUntil(
        () => futures.frees.length >= settled.length,
        `the frees after ${settled.length} settled`,
        THREAD_TRIES,
      );
      sameList(
        t,
        sorted(futures.frees),
        sorted(settled),
        `the frees after ${settled.length} settled`,
      );
    }
    await end();
  },
});

runRung(10, host, TODO, { leakCounter: LEAK_COUNTER });
