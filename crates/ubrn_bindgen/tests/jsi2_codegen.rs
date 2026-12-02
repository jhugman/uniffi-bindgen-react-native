/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

//! Checks that jsi2's `wrapper-ffi.ts` names each async function's future
//! exports in its table, since `@ubjs/react-native` runs the poll loop itself,
//! and that under `asyncDelivery` its exports and index wait on the player.

use ubrn_bindgen::{render_index_for_test, render_player_lowlevel_for_test, AbiFlavor};

#[test]
fn jsi2_player_table_renders_an_async_entry() {
    let rendered = render_player_lowlevel_for_test(&AbiFlavor::Jsi2, false)
        .expect("rendering jsi2 player wrapper-ffi.ts should succeed");
    assert!(
        rendered.contains(
            r#"async: { poll: "ubrn_test_poll", cancel: "ubrn_test_cancel", complete: "ubrn_test_complete", free: "ubrn_test_free", ret: FfiType.UInt32 },"#
        ),
        "expected the table entry to name its future exports:\n{rendered}"
    );
    assert!(
        rendered.contains("): Promise<number>;"),
        "expected the async entry to return a promise of the completed value:\n{rendered}"
    );
}

#[test]
fn jsi2_player_ffi_under_async_delivery_promises_exports_not_string_helpers() {
    let rendered = render_player_lowlevel_for_test(&AbiFlavor::Jsi2, true)
        .expect("rendering jsi2 player wrapper-ffi.ts should succeed");
    assert!(
        rendered.contains("ubrn_uniffi_test_fn_func_add(lhs: number): Promise<number>;"),
        "expected every export to return a promise:\n{rendered}"
    );
    // The key the shim reads at `register` to post each call to the player
    // thread.
    assert!(
        rendered.contains("asyncDelivery: true,"),
        "expected the table to ask the shim for async delivery:\n{rendered}"
    );
    // The string converter calls these synchronously while lowering and lifting.
    for helper in [
        "ubrn_uniffi_internal_fn_func_ffi__string_to_byte_length(string: string, uniffi_out_err: UniffiRustCallStatus): number;",
        "ubrn_uniffi_internal_fn_func_ffi__string_to_buffer(string: string, uniffi_out_err: UniffiRustCallStatus): Uint8Array;",
        "ubrn_uniffi_internal_fn_func_ffi__string_from_buffer(buffer: Uint8Array, uniffi_out_err: UniffiRustCallStatus): string;",
        "ubrn_uniffi_internal_fn_func_ffi__read_string_from_buffer(buffer: any, offset: number, length: number): string;",
    ] {
        assert!(
            rendered.contains(helper),
            "expected the string helper to stay synchronous: {helper}\n{rendered}"
        );
    }
    for line in rendered.lines().filter(|l| l.contains("ffi__")) {
        assert!(
            !line.contains("Promise<"),
            "a string helper returns a promise: {line}"
        );
    }
    assert!(
        rendered.contains("except the string helpers"),
        "expected the interface's note to name the exception:\n{rendered}"
    );
    // Nothing initialises at import, so the getter refuses a call that
    // arrives before `uniffiInitAsync()`.
    assert!(
        rendered.contains("export function uniffiInitStarted()")
            && rendered.contains("if (!_initStarted) {"),
        "expected the getter to throw before initialisation starts:\n{rendered}"
    );
}

#[test]
fn jsi2_player_ffi_without_async_delivery_has_no_flag() {
    let rendered = render_player_lowlevel_for_test(&AbiFlavor::Jsi2, false)
        .expect("rendering jsi2 player wrapper-ffi.ts should succeed");
    assert!(
        !rendered.contains("asyncDelivery"),
        "a synchronous table must not ask for async delivery:\n{rendered}"
    );
    assert!(
        !rendered.contains("_initStarted"),
        "a synchronous module initialises at load and needs no guard:\n{rendered}"
    );
    assert!(
        rendered.contains("ubrn_uniffi_test_fn_func_add(lhs: number): number;"),
        "without async delivery an export returns plainly:\n{rendered}"
    );
}

#[test]
fn jsi2_index_initialises_at_load_without_async_delivery() {
    let rendered = render_index_for_test(&AbiFlavor::Jsi2, &["arithmetic"], false)
        .expect("rendering jsi2 index.ts should succeed");
    assert!(
        rendered.contains("arithmetic.default.initialize();"),
        "expected initialisation at load:\n{rendered}"
    );
    assert!(
        rendered.contains("/* sync flavor: no-op */"),
        "expected uniffiInitAsync to be a no-op:\n{rendered}"
    );
}

#[test]
fn jsi2_index_defers_initialisation_under_async_delivery() {
    let rendered = render_index_for_test(&AbiFlavor::Jsi2, &["arithmetic"], true)
        .expect("rendering jsi2 index.ts should succeed");
    assert!(
        rendered.contains("export function uniffiInitAsync(): Promise<void>"),
        "expected an initialiser the app awaits:\n{rendered}"
    );
    assert!(
        rendered.contains("await arithmetic.default.initialize();"),
        "expected initialisation to be awaited:\n{rendered}"
    );
    // Nothing initialises at load: every call to `initialize()` is awaited.
    assert_eq!(
        rendered.matches("arithmetic.default.initialize()").count(),
        rendered
            .matches("await arithmetic.default.initialize()")
            .count(),
        "an initialize() is not awaited:\n{rendered}"
    );
    // The getter throws until this runs, so it comes before `initialize()`.
    let started = rendered.find("uniffiInitStarted_arithmetic();");
    let initialize = rendered.find("await arithmetic.default.initialize();");
    assert!(
        started.is_some() && started < initialize,
        "expected the guard to be lifted before initialize():\n{rendered}"
    );
    for absent in ["@ubjs/wasm", "openWasm", "sync flavor: no-op"] {
        assert!(
            !rendered.contains(absent),
            "jsi2's index must not mention {absent}:\n{rendered}"
        );
    }
}
