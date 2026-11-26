/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! Drives napi's test library's futures through the C ABI, with a fake host in
//! Rust standing in for the C++ shim: `schedule` queues, and the test thread
//! plays the JS thread by running what was queued.

mod common;
use common::{fixture_cdylib_for, TAG_HANDLE, TAG_UINT32};

use std::collections::VecDeque;
use std::ffi::{c_void, CStr, CString};
use std::os::raw::c_char;
use std::sync::Mutex;

use uniffi_runtime_core::ffi_c_types::RustCallStatusC;
use uniffi_runtime_core::{FutureTaskFn, FUTURE_COMPLETED};
use uniffi_runtime_jsi::{
    ubrn_jsi_call, ubrn_jsi_disarm, ubrn_jsi_free, ubrn_jsi_future_cancel, ubrn_jsi_future_drive,
    ubrn_jsi_futures_in_flight, ubrn_jsi_register, UbrnAsyncFunctionSpec, UbrnFunctionSpec,
    UbrnFutureHost, UbrnJsiModule, UbrnModuleSpec,
};

/// What `on_complete` was given, copied out before it returned.
struct Completion {
    call_data: usize,
    outcome: u8,
    code: i8,
    ret: Vec<u8>,
}

#[derive(Default)]
struct FakeHost {
    tasks: Mutex<VecDeque<(FutureTaskFn, usize)>>,
    completions: Mutex<Vec<Completion>>,
}

extern "C" fn fake_schedule(task: FutureTaskFn, task_data: *mut c_void, host_data: *const c_void) {
    // SAFETY: every host_data these tests pass is a leaked `FakeHost`.
    let host = unsafe { &*(host_data as *const FakeHost) };
    host.tasks
        .lock()
        .unwrap()
        .push_back((task, task_data as usize));
}

extern "C" fn fake_complete(
    call_data: *mut c_void,
    outcome: u8,
    status: *const RustCallStatusC,
    ret: *const u8,
    ret_len: usize,
    host_data: *const c_void,
) {
    // SAFETY: as in `fake_schedule`.
    let host = unsafe { &*(host_data as *const FakeHost) };
    // SAFETY: a non-null status points at the complete export's status for the
    // length of this call.
    let code = unsafe { status.as_ref() }.map_or(-1, |s| s.code);
    let ret = if ret.is_null() {
        vec![]
    } else {
        // SAFETY: a non-null ret holds ret_len bytes for the length of this call.
        unsafe { std::slice::from_raw_parts(ret, ret_len) }.to_vec()
    };
    host.completions.lock().unwrap().push(Completion {
        call_data: call_data as usize,
        outcome,
        code,
        ret,
    });
}

impl FakeHost {
    /// Leaked, because a wake from another thread may schedule after a failing
    /// test has returned.
    fn new() -> &'static FakeHost {
        Box::leak(Box::default())
    }

    fn host(&'static self) -> UbrnFutureHost {
        UbrnFutureHost {
            schedule: Some(fake_schedule),
            on_complete: Some(fake_complete),
            host_data: self as *const FakeHost as *const c_void,
        }
    }

    fn queued(&self) -> usize {
        self.tasks.lock().unwrap().len()
    }

    fn completed(&self) -> usize {
        self.completions.lock().unwrap().len()
    }

    /// Runs tasks, including those they queue, until none is left. Each runs
    /// outside the queue's lock, since it may schedule another.
    fn run_all(&self) {
        loop {
            let next = self.tasks.lock().unwrap().pop_front();
            let Some((task, data)) = next else { return };
            task(data as *mut c_void);
        }
    }

    fn only_completion(&self) -> Completion {
        let mut completions = self.completions.lock().unwrap();
        assert_eq!(completions.len(), 1, "exactly one completion");
        completions.pop().unwrap()
    }
}

const CALL_DATA: usize = 0x5eed;

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

/// The start functions these tests drive, with their `u32` argument counts.
/// Each future completes with a `u32`.
const STARTS: [(&str, usize); 3] = [
    ("uniffi_test_fn_future_u32", 1),
    ("uniffi_test_fn_future_from_thread", 2),
    ("uniffi_test_fn_future_parked", 0),
];

