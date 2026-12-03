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
  rule: "A Uint8Array the player did not allocate is accepted as an argument and stays the caller's.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const arg = utf8(repeat("x", BIG));
    const s = await echoString(t, arg);
    t.assert.assertTrue(s.length === BIG, `echoed ${s.length} chars`);
    sameBytes(t, arg, utf8(repeat("x", BIG)), "the argument afterwards");
  },
});

defineCase({
  id: "r02.alloc-view-argument",
  rule: "`rustbuffer_alloc(n)` returns a writable view of byteLength n; filled and passed as an argument, the call consumes it, and the caller does not free it.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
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
  // earlier case may already have grown it past 64 MiB.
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
    const view = await t.call<Uint8Array>(fn("r02_echo_bytes"), arg);
    liftAndFree(t, view, (v) => {
      sameBytes(t, v, arg, "echo_bytes");
      v[4] = 0xff;
    });
    t.assert.assertEqual(arg[4], 10, "the argument's first byte");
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
    canaryLeaks.push(
      await t.call<Uint8Array>(fn("r02_echo_string"), utf8(repeat("x", BIG))),
    );
  },
});

runRung(2, host, TODO, { leakCounter: LEAK_COUNTER });
