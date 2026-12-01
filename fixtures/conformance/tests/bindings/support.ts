/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Names and byte helpers the rung scripts share. The scripts talk to the
// player directly, below the generated bindings, so they spell out the FFI
// names and the RustBuffer layouts themselves.
import type { CallStatus, CaseContext } from "@/conformance";
import {
  allocated,
  AsyncMethods,
  fromUtf8,
  guard,
  Handles,
  liftAndFree,
  same,
  sameList,
  THREAD_TRIES,
  utf8,
  waitUntil,
} from "@/conformance-support";

// Rungs 1–4 import these from here; they live in the runner's support module
// so that every rung script shares one copy.
export {
  BIG,
  deserializeBytes,
  fromUtf8,
  liftAndFree,
  serializeBytes,
  utf8,
} from "@/conformance-support";

export const NS = "uniffi_uniffi_conformance";

export function fn(name: string): string {
  return `${NS}_fn_func_${name}`;
}

export function ctor(obj: string, name: string): string {
  return `${NS}_fn_constructor_${obj.toLowerCase()}_${name}`;
}

export function method(obj: string, name: string): string {
  return `${NS}_fn_method_${obj.toLowerCase()}_${name}`;
}

export function cloneFn(obj: string): string {
  return `${NS}_fn_clone_${obj.toLowerCase()}`;
}

export function freeFn(obj: string): string {
  return `${NS}_fn_free_${obj.toLowerCase()}`;
}

/** The init function that registers a trait's vtable with Rust. */
export function initVtableFn(trait: string): string {
  return `${NS}_fn_init_callback_vtable_${trait.toLowerCase()}`;
}

export const LEAK_COUNTER = fn("harness_live_allocations");

/** uniffi's `Vec<u32>`: a big-endian i32 count, then each value big-endian. */
export function serializeU32s(list: number[]): Uint8Array {
  const out = new Uint8Array(4 + 4 * list.length);
  const view = new DataView(out.buffer);
  view.setInt32(0, list.length, false);
  for (let i = 0; i < list.length; i++) {
    view.setUint32(4 + 4 * i, list[i], false);
  }
  return out;
}

/**
 * Lifts an `R03Error`: a big-endian i32 variant, 1-based, then a u32 for
 * `WithCode` or an i32-length UTF-8 string for `WithMessage`.
 */
export function liftR03Error(errorBuf: Uint8Array): {
  variant: number;
  code?: number;
  message?: string;
} {
  const view = new DataView(
    errorBuf.buffer,
    errorBuf.byteOffset,
    errorBuf.byteLength,
  );
  const variant = view.getInt32(0, false);
  if (variant === 2) {
    return { variant, code: view.getUint32(4, false) };
  }
  if (variant === 3) {
    const length = view.getInt32(4, false);
    return { variant, message: fromUtf8(errorBuf.subarray(8, 8 + length)) };
  }
  return { variant };
}

/** The async export bodies not yet dropped. */
export function liveFutures(t: CaseContext): Promise<number> {
  return t.call<number>(fn("harness_live_futures"));
}

/** Waits until `n` async export bodies are live, as parked futures are. */
export function parked(t: CaseContext, n: number, what: string): Promise<void> {
  return waitUntil(async () => (await liveFutures(t)) === n, what);
}

/** The gates not yet removed, opened or not. */
export function liveGates(t: CaseContext): Promise<number> {
  return t.call<number>(fn("harness_live_gates"));
}

/** A closed gate's id. `r08_after` waits on it until `gateOpen`. */
export function gateNew(t: CaseContext): Promise<number> {
  return t.call<number>(fn("harness_gate_new"));
}

/** False if there is no such gate. */
export async function gateOpen(t: CaseContext, gate: number): Promise<boolean> {
  return (await t.call<number>(fn("harness_gate_open"), gate)) === 1;
}

/** The jobs the crate spawned and has not yet joined. */
export function liveThreads(t: CaseContext): Promise<number> {
  return t.call<number>(fn("harness_live_threads"));
}

/**
 * Records the live-futures, live-gates and live-threads counts. `end()`
 * asserts all three are back. `start` is the live-futures count, which a case
 * that waits for its futures to park adds to. It lives here, not in rung 8's
 * script, because that script's module scope runs rung 8, so rung 9 can't
 * import from it.
 */
