/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// The async entries lib.js composes: `(...args, status, signal) => Promise` per async function.
//
// What an async entry resolves with (a value, a RustBuffer result, an error's status and
// buffer) is the conformance suite's rung 8, an abort is its rung 9, and a future woken from
// another thread is its rung 10, all in fixtures/conformance, which runs on every player. What
// stays here: two registrations of one native library, which the suite never makes; and
// lib.js's own packaging.
import { test } from "node:test";
import assert from "node:assert";
import { createRequire } from "node:module";
import lib from "../lib.js";
const { UniffiNativeModule } = lib;
import { libPath } from "./helpers/lib-path.mjs";
import { asyncDefinitions } from "./helpers/test-lib-futures.mjs";

const LIB = libPath("uniffi_napi_test_lib");

const register = () =>
  UniffiNativeModule.open(LIB).register(asyncDefinitions());

const nm = register();
const liveFutures = () => nm.uniffi_test_live_future_count({ code: 0 });

test("two registrations of one library each drive their own futures", async () => {
  const other = register();
  const values = await Promise.all([
    nm.uniffi_test_fn_future_from_thread(1, 3, { code: 0 }, undefined),
    other.uniffi_test_fn_future_from_thread(2, 1, { code: 0 }, undefined),
  ]);
  assert.deepStrictEqual(values, [1, 2]);
  assert.strictEqual(liveFutures(), 0);
});

test("lib.js evaluated again wraps the native register only once", async () => {
  // Jest gives each test file its own module registry but shares the cached addon, so
  // lib.js runs again against the same class.
  const require = createRequire(import.meta.url);
  delete require.cache[require.resolve("../lib.js")];
  const again = require("../lib.js");
  assert.strictEqual(again.UniffiNativeModule, UniffiNativeModule);

  const fresh = again.UniffiNativeModule.open(LIB).register(asyncDefinitions());
  const status = { code: 0 };
  assert.strictEqual(
    await fresh.uniffi_test_fn_future_u32(5, status, undefined),
    5,
  );
  assert.strictEqual(status.code, 0);
  assert.strictEqual(liveFutures(), 0);
});
