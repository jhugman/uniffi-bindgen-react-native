/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// A sender and a receiver joined by a MessageChannel, against a fake player,
// for the receiver's own rule: a client callback that throws. Everything else
// a channel does is the conformance suite's, which runs over both channels:
// what an async entry resolves with, a panic's status and buffer, an async
// callback method's arguments, completion and shared free, and an abort
// (rungs 8 and 9), and what closing a sender rejects and cancels (rung 13).
import { test } from "node:test";
import assert from "node:assert";
import { MessageChannel } from "node:worker_threads";
import { createSender } from "../src/sender.js";
import { createReceiver } from "../src/receiver.js";
import { DEFS, fakePlayer } from "./fixtures.js";

function pair() {
  const { port1, port2 } = new MessageChannel();
  const { player } = fakePlayer();
  const receiver = createReceiver(DEFS, player, port1);
  const sender = createSender(DEFS, port2);
  return {
    sender,
    receiver,
    done: () => {
      sender.close();
      receiver.close();
    },
  };
}

test("a client callback that throws surfaces as a receiver-side console error, not a hang", async () => {
  const c = pair();
  const errors: string[] = [];
  const orig = console.error;
  console.error = (...a: unknown[]) => errors.push(a.join(" "));
  try {
    await c.sender.init_vtable({
      uniffi_free: () => {},
      uniffi_clone: (h: bigint) => h,
      notify: () => {
        throw new Error("client failed");
      },
      async_m: () => ({ handle: 0n, free: () => {} }),
      sync_m: () => ({ pointee: 1 }),
    });
    await c.sender.fire(1n);
    await new Promise((r) => setTimeout(r, 10));
  } finally {
    console.error = orig;
  }
  assert.ok(errors.some((e) => e.includes("client failed")));
  c.done();
});
