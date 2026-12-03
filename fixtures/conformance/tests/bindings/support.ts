/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Names and byte helpers the rung scripts share. The scripts talk to the
// player directly, below the generated bindings, so they spell out the FFI
// names and the RustBuffer layouts themselves.
import { fromUtf8 } from "@/conformance-support";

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
