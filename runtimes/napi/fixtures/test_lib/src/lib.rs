/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
use std::collections::{BTreeMap, BTreeSet};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[repr(C)]
pub struct RustBuffer {
    pub capacity: u64,
    pub len: u64,
    pub data: *mut u8,
}

#[repr(C)]
pub struct ForeignBytes {
    pub len: i32,
    pub data: *const u8,
}

#[repr(C)]
pub struct RustCallStatus {
    pub code: i8,
    pub error_buf: RustBuffer,
}

// --- Scalar functions ---

#[no_mangle]
pub extern "C" fn uniffi_test_fn_add(a: i32, b: i32, status: &mut RustCallStatus) -> i32 {
    status.code = 0;
    a + b
}

// --- RustBuffer helpers ---

/// Census of the `RustBuffer` allocations this fixture currently owns.
///
/// Every allocation goes through `alloc_rustbuffer` or `uniffi_test_rustbuffer_alloc`, and
/// every release goes through `free_buffer`, so these counters are exact rather than
/// approximate. Tests read them through `uniffi_test_live_buffer_count` /
/// `uniffi_test_live_buffer_bytes` to assert buffer ownership directly.
///
/// This exists because RSS sampling cannot do the job: V8 moves its own heap reservation by
/// megabytes, which swamps a few hundred leaked bytes per call and makes such a test both
/// slow and flaky. A counter turns the same question into an exact equality.
static LIVE_BUFFERS: AtomicI64 = AtomicI64::new(0);
static LIVE_BUFFER_BYTES: AtomicI64 = AtomicI64::new(0);

fn free_buffer(buf: RustBuffer) {
    if !buf.data.is_null() && buf.capacity > 0 {
        LIVE_BUFFERS.fetch_sub(1, Ordering::Relaxed);
        LIVE_BUFFER_BYTES.fetch_sub(buf.capacity as i64, Ordering::Relaxed);
        let layout = std::alloc::Layout::from_size_align(buf.capacity as usize, 1).unwrap();
        unsafe { std::alloc::dealloc(buf.data, layout) };
    }
}

fn alloc_rustbuffer(data: &[u8]) -> RustBuffer {
    let len = data.len();
    if len == 0 {
        return RustBuffer {
            capacity: 0,
            len: 0,
            data: ptr::null_mut(),
        };
    }
    let layout = std::alloc::Layout::from_size_align(len, 1).unwrap();
    let ptr = unsafe {
        let ptr = std::alloc::alloc(layout);
        ptr::copy_nonoverlapping(data.as_ptr(), ptr, len);
        ptr
    };
    LIVE_BUFFERS.fetch_add(1, Ordering::Relaxed);
    LIVE_BUFFER_BYTES.fetch_add(len as i64, Ordering::Relaxed);
    RustBuffer {
        capacity: len as u64,
        len: len as u64,
        data: ptr,
    }
}

fn new_cb_status() -> RustCallStatus {
    RustCallStatus {
        code: 0,
        error_buf: RustBuffer {
            capacity: 0,
            len: 0,
            data: ptr::null_mut(),
        },
    }
}

// --- RustBuffer management ---

#[no_mangle]
pub extern "C" fn uniffi_test_rustbuffer_alloc(
    size: u64,
    status: &mut RustCallStatus,
) -> RustBuffer {
    status.code = 0;
    if size == 0 {
        return RustBuffer {
            capacity: 0,
            len: 0,
            data: ptr::null_mut(),
        };
    }
    let layout = std::alloc::Layout::from_size_align(size as usize, 1).unwrap();
    let data = unsafe { std::alloc::alloc_zeroed(layout) };
    LIVE_BUFFERS.fetch_add(1, Ordering::Relaxed);
    LIVE_BUFFER_BYTES.fetch_add(size as i64, Ordering::Relaxed);
    RustBuffer {
        capacity: size,
        len: 0,
        data,
    }
}

/// Number of `RustBuffer` allocations the fixture currently owns. See [`LIVE_BUFFERS`].
#[no_mangle]
pub extern "C" fn uniffi_test_live_buffer_count(status: &mut RustCallStatus) -> i32 {
    status.code = 0;
    LIVE_BUFFERS.load(Ordering::Relaxed) as i32
}

