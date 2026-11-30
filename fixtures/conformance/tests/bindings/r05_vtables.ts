/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 5: vtables. The traits have no methods, so the only traffic through a
// vtable is clone and free. On the sync profile Rust's clone calls the case's
// clone; on the async profile the receiver keeps the reference count and
// answers clone itself, forwarding only a handle's last free.
import { defineCase, runRung } from "@/conformance";
import type { CaseContext } from "@/conformance";
import { Handles, guard, same } from "@/conformance-support";
import { host } from "@/generated/conformance-host";
import { cloneFn, fn, freeFn, initVtableFn, LEAK_COUNTER } from "./support";
import { TODO } from "./todo";

const ALL = ["sync", "async"] as const;
const TOKEN = "R05Token";
const PROBE = "R05Probe";

// Module scope, because a vtable is registered once per player and outlives
// every case. Each case clears the records before its first call.
const tokens = new Handles<string>();
const probes = new Handles<string>();
const script: { cloneAs: bigint | undefined } = { cloneAs: undefined };
const thrown: unknown[] = [];
const tokenClones: bigint[] = [];
const tokenFrees: bigint[] = [];
const probeFrees: bigint[] = [];

const tokenVtable = {
  uniffi_free: guard(
    thrown,
    (h: bigint) => {
      tokenFrees.push(h);
      tokens.free(h);
    },
    () => undefined,
  ),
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

const probeVtable = {
  uniffi_free: guard(
    thrown,
    (h: bigint) => {
      probeFrees.push(h);
      probes.free(h);
    },
    () => undefined,
  ),
  uniffi_clone: (h: bigint) => h,
};

/**
 * Registers the traits a case hands Rust, clears the records, and returns the
 * end-of-case check: both handle maps are back where they started and no
 * callback threw.
 */
async function begin(t: CaseContext, ...traits: string[]): Promise<() => void> {
  if (traits.indexOf(TOKEN) >= 0) {
    await t.registerOnce(initVtableFn(TOKEN), tokenVtable);
  }
  if (traits.indexOf(PROBE) >= 0) {
    await t.registerOnce(initVtableFn(PROBE), probeVtable);
  }
  script.cloneAs = undefined;
  thrown.length = 0;
  tokenClones.length = 0;
  tokenFrees.length = 0;
  probeFrees.length = 0;
  const tokenSize = tokens.size();
  const probeSize = probes.size();
  return () => {
    same(t, tokens.size(), tokenSize, "token handles still held");
    same(t, probes.size(), probeSize, "probe handles still held");
    same(t, thrown.length, 0, "callbacks that threw");
  };
}

function sameList(
  t: CaseContext,
  actual: bigint[],
  expected: bigint[],
  what: string,
) {
  same(t, actual.length, expected.length, `${what}: length`);
  for (let i = 0; i < expected.length; i++) {
    same(t, actual[i], expected[i], `${what}[${i}]`);
  }
}

defineCase({
  id: "r05.rust-token",
  rule: "An object Rust implements crosses as a handle, and its clone and free exports work.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const end = await begin(t, TOKEN);
    const live = () => t.call<number>(fn("r05_live_rust_tokens"));
    const start = await live();
    const h = await t.call<bigint>(fn("r05_rust_token"));
    same(t, await live(), start + 1, "live after r05_rust_token");
    const c = await t.call<bigint>(cloneFn(TOKEN), h);
    await t.call(freeFn(TOKEN), c);
    same(t, await live(), start + 1, "live after freeing the clone");
    await t.call(freeFn(TOKEN), h);
    same(t, await live(), start, "live after freeing the last handle");
    end();
  },
});

defineCase({
  id: "r05.clone-then-free",
  rule: "Rust's clone of a foreign handle and its free go through the vtable, and every reference is freed once.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const end = await begin(t, TOKEN);
    const sync = t.profile === "sync";
    const h = tokens.insert("token");
    const e = await t.call<bigint>(fn("r05_echo"), h);
    if (sync) {
      sameList(t, tokenClones, [h], "clones");
      t.assert.assertTrue(e !== h, "clone mints a new handle");
      t.assert.assertTrue(
        tokens.get(e) !== undefined,
        "the new handle is live",
      );
      sameList(t, tokenFrees, [h], "frees after echo");
    } else {
      same(t, e, h, "echoed handle");
      sameList(t, tokenClones, [], "clones");
      sameList(t, tokenFrees, [], "frees after echo");
    }
    await t.call(fn("r05_hold"), e);
    same(t, await t.call<number>(fn("r05_held")), 1, "held");
    await t.call(fn("r05_release"));
    same(t, await t.call<number>(fn("r05_held")), 0, "held after release");
    sameList(t, tokenFrees, sync ? [h, e] : [e], "frees after release");
    end();
  },
});

defineCase({
  id: "r05.large-handle",
  rule: "A foreign handle crosses exact whatever its bits, in both directions.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const end = await begin(t, TOKEN);
    const sync = t.profile === "sync";
    // 0xB400000000001001: odd, top bit set, above 2^53, the shape of an
    // Android tagged pointer.
    const H = BigInt("12970366926827032577");
    const H2 = BigInt("18446744073709551615");
    try {
      script.cloneAs = H2;
      tokens.insert("token", H);
      const e = await t.call<bigint>(fn("r05_echo"), H);
      if (sync) {
        sameList(t, tokenClones, [H], "clones");
        same(t, e, H2, "echoed handle");
        sameList(t, tokenFrees, [H], "frees after echo");
      } else {
        same(t, e, H, "echoed handle");
        sameList(t, tokenClones, [], "clones");
      }
      await t.call(fn("r05_drop"), e);
      sameList(t, tokenFrees, sync ? [H, H2] : [H], "frees after drop");
    } finally {
      script.cloneAs = undefined;
    }
    end();
  },
});

defineCase({
  id: "r05.handles-are-per-interface",
  rule: "Two interfaces' handles are counted apart, even with the same number.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const end = await begin(t, TOKEN, PROBE);
    const sync = t.profile === "sync";
    const n = tokens.insert("token");
    probes.insert("probe", n);
    await t.call(fn("r05_hold"), n);
    const e = await t.call<bigint>(fn("r05_echo_held"));
    sameList(t, probeFrees, [], "probe frees before the drop");
    await t.call(fn("r05_drop_probe"), n);
    sameList(t, probeFrees, [n], "probe frees");
    sameList(t, tokenFrees, [], "token frees after the probe drop");
    await t.call(fn("r05_release"));
    await t.call(fn("r05_drop"), e);
    sameList(t, tokenFrees, sync ? [n, e] : [n], "token frees");
    end();
  },
});

runRung(5, host, TODO, { leakCounter: LEAK_COUNTER });
