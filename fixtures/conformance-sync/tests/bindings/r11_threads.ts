/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 11: sync callback methods called from another thread. Each export
// lends Rust a handle, and a thread Rust spawns calls the method, then drops
// the `Box`. Every such call hands something back, so the player must block
// the thread until the JS thread has run it; only the free is posted, and
// arrives on a later turn, so `end()` waits for it. Each method records the
// handle it was called on as well as its arguments, because a handle crossed
// between threads shows nowhere else.
import { defineCase, runRung } from "@/conformance";
import type { CaseContext } from "@/conformance";
import type { CallbackResult, ThreadJob } from "@/conformance-support";
import { host } from "@/generated/conformance-host";
import {
  allocated,
  awaitThread,
  BIG,
  bytesOf,
  cloneFn,
  fail,
  fn,
  freeFn,
  fromUtf8,
  guard,
  Handles,
  holdParked,
  initVtableFn,
  joined,
  LEAK_COUNTER,
  liftAndFree,
  liftR06Error,
  liveThreads,
  ok,
  same,
  sameList,
  sorted,
  THREAD_TRIES,
  utf8,
  waitUntil,
} from "./support";
import { TODO } from "./todo";

const SYNC = ["sync"] as const;
const METHODS = "R11Methods";
const TOKEN = "R11Token";

const R11_JOB: ThreadJob = {
  finished: fn("r11_finished"),
  join: fn("r11_join"),
};

// Module scope, because a vtable is registered once per player and outlives
// every case. `begin` sets `current` and clears `script` and the records.
let current: CaseContext;
const methods = new Handles<string>();
const tokens = new Handles<string>();
// What `checked` and `note` answer with, if not success; and the handle the
// token's clone mints.
const script: {
  failure?: { code: number; bytes: Uint8Array };
  cloneAs?: bigint;
} = {};
const received: Record<string, unknown[]> = {};
const on: Record<string, bigint[]> = {};
const thrown: unknown[] = [];
const frees: bigint[] = [];
const clones: bigint[] = [];
const tokenClones: bigint[] = [];
const tokenFrees: bigint[] = [];

function buffer(bytes: Uint8Array): Uint8Array {
  return allocated(current, bytes);
}

function answer(v?: number): CallbackResult {
  const f = script.failure;
  return f === undefined ? ok(v) : fail(f.code, buffer(f.bytes));
}

// Each method records its arguments and its handle under its name, then
// answers.
function method(name: string, body: (...args: any[]) => CallbackResult) {
  return guard(
    thrown,
    (h: bigint, ...args: any[]) => {
      (received[name] = received[name] || []).push(...args);
      (on[name] = on[name] || []).push(h);
      return body(...args);
    },
    () => fail(2, buffer(utf8(`r11 ${name} threw`))),
  );
}

const echo = (v: unknown) => ok(v);

function record(list: bigint[], what: string, map: Handles<string>) {
  return guard(
    thrown,
    (h: bigint) => {
      list.push(h);
      if (!map.free(h)) {
        throw new Error(`free of ${what} ${h}, which is not live`);
      }
    },
    () => undefined,
  );
}

const vtable = {
  echo_u8: method("echo_u8", echo),
  echo_i8: method("echo_i8", echo),
  echo_u16: method("echo_u16", echo),
  echo_i16: method("echo_i16", echo),
  echo_u32: method("echo_u32", echo),
  echo_i32: method("echo_i32", echo),
  echo_u64: method("echo_u64", echo),
  echo_i64: method("echo_i64", echo),
  echo_f32: method("echo_f32", echo),
  echo_f64: method("echo_f64", echo),
  echo_bool: method("echo_bool", echo),
  // Its arguments are decoded inside the call: their views need only be
  // valid that long.
  concat: guard(
    thrown,
    (h: bigint, a: Uint8Array, b: Uint8Array) => {
      const s = [fromUtf8(a), fromUtf8(b)];
      (received.concat = received.concat || []).push(...s);
      (on.concat = on.concat || []).push(h);
      return ok(buffer(utf8(s[0] + s[1])));
    },
    () => fail(2, buffer(utf8("r11 concat threw"))),
  ),
  checked: method("checked", answer),
  note: method("note", () => answer()),
  take: method("take", () => ok()),
  uniffi_free: record(frees, "object", methods),
  // Rust never clones a `Box`, so `end()` checks that nothing came.
  uniffi_clone: (h: bigint) => {
    clones.push(h);
    return h;
  },
};

