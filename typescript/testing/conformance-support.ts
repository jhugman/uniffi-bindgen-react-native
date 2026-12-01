/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// What the rung scripts share beyond the runner: byte helpers, comparison, the
// vtable plumbing and finalizer targets. Like the runner it runs under Hermes
// (es5), so it has no bigint literals, TextDecoder or `node:` imports. It
// imports the runner relatively because `@/` resolves only in fixture runs
// and under Hermes.
import type {
  CallStatus,
  CaseContext,
  FinalizationRegistryLike,
} from "./conformance";

/** A big payload, 64 KiB: big enough that one leaked buffer is unmistakable. */
export const BIG = 64 * 1024;

// Hermes has no TextEncoder or TextDecoder; percent-encoding is UTF-8.
export function utf8(s: string): Uint8Array {
  const encoded = encodeURIComponent(s);
  const bytes: number[] = [];
  for (let i = 0; i < encoded.length; i++) {
    if (encoded.charAt(i) === "%") {
      bytes.push(parseInt(encoded.substr(i + 1, 2), 16));
      i += 2;
    } else {
      bytes.push(encoded.charCodeAt(i));
    }
  }
  return new Uint8Array(bytes);
}

export function fromUtf8(b: Uint8Array): string {
  let encoded = "";
  for (let i = 0; i < b.length; i++) {
    encoded += b[i] < 16 ? "%0" : "%";
    encoded += b[i].toString(16);
  }
  return decodeURIComponent(encoded);
}

/** A big-endian i32 length, then the bytes. */
export function serializeBytes(b: Uint8Array): Uint8Array {
  const out = new Uint8Array(4 + b.length);
  new DataView(out.buffer).setInt32(0, b.length, false);
  out.set(b, 4);
  return out;
}

export function deserializeBytes(b: Uint8Array): Uint8Array {
  const length = new DataView(b.buffer, b.byteOffset, b.byteLength).getInt32(
    0,
    false,
  );
  return b.slice(4, 4 + length);
}

/** Lifts a returned buffer, then frees it, even when the lift throws. */
export function liftAndFree<T>(
  t: CaseContext,
  view: Uint8Array,
  lift: (view: Uint8Array) => T,
): T {
  try {
    return lift(view);
  } finally {
    t.free(view);
  }
}