export async function begin(
  t: CaseContext,
): Promise<{ start: number; end: () => Promise<void> }> {
  const start = await liveFutures(t);
  const gates = await liveGates(t);
  const threads = await liveThreads(t);
  return {
    start,
    async end() {
      same(t, await liveFutures(t), start, "live futures at the end");
      same(t, await liveGates(t), gates, "live gates at the end");
      same(t, await liveThreads(t), threads, "live threads at the end");
    },
  };
}

/**
 * Lifts an `R08Error`: a big-endian i32 variant, 1-based, then a u32 for
 * `Rejected` or an i32-length UTF-8 string for `Unexpected`.
 */
export function liftR08Error(
  errorBuf: Uint8Array,
): { variant: 1; code: number } | { variant: 2; reason: string } {
  const view = new DataView(
    errorBuf.buffer,
    errorBuf.byteOffset,
    errorBuf.byteLength,
  );
  if (view.getInt32(0, false) === 1) {
    return { variant: 1, code: view.getUint32(4, false) };
  }
  const length = view.getInt32(4, false);
  return { variant: 2, reason: fromUtf8(errorBuf.subarray(8, 8 + length)) };
}

/** Awaits a `String` result, checks its status, then lifts and frees it. */
export async function text(
  t: CaseContext,
  started: { result: Promise<Uint8Array>; status: CallStatus },
  what: string,
): Promise<string> {
  const view = await started.result;
  same(t, started.status.code, 0, `${what}: status`);
  return liftAndFree(t, view, fromUtf8);
}

/** Starts `r08_after`, which parks until `gate` opens, then returns `s`. */
export function after(t: CaseContext, gate: number, s: string) {
  return t.startAsync<Uint8Array>(fn("r08_after"), [
    gate,
    allocated(t, utf8(s)),
  ]);
}

/**
 * One async callback trait, as generated code builds it: its objects' handle
 * map, and a vtable of `methods` followed by `uniffi_clone` and `uniffi_free`.
 * A rung's script holds it at module scope, because a vtable is registered
 * once per player and outlives every case.
 */
export class AsyncTrait {
  readonly objects = new Handles<string>();
  readonly futures = new AsyncMethods(() => this.current);
  readonly vtable: Record<string, unknown>;
  private current!: CaseContext;
  private readonly freesThrown: unknown[] = [];
  private readonly clones: bigint[] = [];

  // With `postedFrees`, the frees come from another thread, posted, so `end()`
  // waits for them.
  constructor(
    private readonly initFn: string,
    methods: (futures: AsyncMethods) => Record<string, unknown>,
    private readonly postedFrees = false,
  ) {
    this.vtable = {
      ...methods(this.futures),
      // Rust never clones a `Box`, so `end()` checks that nothing came.
      uniffi_clone: (h: bigint) => {
        this.clones.push(h);
        return h;
      },
      uniffi_free: guard(
        this.freesThrown,
        (h: bigint) => {
          if (!this.objects.free(h)) {
            throw new Error(`free of object ${h}, which is not live`);
          }
        },
        () => undefined,
      ),
    };
  }

  /**
   * `begin`, for a case that hands Rust callback objects. Its `end()` also
   * checks that every object and every foreign future was freed, that every
   * call was taken and settled, and that no callback threw.
   */
  async begin(
    t: CaseContext,
  ): Promise<{ start: number; end: () => Promise<void> }> {
    await t.registerOnce(this.initFn, this.vtable);
    this.current = t;
    this.futures.reset();
    this.freesThrown.length = 0;
    this.clones.length = 0;
    const { start, end } = await begin(t);
    const objects = this.objects.size();
    const live = this.futures.live();
    return {
      start,
      end: async () => {
        if (this.postedFrees) {
          await waitUntil(
            () =>
              this.futures.live() === live && this.objects.size() === objects,
            "frees from the thread",
            THREAD_TRIES,
          );
        }
        await end();
        same(t, this.objects.size(), objects, "callback objects still held");
        same(t, this.futures.live(), live, "foreign futures not freed");
        same(t, this.futures.calls.size(), 0, "calls never taken");
        same(t, this.futures.unsettled(), 0, "calls never settled");
        const thrown = this.futures.thrown.concat(this.freesThrown);
        t.assert.assertTrue(
          thrown.length === 0,
          () => `callbacks that threw: ${thrown.join("; ")}`,
        );
        sameList(t, this.clones, [], "clones");
      },
    };
  }
}