/// Total bytes across the allocations the fixture currently owns. See [`LIVE_BUFFERS`].
#[no_mangle]
pub extern "C" fn uniffi_test_live_buffer_bytes(status: &mut RustCallStatus) -> i64 {
    status.code = 0;
    LIVE_BUFFER_BYTES.load(Ordering::Relaxed)
}

#[no_mangle]
pub extern "C" fn uniffi_test_rustbuffer_free(buf: RustBuffer, status: &mut RustCallStatus) {
    status.code = 0;
    free_buffer(buf);
}

#[no_mangle]
pub extern "C" fn uniffi_test_rustbuffer_from_bytes(
    bytes: ForeignBytes,
    status: &mut RustCallStatus,
) -> RustBuffer {
    status.code = 0;
    if bytes.len == 0 || bytes.data.is_null() {
        return RustBuffer {
            capacity: 0,
            len: 0,
            data: ptr::null_mut(),
        };
    }
    let slice = unsafe { std::slice::from_raw_parts(bytes.data, bytes.len as usize) };
    alloc_rustbuffer(slice)
}

// --- RustBuffer echo (takes buffer, returns same bytes) ---

#[no_mangle]
pub extern "C" fn uniffi_test_fn_echo_buffer(
    buf: RustBuffer,
    status: &mut RustCallStatus,
) -> RustBuffer {
    status.code = 0;
    let len = buf.len as usize;
    if len == 0 || buf.data.is_null() {
        return RustBuffer {
            capacity: 0,
            len: 0,
            data: ptr::null_mut(),
        };
    }
    let slice = unsafe { std::slice::from_raw_parts(buf.data, len) };
    let new_buf = alloc_rustbuffer(slice);
    free_buffer(buf);
    new_buf
}

// --- RustBuffer utility functions ---

#[no_mangle]
pub extern "C" fn uniffi_test_fn_buffer_len(buf: RustBuffer, status: &mut RustCallStatus) -> u32 {
    status.code = 0;
    let len = buf.len as u32;
    free_buffer(buf);
    len
}

#[no_mangle]
pub extern "C" fn uniffi_test_fn_make_buffer(
    value: u8,
    count: u32,
    status: &mut RustCallStatus,
) -> RustBuffer {
    status.code = 0;
    let data = vec![value; count as usize];
    alloc_rustbuffer(&data)
}

// --- Error-producing function ---

#[no_mangle]
pub extern "C" fn uniffi_test_fn_error(status: &mut RustCallStatus) -> i32 {
    status.code = 2; // CALL_UNEXPECTED_ERROR
    status.error_buf = alloc_rustbuffer(b"something went wrong");
    0
}

// --- Callback test: calls a function pointer ---

pub type SimpleCallback = extern "C" fn(u64, i8);

#[no_mangle]
pub extern "C" fn uniffi_test_fn_call_callback(
    cb: SimpleCallback,
    handle: u64,
    value: i8,
    status: &mut RustCallStatus,
) {
    status.code = 0;
    cb(handle, value);
}

// --- Callback with RustBuffer arg ---

pub type BufferCallback = extern "C" fn(u64, RustBuffer);

#[no_mangle]
pub extern "C" fn uniffi_test_fn_call_callback_with_buffer(
    cb: BufferCallback,
    handle: u64,
    status: &mut RustCallStatus,
) {
    status.code = 0;
    // Callback takes ownership of the buffer — do NOT free here
    cb(handle, alloc_rustbuffer(&[0xDE, 0xAD, 0xBE, 0xEF]));
}

// --- Callback from another thread ---

#[no_mangle]
pub extern "C" fn uniffi_test_fn_call_callback_from_thread(
    cb: SimpleCallback,
    handle: u64,
    value: i8,
    status: &mut RustCallStatus,
) {
    status.code = 0;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(10));
        cb(handle, value);
    });
}

// --- VTable test ---

#[repr(C)]
pub struct TestVTable {
    pub get_value: extern "C" fn(u64, &mut RustCallStatus) -> i32,
    pub free: extern "C" fn(u64, &mut RustCallStatus),
}

static STORED_VTABLE: Mutex<Option<TestVTable>> = Mutex::new(None);

#[no_mangle]
pub extern "C" fn uniffi_test_fn_init_vtable(vtable: &TestVTable, status: &mut RustCallStatus) {
    status.code = 0;
    *STORED_VTABLE.lock().unwrap() = Some(TestVTable {
        get_value: vtable.get_value,
        free: vtable.free,
    });
}