// `Object.is`: unlike `==` it never equates 1 and 1n, and unlike `===` it
// equates NaN with NaN and tells -0 from 0. `Asserts.assertEqual` does neither.
export function same(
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

/**
 * `same`, element by element: a bare `sort` would order bigints as strings.
 * A missing list is an empty one.
 */
export function sameList(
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

// A bare `sort` orders bigints as strings.
export function sorted(list: bigint[]): bigint[] {
  return list.slice().sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
}

/** A status's `errorBuf` as plain numbers, for `assertEqual`. */
export function bytesOf(view: Uint8Array | undefined): number[] | undefined {
  return view && Array.prototype.slice.call(view);
}

export function show(v: unknown): string {
  return Object.is(v, -0) ? "-0" : String(v);
}

/**
 * The handles one trait has lent to Rust. Each trait has one map, at module
 * scope beside its vtable, so a map outlives each case; cases assume no handle
 * value except the explicit ones they choose.
 */
export class Handles<T> {
  private values: Record<string, T> = {};
  private live = 0;
  // Odd, as generated code's handles are. The counter only ever moves by
  // minting: an explicit handle may be near 2^64, and moving the counter past
  // it would mint handles the FFI truncates.
  private next: bigint;

  constructor(start: bigint = BigInt(1)) {
    if (start % BigInt(2) !== BigInt(1)) {
      throw new Error(`start ${start} is not odd`);
    }
    this.next = start;
  }

  private has(h: bigint): boolean {
    return Object.prototype.hasOwnProperty.call(this.values, h.toString());
  }

  private mint(): bigint {
    while (this.has(this.next)) {
      this.next = this.next + BigInt(2);
    }
    const h = this.next;
    this.next = this.next + BigInt(2);
    return h;
  }

  private put(h: bigint, value: T): bigint {
    this.values[h.toString()] = value;
    this.live++;
    return h;
  }

  // Only case code calls insert, never a callback, so a bad explicit handle
  // may throw.
  insert(value: T, handle?: bigint): bigint {
    if (handle === undefined) {
      return this.put(this.mint(), value);
    }
    if (handle % BigInt(2) !== BigInt(1)) {
      throw new Error(`handle ${handle} is not odd`);
    }
    if (this.has(handle)) {
      throw new Error(`handle ${handle} is already live`);
    }
    return this.put(handle, value);
  }

  /** The same value under a new handle, as generated code's handle map does. */
  clone(h: bigint, as?: bigint): bigint | undefined {
    if (!this.has(h)) {
      return undefined;
    }
    if (as === undefined) {
      return this.put(this.mint(), this.values[h.toString()]);
    }
    if (as % BigInt(2) !== BigInt(1) || this.has(as)) {
      return undefined;
    }
    return this.put(as, this.values[h.toString()]);
  }

  get(h: bigint): T | undefined {
    return this.has(h) ? this.values[h.toString()] : undefined;
  }

  free(h: bigint): boolean {
    if (!this.has(h)) {
      return false;
    }
    delete this.values[h.toString()];
    this.live--;
    return true;
  }

  size(): number {
    return this.live;
  }
}

/** What a vtable function returns: a value through the out-pointer, or a status. */
export type CallbackResult = {
  pointee?: unknown;
  code?: number;
  errorBuf?: Uint8Array;
};

export function ok(pointee?: unknown): CallbackResult {
  return pointee === undefined ? { code: 0 } : { pointee };
}

export function fail(code: number, errorBuf: Uint8Array): CallbackResult {
  return { code, errorBuf };
}

// A throw out of a vtable function would unwind through the player into Rust.
// The case reads `record` afterwards instead. A method's `onThrow` gives
// `fail(2, …)`, a free's gives `undefined`, a clone's gives the handle it was
// given.
export function guard<A extends unknown[], R>(
  record: unknown[],
  fn: (...args: A) => R,
  onThrow: (...args: A) => unknown,
): (...args: A) => unknown {
  return (...args: A) => {
    try {
      return fn(...args);
    } catch (e) {
      record.push(e);
      return onThrow(...args);
    }
  };
}

/** A `rustbuffer_alloc` view holding `bytes`, as generated code lowers into. */
export function allocated(
  t: { alloc(n: number): Uint8Array },
  bytes: Uint8Array,
): Uint8Array {
  const view = t.alloc(bytes.length);
  view.set(bytes);
  return view;
}

/**
 * What an async callback method completes with. A void method's struct has no
 * `return_value` field, so its result has no such key.
 */
export type FutureResult = { return_value?: unknown; call_status: CallStatus };

function futureResult(call_status: CallStatus, value: unknown): FutureResult {
  return value === undefined
    ? { call_status }
    : { return_value: value, call_status };
}

export function futureOk(value?: unknown): FutureResult {
  return futureResult({ code: 0 }, value);
}

/** `defaultValue` is generated code's default for the return type. */
export function futureFail(
  code: number,
  errorBuf: Uint8Array,
  defaultValue?: unknown,
): FutureResult {
  return futureResult({ code, errorBuf }, defaultValue);
}

// One try per macrotask, so the player's own timers and messages get to run
// between tries.
export async function waitUntil(
  check: () => boolean | Promise<boolean>,
  what: string,
  tries = 200,
): Promise<void> {
  for (let i = 0; i < tries; i++) {
    if (await check()) {
      return;
    }
    await new Promise<void>((resolve) => setTimeout(resolve, 1));
  }
  throw new Error(`waited too long for ${what}`);
}

// An object freed by another's finalizer needs a later collection, and no
// engine promises when a cleanup runs, so this loops. The yield comes first so
// that each collection starts in a fresh job: a `WeakRef` made or derefed in
// this job keeps its target until the job's microtasks drain.
export async function collectUntil(
  t: { collect(): Promise<void> },
  check: () => boolean | Promise<boolean>,
  what: string,
): Promise<void> {
  for (let i = 0; i < 100; i++) {
    await new Promise<void>((resolve) => setTimeout(resolve, 0));
    await t.collect();
    if (await check()) {
      return;
    }
  }
  throw new Error(`waited too long for ${what}`);
}

/** A finalizer target for `h`, registered as generated code registers one. */
export function bless(
  registry: FinalizationRegistryLike<bigint>,
  h: bigint,
): object {
  const guard = { p: h };
  registry.register(guard, h, guard);
  return guard;
}

// Synchronous, so no async frame holds the target: under es5 every local of an
// async function lives until it returns.
export function blessDropped(
  registry: FinalizationRegistryLike<bigint>,
  h: bigint,
): void {
  bless(registry, h);
}

// A debug Hermes has run about 37 times slower than release, and a thread may
// make many rendezvous with the JS thread before it finishes.
export const THREAD_TRIES = 1000;

/** The exports a rung's job table answers through. */
export interface ThreadJob {
  finished: string;
  join: string;
}

// A thread's callbacks need the JS thread, so a join that waited on a thread
// still calling back would block the JS thread with no timer able to fire.
// So this joins only once `finished` says so.
export async function awaitThread<T = unknown>(
  t: CaseContext,
  names: ThreadJob,
  job: number,
  what: string,
): Promise<{ value: T; status: CallStatus }> {
  await waitUntil(
    async () => (await t.call<number>(names.finished, job)) === 1,
    what,
    THREAD_TRIES,
  );
  return t.callStatus<T>(names.join, job);
}

/** Joins a finished job, checks its status, then lifts and frees its string. */
export async function joined(
  t: CaseContext,
  names: ThreadJob,
  job: number,
  what: string,
): Promise<string> {
  const { value, status } = await awaitThread<Uint8Array>(t, names, job, what);
  // A job that panicked says so in its error buffer.
  const why = status.errorBuf ? `: ${fromUtf8(status.errorBuf)}` : "";
  t.assert.assertTrue(
    status.code === 0,
    () => `${what}: status: expected 0, got ${status.code}${why}`,
  );
  return liftAndFree(t, value, fromUtf8);
}

function finishedNow(
  t: CaseContext,
  names: ThreadJob,
  job: number,
  what: string,
): boolean {
  const { value, status } = t.callSync<number>(names.finished, job);
  if (status.code !== 0) {
    throw new Error(`${what}: ${names.finished}: status ${status.code}`);
  }
  return value === 1;
}

// A player that waits for JS to run a posted callback can't finish while JS
// spins, so a case calls this only once its thread makes no more blocking
// callbacks. The async profile's page holds no thread to spin on.
export function spinUntilFinished(
  t: CaseContext,
  names: ThreadJob,
  job: number,
  what: string,
  ms = 2000,
): void {
  if (t.profile !== "sync") {
    return;
  }
  const deadline = Date.now() + ms;
  while (!finishedNow(t, names, job, what)) {
    if (Date.now() > deadline) {
      throw new Error(
        `${what}: the thread did not finish without the JS thread`,
      );
    }
  }
}

// A blocking callback must wait for a JS turn, so while JS never yields, a
// correct player's thread stays parked and no call arrives. It catches a
// player that gives up waiting only if the thread then finishes, or
// `observed()` changes, within `ms`; a case whose thread needs many timeouts
// before either shows relies on its later checks.
export function holdParked(
  t: CaseContext,
  names: ThreadJob,
  job: number,
  observed: () => number,
  what: string,
  ms = 100,
): void {
  if (t.profile !== "sync") {
    return;
  }
  const before = observed();
  const deadline = Date.now() + ms;
  do {
    if (finishedNow(t, names, job, what) || observed() !== before) {
      throw new Error(`${what}: the thread ran without the JS thread`);
    }
  } while (Date.now() < deadline);
}

/** First in, first out, whether `put` or `next` comes first. */
export class Inbox<T> {
  private queued: T[] = [];
  private waiters: ((v: T) => void)[] = [];

  put(v: T): void {
    const waiter = this.waiters.shift();
    if (waiter) {
      waiter(v);
    } else {
      this.queued.push(v);
    }
  }

  next(): Promise<T> {
    if (this.queued.length > 0) {
      return Promise.resolve(this.queued.shift() as T);
    }
    return new Promise<T>((resolve) => this.waiters.push(resolve));
  }

  size(): number {
    return this.queued.length;
  }

  // A case that timed out inside `next()` is abandoned, not stopped. Dropping
  // its waiter, which then never resolves, keeps it from taking the next
  // case's first call.
  clear(): void {
    this.queued = [];
    this.waiters = [];
  }
}

export interface AsyncCall {
  method: string;
  /** The callback object's handle, the method's first argument. */
  object: bigint;
  args: unknown[];
  handle: bigint;
  settle(result: FutureResult): void;
}

type Complete = (callbackData: unknown, result: FutureResult) => void;

/**
 * The vtable plumbing one async trait needs, as generated code builds it: one
 * shared `free` for every foreign future, a completion that comes later, and
 * the default value on failure. Each call goes to `calls`, for the case to
 * settle.
 */
export class AsyncMethods {
  readonly calls = new Inbox<AsyncCall>();
  /** The future handles Rust freed. */
  readonly frees: bigint[] = [];
  readonly thrown: unknown[] = [];
  /** The next future's handle, instead of a minted one. Used once. */
  futureHandle: bigint | undefined = undefined;
  // From 2^32 + 1: a future handle then never equals an object handle, a
  // receiver's local handle or a gate id, whatever the case order, and every
  // one crosses above 32 bits.
  private futures = new Handles<string>(BigInt("4294967297"));
  // Bumped by `reset`, so a call from before it no longer counts.
  private epoch = 0;
  private pending = 0;

  // Read lazily, so a module-scope instance can allocate through the case
  // that is running.
  constructor(
    private readonly context: () => { alloc(n: number): Uint8Array },
  ) {}

  // Generated code shares one `uniffiForeignFutureFree` across every trait. A
  // fresh function per future would grow the players' trampoline caches.
  readonly free = guard(
    this.thrown,
    (h: bigint): void => {
      this.frees.push(h);
      if (!this.futures.free(h)) {
        throw new Error(`free of future ${h}, which is not live`);
      }
    },
    () => undefined,
  ) as (h: bigint) => void;

  method(
    name: string,
    defaultValue?: unknown,
  ): (
    h: bigint,
    ...rest: unknown[]
  ) => { handle: bigint; free: (h: bigint) => void } {
    return (h: bigint, ...rest: unknown[]) => {
      const complete = rest[rest.length - 2] as Complete;
      const callbackData = rest[rest.length - 1];
      try {
        // A player that round-trips the pointer through Number loses nothing
        // on a test host, but does on Android's tagged pointers.
        if (typeof callbackData !== "bigint") {
          this.thrown.push(
            new Error(`${name}: callbackData is a ${typeof callbackData}`),
          );
        }
        const explicit = this.futureHandle;
        this.futureHandle = undefined;
        const handle = this.futures.insert(name, explicit);
        // Generated code lifts its arguments inside the vtable call, and a
        // player's argument view need only be valid that long.
        const args = rest
          .slice(0, -2)
          .map((a) => (a instanceof Uint8Array ? a.slice() : a));
        this.calls.put(
          this.call(name, h, args, handle, complete, callbackData),
        );
        return { handle, free: this.free };
      } catch (e) {
        // Only so that a broken case fails rather than hangs.
        this.thrown.push(e);
        Promise.resolve()
          .then(() =>
            complete(
              callbackData,
              futureFail(
                2,
                allocated(this.context(), utf8(`${name} threw`)),
                defaultValue,
              ),
            ),
          )
          .then(undefined, (err) => this.thrown.push(err));
        return { handle: BigInt(0), free: this.free };
      }
    };
  }

  private call(
    method: string,
    object: bigint,
    args: unknown[],
    handle: bigint,
    complete: Complete,
    callbackData: unknown,
  ): AsyncCall {
    const epoch = this.epoch;
    let settled = false;
    this.pending++;
    return {
      method,
      object,
      args,
      handle,
      settle: (result: FutureResult) => {
        if (settled) {
          this.thrown.push(new Error(`${method}: settled twice`));
          return;
        }
        settled = true;
        if (epoch === this.epoch) {
          this.pending--;
        }
        complete(callbackData, result);
      },
    };
  }

  /** The futures not yet freed. */
  live(): number {
    return this.futures.size();
  }

  /** The calls handed out since the last `reset` and not yet settled. */
  unsettled(): number {
    return this.pending;
  }

  // Live futures survive: Rust still holds them. A case that failed before
  // its first call must not hand its explicit handle to the next, and one
  // that never settled a call must not fail every later case in the script.
  reset(): void {
    this.frees.length = 0;
    this.thrown.length = 0;
    this.calls.clear();
    this.futureHandle = undefined;
    this.epoch++;
    this.pending = 0;
  }
}
