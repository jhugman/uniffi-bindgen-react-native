/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// What the rung scripts share beyond the runner: byte helpers, comparison and
// the vtable plumbing. Like the runner it runs under Hermes (es5), so it has
// no bigint literals, TextDecoder or `node:` imports. It imports the runner
// relatively because `@/` resolves only in fixture runs and under Hermes.
import type { CaseContext } from "./conformance";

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
  private next = BigInt(1);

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
  onThrow: () => unknown,
): (...args: A) => unknown {
  return (...args: A) => {
    try {
      return fn(...args);
    } catch (e) {
      record.push(e);
      return onThrow();
    }
  };
}
