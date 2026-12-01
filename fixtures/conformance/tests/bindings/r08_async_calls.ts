/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 8: async entries, and async callback methods Rust awaits. Each case
// starts with `begin`, and ends by checking that every future it started was
// dropped and every gate it made was removed.
import type { CallStatus, CaseContext } from "@/conformance";
import { defineCase, runRung } from "@/conformance";
import type { AsyncCall } from "@/conformance-support";
import {
  allocated,
  futureFail,
  futureOk,
  same,
  sameList,
  show,
} from "@/conformance-support";
import { host } from "@/generated/conformance-host";
import {
  after,
  AsyncTrait,
  begin,
  BIG,
  cloneFn,
  ctor,
  deserializeBytes,
  fn,
  freeFn,
  fromUtf8,
  gateNew,
  gateOpen,
  initVtableFn,
  LEAK_COUNTER,
  liftR08Error,
  liveFutures,
  method,
  parked,
  text,
  utf8,
} from "./support";
import { TODO } from "./todo";

const ALL = ["sync", "async"] as const;

/** The first index where `got` is not `(i + seed) % 256`, or -1. */
function firstWrongByte(got: Uint8Array, seed: number): number {
  for (let i = 0; i < got.length; i++) {
    if (got[i] !== (i + seed) % 256) {
      return i;
    }
  }
  return -1;
}

/** An `R08Error::Rejected { code }`, as Rust and a callback lower it. */
function rejected(code: number): number[] {
  return [0, 0, 0, 1, 0, 0, 0, code];
}

function bytesOf(view: Uint8Array | undefined): number[] | undefined {
  return view && Array.prototype.slice.call(view);
}

defineCase({
  id: "r08.resolves",
  rule: "An async entry returns a thenable and resolves with the completed value, with status 0.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { end } = await begin(t);
    for (const v of [7, 4294967295]) {
      const { value, status } = await t.callAsync(fn("r08_echo_u32"), [v]);
      same(t, value, v, `echo ${v}`);
      same(t, status.code, 0, `echo ${v}: status`);
    }
    await end();
  },
});

defineCase({
  id: "r08.buffer-result-freeable",
  rule: "A RustBuffer an async entry resolves with holds the bytes, `rustbuffer_free` accepts it, and nothing leaks; an empty result is an empty buffer.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { end } = await begin(t);
    const s = "héllo 🦀";
    const echo = (v: string) =>
      t.startAsync<Uint8Array>(fn("r08_echo_string"), [allocated(t, utf8(v))]);
    same(t, await text(t, echo(s), "echo"), s, "echo");
    const empty = await t.callAsync<Uint8Array>(fn("r08_echo_string"), [
      allocated(t, utf8("")),
    ]);
    same(t, empty.status.code, 0, "empty echo: status");
    same(t, empty.value.byteLength, 0, "empty echo: byteLength");
    t.free(empty.value);

    // The first result is checked only after the second call has run: a view
    // over memory the player freed would now hold the second call's bytes.
    const first = await t.callAsync<Uint8Array>(fn("r08_bytes"), [BIG, 0]);
    const second = await t.callAsync<Uint8Array>(fn("r08_bytes"), [BIG, 1]);
    try {
      same(t, first.status.code, 0, "first: status");
      same(t, second.status.code, 0, "second: status");
      const a = deserializeBytes(first.value);
      same(t, a.length, BIG, "first: length");
      same(t, firstWrongByte(a, 0), -1, "first: the first wrong byte");
      same(t, a[BIG - 1], 255, "first: the last byte");
      const b = deserializeBytes(second.value);
      same(t, b.length, BIG, "second: length");
      same(t, firstWrongByte(b, 1), -1, "second: the first wrong byte");
    } finally {
      t.free(first.value);
      t.free(second.value);
    }
    await end();
  },
});

defineCase({
  id: "r08.error-status",
  rule: "An async `Err` resolves with status 1, and the error in `errorBuf`, the caller's own copy.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { end } = await begin(t);
    // As above, the first is checked after the second has run: the two
    // errors are the same size, so a freed `errorBuf` would now hold 8.
    const first = await t.callAsync(fn("r08_fail"), [7]);
    const second = await t.callAsync(fn("r08_fail"), [8]);
    same(t, first.status.code, 1, "first: status");
    t.assert.assertEqual(
      bytesOf(first.status.errorBuf),
      rejected(7),
      "first: errorBuf",
    );
    same(t, second.status.code, 1, "second: status");
    t.assert.assertEqual(
      bytesOf(second.status.errorBuf),
      rejected(8),
      "second: errorBuf",
    );
    await end();
  },
});

