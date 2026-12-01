/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! Shared scaffolding for this crate's unit tests. Several modules load the same
//! `hello-world` fixture cdylib; the build and the path convention live here so
//! a change to either is made once. The future driver's tests load napi's
//! hand-written test library instead, for its future exports.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use crate::module::Module;
use crate::spec::{CallbackDef, FunctionDef, ModuleSpec, RustBufferSymbols, StructDef};
use crate::{AbortCallbacksFn, AsyncFunctionDef, FfiTypeDesc};

/// No-op abort-callbacks hook: these tests never register frontend callbacks.
pub(crate) extern "C" fn noop_abort_callbacks(_user_data: *const c_void) {}

/// Abort-callbacks hook that counts its own invocations into the `AtomicUsize`
/// `user_data` points at, so a test can assert how many times abort actually
/// ran rather than only that some `Result` came back `Ok`.
pub(crate) extern "C" fn counting_abort_callbacks(user_data: *const c_void) {
    // SAFETY: every caller of `test_module_with_counting_abort` passes the
    // `user_data` pointer straight from the `Box::leak`'d `AtomicUsize` it
    // hands back, and that box outlives the module (and this call) because it
    // is leaked, not owned.
    let counter = unsafe { &*(user_data as *const AtomicUsize) };
    counter.fetch_add(1, Ordering::SeqCst);
}

/// Build the `hello-world` fixture cdylib and return the path it lands at.
///
/// Cached: several test modules call this, and cargo serialises concurrent
/// builds of the same target behind a file lock, which shows up as lock-wait
/// noise in the test output.
pub(crate) fn fixture_cdylib_path() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| build_cdylib("uniffi-fixture-hello-world", "hello_world"))
        .clone()
}

/// Build napi's `uniffi-napi-test-lib` cdylib and return the path it lands at.
/// Cached for the same reason as [`fixture_cdylib_path`].
pub(crate) fn test_lib_cdylib_path() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| build_cdylib("uniffi-napi-test-lib", "uniffi_napi_test_lib"))
        .clone()
}

/// `cargo build -p {package} --lib`, then the path of the `{lib_name}` cdylib
/// it leaves in `target/debug`.
fn build_cdylib(package: &str, lib_name: &str) -> PathBuf {
    let status = Command::new(env!("CARGO"))
        .args(["build", "-p", package, "--lib"])
        .status()
        .expect("cargo build");
    assert!(status.success(), "{package} build failed");
    let ext = if cfg!(target_os = "macos") {
        "dylib"
    } else if cfg!(target_os = "windows") {
        "dll"
    } else {
        "so"
    };
    let prefix = if cfg!(target_os = "windows") {
        ""
    } else {
        "lib"
    };
    format!(
        "{}/../../target/debug/{prefix}{lib_name}.{ext}",
        env!("CARGO_MANIFEST_DIR")
    )
    .into()
}

