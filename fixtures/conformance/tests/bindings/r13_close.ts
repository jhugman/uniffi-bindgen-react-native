/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 13: close. The run's channel closes only after the last case, so each
// case opens a channel of its own and closes that. A closed channel can't
// answer, so no case takes a leak check, and none registers a vtable on its
// own channel. The objects a closed channel leaves in Rust are the rule, not
// a leak: Rust keeps every object the page did not free until the far end
// ends. Only the channels close, so every case needs `channel`, and the
// direct players report each not applicable.
import type { ChannelContext } from "@/conformance";
import { defineCase, runRung } from "@/conformance";
import { allocated, same, utf8, waitUntil } from "@/conformance-support";
import { host } from "@/generated/conformance-host";
import {
  begin,
  cloneFn,
  ctor,
  fn,
  freeFn,
  gateNew,
  LEAK_COUNTER,
  liveFutures,
  parked,
} from "./support";
import { TODO } from "./todo";

const ASYNC = ["async"] as const;
const OBJECT = "R13Object";
const LIVE = fn("r13_live_objects");

const isClosed = (e: any) => !!e && e.name === "ChannelClosedError";

// Generated code calls a closed channel from places that can't catch a
// synchronous throw, a registry cleanup among them, so `what` lands in
// `threw` rather than failing here.
async function afterClose(
  ch: ChannelContext,
  what: string,
  call: () => Promise<unknown>,
  threw: string[],
): Promise<void> {
  let p: Promise<unknown>;
  try {
    p = call();
  } catch (e) {
    threw.push(what);
    return;
  }
  await ch.rejects(isClosed, () => p);
}

defineCase({
  id: "r13.calls-after-close",
  rule: "After close(), every call, constructors, frees, clones and async entries included, rejects with an error named ChannelClosedError and throws nothing synchronously. rustbuffer_alloc and rustbuffer_free still work, and a second close() does nothing.",
  profiles: ASYNC,
  needs: ["channel"],
  async run(t) {
    const ch = await t.openChannel();
    // Every read goes through `ch`: on async-wasm its Worker has its own
    // instance.
    const before = await ch.call<number>(LIVE);
    const h = await ch.call<bigint>(ctor(OBJECT, "new"));
    same(t, await ch.call(LIVE), before + 1, "live objects after new");
    const h2 = await ch.call<bigint>(ctor(OBJECT, "new"));
    await ch.call(freeFn(OBJECT), h2);
    same(t, await ch.call(LIVE), before + 1, "live objects after a free");
    // A uniffi clone hands back the same pointer, so the clone export
    // reaches Rust once, not only through a call the closed sender rejects.
    same(t, await ch.call(cloneFn(OBJECT), h), h, "a clone's handle");
    await ch.close();

    // `h` stays in Rust for good, which is the rule, not a leak.
    const threw: string[] = [];
    await afterClose(ch, "a call", () => ch.fire(LIVE), threw);
    await afterClose(
      ch,
      "a constructor",
      () => ch.fire(ctor(OBJECT, "new")),
      threw,
    );
    await afterClose(ch, "a clone", () => ch.fire(cloneFn(OBJECT), h), threw);
    await afterClose(ch, "a free", () => ch.fire(freeFn(OBJECT), h), threw);
    await afterClose(
      ch,
      "an async entry",
      () =>
        ch.startAsync(fn("r08_after"), [1, allocated(ch, utf8("x"))]).result,
      threw,
    );
    same(t, threw.join(", "), "", "calls that threw synchronously");
    const view = ch.alloc(4);
    same(t, view.length, 4, "a buffer allocated after close");
    ch.free(view);
    await ch.close();
  },
});

defineCase({
  id: "r13.close-rejects-in-flight",
  rule: "close() rejects every call in flight with ChannelClosedError, async entries, ordinary calls and frees alike. It cancels an async entry in the far end, which drops its future.",
  profiles: ASYNC,
  needs: ["channel"],
  async run(t) {
    // First, so that a hung open names itself.
    const ch = await t.openChannel();
    const { start, end } = await begin(t);
    const o = await ch.call<bigint>(ctor(OBJECT, "new"));
    const chStart = await liveFutures(ch);
    const g = await gateNew(ch);
    const a = ch.startAsync(fn("r08_after"), [g, allocated(ch, utf8("x"))]);
    await parked(ch, chStart + 1, "the call");
    // In one job: the sender's close() runs before ChannelContext.close's
    // first await, so neither reply can have arrived.
    const q = ch.fire(LIVE);
    const f = ch.fire(freeFn(OBJECT), o);
    await ch.close();
    await ch.rejects(isClosed, () => a.result);
    await ch.rejects(isClosed, () => q);
    await ch.rejects(isClosed, () => f);
    // The shared player sees the closed channel's Rust only where both share
    // one library: on async-napi, not on async-wasm, whose Workers each have
    // their own instance. `r08_after`'s gate drops with its future.
    await waitUntil(
      async () => (await liveFutures(t)) === start,
      "the far end's cancel",
    );
    await end();
  },
});

runRung(13, host, TODO, { leakCounter: LEAK_COUNTER });