/// Registers napi's test library with each of `STARTS` in the function table
/// and, for each of `async_starts`, an async function spec. A start in
/// `async_starts` but not in `STARTS` is declared async without being a
/// function, which registration must refuse. Returns the module, or the
/// error registration wrote.
fn register(async_starts: &[&str]) -> Result<*mut UbrnJsiModule, String> {
    let lib = c(&fixture_cdylib_for(
        "uniffi-napi-test-lib",
        "uniffi_napi_test_lib",
    ));
    let alloc = c("uniffi_test_rustbuffer_alloc");
    let free = c("uniffi_test_rustbuffer_free");
    let from_bytes = c("uniffi_test_rustbuffer_from_bytes");
    let u32_tag = c(TAG_UINT32);
    let handle_tag = c(TAG_HANDLE);
    let arg_tags = [u32_tag.as_ptr(), u32_tag.as_ptr()];

    let start_names: Vec<CString> = STARTS.iter().map(|(name, _)| c(name)).collect();
    let fn_specs: Vec<UbrnFunctionSpec> = STARTS
        .iter()
        .zip(&start_names)
        .map(|((_, n_args), name)| UbrnFunctionSpec {
            name: name.as_ptr(),
            arg_tag_names: arg_tags.as_ptr(),
            n_args: *n_args,
            arg_type_names: std::ptr::null(),
            ret_tag_name: handle_tag.as_ptr(),
            has_rust_call_status: 0,
        })
        .collect();

    let poll = c("uniffi_test_rust_future_poll");
    let cancel = c("uniffi_test_rust_future_cancel");
    let complete = c("uniffi_test_rust_future_complete_u32");
    let free_future = c("uniffi_test_rust_future_free");
    let async_names: Vec<CString> = async_starts.iter().map(|name| c(name)).collect();
    let async_specs: Vec<UbrnAsyncFunctionSpec> = async_names
        .iter()
        .map(|start| UbrnAsyncFunctionSpec {
            start: start.as_ptr(),
            poll: poll.as_ptr(),
            cancel: cancel.as_ptr(),
            complete: complete.as_ptr(),
            free: free_future.as_ptr(),
            ret_tag_name: u32_tag.as_ptr(),
        })
        .collect();

    let spec = UbrnModuleSpec {
        rustbuffer_alloc: alloc.as_ptr(),
        rustbuffer_free: free.as_ptr(),
        rustbuffer_from_bytes: from_bytes.as_ptr(),
        functions: fn_specs.as_ptr(),
        n_functions: fn_specs.len(),
        callbacks: std::ptr::null(),
        n_callbacks: 0,
        structs: std::ptr::null(),
        n_structs: 0,
        async_functions: async_specs.as_ptr(),
        n_async_functions: async_specs.len(),
    };
    let mut err = [0 as c_char; 256];
    // SAFETY: every pointer in `spec` is a live CString or Vec for this call,
    // and `err` is writable for its length.
    let m = unsafe { ubrn_jsi_register(lib.as_ptr(), &spec, err.as_mut_ptr(), err.len()) };
    if m.is_null() {
        // SAFETY: register NUL-terminates what it writes into `err`.
        Err(unsafe { CStr::from_ptr(err.as_ptr()) }
            .to_string_lossy()
            .into_owned())
    } else {
        Ok(m)
    }
}

/// Registers every start in `STARTS` as async.
fn register_all() -> *mut UbrnJsiModule {
    let starts: Vec<&str> = STARTS.iter().map(|(name, _)| *name).collect();
    register(&starts).expect("register")
}

