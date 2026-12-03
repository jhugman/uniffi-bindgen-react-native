/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 2: RustBuffer arguments, returns and who frees them.
import { defineCase, runRung } from "@/conformance";
import type { CaseContext } from "@/conformance";
import { host } from "@/generated/conformance-host";
import {
  BIG,
  deserializeBytes,
  fn,
  fromUtf8,
  LEAK_COUNTER,
  liftAndFree,
  serializeBytes,
  utf8,
} from "./support";
import { TODO } from "./todo";

const ALL = ["sync", "async"] as const;

// Reports the first difference: printing two big arrays would bury it.
function sameBytes(
  t: CaseContext,
  actual: Uint8Array,
  expected: Uint8Array,
  what: string,
) {
  t.assert.assertTrue(
    actual.byteLength === expected.byteLength,
    () =>
      `${what}: byteLength ${actual.byteLength}, not ${expected.byteLength}`,
  );
  for (let i = 0; i < expected.length; i++) {
    if (actual[i] !== expected[i]) {
      t.assert.fail(`${what}: byte ${i} is ${actual[i]}, not ${expected[i]}`);
    }
  }
}

// An argument after the call: a direct player leaves it as it was; a channel
// may have transferred its buffer, which detaches it (byteLength 0).
function argumentAfter(
  t: CaseContext,
  arg: Uint8Array,
  before: Uint8Array,
  what: string,
) {
  if (t.profile === "async" && arg.byteLength === 0) {
    return;
  }
  sameBytes(t, arg, before, what);
}

function pattern(n: number): Uint8Array {
  const b = new Uint8Array(n);
  for (let i = 0; i < n; i++) {
    b[i] = i % 251;
  }
  return b;
}

function repeat(c: string, n: number): string {
  return new Array(n + 1).join(c);
}

async function echoString(t: CaseContext, arg: Uint8Array): Promise<string> {
  const view = await t.call<Uint8Array>(fn("r02_echo_string"), arg);
  return liftAndFree(t, view, fromUtf8);
}

defineCase({
  id: "r02.string-round-trip",
  rule: "A string argument arrives as its UTF-8 bytes, and a returned string's view holds exactly its UTF-8 bytes.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const strings = ["", "a", "héllo wörld", "🦀 and 🌍", "nul\u0000inside"];
    for (let i = 0; i < strings.length; i++) {
      const s = strings[i];
      const view = await t.call<Uint8Array>(fn("r02_echo_string"), utf8(s));
      liftAndFree(t, view, (v) => sameBytes(t, v, utf8(s), `echo ${s}`));
      const len = await t.call(fn("r02_string_len"), utf8(s));
      t.assert.assertEqual(len, utf8(s).byteLength, `string_len ${s}`);
    }
  },
});

defineCase({
  id: "r02.plain-view-argument",
  rule: "A Uint8Array the player did not allocate is accepted as an argument. A direct player leaves it the caller's; a channel may transfer it, so a caller never reads an argument after the call.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const arg = utf8(repeat("x", BIG));
    const s = await echoString(t, arg);
    t.assert.assertTrue(s.length === BIG, `echoed ${s.length} chars`);
    argumentAfter(t, arg, utf8(repeat("x", BIG)), "the argument afterwards");
  },
});

defineCase({
  id: "r02.alloc-view-argument",
  rule: "`rustbuffer_alloc(n)` returns a writable view of byteLength n; filled and passed as an argument, the call consumes it, and the caller does not free it.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  // On the async profile the view is a plain one the sender made, not one
  // the player allocated: this lowers it like any other argument.
  async run(t) {
    const expected = serializeBytes(pattern(BIG - 4));
    const view = t.alloc(BIG);
    t.assert.assertTrue(
      view.byteLength === BIG,
      `byteLength ${view.byteLength}`,
    );
    view.set(expected);
    const returned = await t.call<Uint8Array>(fn("r02_echo_bytes"), view);
    liftAndFree(t, returned, (v) => sameBytes(t, v, expected, "echo_bytes"));
  },
});

