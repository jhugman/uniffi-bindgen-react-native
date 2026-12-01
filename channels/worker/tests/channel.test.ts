/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// A sender and a receiver joined by a MessageChannel, against a fake player:
// closing a sender, until the conformance suite's rung 13 covers it, and a
// callback that throws, which is the receiver's own. What an async entry
// resolves with through a channel, a panic's status and buffer included, an
// async callback method's arguments, completion and shared free, and an abort,
// are the suite's rungs 8 and 9, which run over both channels.
import { test } from "node:test";
import assert from "node:assert";
import { MessageChannel } from "node:worker_threads";
import { createSender } from "../src/sender.js";
import { createReceiver } from "../src/receiver.js";
import { ChannelClosedError } from "../src/types.js";
import { DEFS, fakePlayer } from "./fixtures.js";

function pair() {
  const { port1, port2 } = new MessageChannel();
  const { player, state } = fakePlayer();
  const receiver = createReceiver(DEFS, player, port1);
  const sender = createSender(DEFS, port2);
  return {
    sender,
    receiver,
    player,
    state,
    done: () => {
      sender.close();
      receiver.close();
    },
  };
}

test("closing a sender cancels its async entry in the worker", async () => {
  const c = pair();
  try {
    const p = c.sender.sleep(10_000, { code: 0 }, new AbortController().signal);
    await new Promise((r) => setTimeout(r, 10));
    assert.strictEqual(c.state.cancelled, 0);
    c.sender.close();
    await assert.rejects(p, ChannelClosedError);
    await new Promise((r) => setTimeout(r, 10));
    assert.strictEqual(c.state.cancelled, 1);
  } finally {
    c.done();
  }
});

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
