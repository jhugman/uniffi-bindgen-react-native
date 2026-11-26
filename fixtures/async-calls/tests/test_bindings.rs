/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
ubrn_macros::build_foreign_language_testcases! {
    "tests/bindings/test_async_calls.ts" => [Jsi, Wasm, Napi, Wasm2, Jsi2],
    "tests/bindings/test_async_calls_async.ts" => [AsyncWasm, AsyncNapi, AsyncElectron],
    "tests/bindings/test_async_timing.ts" => [Napi, Wasm2, Jsi2],
    // Jsi2 only: the harness runs it on a Hermes runtime without a microtask
    // queue, which the player refuses async calls on.
    "tests/bindings/test_async_no_microtasks.ts" => [Jsi2],
}
