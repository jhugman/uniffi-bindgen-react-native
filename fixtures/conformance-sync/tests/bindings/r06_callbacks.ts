/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 6: sync callback methods. Each export lends Rust a fresh handle, Rust
// calls one method on it and then drops the `Box`, so every call also checks
// that the handle's free came back. A method records what it received, so a
// value that crosses wrong both ways cannot pass as an echo.
import { defineCase, runRung } from "@/conformance";
import type { CaseContext, CallStatus } from "@/conformance";
import { host } from "@/generated/conformance-host";
import {
  BIG,
  deserializeBytes,
  fail,
  fn,
  fromUtf8,
  guard,
  Handles,
  initVtableFn,
  LEAK_COUNTER,
  liftAndFree,
  liftR06Error,
  ok,
  same,
  serializeBytes,
  utf8,
} from "./support";
import type { CallbackResult } from "./support";
import { TODO } from "./todo";

const SYNC = ["sync"] as const;
const TRAIT = "R06Methods";

// Module scope, because the vtable is registered once per player and
// outlives every case. Each case's `run` sets `current` and `script`, and
// clears the records, before its first call.
let current: CaseContext;
const methods = new Handles<string>();
// What `checked` and `plain` answer: their argument, or this failure.
const script: { failure?: { code: number; bytes: Uint8Array } } = {};
const thrown: unknown[] = [];
const received: Record<string, unknown[]> = {};
const frees: bigint[] = [];
const clones: bigint[] = [];

// A RustBuffer a method hands Rust, which Rust frees.
function buffer(bytes: Uint8Array): Uint8Array {
  const view = current.alloc(bytes.byteLength);
  view.set(bytes);
  return view;
}

function pattern(n: number): Uint8Array {
  const b = new Uint8Array(n);
  for (let i = 0; i < n; i++) {
    b[i] = i % 256;
  }
  return b;
}

function answer(v: number): CallbackResult {
  const f = script.failure;
  return f === undefined ? ok(v) : fail(f.code, buffer(f.bytes));
}

// Each method records its arguments under its name, then answers.
function method(name: string, body: (...args: any[]) => CallbackResult) {
  return guard(
    thrown,
    (_h: bigint, ...args: any[]) => {
      (received[name] = received[name] || []).push(...args);
      return body(...args);
    },
    () => fail(2, buffer(utf8(`r06 ${name} threw`))),
  );
}

const echo = (v: unknown) => ok(v);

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
  concat: method("concat", (a: Uint8Array, b: Uint8Array) =>
    ok(buffer(utf8(fromUtf8(a) + fromUtf8(b)))),
  ),
  sum: method("sum", (data: Uint8Array) => {
    const bytes = deserializeBytes(data);
    let total = 0;
    for (let i = 0; i < bytes.length; i++) {
      total += bytes[i];
    }
    return ok(total);
  }),
  data: method("data", (len: number) =>
    ok(buffer(serializeBytes(pattern(len)))),
  ),
  record: method("record", () => ok()),
  checked: method("checked", answer),
  plain: method("plain", answer),
  uniffi_free: guard(
    thrown,
    (h: bigint) => {
      frees.push(h);
      methods.free(h);
    },
    () => undefined,
  ),
  // A Box is never cloned; a clone that came anyway is recorded, and the
  // handle it was given goes back.
  uniffi_clone: (h: bigint) =>
    guard(
      thrown,
      () => {
        clones.push(h);
        return h;
      },
      () => h,
    )(),
};

/**
 * Registers the vtable, sets the running case and clears the records, and
 * returns the end-of-case check: no clone came and no callback threw.
 */
async function begin(t: CaseContext): Promise<() => void> {
  current = t;
  await t.registerOnce(initVtableFn(TRAIT), vtable);
  script.failure = undefined;
  thrown.length = 0;
  frees.length = 0;
  clones.length = 0;
  Object.keys(received).forEach((k) => delete received[k]);
  return () => {
    same(t, clones.length, 0, "clones");
    same(t, thrown.length, 0, "callbacks that threw");
  };
}

// Calls `r06_<name>` with a newly lent handle, and checks that Rust's drop of
// the Box freed it, once, before the export returned.
async function viaMethod<T>(
  t: CaseContext,
  name: string,
  ...args: unknown[]
): Promise<{ value: T; status: CallStatus }> {
  const h = methods.insert(name);
  const before = frees.length;
  const result = await t.callStatus<T>(fn(`r06_${name}`), h, ...args);
  sameList(t, frees.slice(before), [h], `${name}: frees`);
  same(t, methods.size(), 0, `${name}: handles still held`);
  return result;
}

async function okVia<T>(
  t: CaseContext,
  name: string,
  ...args: unknown[]
): Promise<T> {
  const { value, status } = await viaMethod<T>(t, name, ...args);
  same(t, status.code, 0, `${name}: status`);
  return value;
}

function sameList(
  t: CaseContext,
  actual: ArrayLike<unknown> | undefined,
  expected: ArrayLike<unknown>,
  what: string,
) {
  const a = actual || [];
  same(t, a.length, expected.length, `${what}: length`);
  for (let i = 0; i < expected.length; i++) {
    same(t, a[i], expected[i], `${what}[${i}]`);
  }
}