/// Load napi's test library as a `Module` with its future start functions
/// declared async, as `runtimes/napi/tests/helpers/test-lib-futures.mjs` does,
/// plus the probes the driver's tests read.
///
/// Every call is a new `Module` over the one `dlopen`ed library, so a test's
/// `futures_in_flight` is its own, but the library's table of futures is
/// shared by every test running at once.
pub(crate) fn test_lib_module() -> Arc<Module> {
    use FfiTypeDesc::*;
    let start = |args: Vec<FfiTypeDesc>| FunctionDef {
        args,
        ret: Handle,
        has_rust_call_status: false,
    };
    let starts = [
        ("uniffi_test_fn_future_u32", vec![UInt32]),
        ("uniffi_test_fn_future_buffer", vec![UInt32]),
        ("uniffi_test_fn_future_error", vec![]),
        ("uniffi_test_fn_future_from_thread", vec![UInt32, UInt32]),
        ("uniffi_test_fn_future_parked", vec![]),
        ("uniffi_test_fn_future_yield", vec![UInt32]),
    ];
    let mut functions = HashMap::new();
    let mut async_functions = HashMap::new();
    for (name, args) in starts {
        functions.insert(name.to_string(), start(args));
        let (complete, ret) = match name {
            "uniffi_test_fn_future_buffer" | "uniffi_test_fn_future_error" => {
                ("uniffi_test_rust_future_complete_rust_buffer", RustBuffer)
            }
            _ => ("uniffi_test_rust_future_complete_u32", UInt32),
        };
        async_functions.insert(
            name.to_string(),
            AsyncFunctionDef {
                poll: "uniffi_test_rust_future_poll".to_string(),
                cancel: "uniffi_test_rust_future_cancel".to_string(),
                complete: complete.to_string(),
                free: "uniffi_test_rust_future_free".to_string(),
                ret,
            },
        );
    }
    functions.insert(
        "uniffi_test_live_future_count".to_string(),
        FunctionDef {
            args: vec![],
            ret: Int32,
            has_rust_call_status: true,
        },
    );
    for probe in [
        "uniffi_test_future_is_live",
        "uniffi_test_future_cancelled_after_free",
    ] {
        functions.insert(
            probe.to_string(),
            FunctionDef {
                args: vec![Handle],
                ret: Int8,
                has_rust_call_status: true,
            },
        );
    }
    let spec = ModuleSpec {
        rustbuffer_symbols: RustBufferSymbols {
            alloc: "uniffi_test_rustbuffer_alloc".to_string(),
            free: "uniffi_test_rustbuffer_free".to_string(),
            from_bytes: "uniffi_test_rustbuffer_from_bytes".to_string(),
        },
        functions,
        callbacks: Default::default(),
        structs: Default::default(),
        async_functions,
    };
    let abort: AbortCallbacksFn = noop_abort_callbacks;
    Module::new(&test_lib_cdylib_path(), spec, abort, std::ptr::null()).expect("module load")
}

/// The `hello-world` fixture's RustBuffer symbol names.
pub(crate) fn hello_world_rustbuffer_symbols() -> RustBufferSymbols {
    RustBufferSymbols {
        alloc: "ffi_hello_world_rustbuffer_alloc".to_string(),
        free: "ffi_hello_world_rustbuffer_free".to_string(),
        from_bytes: "ffi_hello_world_rustbuffer_from_bytes".to_string(),
    }
}

/// Load the `hello-world` fixture cdylib as a `Module` carrying `callbacks` and
/// `structs`. Enough to exercise layout, trampoline and vtable building; no
/// callback is ever invoked, so the definitions need not match anything real.
pub(crate) fn test_module(
    callbacks: HashMap<String, CallbackDef>,
    structs: HashMap<String, StructDef>,
) -> Arc<Module> {
    let spec = ModuleSpec {
        rustbuffer_symbols: hello_world_rustbuffer_symbols(),
        functions: Default::default(),
        callbacks,
        structs,
        async_functions: HashMap::new(),
    };
    let abort: AbortCallbacksFn = noop_abort_callbacks;
    Module::new(&fixture_cdylib_path(), spec, abort, std::ptr::null()).expect("module load")
}

/// Like `test_module`, but wired to `counting_abort_callbacks` instead of a
/// no-op, so a test can check the hook ran exactly as many times as expected.
/// The counter is leaked, because the hook holds a raw pointer to it and the
/// module outlives no drop of ours. The module is not: the `Arc` dies with the
/// test, leaving only the `dlopen`ed mapping, which every `Module` leaks.
pub(crate) fn test_module_with_counting_abort(
    callbacks: HashMap<String, CallbackDef>,
    structs: HashMap<String, StructDef>,
) -> (Arc<Module>, &'static AtomicUsize) {
    let counter: &'static AtomicUsize = Box::leak(Box::new(AtomicUsize::new(0)));
    let spec = ModuleSpec {
        rustbuffer_symbols: hello_world_rustbuffer_symbols(),
        functions: Default::default(),
        callbacks,
        structs,
        async_functions: HashMap::new(),
    };
    let abort: AbortCallbacksFn = counting_abort_callbacks;
    let user_data = counter as *const AtomicUsize as *const c_void;
    let m = Module::new(&fixture_cdylib_path(), spec, abort, user_data).expect("module load");
    (m, counter)
}

/// A `CallbackDef` with the given argument shape and a `Void` return.
pub(crate) fn callback_def(
    args: Vec<FfiTypeDesc>,
    has_rust_call_status: bool,
    out_return: bool,
) -> CallbackDef {
    CallbackDef {
        args,
        ret: FfiTypeDesc::Void,
        has_rust_call_status,
        out_return,
    }
}