const tokenVtable = {
  uniffi_free: record(tokenFrees, "token", tokens),
  // A clone that throws returns the handle it was given.
  uniffi_clone: (h: bigint) =>
    guard(
      thrown,
      () => {
        tokenClones.push(h);
        const c = tokens.clone(h, script.cloneAs);
        return c === undefined ? h : c;
      },
      () => h,
    )(),
};

/**
 * Registers both vtables, sets the running case and clears the records, and
 * returns the end-of-case check. Frees from another thread are posted, so it
 * waits for them first.
 */
async function begin(t: CaseContext): Promise<() => Promise<void>> {
  await t.registerOnce(initVtableFn(METHODS), vtable);
  await t.registerOnce(initVtableFn(TOKEN), tokenVtable);
  current = t;
  script.failure = undefined;
  script.cloneAs = undefined;
  Object.keys(received).forEach((k) => delete received[k]);
  Object.keys(on).forEach((k) => delete on[k]);
  [thrown, frees, clones, tokenClones, tokenFrees].forEach((l) => {
    l.length = 0;
  });
  const objects = methods.size();
  const tokenCount = tokens.size();
  const threads = await liveThreads(t);
  return async () => {
    await waitUntil(
      () => methods.size() === objects && tokens.size() === tokenCount,
      "frees from the thread",
      THREAD_TRIES,
    );
    same(t, await liveThreads(t), threads, "live threads at the end");
    t.assert.assertTrue(
      thrown.length === 0,
      () => `callbacks that threw: ${thrown.join("; ")}`,
    );
    sameList(t, clones, [], "clones");
  };
}

function onThread(t: CaseContext, name: string, ...args: unknown[]) {
  return t.call<number>(fn(`r11_${name}_on_thread`), ...args);
}

defineCase({
  id: "r11.widths-from-thread",
  rule: "Every numeric width crosses a sync method that another thread calls exactly, as argument and out-return, 16-bit included, on the object it was called on.",
  profiles: SYNC,
  needs: ["threads"],
  leakCheck: true,
  async run(t) {
    const end = await begin(t);
    // Above 2^53, so a narrowed handle shows.
    const h = methods.insert("m", BigInt("18446744073709551613"));
    const job = await onThread(t, "widths", h);
    // The first call blocks, so nothing arrives while JS holds.
    holdParked(
      t,
      R11_JOB,
      job,
      () => (received.echo_u8 || []).length,
      "the widths",
    );
    same(
      t,
      await joined(t, R11_JOB, job, "the widths"),
      "",
      "widths that came back wrong",
    );
    // In Rust's order: each width's non-zero value first.
    const widths: [string, unknown[]][] = [
      ["u8", [255, 0]],
      ["i8", [127, -128]],
      ["u16", [65535, 0]],
      ["i16", [32767, -32768]],
      ["u32", [4294967295, 0]],
      ["i32", [2147483647, -2147483648]],
      ["u64", [BigInt("18446744073709551615"), BigInt(0)]],
      ["i64", [BigInt("9223372036854775807"), BigInt("-9223372036854775808")]],
      ["f32", [3.4028234663852886e38, -3.4028234663852886e38, -0]],
      ["f64", [Number.MAX_VALUE, -Number.MAX_VALUE, -0]],
      // A bool travels as its Int8.
      ["bool", [1, 0]],
    ];
    for (let i = 0; i < widths.length; i++) {
      const name = `echo_${widths[i][0]}`;
      const values = widths[i][1];
      sameList(t, received[name] || [], values, `${name} received`);
      sameList(
        t,
        on[name] || [],
        values.map(() => h),
        `${name}: the handle`,
      );
    }
    await end();
    sameList(t, frees, [h], "frees");
  },
});

