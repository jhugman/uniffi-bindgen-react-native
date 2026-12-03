/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 12: frees that finalizers issue. The cases call the table, not
// generated code, so each plays generated code's finalizer: a plain guard
// registered with its handle, dropped, and freed by the cleanup through the
// object's free export, at once on the sync profile and unawaited on the
// async profile. A target is made and dropped in a synchronous helper, or
// held in a variable the case clears: under es5 every local of an async
// function lives until it returns.
import type { CaseContext, FinalizationRegistryLike } from "@/conformance";
import { defineCase, runRung } from "@/conformance";
import {
  bless,
  blessDropped,
  collectUntil,
  guard,
  Handles,
  same,
  sameList,
  sorted,
} from "@/conformance-support";
import { host } from "@/generated/conformance-host";
import {
  begin,
  cloneFn,
  ctor,
  fn,
  freeFn,
  gateNew,
  gateOpen,
  initVtableFn,
  LEAK_COUNTER,
  parked,
} from "./support";
import { TODO } from "./todo";

const ALL = ["sync", "async"] as const;
const OBJECT = "R12Object";
const TOKEN = "R12Token";

type Guard = { p: bigint };

// Module scope, because a vtable is registered once per player and a
// registry's cleanups outlive the case that registered. A cleanup reaches
// the running case through `current`, as vtables do.
let current: CaseContext;
const tokens = new Handles<{ guard?: object }>();
/** The handles each cleanup freed, in order. */
const ran: bigint[] = [];
/** Each free's status code. */
const outcomes: number[] = [];
/** A free that threw or rejected. */
const failed: unknown[] = [];
/** A cleanup for a handle with no live registration. */
const doubles: bigint[] = [];
const thrown: unknown[] = [];
const tokenFrees: bigint[] = [];
let late: unknown[] = [];
// On the sync profile, `tokenFrees.length` as each cleanup's free returned.
let afterFire: Record<string, number> = {};
// Live registrations, by class and handle. A count, not a set of destroyed
// handles: a handle is an `Arc` address, which the allocator hands straight
// to the next object.
let registered: Record<string, number> = {};
let objects: FinalizationRegistryLike<bigint> | undefined;
let rustTokens: FinalizationRegistryLike<bigint> | undefined;
let endPassed = false;

function registry(obj: string): FinalizationRegistryLike<bigint> {
  const r = obj === OBJECT ? objects : rustTokens;
  if (r === undefined) {
    throw new Error(`no registry for ${obj} yet`);
  }
  return r;
}

function key(obj: string, h: bigint): string {
  return `${obj}:${String(h)}`;
}

function countRegistration(obj: string, h: bigint): void {
  const k = key(obj, h);
  registered[k] = (registered[k] ?? 0) + 1;
}

function keep(obj: string, h: bigint): Guard {
  countRegistration(obj, h);
  return bless(registry(obj), h) as Guard;
}

function drop(obj: string, h: bigint): void {
  countRegistration(obj, h);
  blessDropped(registry(obj), h);
}

/** As `uniffiDestroy` unregisters after its explicit free. */
function unregisterDestroyed(obj: string, h: bigint, g: object): boolean {
  const removed = registry(obj).unregister(g);
  if (removed) {
    registered[key(obj, h)]--;
  }
  return removed;
}

// Generated code has no registration check. This one refuses a handle with
// no live registration, so a double free fails on a record rather than as
// undefined behaviour on napi, or silently on wasm2. It never throws:
// node ends the run on a throwing cleanup, and jsi2 only logs one.
function cleanup(obj: string): (h: bigint) => void {
  return guard(
    thrown,
    (h: bigint) => {
      const k = key(obj, h);
      if (!registered[k]) {
        doubles.push(h);
        return;
      }
      registered[k]--;
      ran.push(h);
      try {
        current.fire(freeFn(obj), h).then(
          (r) => outcomes.push(r.status.code),
          (e) => failed.push(e),
        );
      } catch (e) {
        failed.push(e);
      }
      if (current.profile === "sync") {
        afterFire[String(h)] = tokenFrees.length;
      }
    },
    () => undefined,
  ) as (h: bigint) => void;
}

const tokenVtable = {
  uniffi_free: guard(
    thrown,
    (h: bigint) => {
      tokenFrees.push(h);
      tokens.free(h);
    },
    () => undefined,
  ),
  uniffi_clone: guard(
    thrown,
    (h: bigint) => {
      const c = tokens.clone(h);
      return c === undefined ? h : c;
    },
    (h: bigint) => h,
  ),
};

function none(t: CaseContext, list: unknown[], what: string) {
  t.assert.assertTrue(
    list.length === 0,
    () => `${what}: ${list.map((v) => String(v)).join(", ")}`,
  );
}