defineCase({
  id: "r08.in-flight-out-of-order",
  rule: "Async entries in flight together each resolve with their own arguments, whichever finishes first.",
  profiles: ALL,
  needs: [],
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
      // Each is parked on its gate, not resolved at once.
      await parked(t, start + 3, "three parked futures");
      // The middle call first, so a resolver that takes the oldest or the
      // newest pending call fails on its first reply.
      same(t, await gateOpen(t, g2), true, "open g2");
      same(t, await text(t, b, "b"), "beta", "b");
      same(t, await gateOpen(t, g3), true, "open g3");
      same(t, await text(t, c, "c"), "gamma", "c");
      same(t, await gateOpen(t, g1), true, "open g1");
      same(t, await text(t, a, "a"), "alpha", "a");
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
  id: "r08.async-object",
  rule: "An async constructor resolves with an object's handle, and an async method takes a handle first, which it consumes.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { end } = await begin(t);
    const made = await t.callAsync<bigint>(ctor("R08Counter", "new"), [5]);
    same(t, made.status.code, 0, "new: status");
    const h = made.value;
    try {
      same(t, typeof h, "bigint", "the handle's type");
      const h2 = await t.call<bigint>(cloneFn("R08Counter"), h);
      const added = await t.callAsync(method("R08Counter", "add"), [h2, 2]);
      same(t, added.status.code, 0, "add: status");
      same(t, added.value, 7, "add");
    } finally {
      await t.call(freeFn("R08Counter"), h);
    }
    await end();
  },
});

// Async callbacks. The methods are written in the reverse of the table's
// order (`uniffi_free`, `uniffi_clone`, then the trait's methods): a player
// that builds the struct in the vtable's key order, not the table's field
// order, fails rather than passing by luck. Each default is generated code's,
// for a failure.
const trait = new AsyncTrait(initVtableFn("R08Awaited"), (futures) => ({
  nothing: futures.method("nothing"),
  echo_string: futures.method("echo_string", new Uint8Array(0)),
  echo_f64: futures.method("echo_f64", 0.0),
  echo_f32: futures.method("echo_f32", 0.0),
  echo_i64: futures.method("echo_i64", BigInt(0)),
  echo_u64: futures.method("echo_u64", BigInt(0)),
  echo_i32: futures.method("echo_i32", 0),
  echo_u32: futures.method("echo_u32", 0),
  echo_i16: futures.method("echo_i16", 0),
  echo_u16: futures.method("echo_u16", 0),
  echo_i8: futures.method("echo_i8", 0),
  echo_u8: futures.method("echo_u8", 0),
}));
const awaited = trait.objects;
const futures = trait.futures;

/**
 * Hands Rust a callback object for `r08_await_<name>(object, arg)`, then takes
 * Rust's call and checks it reached `name` on that object. With `args`, it
 * checks the call's arguments too.
 */
async function startOn<T>(
  t: CaseContext,
  name: string,
  arg: unknown,
  args?: unknown[],
  object?: bigint,
): Promise<{
  started: { result: Promise<T>; status: CallStatus };
  call: AsyncCall;
}> {
  const h = awaited.insert("awaited", object);
  const started = t.startAsync<T>(fn(`r08_await_${name}`), [h, arg]);
  const call = await futures.calls.next();
  same(t, call.method, name, "the method Rust called");
  same(t, call.object, h, `${name}: object`);
  if (args) {
    sameList(t, call.args, args, `${name}: args`);
  }
  return { started, call };
}

async function failsWith(
  t: CaseContext,
  started: { result: Promise<unknown>; status: CallStatus },
  errorBuf: number[],
  what: string,
) {
  await started.result;
  same(t, started.status.code, 1, `${what}: status`);
  t.assert.assertEqual(
    bytesOf(started.status.errorBuf),
    errorBuf,
    `${what}: errorBuf`,
  );
}

// As in `r06.widths`, without `bool`: each width's minimum and maximum, and
// `-0` for the floats. The last item is generated code's default on failure.
const WIDTHS: [string, unknown[], unknown][] = [
  ["u8", [0, 255], 0],
  ["i8", [-128, 127], 0],
  ["u16", [0, 65535], 0],
  ["i16", [-32768, 32767], 0],
  ["u32", [0, 4294967295], 0],
  ["i32", [-2147483648, 2147483647], 0],
  ["u64", [BigInt(0), BigInt("18446744073709551615")], BigInt(0)],
  [
    "i64",
    [BigInt("-9223372036854775808"), BigInt("9223372036854775807")],
    BigInt(0),
  ],
  ["f32", [-3.4028234663852886e38, 3.4028234663852886e38, -0], 0.0],
  ["f64", [-Number.MAX_VALUE, Number.MAX_VALUE, -0], 0.0],
];

defineCase({
  id: "r08.callback-widths",
  rule: "Rust awaits an async callback method: every numeric width crosses exactly, as its argument and back through its result struct, 16-bit included, and so does the object's handle; a failure's status sits where Rust reads it in every width's struct.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { end } = await trait.begin(t);
    // Above 2^53, so a handle that crosses as a Number is caught.
    const object = BigInt("18446744073709551613");
    for (let i = 0; i < WIDTHS.length; i++) {
      const [w, values, defaultValue] = WIDTHS[i];
      const name = `echo_${w}`;
      for (const v of values) {
        const what = `${name}(${show(v)})`;
        const { started, call } = await startOn(t, name, v, [v], object);
        call.settle(futureOk(v));
        same(t, await started.result, v, what);
        same(t, started.status.code, 0, `${what}: status`);
      }
      // Each width's own code, so a status read from the wrong offset can't
      // match by luck.
      const error = rejected(i + 1);
      const { started, call } = await startOn(
        t,
        name,
        values[0],
        [values[0]],
        object,
      );
      call.settle(
        futureFail(1, allocated(t, new Uint8Array(error)), defaultValue),
      );
      await failsWith(t, started, error, `${name} failing`);
    }
    await end();
  },
});