#[no_mangle]
pub extern "C" fn uniffi_test_fn_use_vtable(handle: u64, status: &mut RustCallStatus) -> i32 {
    status.code = 0;
    let guard = STORED_VTABLE.lock().unwrap();
    if let Some(vtable) = guard.as_ref() {
        let mut cb_status = new_cb_status();
        (vtable.get_value)(handle, &mut cb_status)
    } else {
        -1
    }
}

// --- Cross-thread callback with RustBuffer ---

#[no_mangle]
pub extern "C" fn uniffi_test_fn_call_callback_with_buffer_from_thread(
    cb: BufferCallback,
    handle: u64,
    status: &mut RustCallStatus,
) {
    status.code = 0;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(10));
        cb(handle, alloc_rustbuffer(&[0xCA, 0xFE, 0xBA, 0xBE]));
    });
}

// --- Callback that RETURNS a RustBuffer ---
//
// Mirrors uniffi's contract for a callback interface method returning a non-string
// type: the foreign side lowers its return value into a `RustBuffer` and Rust, as
// the caller, takes ownership and frees it. This is the path where a lowered value
// used to be orphaned — the runtime copied the foreign buffer instead of adopting
// it, and nothing ever freed the original.
pub type BufferReturningCallback = extern "C" fn(u64, &mut RustCallStatus) -> RustBuffer;

#[no_mangle]
pub extern "C" fn uniffi_test_fn_call_buffer_returning_callback(
    cb: BufferReturningCallback,
    handle: u64,
    status: &mut RustCallStatus,
) -> u32 {
    status.code = 0;
    let mut cb_status = new_cb_status();
    let rb = cb(handle, &mut cb_status);
    let len = rb.len as u32;
    // Rust owns what the callback returned.
    free_buffer(rb);
    len
}

// A callback that fails reports its error in `RustCallStatus.error_buf`, which Rust then
// owns and frees, as uniffi's generated code does. Generated JS lowers the error through
// `rustbuffer_alloc`, so the runtime must adopt that view or orphan it.
pub type ErroringCallback = extern "C" fn(u64, &mut RustCallStatus) -> u32;

/// The callback's error length after freeing it, or -1 if it reported no error.
fn take_callback_error(cb_status: RustCallStatus) -> i32 {
    if cb_status.code == 0 {
        return -1;
    }
    let len = cb_status.error_buf.len as i32;
    free_buffer(cb_status.error_buf);
    len
}

#[no_mangle]
pub extern "C" fn uniffi_test_fn_call_erroring_callback(
    cb: ErroringCallback,
    status: &mut RustCallStatus,
) -> i32 {
    status.code = 0;
    let mut cb_status = new_cb_status();
    cb(1, &mut cb_status);
    take_callback_error(cb_status)
}

// --- Futures ---
//
// A hand-written UniFFI future ABI over this fixture's allocator, so async tests can count
// live futures and buffers exactly. Results are kept as bytes until `complete`, which is the
// only place a future allocates a `RustBuffer`.

pub type RustFutureContinuation = extern "C" fn(u64, i8);

const POLL_READY: i8 = 0;
const POLL_MAYBE_READY: i8 = 1;

const CALL_ERROR: i8 = 1;
const CALL_UNEXPECTED_ERROR: i8 = 2;
const CALL_CANCELLED: i8 = 3;

enum Outcome {
    U32(u32),
    Bytes(Vec<u8>),
    Error(Vec<u8>),
}

/// How a pending future is woken. Spawned by its first pending poll.
enum Waker {
    FromThread { value: u32, delay_ms: u32 },
    UnderLock,
}

struct FutureState {
    outcome: Option<Outcome>,
    cancelled: bool,
    continuation: Option<(RustFutureContinuation, u64)>,
    waker: Option<Waker>,
    /// Polls left that wake the future from inside `poll` before it reads as ready.
    self_wakes: u32,
}

struct TestFuture {
    state: Mutex<FutureState>,
}