defineCase({
  id: "r06.widths",
  rule: "Every numeric width crosses a sync method exact, as argument and out-return, 16-bit included.",
  profiles: SYNC,
  needs: [],
  async run(t) {
    const end = await begin(t);
    const widths: [string, unknown[]][] = [
      ["u8", [0, 255]],
      ["i8", [-128, 127]],
      ["u16", [0, 65535]],
      ["i16", [-32768, 32767]],
      ["u32", [0, 4294967295]],
      ["i32", [-2147483648, 2147483647]],
      ["u64", [BigInt(0), BigInt("18446744073709551615")]],
      ["i64", [BigInt("-9223372036854775808"), BigInt("9223372036854775807")]],
      ["f32", [3.4028234663852886e38, -3.4028234663852886e38, -0]],
      ["f64", [Number.MAX_VALUE, -Number.MAX_VALUE, -0]],
      // A bool travels as its Int8.
      ["bool", [1, 0]],
    ];
    for (let i = 0; i < widths.length; i++) {
      const w = widths[i][0];
      const values = widths[i][1];
      for (let j = 0; j < values.length; j++) {
        const got = await okVia(t, `echo_${w}`, values[j]);
        same(t, got, values[j], `echo_${w} returned`);
      }
      sameList(t, received[`echo_${w}`], values, `echo_${w} received`);
    }
    end();
  },
});

defineCase({
  id: "r06.strings-and-bytes",
  rule: "RustBuffer arguments reach a method as their bytes, and a RustBuffer out-return from `rustbuffer_alloc` reaches Rust.",
  profiles: SYNC,
  needs: [],
  leakCheck: true,
  async run(t) {
    const end = await begin(t);
    const s = await okVia<Uint8Array>(t, "concat", utf8("a€"), utf8("b"));
    same(t, liftAndFree(t, s, fromUtf8), "a€b", "concat returned");
    const strings = (received.concat || []).map((b) =>
      fromUtf8(b as Uint8Array),
    );
    sameList(t, strings, ["a€", "b"], "concat received");

    const sent = serializeBytes(new Uint8Array([1, 2, 3]));
    same(t, await okVia(t, "sum", sent), 6, "sum returned");
    const got = received.sum || [];
    same(t, got.length, 1, "sum calls");
    sameList(t, got[0] as Uint8Array, sent, "sum received");

    const expected = serializeBytes(new Uint8Array([0, 1, 2, 3, 4]));
    const d = await okVia<Uint8Array>(t, "data", 5);
    liftAndFree(t, d, (v) => sameList(t, v, expected, "data returned"));
    sameList(t, received.data, [5], "data received");
    end();
  },
});

defineCase({
  id: "r06.leak-canary",
  rule: "The leak check can see a leak in this crate.",
  profiles: SYNC,
  needs: [],
  leakCheck: true,
  expectLeak: true,
  async run(t) {
    const end = await begin(t);
    await t.call(fn("harness_leak"), BIG);
    end();
  },
});

defineCase({
  id: "r06.void-method",
  rule: "A method returning nothing is called with its argument.",
  profiles: SYNC,
  needs: [],
  async run(t) {
    const end = await begin(t);
    same(t, await okVia(t, "record", 9), undefined, "record returned");
    sameList(t, received.record, [9], "record received");
    end();
  },
});

defineCase({
  id: "r06.error-status",
  rule: "A method's error reaches the caller as status 1 with that error.",
  profiles: SYNC,
  needs: [],
  leakCheck: true,
  async run(t) {
    const end = await begin(t);
    const rejected = new Uint8Array([0, 0, 0, 1, 0, 0, 0, 7]);
    script.failure = { code: 1, bytes: rejected };
    const { status } = await viaMethod(t, "checked", 3);
    same(t, status.code, 1, "status");
    sameList(t, status.errorBuf, rejected, "errorBuf");
    sameList(t, received.checked, [3], "checked received");
    end();
  },
});

defineCase({
  id: "r06.unexpected-converts",
  rule: "An unexpected failure (code 2) becomes the method's error when its type converts.",
  profiles: SYNC,
  needs: [],
  leakCheck: true,
  async run(t) {
    const end = await begin(t);
    script.failure = { code: 2, bytes: utf8("r06 unexpected") };
    const { status } = await viaMethod(t, "checked", 3);
    same(t, status.code, 1, "status");
    const error = liftR06Error(status.errorBuf || new Uint8Array(4));
    same(t, error.variant, 2, "variant");
    // A code-1 failure here would not lift, and its reason would say so.
    same(t, error.reason, "r06 unexpected", "reason");
    sameList(t, received.checked, [3], "checked received");
    end();
  },
});

// Last, so that on napi and jsi2, which share one player across the rung, a
// broken unwind cannot disturb the cases before it.
defineCase({
  id: "r06.unexpected-panics",
  rule: "An unexpected failure from a method whose error does not convert is a panic, and with `unwind` the player stays usable.",
  profiles: SYNC,
  needs: [],
  // Without unwind the trap may leave the instance's Rust state half-done.
  isolate: true,
  async run(t) {
    const end = await begin(t);
    script.failure = { code: 2, bytes: utf8("r06 panics on purpose") };
    if (!t.has("unwind")) {
      // A trap unwinds nothing, so the Box is never dropped and its free
      // never comes; the case takes its own handle back.
      const h = methods.insert("plain");
      try {
        await t.rejects(
          (e) =>
            e && e.name === "RuntimeError" && /unreachable/.test(e.message),
          () => t.callStatus(fn("r06_plain"), h, 3),
        );
        sameList(t, received.plain, [3], "plain received");
      } finally {
        methods.free(h);
      }
      end();
      return;
    }
    const { status } = await viaMethod(t, "plain", 3);
    same(t, status.code, 2, "status");
    sameList(t, received.plain, [3], "plain received");
    script.failure = undefined;
    same(t, await okVia(t, "echo_u32", 5), 5, "echo_u32 after the panic");
    end();
  },
});

runRung(6, host, TODO, { leakCounter: LEAK_COUNTER });
