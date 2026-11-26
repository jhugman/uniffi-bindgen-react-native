/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
import { FfiType, type ModuleDefinitions } from "../src/ffi-definitions";
import type { Player, RegisteredPlayer } from "../src/player";
import { test } from "../testing/asserts";

const DEFS = {
  symbols: {
    rustbuffer_alloc: "a",
    rustbuffer_free: "f",
    rustbuffer_from_bytes: "b",
  },
  functions: {
    add: {
      args: [FfiType.Int32, FfiType.Int32],
      ret: FfiType.Int32,
      hasRustCallStatus: true,
    },
    sleep: {
      args: [FfiType.UInt32],
      ret: FfiType.Handle,
      hasRustCallStatus: false,
      async: {
        poll: "p",
        cancel: "c",
        complete: "d",
        free: "e",
        ret: FfiType.UInt32,
      },
    },
  },
  callbacks: {},
  structs: {},
} satisfies ModuleDefinitions;

test("Player types sync returns, async entries and the buffer pair", (t) => {
  const fake = {
    add: (a: number, b: number) => a + b,
    sleep: (ms: number) => Promise.resolve(ms),
    rustbuffer_alloc: (n: number) => new Uint8Array(n),
    rustbuffer_free: () => {},
  };
  const p = fake as unknown as Player<typeof DEFS>;

  const sum: number = p.add(1, 2, { code: 0 });
  t.assertEqual(sum, 3);
  // @ts-expect-error a sync entry with a status needs the status argument
  p.add(1, 2);
  const s: Promise<number> = p.sleep(1, { code: 0 }, undefined);
  // @ts-expect-error a sync entry returns its value, not a Promise
  const notAsync: Promise<number> = p.add(1, 2, { code: 0 });
  // @ts-expect-error an async entry returns a Promise
  const notSync: number = p.sleep(1, { code: 0 }, undefined);
  const v: Uint8Array = p.rustbuffer_alloc(4);
  t.assertEqual(v.length, 4);
  const loose: RegisteredPlayer = p;
  t.assertTrue(loose !== undefined && s !== undefined);
  t.assertTrue(notAsync !== undefined && notSync !== undefined);
});