impl TestFuture {
    /// Sets the outcome, then takes the stored continuation and calls it, as UniFFI's
    /// scheduler does: a later `cancel` has nothing to fire.
    fn wake(&self, outcome: Outcome) {
        let continuation = {
            let mut state = self.state.lock().unwrap();
            state.outcome = Some(outcome);
            state.continuation.take()
        };
        if let Some((cb, data)) = continuation {
            cb(data, POLL_MAYBE_READY);
        }
    }
}

/// Every future started and not yet freed. Handles are the keys, from 1.
static FUTURES: Mutex<BTreeMap<u64, Arc<TestFuture>>> = Mutex::new(BTreeMap::new());
static NEXT_FUTURE: AtomicU64 = AtomicU64::new(1);

/// Stands in for UniFFI's scheduler lock: the under-lock waker holds it across its
/// continuation call, and `cancel` takes it, as UniFFI's `cancel` takes the scheduler lock.
static WAKE_LOCK: Mutex<()> = Mutex::new(());
static WAKER_ENTERED: AtomicBool = AtomicBool::new(false);

/// Handles `cancel` was given after they were freed. A set, not a count, because tests
/// share this library and run at once; handles are never reused, so each is one call's.
static CANCELLED_AFTER_FREE: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

fn start_future(outcome: Option<Outcome>, waker: Option<Waker>) -> u64 {
    start_future_with(FutureState {
        outcome,
        cancelled: false,
        continuation: None,
        waker,
        self_wakes: 0,
    })
}

fn start_future_with(state: FutureState) -> u64 {
    let handle = NEXT_FUTURE.fetch_add(1, Ordering::Relaxed);
    let future = Arc::new(TestFuture {
        state: Mutex::new(state),
    });
    FUTURES.lock().unwrap().insert(handle, future);
    handle
}

fn find_future(handle: u64) -> Option<Arc<TestFuture>> {
    FUTURES.lock().unwrap().get(&handle).cloned()
}

fn spawn_waker(future: Arc<TestFuture>, waker: Waker) {
    std::thread::spawn(move || match waker {
        Waker::FromThread { value, delay_ms } => {
            std::thread::sleep(Duration::from_millis(delay_ms.into()));
            future.wake(Outcome::U32(value));
        }
        Waker::UnderLock => {
            let _wake = WAKE_LOCK.lock().unwrap();
            WAKER_ENTERED.store(true, Ordering::SeqCst);
            future.wake(Outcome::U32(1));
        }
    });
}

/// Takes the outcome for a `complete`, writing a cancelled or erroring one to `status`.
fn take_outcome(handle: u64, status: &mut RustCallStatus) -> Option<Outcome> {
    status.code = 0;
    let Some(future) = find_future(handle) else {
        status.code = CALL_UNEXPECTED_ERROR;
        return None;
    };
    let mut state = future.state.lock().unwrap();
    // Not ready, or already completed, reads as cancelled, as it does in UniFFI.
    let outcome = if state.cancelled {
        None
    } else {
        state.outcome.take()
    };
    match outcome {
        None => {
            status.code = CALL_CANCELLED;
            None
        }
        Some(Outcome::Error(bytes)) => {
            status.code = CALL_ERROR;
            status.error_buf = alloc_rustbuffer(&bytes);
            None
        }
        ok => ok,
    }
}

#[no_mangle]
pub extern "C" fn uniffi_test_fn_future_u32(value: u32) -> u64 {
    start_future(Some(Outcome::U32(value)), None)
}

/// Ready with `len` bytes, byte `i` being `i as u8`.
#[no_mangle]
pub extern "C" fn uniffi_test_fn_future_buffer(len: u32) -> u64 {
    let bytes = (0..len).map(|i| i as u8).collect();
    start_future(Some(Outcome::Bytes(bytes)), None)
}

#[no_mangle]
pub extern "C" fn uniffi_test_fn_future_error() -> u64 {
    start_future(Some(Outcome::Error(vec![1, 2, 3])), None)
}

/// Pending until a thread, spawned by the first pending poll, sleeps and then wakes it.
#[no_mangle]
pub extern "C" fn uniffi_test_fn_future_from_thread(value: u32, delay_ms: u32) -> u64 {
    start_future(None, Some(Waker::FromThread { value, delay_ms }))
}

/// Pending until cancelled.
#[no_mangle]
pub extern "C" fn uniffi_test_fn_future_parked() -> u64 {
    start_future(None, None)
}

