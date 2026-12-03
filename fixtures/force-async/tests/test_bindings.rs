/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
ubrn_macros::build_foreign_language_testcases! {
    "tests/bindings/test_force_async.ts" => [Jsi, Wasm, Napi, Wasm2, Jsi2],
    // jsi2 forceAsync against jsi2 asyncDelivery: the same awaited calls, made
    // on the JS thread and on the player thread.
    "tests/bindings/test_benchmark_delivery.ts" => [Jsi2, AsyncJsi2],
}