defineCase({
  id: "r08.callback-buffers",
  rule: "A RustBuffer argument reaches an async method as its bytes; a RustBuffer result from `rustbuffer_alloc` reaches Rust; a void method's result struct has only its status; a failed `String` method's empty default reaches Rust and leaks nothing.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { end } = await trait.begin(t);
    const echo = await startOn<Uint8Array>(
      t,
      "echo_string",
      allocated(t, utf8("a€")),
    );
    same(t, echo.call.args.length, 1, "echo_string: argument count");
    same(
      t,
      fromUtf8(echo.call.args[0] as Uint8Array),
      "a€",
      "echo_string: the argument",
    );
    echo.call.settle(futureOk(allocated(t, utf8("a€b"))));
    same(t, await text(t, echo.started, "echo_string"), "a€b", "echo_string");

    const failed = await startOn(t, "echo_string", allocated(t, utf8("x")));
    failed.call.settle(
      futureFail(
        1,
        allocated(t, new Uint8Array(rejected(11))),
        new Uint8Array(0),
      ),
    );
    await failsWith(t, failed.started, rejected(11), "echo_string failing");

    const nothing = await startOn(t, "nothing", 9, [9]);
    nothing.call.settle(futureOk());
    await nothing.started.result;
    same(t, nothing.started.status.code, 0, "nothing: status");

    const fails = await startOn(t, "nothing", 10, [10]);
    fails.call.settle(
      futureFail(1, allocated(t, new Uint8Array(rejected(12)))),
    );
    await failsWith(t, fails.started, rejected(12), "nothing failing");
    await end();
  },
});

defineCase({
  id: "r08.callback-error",
  rule: "An async method's unexpected failure (code 2), completed beside the default value, becomes the method's error when the error type converts. `r08.callback-widths` covers code 1.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { end } = await trait.begin(t);
    const two = await startOn(t, "echo_u32", 4, [4]);
    two.call.settle(futureFail(2, allocated(t, utf8("r08 unexpected")), 0));
    await two.started.result;
    const { code, errorBuf } = two.started.status;
    same(t, code, 1, "code 2: status");
    t.assert.assertEqual(
      errorBuf && liftR08Error(errorBuf),
      { variant: 2, reason: "r08 unexpected" },
      "code 2: the error",
    );
    await end();
  },
});

defineCase({
  id: "r08.callback-freed-once",
  rule: "Rust frees each foreign future exactly once, through the free it was handed, with that future's handle, not before its completion, and every future may share one free.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { end } = await trait.begin(t);
    // All 64 bits set, the handle most easily truncated or sign-extended.
    const explicit = BigInt("18446744073709551615");
    futures.futureHandle = explicit;
    const a = await startOn<number>(t, "echo_u32", 1, [1]);
    same(t, a.call.handle, explicit, "the first future's handle");
    const b = await startOn<number>(t, "echo_u32", 2, [2]);
    // A round trip, so that on a channel any early free has arrived.
    await liveFutures(t);
    sameList(t, futures.frees, [], "frees before either completes");
    b.call.settle(futureOk(2));
    same(t, await b.started.result, 2, "b");
    sameList(t, futures.frees, [b.call.handle], "frees after b");
    a.call.settle(futureOk(1));
    same(t, await a.started.result, 1, "a");
    // Element by element: a bare `sort` orders bigints as strings.
    sameList(t, futures.frees, [b.call.handle, a.call.handle], "frees after a");
    await end();
  },
});

defineCase({
  id: "r08.panic",
  rule: "A panic in an async function fails that call: with `unwind`, as status 2 with a message, after which the player is still usable; without it, by rejecting with `RuntimeError`.",
  profiles: ALL,
  needs: [],
  // Without unwind the trap may leave the instance's Rust state half-done.
  isolate: true,
  async run(t) {
    const { end } = await begin(t);
    const message = "r08 panics on purpose";
    const panic = () =>
      t.callAsync(fn("r08_panic"), [allocated(t, utf8(message))]);
    if (!t.has("unwind")) {
      // The trap never drops the body's `LiveFuture`, so there is no `end()`.
      await t.rejects((e) => e && e.name === "RuntimeError", panic);
      return;
    }
    const { status } = await panic();
    same(t, status.code, 2, "status");
    const got = status.errorBuf ? fromUtf8(status.errorBuf) : "";
    t.assert.assertTrue(got.indexOf(message) >= 0, () => `errorBuf: ${got}`);
    const echo = await t.callAsync(fn("r08_echo_u32"), [9]);
    same(t, echo.value, 9, "echo after the panic");
    await end();
  },
});

runRung(8, host, TODO, { leakCounter: LEAK_COUNTER });
