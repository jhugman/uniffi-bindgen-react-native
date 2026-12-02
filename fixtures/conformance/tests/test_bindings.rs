/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
ubrn_macros::build_conformance_testcases! {
    "tests/bindings/r01_scalars.ts" => [Napi, Wasm2, Jsi2, AsyncWasm, AsyncNapi, AsyncJsi2],
    "tests/bindings/r02_buffers.ts" => [Napi, Wasm2, Jsi2, AsyncWasm, AsyncNapi, AsyncJsi2],
    "tests/bindings/r03_errors.ts" => [Napi, Wasm2, Jsi2, AsyncWasm, AsyncNapi, AsyncJsi2],
    "tests/bindings/r04_handles.ts" => [Napi, Wasm2, Jsi2, AsyncWasm, AsyncNapi, AsyncJsi2],
    "tests/bindings/r05_vtables.ts" => [Napi, Wasm2, Jsi2, AsyncWasm, AsyncNapi, AsyncJsi2],
    "tests/bindings/r08_async_calls.ts" => [Napi, Wasm2, Jsi2, AsyncWasm, AsyncNapi, AsyncJsi2],
    "tests/bindings/r09_cancel.ts" => [Napi, Wasm2, Jsi2, AsyncWasm, AsyncNapi, AsyncJsi2],
    "tests/bindings/r10_threads.ts" => [Napi, Wasm2, Jsi2, AsyncWasm, AsyncNapi, AsyncJsi2],
    "tests/bindings/r12_finalizers.ts" => [Napi, Wasm2, Jsi2, AsyncWasm, AsyncNapi, AsyncJsi2],
    "tests/bindings/r13_close.ts" => [Napi, Wasm2, Jsi2, AsyncWasm, AsyncNapi, AsyncJsi2],
}

// A suite that cannot fail proves nothing, so each flavour runs a script
// whose only case fails, and expects the run to fail.
mod selftest {
    const SCRIPT: &str = concat!(
        std::env!("CARGO_MANIFEST_DIR"),
        "/tests/bindings/r00_selftest.ts"
    );

    // The summary shows the case ran and failed: a script that never got as
    // far as its case would also exit non-zero.
    fn assert_the_case_failed_the_run(result: Result<(), String>) {
        let e = result.expect_err("a failing case should fail the run");
        assert!(e.contains("exited"), "{e}");
        assert!(e.contains("rung 0: 0 passed, 1 failed"), "{e}");
    }

    // One module per flavour, so `cargo test -- <flavour>::` runs its selftest.
    macro_rules! selftests {
        ($($flavour:ident),*) => {$(
            mod $flavour {
                #[test]
                fn a_failing_case_fails_the_run() {
                    super::assert_the_case_failed_the_run(
                        ::ubrn_fixture_testing::$flavour::try_run_conformance(
                            std::env!("CARGO_PKG_NAME"),
                            super::SCRIPT,
                            std::env!("CARGO_TARGET_TMPDIR"),
                        ),
                    );
                }
            }
        )*};
    }

    selftests!(napi, wasm2, jsi2, async_wasm, async_napi, async_jsi2);
}