// One list, so that `faults` and `faulted` can't disagree on what a fault is.
function faultRecords(): [unknown[], string][] {
  return [
    [doubles, "cleanups with no live registration"],
    [thrown, "callbacks that threw"],
    [failed, "frees that threw or rejected"],
    [outcomes.filter((c) => c !== 0), "frees with a non-zero status"],
  ];
}

function faults(t: CaseContext) {
  faultRecords().forEach(([list, what]) => none(t, list, what));
}

function faulted(): boolean {
  return faultRecords().some(([list]) => list.length > 0);
}

/** Every free a cleanup issued has replied. */
function freesDone(): boolean {
  return outcomes.length + failed.length === ran.length;
}

// A free that fails leaves its object alive, so without the early exit the
// wait would end in `waited too long` and never name the record.
async function settle(
  t: CaseContext,
  check: () => boolean | Promise<boolean>,
  what: string,
): Promise<void> {
  await collectUntil(t, async () => faulted() || (await check()), what);
  faults(t);
}

function liveObjects(t: CaseContext): Promise<number> {
  return t.call<number>(fn("r12_live_objects"));
}

function liveRustTokens(t: CaseContext): Promise<number> {
  return t.call<number>(fn("r12_live_rust_tokens"));
}

function has(list: bigint[], h: bigint): boolean {
  return list.indexOf(h) >= 0;
}

/**
 * Registers the token vtable, makes the registries on first use, clears the
 * records, and returns the live counts and the end-of-case check. Named apart
 * from `support.ts`'s `begin`, which a case here also uses.
 */
async function beginFinalizers(t: CaseContext): Promise<{
  objects: number;
  rustTokens: number;
  end: () => Promise<void>;
}> {
  await t.registerOnce(initVtableFn(TOKEN), tokenVtable);
  current = t;
  if (objects === undefined) {
    objects = t.finalizationRegistry<bigint>(cleanup(OBJECT));
  }
  if (rustTokens === undefined) {
    rustTokens = t.finalizationRegistry<bigint>(cleanup(TOKEN));
  }
  // Cleanups that ran after a passing case's last check, during the leak
  // check's collection, say. After a failed case its stragglers are expected.
  late = endPassed ? ([] as unknown[]).concat(doubles, thrown, failed) : [];
  endPassed = false;
  ran.length = 0;
  outcomes.length = 0;
  failed.length = 0;
  doubles.length = 0;
  thrown.length = 0;
  tokenFrees.length = 0;
  afterFire = {};
  registered = {};
  const startObjects = await liveObjects(t);
  const startRustTokens = await liveRustTokens(t);
  const startTokens = tokens.size();
  // Here, not in `end()`, so that a case failing before its `end()` still
  // reports the case before it.
  none(t, late, "cleanups after the previous case ended");
  return {
    objects: startObjects,
    rustTokens: startRustTokens,
    async end() {
      faults(t);
      Object.keys(registered).forEach((k) =>
        same(t, registered[k], 0, `registrations left for ${k}`),
      );
      same(t, outcomes.length, ran.length, "frees that replied");
      same(t, await liveObjects(t), startObjects, "live objects at the end");
      same(
        t,
        await liveRustTokens(t),
        startRustTokens,
        "live Rust tokens at the end",
      );
      same(t, tokens.size(), startTokens, "token handles still held");
      endPassed = true;
    },
  };
}

function makeTokenHolding(b: bigint): bigint {
  return tokens.insert({ guard: keep(OBJECT, b) });
}

defineCase({
  id: "r12.objects-freed-once",
  rule: "An object dropped without uniffiDestroy is freed by its finalizer, once, through its free export.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { objects: start, end } = await beginFinalizers(t);
    const handles: bigint[] = [];
    for (let i = 0; i < 16; i++) {
      handles.push(await t.call<bigint>(ctor(OBJECT, "new"), i));
    }
    handles.forEach((h) => drop(OBJECT, h));
    await settle(
      t,
      async () =>
        freesDone() && ran.length === 16 && (await liveObjects(t)) === start,
      "the finalizers",
    );
    sameList(t, sorted(ran), sorted(handles), "freed");
    await end();
  },
});