/// Pending until a thread, spawned by the first pending poll, wakes it while holding
/// `WAKE_LOCK`.
#[no_mangle]
pub extern "C" fn uniffi_test_fn_future_wake_under_lock() -> u64 {
    WAKER_ENTERED.store(false, Ordering::SeqCst);
    start_future(None, Some(Waker::UnderLock))
}

/// Wakes itself from inside each of its first `times` polls, then is ready with `times`.
#[no_mangle]
pub extern "C" fn uniffi_test_fn_future_yield(times: u32) -> u64 {
    start_future_with(FutureState {
        outcome: Some(Outcome::U32(times)),
        cancelled: false,
        continuation: None,
        waker: None,
        self_wakes: times,
    })
}

#[no_mangle]
pub extern "C" fn uniffi_test_rust_future_poll(handle: u64, cb: RustFutureContinuation, data: u64) {
    // An unknown handle reads as ready, so the caller's `complete` reports it.
    let Some(future) = find_future(handle) else {
        return cb(data, POLL_READY);
    };
    let mut state = future.state.lock().unwrap();
    if state.cancelled || (state.self_wakes == 0 && state.outcome.is_some()) {
        drop(state);
        return cb(data, POLL_READY);
    }
    if state.self_wakes > 0 {
        state.self_wakes -= 1;
        drop(state);
        return cb(data, POLL_MAYBE_READY);
    }
    state.continuation = Some((cb, data));
    let waker = state.waker.take();
    drop(state);
    if let Some(waker) = waker {
        spawn_waker(future, waker);
    }
}

#[no_mangle]
pub extern "C" fn uniffi_test_rust_future_cancel(handle: u64) {
    let _wake = WAKE_LOCK.lock().unwrap();
    let Some(future) = find_future(handle) else {
        CANCELLED_AFTER_FREE.lock().unwrap().insert(handle);
        return;
    };
    let continuation = {
        let mut state = future.state.lock().unwrap();
        state.cancelled = true;
        state.continuation.take()
    };
    if let Some((cb, data)) = continuation {
        cb(data, POLL_READY);
    }
}

#[no_mangle]
pub extern "C" fn uniffi_test_rust_future_complete_u32(
    handle: u64,
    status: &mut RustCallStatus,
) -> u32 {
    match take_outcome(handle, status) {
        Some(Outcome::U32(value)) => value,
        Some(_) => {
            status.code = CALL_UNEXPECTED_ERROR;
            0
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "C" fn uniffi_test_rust_future_complete_rust_buffer(
    handle: u64,
    status: &mut RustCallStatus,
) -> RustBuffer {
    match take_outcome(handle, status) {
        Some(Outcome::Bytes(bytes)) => alloc_rustbuffer(&bytes),
        Some(_) => {
            status.code = CALL_UNEXPECTED_ERROR;
            alloc_rustbuffer(&[])
        }
        None => alloc_rustbuffer(&[]),
    }
}

#[no_mangle]
pub extern "C" fn uniffi_test_rust_future_free(handle: u64) {
    FUTURES.lock().unwrap().remove(&handle);
}

/// Number of futures started and not yet freed.
#[no_mangle]
pub extern "C" fn uniffi_test_live_future_count(status: &mut RustCallStatus) -> i32 {
    status.code = 0;
    FUTURES.lock().unwrap().len() as i32
}

/// 1 while `handle` is started and not freed. Tests sharing this library assert on their
/// own future with this, since the live count includes everyone else's.
#[no_mangle]
pub extern "C" fn uniffi_test_future_is_live(handle: u64, status: &mut RustCallStatus) -> i8 {
    status.code = 0;
    FUTURES.lock().unwrap().contains_key(&handle) as i8
}

/// 1 if `cancel` reached `handle` after it was freed: in UniFFI, a use-after-free.
#[no_mangle]
pub extern "C" fn uniffi_test_future_cancelled_after_free(
    handle: u64,
    status: &mut RustCallStatus,
) -> i8 {
    status.code = 0;
    CANCELLED_AFTER_FREE.lock().unwrap().contains(&handle) as i8
}

/// 1 once the under-lock waker holds `WAKE_LOCK`.
#[no_mangle]
pub extern "C" fn uniffi_test_fn_waker_entered(status: &mut RustCallStatus) -> i8 {
    status.code = 0;
    WAKER_ENTERED.load(Ordering::SeqCst) as i8
}
