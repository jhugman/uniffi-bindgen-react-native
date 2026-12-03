/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// napi against the simple fixture's real uniffi exports, with hand-written
// definitions: registering a struct passed by value, which no generated
// definition does.
//
// A sync trait method is the conformance suite's rung 6 on the JS thread and
// rung 11 from another thread, in fixtures/conformance-sync; a future woken
// from another thread is rung 10. What an async entry resolves with, and an
// async trait method Rust awaits, are rung 8, in fixtures/conformance; driving
// the rust_future_* family by hand, as older bindings did, is
// rust_future_poll.test.mjs's, against test_lib.
import { test } from "node:test";
import assert from "node:assert";
import lib from "../lib.js";
const { UniffiNativeModule, FfiType } = lib;
import { libPath } from "./helpers/lib-path.mjs";

const LIB_PATH = libPath("uniffi_fixture_simple");

const CRATE = "uniffi_fixture_simple";

const SYMBOLS = {
  rustbuffer_alloc: `ffi_${CRATE}_rustbuffer_alloc`,
  rustbuffer_free: `ffi_${CRATE}_rustbuffer_free`,
  rustbuffer_from_bytes: `ffi_${CRATE}_rustbuffer_from_bytes`,
};

test("fixture: register with struct-by-value does not crash", () => {
  const mod = UniffiNativeModule.open(LIB_PATH);
  assert.doesNotThrow(() => {
    mod.register({
      symbols: SYMBOLS,
      functions: {},
      callbacks: {
        test_cb: {
          args: [FfiType.Struct("TestResult")],
          ret: FfiType.Void,
          hasRustCallStatus: false,
        },
      },
      structs: {
        TestResult: [
          { name: "value", type: FfiType.UInt32 },
          { name: "code", type: FfiType.Int8 },
        ],
      },
    });
  });
});
