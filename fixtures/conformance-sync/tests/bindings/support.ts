/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Names and byte helpers this crate's rung scripts share. The scripts talk to
// the player directly, below the generated bindings, so they spell out the FFI
// names and the RustBuffer layouts themselves.
import type { CaseContext } from "@/conformance";
import { fromUtf8 } from "@/conformance-support";

export * from "@/conformance-support";

// The uniffi namespace is the main crate's; the lib name sets this prefix.
export const NS = "uniffi_uniffi_conformance_sync";

export function fn(name: string): string {
  return `${NS}_fn_func_${name}`;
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

/** The jobs the crate spawned and has not yet joined. */
export function liveThreads(t: CaseContext): Promise<number> {
  return t.call<number>(fn("harness_live_threads"));
}

/**
 * Lifts an `R06Error`: a big-endian i32 variant, 1-based, then a u32 for
 * `Rejected` or an i32-length UTF-8 string for `Unexpected`.
 */
export function liftR06Error(errorBuf: Uint8Array): {
  variant: number;
  code?: number;
  reason?: string;
} {
  const view = new DataView(
    errorBuf.buffer,
    errorBuf.byteOffset,
    errorBuf.byteLength,
  );
  const variant = view.getInt32(0, false);
  if (variant === 1) {
    return { variant, code: view.getUint32(4, false) };
  }
  if (variant === 2) {
    const length = view.getInt32(4, false);
    return { variant, reason: fromUtf8(errorBuf.subarray(8, 8 + length)) };
  }
  return { variant };
}
