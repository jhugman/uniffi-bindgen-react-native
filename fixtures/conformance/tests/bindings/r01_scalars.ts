/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 1: scalars, the checksums and the contract version.
import { defineCase, ownerRung, runRung } from "@/conformance";
import type { CaseContext } from "@/conformance";
import { host } from "@/generated/conformance-host";
import { fn, LEAK_COUNTER } from "./support";
import { TODO } from "./todo";

const ALL = ["sync", "async"] as const;

// `Object.is`: unlike `==` it never equates 1 and 1n, and unlike `===` it
// equates NaN with NaN and tells -0 from 0.
function same(
  t: CaseContext,
  actual: unknown,
  expected: unknown,
  what: string,
) {
  t.assert.assertTrue(
    Object.is(actual, expected),
    () =>
      `${what}: expected ${show(expected)} (${typeof expected}), ` +
      `got ${show(actual)} (${typeof actual})`,
  );
}

function show(v: unknown): string {
  return Object.is(v, -0) ? "-0" : String(v);
}

async function echo(t: CaseContext, type: string, values: unknown[]) {
  for (let i = 0; i < values.length; i++) {
    const v = values[i];
    same(t, await t.call(fn(`r01_echo_${type}`), v), v, `echo_${type}`);
  }
}

defineCase({
  id: "r01.registration-checks",
  rule: "The contract version and every checksum take no status and return their integer.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const names = t
      .names()
      .filter((n) => ownerRung(n) === 1 && n.indexOf("_fn_") < 0);
    t.assert.assertTrue(names.length > 0, "no checksums or contract version");
    for (let i = 0; i < names.length; i++) {
      const name = names[i];
      const v = await t.callNoStatus<number>(name);
      const isInteger = typeof v === "number" && Math.floor(v) === v;
      if (/_uniffi_contract_version$/.test(name)) {
        t.assert.assertTrue(isInteger && v > 0, `${name} returned ${v}`);
      } else {
        t.assert.assertTrue(
          isInteger && v >= 0 && v <= 65535,
          `${name} returned ${v}`,
        );
      }
    }
  },
});

defineCase({
  id: "r01.integers-round-trip",
  rule: "Each 8-, 16- and 32-bit integer reaches Rust unchanged and returns as the same number.",
  profiles: ALL,
  needs: [],
  async run(t) {
    await echo(t, "u8", [0, 255, 0, 1]);
    await echo(t, "i8", [-128, 127, 0, 1]);
    await echo(t, "u16", [0, 65535, 0, 1]);
    await echo(t, "i16", [-32768, 32767, 0, 1]);
    await echo(t, "u32", [0, 4294967295, 0, 1]);
    await echo(t, "i32", [-2147483648, 2147483647, 0, 1]);
  },
});

defineCase({
  id: "r01.64-bit-integers-are-bigint",
  rule: "UInt64 and Int64 travel as bigint both ways, exactly, beyond 2^53.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const u64 = ["0", "9007199254740993", "18446744073709551615"];
    const i64 = [
      "-9223372036854775808",
      "-9007199254740993",
      "9223372036854775807",
    ];
    // `same` checks the type too: Object.is never equates a number and a bigint.
    await echo(
      t,
      "u64",
      u64.map((s) => BigInt(s)),
    );
    await echo(
      t,
      "i64",
      i64.map((s) => BigInt(s)),
    );
  },
});

defineCase({
  id: "r01.floats-round-trip",
  rule: "Float64 is exact; Float32 returns `Math.fround` of its argument; NaN, ±Infinity and -0 survive.",
  profiles: ALL,
  needs: [],
  async run(t) {
    await echo(t, "f64", [
      Math.PI,
      Number.MAX_VALUE,
      Number.MIN_VALUE,
      -0,
      NaN,
      Infinity,
      -Infinity,
    ]);
    const f32 = [
      1.5,
      Math.PI,
      3.4028234663852886e38,
      -0,
      Infinity,
      -Infinity,
      NaN,
    ];
    for (let i = 0; i < f32.length; i++) {
      const v = f32[i];
      same(t, await t.call(fn("r01_echo_f32"), v), Math.fround(v), "echo_f32");
    }
  },
});

defineCase({
  id: "r01.bool-as-int8",
  rule: "A bool travels as Int8 0 or 1.",
  profiles: ALL,
  needs: [],
  async run(t) {
    await echo(t, "bool", [1, 0]);
  },
});

defineCase({
  id: "r01.void-return",
  rule: "A Void function returns undefined.",
  profiles: ALL,
  needs: [],
  async run(t) {
    same(t, await t.call(fn("r01_noop")), undefined, "noop");
  },
});

defineCase({
  id: "r01.argument-order",
  rule: "Mixed-type arguments arrive in declaration order.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const expected = [1, -2, 3, -4, 5.5, 6.25];
    for (let w = 1; w <= 6; w++) {
      const got = await t.call(
        fn("r01_pick"),
        w,
        1,
        -2,
        3,
        BigInt(-4),
        5.5,
        6.25,
      );
      same(t, got, expected[w - 1], `pick(${w})`);
    }
  },
});

runRung(1, host, TODO, { leakCounter: LEAK_COUNTER });