defineCase({
  id: "r12.destroyed-not-freed-again",
  rule: "An object freed explicitly and unregistered, as uniffiDestroy does, is not freed again by its finalizer.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { objects: start, end } = await beginFinalizers(t);
    // The sentinel first, while nothing is freed, so the destroyed object
    // can't reuse its address, and it is registered when `unregister` runs.
    const s = await t.call<bigint>(ctor(OBJECT, "new"), 2);
    let sGuard: Guard | undefined = keep(OBJECT, s);
    const d = await t.call<bigint>(ctor(OBJECT, "new"), 1);
    let dGuard: Guard | undefined = keep(OBJECT, d);
    await t.call(freeFn(OBJECT), d);
    same(t, unregisterDestroyed(OBJECT, d, dGuard), true, "unregister");
    same(t, sGuard.p, s, "the sentinel's guard");
    dGuard = undefined;
    sGuard = undefined;
    await settle(
      t,
      () => freesDone() && has(ran, s),
      "the sentinel's finalizer",
    );
    sameList(t, ran, [s], "finalizers that ran");
    same(t, await liveObjects(t), start, "live objects");
    await end();
  },
});

defineCase({
  id: "r12.rust-token-freed",
  rule: "A trait object Rust implements is freed by its finalizer through the trait's free export, and an object holding a clone of it keeps it alive until its own finalizer frees it.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { objects: start, rustTokens, end } = await beginFinalizers(t);
    const r = await t.call<bigint>(fn("r12_rust_token"));
    // Generated code lowers an object argument as a clone.
    const c = await t.call<bigint>(cloneFn(TOKEN), r);
    const o = await t.call<bigint>(ctor(OBJECT, "holding"), c);
    let oGuard: Guard | undefined = keep(OBJECT, o);
    drop(TOKEN, r);
    await settle(t, () => freesDone() && has(ran, r), "the token's finalizer");
    sameList(t, ran, [r], "finalizers that ran while the object is held");
    same(t, await liveRustTokens(t), rustTokens + 1, "live Rust tokens");
    // Read after the wait, so the guard is surely held through it.
    same(t, oGuard.p, o, "the object's guard");
    oGuard = undefined;
    await settle(
      t,
      async () =>
        freesDone() &&
        has(ran, o) &&
        (await liveObjects(t)) === start &&
        (await liveRustTokens(t)) === rustTokens,
      "the object's finalizer",
    );
    await end();
  },
});

defineCase({
  id: "r12.free-releases-foreign-token",
  rule: "A finalizer's free that drops a foreign object Rust held calls that object's vtable free, nested inside the free on the sync profile and forwarded to the page on the async profile. Anything the foreign object held is then freed by its own finalizer.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { objects: start, end } = await beginFinalizers(t);
    const startTokens = tokens.size();
    const b = await t.call<bigint>(ctor(OBJECT, "new"), 2);
    // Only the token map holds `b`'s guard, so `b` is collectable only once
    // Rust has freed the token.
    const h = makeTokenHolding(b);
    const o = await t.call<bigint>(ctor(OBJECT, "holding"), h);
    drop(OBJECT, o);
    await settle(
      t,
      async () =>
        freesDone() &&
        has(ran, o) &&
        has(ran, b) &&
        tokens.size() === startTokens &&
        (await liveObjects(t)) === start,
      "both finalizers",
    );
    sameList(t, tokenFrees, [h], "token frees");
    t.assert.assertTrue(
      ran.indexOf(o) < ran.indexOf(b),
      () => `the holder is freed first: ${ran.join(", ")}`,
    );
    if (t.profile === "sync") {
      same(
        t,
        afterFire[String(o)],
        1,
        "token frees as the holder's free returned",
      );
    }
    await end();
  },
});

// Last in the file: on jsi2 it fails at `startAsync`, leaving its two
// handles live, and so disturbs no case after it.
defineCase({
  id: "r12.free-while-call-in-flight",
  rule: "A finalizer free that lands while an async call holds a clone of the same object drops only the caller's reference: the call completes on a live object.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const { objects: start, end } = await beginFinalizers(t);
    const futures = await begin(t);
    const h = await t.call<bigint>(ctor(OBJECT, "new"), 7);
    const c = await t.call<bigint>(cloneFn(OBJECT), h);
    const g = await gateNew(t);
    const a = t.startAsync<number>(fn("r12_wait"), [c, g]);
    try {
      await parked(t, futures.start + 1, "the call");
      drop(OBJECT, h);
      await settle(t, () => freesDone() && has(ran, h), "the finalizer");
      same(t, await liveObjects(t), start + 1, "live objects during the call");
    } finally {
      // Even after a failure, so that no future stays parked.
      await gateOpen(t, g);
    }
    same(t, await a.result, 7, "r12_wait");
    same(t, a.status.code, 0, "r12_wait's status");
    same(t, await liveObjects(t), start, "live objects after the call");
    await futures.end();
    await end();
  },
});

runRung(12, host, TODO, { leakCounter: LEAK_COUNTER });