defineCase({
  id: "r11.buffers-from-thread",
  rule: "`RustBuffer` arguments reach a method that another thread calls as their bytes, and a `RustBuffer` out-return from `rustbuffer_alloc` reaches that thread.",
  profiles: SYNC,
  needs: ["threads"],
  leakCheck: true,
  async run(t) {
    const end = await begin(t);
    const h1 = methods.insert("m");
    const one = await onThread(
      t,
      "concat",
      h1,
      allocated(t, utf8("a€")),
      allocated(t, utf8("b")),
    );
    same(
      t,
      await joined(t, R11_JOB, one, "a€ and b"),
      "a€b",
      "concat returned",
    );
    sameList(t, received.concat || [], ["a€", "b"], "concat received");

    const big = new Array(BIG + 1).join("x");
    const h2 = methods.insert("m");
    const two = await onThread(
      t,
      "concat",
      h2,
      allocated(t, utf8(big)),
      allocated(t, utf8("")),
    );
    const s = await joined(t, R11_JOB, two, "BIG and nothing");
    same(t, s.length, BIG, "the big string's length");
    same(t, s === big, true, "the big string is all x");
    sameList(t, on.concat || [], [h1, h2], "concat: the handles");
    await end();
    sameList(t, sorted(frees), sorted([h1, h2]), "frees");
  },
});

defineCase({
  id: "r11.error-from-thread",
  rule: "A method's error from another thread reaches the thread as status 1 with that error, and code 2 becomes it when the type converts. A void method with a status blocks too, so its error arrives.",
  profiles: SYNC,
  needs: ["threads"],
  leakCheck: true,
  async run(t) {
    const end = await begin(t);
    const lent: bigint[] = [];
    async function checked(what: string) {
      lent.push(methods.insert("m"));
      const job = await onThread(t, "checked", lent[lent.length - 1], 5);
      return awaitThread<Uint8Array>(t, R11_JOB, job, what);
    }

    const passed = await checked("no failure");
    same(t, passed.status.code, 0, "no failure: status");
    same(t, liftAndFree(t, passed.value, fromUtf8), "5", "no failure");

    const rejected = [0, 0, 0, 1, 0, 0, 0, 7];
    script.failure = { code: 1, bytes: new Uint8Array(rejected) };
    const r1 = await checked("code 1");
    same(t, r1.status.code, 1, "code 1: status");
    t.assert.assertEqual(
      bytesOf(r1.status.errorBuf),
      rejected,
      "code 1: errorBuf",
    );

    script.failure = { code: 2, bytes: utf8("r11 unexpected") };
    const r2 = await checked("code 2");
    same(t, r2.status.code, 1, "code 2: status");
    t.assert.assertEqual(
      r2.status.errorBuf && liftR06Error(r2.status.errorBuf),
      { variant: 2, reason: "r11 unexpected" },
      "code 2: the error",
    );
    sameList(t, received.checked || [], [5, 5, 5], "checked received");

    // A player that posts a void method gives status 0 here.
    const noted = [0, 0, 0, 1, 0, 0, 0, 9];
    script.failure = { code: 1, bytes: new Uint8Array(noted) };
    lent.push(methods.insert("m"));
    const job = await onThread(t, "note", lent[3], 9);
    const r3 = await awaitThread(t, R11_JOB, job, "note");
    same(t, r3.status.code, 1, "note: status");
    t.assert.assertEqual(bytesOf(r3.status.errorBuf), noted, "note: errorBuf");
    sameList(t, received.note || [], [9], "note received");
    sameList(t, on.checked || [], lent.slice(0, 3), "checked: the handles");
    sameList(t, on.note || [], [lent[3]], "note: the handle");
    await end();
    sameList(t, sorted(frees), sorted(lent), "frees");
  },
});

