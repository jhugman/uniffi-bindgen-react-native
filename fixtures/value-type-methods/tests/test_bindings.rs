/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
ubrn_macros::build_foreign_language_testcases! {
    "tests/bindings/test_value_type_methods.ts" => [Jsi, Wasm, Napi, Wasm2, Jsi2],
    "tests/bindings/test_value_type_methods_async.ts" => [AsyncWasm, AsyncNapi, AsyncElectron, AsyncJsi2],
}
