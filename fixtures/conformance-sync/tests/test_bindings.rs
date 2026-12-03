/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Sync players only: the `--async` bindgen, which the channel flavours use,
// rejects a sync callback method, so they cannot build this crate at all.
//
// This crate has no rung 1, so nothing calls its checksums or contract
// version, and nothing sweeps it for exports no rung owns.
ubrn_macros::build_conformance_testcases! {
    "tests/bindings/r06_callbacks.ts" => [Napi, Wasm2, Jsi2],
    "tests/bindings/r07_reentry.ts" => [Napi, Wasm2, Jsi2],
    "tests/bindings/r11_threads.ts" => [Napi, Wasm2, Jsi2],
}