defineCase({
  id: "r11.threads-at-once",
  rule: "Several threads calling sync methods at once each get their own answers, on their own object.",
  profiles: SYNC,
  needs: ["threads"],
  leakCheck: true,
  async run(t) {
    const end = await begin(t);
    const lent: bigint[] = [];
    const jobs: number[] = [];
    // All four start before any wait, so no call sends the 0 that a call
    // released early reads.
    for (let i = 0; i < 4; i++) {
      lent.push(methods.insert("m"));
      jobs.push(await onThread(t, "echo_many", lent[i], 1000 * i + 1, 16));
    }
    for (let i = 0; i < 4; i++) {
      same(
        t,
        await joined(t, R11_JOB, jobs[i], `thread ${i}`),
        "",
        `thread ${i}: wrong`,
      );
    }
    // One thread's calls are sequential, so each handle's values are in order.
    const values = received.echo_u32 || [];
    const handles = on.echo_u32 || [];
    same(t, handles.length, values.length, "echo_u32: handles per value");
    for (let i = 0; i < 4; i++) {
      const got = values.filter((_, k) => handles[k] === lent[i]);
      const expected: number[] = [];
      for (let k = 1; k <= 16; k++) {
        expected.push(1000 * i + k);
      }
      sameList(t, got, expected, `thread ${i}: echo_u32 received`);
    }
    await end();
    sameList(t, sorted(frees), sorted(lent), "frees");
  },
});

defineCase({
  id: "r11.clone-from-thread",
  rule: "A foreign object that Rust lowers on another thread is cloned through its vtable on the JS thread, and the clone's handle, returned directly, reaches that thread whole. An object Rust implements, lowered on that thread, reaches JS as a handle its free export accepts, with no vtable call.",
  profiles: SYNC,
  needs: ["threads"],
  leakCheck: true,
  async run(t) {
    const end = await begin(t);
    const h = tokens.insert("token");
    const m = methods.insert("m");
    // Above 2^53, so a direct return copied short shows.
    const cloneAs = BigInt("18446744073709551611");
    script.cloneAs = cloneAs;
    const job = await onThread(t, "take", m, h);
    // Lowering `t.clone()` for `take` calls the clone first, and it blocks.
    holdParked(t, R11_JOB, job, () => tokenClones.length, "the clone");
    same(
      t,
      await joined(t, R11_JOB, job, "the foreign token"),
      "",
      "foreign token",
    );
    sameList(t, tokenClones, [h], "token clones");
    sameList(t, received.take || [], [cloneAs], "take received");
    // As generated code's lift, and its later drop, would.
    tokens.free(cloneAs);

    // The Rust leg. An `Arc` crosses as a fresh handle on each lower, so the
    // handle `take` receives is neither `r` nor `c`.
    const r = await t.call<bigint>(fn("r11_rust_token"));
    const c = await t.call<bigint>(cloneFn(TOKEN), r);
    const m2 = methods.insert("m");
    const job2 = await onThread(t, "take", m2, c);
    same(t, await joined(t, R11_JOB, job2, "the Rust token"), "", "Rust token");
    sameList(t, tokenClones, [h], "token clones after the Rust token");
    sameList(t, on.take || [], [m, m2], "take: the handles");
    const took = (received.take || [])[1] as bigint;
    await t.call(freeFn(TOKEN), took);
    await t.call(freeFn(TOKEN), r);
    await end();
    sameList(t, tokenFrees, [h], "token frees");
    sameList(t, sorted(frees), sorted([m, m2]), "frees");
  },
});

runRung(11, host, TODO, { leakCounter: LEAK_COUNTER });
