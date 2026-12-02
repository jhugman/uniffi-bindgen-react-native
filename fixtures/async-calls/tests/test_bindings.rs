/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
ubrn_macros::build_foreign_language_testcases! {
    "tests/bindings/test_async_calls.ts" => [Jsi, Wasm, Napi, Wasm2, Jsi2],
    "tests/bindings/test_async_calls_async.ts" => [AsyncWasm, AsyncNapi, AsyncElectron, AsyncJsi2],
    "tests/bindings/test_async_timing.ts" => [Napi, Wasm2],
    // AsyncJsi2 only: it pins where and how jsi2 runs calls under asyncDelivery.
    "tests/bindings/test_player_thread_delivery_async.ts" => [AsyncJsi2],
    // AsyncJsi2 only: it pins the player thread watchdog's line for a posted
    // export and an async body.
    "tests/bindings/test_player_thread_watchdog_async.ts" => [AsyncJsi2],
}