defineCase({
  id: "r02.alloc-view-survives-growth",
  rule: "A view from `rustbuffer_alloc` stays valid until the call that consumes it, even if a later allocation grows memory.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  // `b` must be the allocation that grows memory, and on a shared instance an
  // earlier case may already have grown it past 64 MiB. On the async profile
  // both views are plain ones the sender made, not ones the player allocated,
  // and the receiver lowers them like any other argument.
  isolate: true,
  async run(t) {
    const bytes = pattern(4096);
    const serialized = serializeBytes(bytes);
    const a = t.alloc(serialized.byteLength);
    a.set(serialized);
    const size = 64 * 1024 * 1024;
    const b = t.alloc(size);
    new DataView(b.buffer, b.byteOffset, 4).setInt32(0, size - 4, false);
    let sum = 0;
    for (let i = 0; i < bytes.length; i++) {
      sum += bytes[i];
    }
    const digest = await t.call(fn("r02_digest_first"), a, b);
    t.assert.assertEqual(digest, sum, "digest_first");
  },
});

defineCase({
  id: "r02.alloc-then-free",
  rule: "A view from `rustbuffer_alloc` that is never passed can be freed, and nothing leaks.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  // On the async profile this never crosses the port: a sender's
  // `rustbuffer_alloc` is a plain Uint8Array and its `rustbuffer_free` a no-op.
  async run(t) {
    const view = t.alloc(BIG);
    view[0] = 1;
    view[BIG - 1] = 2;
    t.free(view);
  },
});

defineCase({
  id: "r02.alloc-zero",
  rule: "`rustbuffer_alloc(0)` returns an empty view that can be freed.",
  profiles: ALL,
  needs: [],
  // On the async profile this never crosses the port, as for alloc-then-free.
  async run(t) {
    const view = t.alloc(0);
    t.assert.assertTrue(view.byteLength === 0, `byteLength ${view.byteLength}`);
    t.free(view);
  },
});

defineCase({
  id: "r02.two-buffer-arguments",
  rule: "Two buffer arguments arrive in order.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const view = await t.call<Uint8Array>(
      fn("r02_concat_strings"),
      utf8("left-"),
      utf8("right"),
    );
    t.assert.assertEqual(liftAndFree(t, view, fromUtf8), "left-right");
  },
});

defineCase({
  id: "r02.buffer-argument-scalar-return",
  rule: "A buffer argument with a scalar return is consumed, and the scalar comes back.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const len = await t.call(fn("r02_bytes_len"), serializeBytes(pattern(BIG)));
    t.assert.assertEqual(len, BIG, "bytes_len");
  },
});

defineCase({
  id: "r02.big-round-trip",
  rule: "1 MiB survives a round trip intact.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const n = 1024 * 1024;
    const view = await t.call<Uint8Array>(
      fn("r02_echo_bytes"),
      serializeBytes(pattern(n)),
    );
    const got = liftAndFree(t, view, deserializeBytes);
    t.assert.assertEqual(got.byteLength, n, "byteLength");
    const offsets = [0, 1, 65535, 65536, n - 1];
    for (let i = 0; i < offsets.length; i++) {
      const at = offsets[i];
      t.assert.assertEqual(got[at], at % 251, `byte ${at}`);
    }
  },
});

defineCase({
  id: "r02.returned-is-distinct",
  rule: "A returned buffer is a new allocation: writing to it leaves the argument unchanged.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const arg = serializeBytes(new Uint8Array([10, 20, 30]));
    // A channel may detach the argument, so the comparison uses a copy.
    const before = arg.slice(0);
    const view = await t.call<Uint8Array>(fn("r02_echo_bytes"), arg);
    // In the lift, so before the free: napi frees at once.
    liftAndFree(t, view, (v) => {
      sameBytes(t, v, before, "echo_bytes");
      v[4] = 0xff;
    });
    argumentAfter(t, arg, before, "the argument");
  },
});

defineCase({
  id: "r02.empty-with-capacity",
  rule: "An empty returned buffer with spare capacity is released when freed.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const view = await t.call<Uint8Array>(fn("r02_empty_with_capacity"), BIG);
    t.assert.assertEqual(
      liftAndFree(t, view, (v) => v.byteLength),
      0,
    );
  },
});

// Never emptied, so no collection can free what the canary leaks.
const canaryLeaks: Uint8Array[] = [];

defineCase({
  id: "r02.leak-canary",
  rule: "The leak check sees a deliberate leak on this implementation.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  expectLeak: true,
  async run(t) {
    // On a channel a returned view is a JS-owned copy, and the receiver has
    // already freed Rust's buffer, so the only leak a channel's caller can
    // cause is in Rust.
    if (t.profile === "async") {
      await t.call(fn("harness_leak"), BIG);
      return;
    }
    canaryLeaks.push(
      await t.call<Uint8Array>(fn("r02_echo_string"), utf8(repeat("x", BIG))),
    );
  },
});

runRung(2, host, TODO, { leakCounter: LEAK_COUNTER });
