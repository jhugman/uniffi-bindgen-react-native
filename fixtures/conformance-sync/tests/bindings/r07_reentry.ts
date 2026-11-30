/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 7: re-entry. A sync callback calls back into Rust before it returns,
// here into the very export that is waiting on it, so a player that keeps
// per-export state across the call has two calls sharing it.
import { defineCase, runRung } from "@/conformance";
import type { CaseContext, CallStatus } from "@/conformance";
import { host } from "@/generated/conformance-host";
import {
  fail,
  fn,
  guard,
  Handles,
  initVtableFn,
  LEAK_COUNTER,
  ok,
  same,
  utf8,
} from "./support";
import { TODO } from "./todo";

const SYNC = ["sync"] as const;
const TRAIT = "R07Reenter";
const REENTER = fn("r07_reenter");

// Module scope, because the vtable is registered once per player and
// outlives every case. Each case's `run` sets `current` and `script`, and
// clears the records, before its first call.
let current: CaseContext;
const reenters = new Handles<string>();
// The handle `again` passes to its inner call, inserted by the case so that
// no callback touches the map except to free.
const script: { innerHandle: bigint } = { innerHandle: BigInt(0) };
const thrown: unknown[] = [];
const depths: number[] = [];
const inner: { value: unknown; status: CallStatus }[] = [];
const errors: unknown[] = [];
const clones: bigint[] = [];

function buffer(bytes: Uint8Array): Uint8Array {
  const view = current.alloc(bytes.byteLength);
  view.set(bytes);
  return view;
}

const vtable = {
  again: guard(
    thrown,
    (_h: bigint, d: number) => {
      depths.push(d);
      try {
        inner.push(current.callSync(REENTER, script.innerHandle, 0));
      } catch (e) {
        errors.push(e);
      }
      return ok(0);
    },
    () => fail(2, buffer(utf8("r07 again threw"))),
  ),
  uniffi_free: guard(
    thrown,
    (h: bigint) => {
      reenters.free(h);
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

defineCase({
  id: "r07.reenter-same-export",
  rule: "A sync callback can call the export that called it, and the inner call's failure stays the inner call's.",
  profiles: SYNC,
  needs: [],
  leakCheck: true,
  async run(t) {
    current = t;
    thrown.length = 0;
    depths.length = 0;
    inner.length = 0;
    errors.length = 0;
    clones.length = 0;
    script.innerHandle = reenters.insert("inner");
    const h = reenters.insert("outer");
    await t.registerOnce(initVtableFn(TRAIT), vtable);

    // The inner call fails and the outer one succeeds, in that order:
    // uniffi leaves a successful call's status untouched, so on a player
    // that shares one status slot per export, only this order shows it.
    const { value, status } = await t.callStatus(REENTER, h, 1);
    same(t, status.code, 0, "outer status");
    same(t, value, 42, "outer value");

    same(t, depths.length, 1, "again calls");
    same(t, depths[0], 0, "again received");
    same(t, inner.length, 1, "inner results");
    const r = inner[0] || { value: undefined, status: { code: -1 } };
    same(t, r.status.code, 1, "inner status");
    const shallow = [0, 0, 0, 1];
    const errorBuf = r.status.errorBuf || new Uint8Array(0);
    same(t, errorBuf.length, shallow.length, "inner errorBuf length");
    for (let i = 0; i < shallow.length; i++) {
      same(t, errorBuf[i], shallow[i], `inner errorBuf[${i}]`);
    }
    same(t, errors.length, 0, "inner calls that threw");

    same(t, reenters.size(), 0, "handles still held");
    same(t, clones.length, 0, "clones");
    same(t, thrown.length, 0, "callbacks that threw");
  },
});

runRung(7, host, TODO, { leakCounter: LEAK_COUNTER });
