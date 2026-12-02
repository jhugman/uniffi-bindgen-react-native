/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
ubrn_macros::build_foreign_language_testcases! {
    "tests/bindings/test_async_callbacks.ts" => [Jsi, Wasm, Napi, Wasm2, Jsi2],
    "tests/bindings/test_async_callbacks_async.ts" => [AsyncWasm, AsyncNapi, AsyncElectron, AsyncJsi2],
    // Not AsyncWasm: the complete-after-clone case needs Rust awaiting on a
    // thread of its own.
    "tests/bindings/test_call_order_async.ts" => [AsyncNapi, AsyncElectron, AsyncJsi2],
}