/// Calls a start export through the C ABI, as the shim does before driving,
/// and returns the future's handle.
fn start(m: *mut UbrnJsiModule, start_fn: &str, args: &[u32]) -> u64 {
    let name = c(start_fn);
    let arg_ptrs: Vec<*const u8> = args.iter().map(|a| a as *const u32 as *const u8).collect();
    let arg_sizes: Vec<usize> = args.iter().map(|_| size_of::<u32>()).collect();
    let mut out = [0u8; 8];
    // SAFETY: `m` is live; `name` is a live CString; `arg_ptrs` and
    // `arg_sizes` hold `args.len()` entries, each pointing at a live `u32`;
    // `out` is writable for its length.
    let rc = unsafe {
        ubrn_jsi_call(
            m,
            name.as_ptr(),
            arg_ptrs.as_ptr(),
            arg_sizes.as_ptr(),
            args.len(),
            std::ptr::null_mut(),
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(rc, 0, "start {start_fn}");
    u64::from_ne_bytes(out)
}

/// Calls a future export that takes the future's handle and returns nothing.
fn call_with_handle(m: *mut UbrnJsiModule, export: &str, handle: u64) {
    let name = c(export);
    let arg_ptrs = [&handle as *const u64 as *const u8];
    let arg_sizes = [size_of::<u64>()];
    // SAFETY: `m` is live; `name` is a live CString; the one argument points
    // at a live `u64`; nothing is written back.
    let rc = unsafe {
        ubrn_jsi_call(
            m,
            name.as_ptr(),
            arg_ptrs.as_ptr(),
            arg_sizes.as_ptr(),
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    assert_eq!(rc, 0, "call {export}");
}

/// Drives `start_fn`'s future with `host`, returning the call id, or 0 and
/// the error written.
fn drive(
    m: *mut UbrnJsiModule,
    start_fn: &str,
    rust_future: u64,
    host: *const UbrnFutureHost,
) -> (u64, String) {
    let name = c(start_fn);
    let mut err = [0 as c_char; 256];
    // SAFETY: `m` is live, `name` a live CString, `host` null or a live
    // `UbrnFutureHost`, and `err` writable for its length.
    let id = unsafe {
        ubrn_jsi_future_drive(
            m,
            name.as_ptr(),
            rust_future,
            host,
            CALL_DATA as *mut c_void,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    // SAFETY: `err` was zeroed, and drive NUL-terminates whatever it writes.
    let msg = unsafe { CStr::from_ptr(err.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    (id, msg)
}

fn in_flight(m: *mut UbrnJsiModule) -> u64 {
    // SAFETY: `m` is a live module.
    unsafe { ubrn_jsi_futures_in_flight(m) }
}

fn free(m: *mut UbrnJsiModule) {
    // SAFETY: `m` came from register and is freed once.
    unsafe { ubrn_jsi_free(m) };
}

#[test]
fn a_future_driven_through_the_c_abi_completes() {
    let m = register_all();
    let host = FakeHost::new();
    let handle = start(m, "uniffi_test_fn_future_u32", &[7]);
    let (id, err) = drive(m, "uniffi_test_fn_future_u32", handle, &host.host());
    assert_ne!(id, 0, "drive failed: {err}");
    assert_eq!(host.completed(), 0, "drive must not complete");
    assert_eq!(in_flight(m), 1);

    host.run_all();
    let c = host.only_completion();
    assert_eq!(c.call_data, CALL_DATA);
    assert_eq!(c.outcome, FUTURE_COMPLETED);
    assert_eq!(c.code, 0);
    assert_eq!(c.ret, 7u32.to_ne_bytes());
    assert_eq!(in_flight(m), 0);
    free(m);
}

#[test]
fn cancel_through_the_c_abi_completes_as_cancelled() {
    let m = register_all();
    let host = FakeHost::new();
    let handle = start(m, "uniffi_test_fn_future_parked", &[]);
    let (id, err) = drive(m, "uniffi_test_fn_future_parked", handle, &host.host());
    assert_ne!(id, 0, "drive failed: {err}");
    assert_eq!(host.queued(), 0, "parked until cancelled");

    // SAFETY: `m` is a live module.
    unsafe { ubrn_jsi_future_cancel(m, id) };
    host.run_all();
    let c = host.only_completion();
    assert_eq!(c.outcome, FUTURE_COMPLETED);
    assert_eq!(c.code, 3, "CALL_CANCELLED");
    assert_eq!(in_flight(m), 0);
    free(m);
}

#[test]
fn disarm_before_a_wake_reports_nothing() {
    let m = register_all();
    // The same library registered again, to reach the future once `m` is
    // disarmed.
    let probe = register_all();
    let host = FakeHost::new();
    let handle = start(m, "uniffi_test_fn_future_parked", &[]);
    let (id, err) = drive(m, "uniffi_test_fn_future_parked", handle, &host.host());
    assert_ne!(id, 0, "drive failed: {err}");

    // SAFETY: `m` is a live module.
    unsafe { ubrn_jsi_disarm(m) };
    // The library's cancel export calls the continuation the first poll left
    // with the future, so the wake lands here, after the disarm, and not when
    // a timer says.
    call_with_handle(probe, "uniffi_test_rust_future_cancel", handle);
    assert_eq!(host.queued(), 0, "the late wake schedules nothing");
    host.run_all();
    assert_eq!(host.completed(), 0, "a disarmed call is never reported");
    assert_eq!(in_flight(m), 0);
    free(m);
    free(probe);
}

#[test]
fn drive_with_an_unknown_start_function_returns_zero_and_says_why() {
    let m = register_all();
    let host = FakeHost::new();
    let (id, err) = drive(m, "uniffi_test_fn_not_async", 0, &host.host());
    assert_eq!(id, 0);
    assert!(
        err.contains("uniffi_test_fn_not_async"),
        "error was {err:?}"
    );
    assert_eq!(host.queued(), 0);
    assert_eq!(in_flight(m), 0);
    free(m);
}

#[test]
fn drive_with_a_null_hook_returns_zero_and_says_why() {
    let m = register_all();
    let fake = FakeHost::new();
    let start_fn = "uniffi_test_fn_future_parked";

    let no_complete = UbrnFutureHost {
        on_complete: None,
        ..fake.host()
    };
    let (id, err) = drive(m, start_fn, 0, &no_complete);
    assert_eq!(id, 0);
    assert!(err.contains("on_complete"), "error was {err:?}");

    let no_schedule = UbrnFutureHost {
        schedule: None,
        ..fake.host()
    };
    let (id, err) = drive(m, start_fn, 0, &no_schedule);
    assert_eq!(id, 0);
    assert!(err.contains("schedule"), "error was {err:?}");

    let (id, err) = drive(m, start_fn, 0, std::ptr::null());
    assert_eq!(id, 0);
    assert!(err.contains("host"), "error was {err:?}");

    assert_eq!(fake.queued(), 0);
    assert_eq!(in_flight(m), 0);
    free(m);
}

#[test]
fn registration_rejects_an_async_function_missing_from_functions() {
    let err = register(&["uniffi_test_fn_future_yield"]).expect_err("register must fail");
    assert!(
        err.contains("uniffi_test_fn_future_yield"),
        "error was {err:?}"
    );
}
