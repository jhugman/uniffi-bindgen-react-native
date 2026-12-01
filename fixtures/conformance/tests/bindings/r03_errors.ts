/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 3: error buffers, internal errors and panics.
import { defineCase, runRung } from "@/conformance";
import { host } from "@/generated/conformance-host";
import {
  BIG,
  fn,
  fromUtf8,
  LEAK_COUNTER,
  liftR03Error,
  serializeBytes,
  utf8,
} from "./support";
import { TODO } from "./todo";

const ALL = ["sync", "async"] as const;

defineCase({
  id: "r03.error-buffer",
  rule: "An Err sets status 1 and hands back the serialised error in `errorBuf`, which the caller owns and never frees.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const expected = [
      { variant: 1 },
      { variant: 2, code: 42 },
      { variant: 3, message: "héllo 🦀" },
    ];
    for (let i = 0; i < expected.length; i++) {
      const { status } = await t.callStatus(
        fn("r03_fail_with"),
        i + 1,
        42,
        utf8("héllo 🦀"),
      );
      t.assert.assertEqual(status.code, 1, `variant ${i + 1}: status`);
      t.assert.assertNotNull(status.errorBuf, `variant ${i + 1}: errorBuf`);
      t.assert.assertEqual(liftR03Error(status.errorBuf!), expected[i]);
    }
    t.assert.assertEqual(await t.call(fn("r03_fail_with"), 0, 7, utf8("")), 7);
  },
});

defineCase({
  id: "r03.big-error-is-the-callers",
  rule: "The caller's `errorBuf` is its own copy: the player released Rust's, so nothing leaks.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const message = new Array(BIG + 1).join("e");
    const { status } = await t.callStatus(
      fn("r03_fail_with"),
      3,
      0,
      utf8(message),
    );
    t.assert.assertEqual(status.code, 1, "status");
    const error = liftR03Error(status.errorBuf!);
    t.assert.assertTrue(error.message === message, "the message came back");
  },
});

defineCase({
  id: "r03.internal-error",
  rule: "An argument Rust cannot lift sets status 2, with a message, without panicking.",
  profiles: ALL,
  needs: [],
  async run(t) {
    // The length prefix claims 1000 bytes; only 4 follow it.
    const arg = serializeBytes(new Uint8Array([1, 2, 3, 4]));
    new DataView(arg.buffer).setInt32(0, 1000, false);
    const { status } = await t.callStatus(fn("r02_bytes_len"), arg);
    t.assert.assertEqual(status.code, 2, "status");
    t.assert.assertTrue(
      status.errorBuf !== undefined && fromUtf8(status.errorBuf).length > 0,
      "a message in errorBuf",
    );
  },
});

defineCase({
  id: "r03.panic",
  rule: "A panic fails that call: with `unwind`, as status 2 with a message, after which the player is still usable; without it, by throwing `RuntimeError`.",
  profiles: ALL,
  needs: [],
  // Without unwind the trap may leave the instance's Rust state half-done.
  isolate: true,
  async run(t) {
    const message = "r03 panics on purpose";
    if (!t.has("unwind")) {
      await t.rejects(
        (e) => e && e.name === "RuntimeError",
        () => t.callStatus(fn("r03_panic_with"), utf8(message)),
      );
      return;
    }
    const { status } = await t.callStatus(fn("r03_panic_with"), utf8(message));
    t.assert.assertEqual(status.code, 2, "status");
    const got = status.errorBuf ? fromUtf8(status.errorBuf) : "";
    t.assert.assertTrue(got.indexOf(message) >= 0, () => `errorBuf: ${got}`);
    t.assert.assertEqual(await t.call(fn("r01_echo_u32"), 9), 9, "echo_u32");
  },
});

runRung(3, host, TODO, { leakCounter: LEAK_COUNTER });
