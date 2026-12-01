/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Names and byte helpers the rung scripts share. The scripts talk to the
// player directly, below the generated bindings, so they spell out the FFI
// names and the RustBuffer layouts themselves.
import type { CaseContext } from "@/conformance";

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

export const LEAK_COUNTER = fn("harness_live_allocations");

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
