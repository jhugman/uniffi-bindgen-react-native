/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! The poll loop for a UniFFI future, run on a host's thread through the
//! host's own scheduler.
//!
//! A bridge starts the future, hands it to [`Module::drive_future`] with a
//! [`FutureHost`], and hears back once through `on_complete`. Between those,
//! core polls, completes and frees the future. The host only supplies a way to
//! run a task on its thread, so the loop serves any engine.
//!
//! UniFFI calls the continuation under the future's scheduler lock, and the
//! host's thread takes that lock to poll, cancel and free. So the continuation
//! only records the poll result and schedules a task; everything that calls
//! into the library or the host's `on_complete` runs in that task.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use crate::ffi_c_types::{RustBufferC, RustCallStatusC};
use crate::{return_size, slot, AsyncFunctionDef, Error, Module, Result};

/// A task core asks the host to run: `task(task_data)`, on the host's thread.
///
/// The host must run each task exactly once. `task_data` carries a strong
/// count that only the task gives back, so a task never run leaves its call
/// unsettled for good: still in core's table, still counted by
/// [`Module::futures_in_flight`], and never reported to `on_complete`.
pub type FutureTaskFn = extern "C" fn(task_data: *mut c_void);

/// Runs `task(task_data)` soon on the host's thread, and never before
/// returning. Core calls it from any thread, including from inside a poll on
/// the host's thread, so it must not block. Called on the host's thread it
/// should run the task before anything else the host would run, such as on
/// its microtask queue; from another thread it posts the task there. Each task
/// it is given must run exactly once; see [`FutureTaskFn`].
///
/// It may be called after [`Module::disarm`] or [`Module::unload`] has
/// returned: a wake from another thread that passed its checks just before
/// either can still reach `schedule` afterwards. So this function, and
/// whatever `host_data` points at, must stay valid for as long as any wake can
/// arrive, which in practice is the life of the process; see [`FutureHost`].
pub type FutureScheduleFn =
    extern "C" fn(task: FutureTaskFn, task_data: *mut c_void, host_data: *const c_void);

/// Reports a finished call; see [`Module::drive_future`] for what each
/// argument holds and who owns it afterwards.
///
/// A non-null `ret` is 8-byte aligned and `ret_len` bytes long, valid only
/// until this returns. The bridge should copy the value out rather than keep
/// the pointer.
pub type FutureCompleteFn = extern "C" fn(
    call_data: *mut c_void,
    outcome: u8,
    status: *const RustCallStatusC,
    ret: *const u8,
    ret_len: usize,
    host_data: *const c_void,
);

/// `on_complete`'s outcome when the `complete` export ran.
pub const FUTURE_COMPLETED: u8 = 0;
/// `on_complete`'s outcome when the module went away first, so core called
/// nothing more in the library for the call.
pub const FUTURE_ABANDONED: u8 = 1;

/// How core reaches a bridge's thread. `host_data` is passed back to both
/// functions and never read by core.
///
/// Both functions, and whatever `host_data` points at, must outlive every wake
/// that can arrive for a call driven with this host, which in practice means
/// the life of the process. A wake from a library thread can pass its checks
/// just before `disarm` or `unload` and then call `schedule` after they have
/// returned, and core has no way to wait for it. So a bridge leaks its host
/// state, and reaches anything teardown frees, such as an abort flag or an
/// engine's environment, only through data that teardown never frees.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FutureHost {
    pub schedule: FutureScheduleFn,
    pub on_complete: FutureCompleteFn,
    pub host_data: *const c_void,
}

const POLL_READY: i8 = 0;
const POLL_MAYBE_READY: i8 = 1;

/// Big enough for any return `return_size` gives a `complete` export: the
/// largest is a `RustBufferC`, wider than any scalar.
pub(crate) const MAX_RETURN: usize = size_of::<RustBufferC>();

/// Where `finish` keeps the `complete` export's return. Aligned so a bridge
/// that reads `ret` as a `RustBuffer` or a `u64` in place reads an aligned
/// value, which some 32-bit ARM targets require.
#[repr(C, align(8))]
struct ReturnBytes([u8; MAX_RETURN]);

/// Ids are process-wide and never reused, so a late continuation or cancel for
/// a finished call finds nothing rather than someone else's call.
static NEXT_CALL_ID: AtomicU64 = AtomicU64::new(1);

/// Every call in flight, across modules. The continuation gets only the `u64`
/// it was polled with, so this is how it finds its call.
static CALLS: LazyLock<Mutex<HashMap<u64, Arc<CallState>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Recovers a poisoned table rather than panicking: the extern "C" fns that
/// take it must not unwind, and the map is valid after any panic in a holder.
fn calls() -> MutexGuard<'static, HashMap<u64, Arc<CallState>>> {
    CALLS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Clones the call out of the table, so the lock is released before the
/// caller touches the library or the host.
fn lookup(call_id: u64) -> Option<Arc<CallState>> {
    calls().get(&call_id).cloned()
}

struct CallState {
    id: u64,
    module: Arc<Module>,
    start_fn: String,
    rust_future: u64,
    host: FutureHost,
    call_data: *mut c_void,
    /// Set by whichever path settles the call, which is then the only one to
    /// leave the table, decrement the count and report.
    settled: AtomicBool,
    /// What the last continuation said, read by the task it scheduled.
    poll_result: AtomicI8,
}

// SAFETY: the raw pointers are opaque to core: `host_data` and `call_data` are
// only handed back to the host's own functions, `schedule` from any thread
// (which its contract allows) and `on_complete` from a task on the host's
// thread. Everything else is immutable or atomic.
unsafe impl Send for CallState {}
// SAFETY: see the Send impl above; shared access only reads the immutable
// fields and the atomics.
unsafe impl Sync for CallState {}

impl CallState {
    fn def(&self) -> Result<&AsyncFunctionDef> {
        self.module
            .async_function_def(&self.start_fn)
            .ok_or_else(|| Error::UnknownFunction(self.start_fn.clone()))
    }
}

enum Settlement {
    Completed {
        status: RustCallStatusC,
        ret: ReturnBytes,
        ret_len: usize,
    },
    Abandoned,
    /// Disarm's: the host has no runtime left to report to.
    Unreported,
}

/// The only way a call ends. The first path here wins `settled`; any other
/// finds it set and returns, so a call leaves the table, the count and the
/// host's view exactly once.
fn settle(state: &CallState, settlement: Settlement) {
    if state.settled.swap(true, Ordering::AcqRel) {
        return;
    }
    // Dropped after the statement, so the table's lock is not held while the
    // last strong count of anything goes.
    let removed = calls().remove(&state.id);
    drop(removed);
    state
        .module
        .futures_in_flight
        .fetch_sub(1, Ordering::AcqRel);
    let host = state.host;
    match settlement {
        Settlement::Completed {
            status,
            ret,
            ret_len,
        } => (host.on_complete)(
            state.call_data,
            FUTURE_COMPLETED,
            &status,
            ret.0.as_ptr(),
            ret_len,
            host.host_data,
        ),
        Settlement::Abandoned => (host.on_complete)(
            state.call_data,
            FUTURE_ABANDONED,
            std::ptr::null(),
            std::ptr::null(),
            0,
            host.host_data,
        ),
        Settlement::Unreported => {}
    }
}

/// Settles every call `module` has in flight, for `unload` (`report`) and
/// `disarm` (not). Runs after the module's unloading flag is set, so nothing
/// it starts calls into the library.
///
/// Unload schedules a task per call rather than settling here, because
/// `on_complete` must run on the host's thread and this may not be it. The
/// first task to run for a call, this one or any already queued, finds the
/// module unloading and abandons it; the rest find it settled. A call that
/// `drive_future` adds after this has looked fails its first poll and
/// schedules its own task, so every call ends up with one.
///
/// Disarm settles each call where it stands, without a report, so a task
/// still queued for it finds it settled and does nothing.
pub(crate) fn abandon_calls(module: &Module, report: bool) {
    // Collected under the lock, settled or scheduled outside it.
    let mine: Vec<Arc<CallState>> = calls()
        .values()
        .filter(|state| std::ptr::eq(Arc::as_ptr(&state.module), module))
        .cloned()
        .collect();
    for state in mine {
        if report {
            schedule(state);
        } else {
            settle(&state, Settlement::Unreported);
        }
    }
}

/// Hands one strong count to the host as the task's data; `run_task` takes it
/// back. A pointer, not the id, because `*mut c_void` is 32 bits on some hosts.
/// A task the host never runs leaks its `CallState`, and leaves the call in
/// the table.
fn schedule(state: Arc<CallState>) {
    let host = state.host;
    (host.schedule)(
        run_task,
        Arc::into_raw(state) as *mut c_void,
        host.host_data,
    );
}

/// Passed to every poll. UniFFI may call it on any thread, under the future's
/// scheduler lock, so it only records and schedules.
extern "C" fn future_continuation(data: u64, poll_result: i8) {
    let Some(state) = lookup(data) else {
        return;
    };
    // An unloading module's calls end without this wake: once the flag is set,
    // unload gives each a task that abandons it and disarm settles each. So
    // the wake schedules nothing on a host that may be shutting down.
    if state.settled.load(Ordering::Acquire) || state.module.is_unloading() {
        return;
    }
    state.poll_result.store(poll_result, Ordering::Release);
    schedule(state);
}

extern "C" fn run_task(task_data: *mut c_void) {
    // SAFETY: `task_data` is the `Arc::into_raw` that `schedule` handed the
    // host, and the host runs each task once, so this takes back exactly the
    // strong count that was given.
    let state = unsafe { Arc::from_raw(task_data as *const CallState) };
    if state.settled.load(Ordering::Acquire) {
        return;
    }
    if state.module.is_unloading() {
        settle(&state, Settlement::Abandoned);
        return;
    }
    let step = if state.poll_result.load(Ordering::Acquire) == POLL_READY {
        finish(&state).map(Some)
    } else {
        poll(&state).map(|()| None)
    };
    match step {
        Ok(Some(done)) => settle(&state, done),
        Ok(None) => {}
        // `Unloading`, from the lifecycle guard, is the error that can happen
        // here; anything else leaves no way to finish the call either.
        Err(_) => settle(&state, Settlement::Abandoned),
    }
}

/// Polls with core's continuation and the call's id as its data.
fn poll(state: &CallState) -> Result<()> {
    let module = &state.module;
    let mut call = module.prepare_call(&state.def()?.poll)?;
    slot::write_u64(call.arg_slot(0)?, state.rust_future);
    slot::write_pointer(call.arg_slot(1)?, future_continuation as *const c_void);
    slot::write_u64(call.arg_slot(2)?, state.id);
    module.call(call, &mut [])?;
    Ok(())
}

/// Completes then frees a ready future, keeping what `complete` gave for the
/// host.
fn finish(state: &CallState) -> Result<Settlement> {
    let module = &state.module;
    let def = state.def()?;
    let ret_len = return_size(&def.ret)?;
    let mut ret = ReturnBytes([0u8; MAX_RETURN]);
    let out = ret
        .0
        .get_mut(..ret_len)
        .ok_or_else(|| Error::UnsupportedType(format!("{:?} as a future's return", def.ret)))?;
    let mut status = RustCallStatusC::default();
    let mut call = module.prepare_call(&def.complete)?;
    slot::write_u64(call.arg_slot(0)?, state.rust_future);
    if let Some(slot) = call.rust_call_status_slot() {
        slot::write_pointer(slot, &mut status as *mut RustCallStatusC as *const c_void);
    }
    module.call(call, out)?;

    let mut call = module.prepare_call(&def.free)?;
    slot::write_u64(call.arg_slot(0)?, state.rust_future);
    module.call(call, &mut [])?;

    Ok(Settlement::Completed {
        status,
        ret,
        ret_len,
    })
}

impl Module {
    /// Runs the poll loop for `rust_future`, which the bridge has already
    /// started by calling `start_fn`, and returns the call's id.
    ///
    /// Polls once before returning, and never calls `on_complete` before
    /// returning: a future that is ready at once still completes in a task
    /// `host.schedule` runs. Returns `Err(Error::UnknownFunction)`, having
    /// scheduled nothing, if `start_fn` has no async definition. That leaves
    /// the future the bridge already started with nothing to poll or free it,
    /// so a bridge checks [`Module::async_function_def`] before it calls the
    /// start export.
    ///
    /// Call ids start at 1 and are never reused within the process.
    ///
    /// `on_complete` is called exactly once per call, on the host's thread,
    /// from inside a task, with `call_data`, unless [`Module::disarm`] settles
    /// the call first, after which it is never called. That covers only calls
    /// in flight when `disarm` runs: a call driven after it is still reported,
    /// as [`FUTURE_ABANDONED`] from a task, so a host whose runtime is gone
    /// must check for that in `on_complete` itself. On [`FUTURE_COMPLETED`],
    /// `status` points at the `complete` export's status, and `ret`/`ret_len`
    /// are its return bytes, [`return_size`] of the definition's `ret`. From
    /// then on the bridge owns any `RustBuffer` in `ret` and the status's
    /// error buffer. On [`FUTURE_ABANDONED`], `status` and `ret` are null and
    /// `ret_len` is 0.
    pub fn drive_future(
        self: &Arc<Self>,
        start_fn: &str,
        rust_future: u64,
        host: FutureHost,
        call_data: *mut c_void,
    ) -> Result<u64> {
        if self.async_function_def(start_fn).is_none() {
            return Err(Error::UnknownFunction(start_fn.to_string()));
        }
        let id = NEXT_CALL_ID.fetch_add(1, Ordering::Relaxed);
        let state = Arc::new(CallState {
            id,
            module: Arc::clone(self),
            start_fn: start_fn.to_string(),
            rust_future,
            host,
            call_data,
            settled: AtomicBool::new(false),
            poll_result: AtomicI8::new(POLL_MAYBE_READY),
        });
        self.futures_in_flight.fetch_add(1, Ordering::AcqRel);
        calls().insert(id, Arc::clone(&state));
        if poll(&state).is_err() {
            // Settling here would report before returning. The task finds the
            // module unloading, or fails the same poll, and abandons the call.
            schedule(state);
        }
        Ok(id)
    }

    /// Cancels a call this module is driving. Runs on the host's thread.
    ///
    /// Calls the future's `cancel` export if the call is still in flight, and
    /// does nothing otherwise. The loop then runs on to `complete`, which
    /// reports the cancellation in its status.
    pub fn cancel_future(&self, call_id: u64) {
        let Some(state) = lookup(call_id) else {
            return;
        };
        if !std::ptr::eq(Arc::as_ptr(&state.module), self) || state.settled.load(Ordering::Acquire)
        {
            return;
        }
        // An unloading module refuses the call; unload or disarm settles it.
        let _ = cancel(&state);
    }

    /// Calls `drive_future` has taken and not yet reported.
    pub fn futures_in_flight(&self) -> u64 {
        self.futures_in_flight.load(Ordering::Acquire)
    }
}

fn cancel(state: &CallState) -> Result<()> {
    let module = &state.module;
    let mut call = module.prepare_call(&state.def()?.cancel)?;
    slot::write_u64(call.arg_slot(0)?, state.rust_future);
    module.call(call, &mut [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};

    use crate::ffi_c_types::{RustBufferC, RustCallStatusC};
    use crate::test_support::test_lib_module;
    use crate::{slot, Error, Module};

    /// What `on_complete` was given, copied out before it returned.
    struct Completion {
        call_data: usize,
        outcome: u8,
        code: i8,
        error_buf: RustBufferC,
        ret: Vec<u8>,
        /// Whether a non-null `ret` was 8-byte aligned, as promised.
        ret_aligned: bool,
    }

    /// Stands in for a bridge: `schedule` queues, and the test thread plays
    /// the host's thread by running what was queued.
    #[derive(Default)]
    struct FakeHost {
        tasks: Mutex<VecDeque<(FutureTaskFn, usize)>>,
        task_queued: Condvar,
        completions: Mutex<Vec<Completion>>,
    }

    extern "C" fn fake_schedule(
        task: FutureTaskFn,
        task_data: *mut c_void,
        host_data: *const c_void,
    ) {
        // SAFETY: every host_data these tests pass is a leaked `FakeHost`.
        let host = unsafe { &*(host_data as *const FakeHost) };
        host.tasks
            .lock()
            .unwrap()
            .push_back((task, task_data as usize));
        host.task_queued.notify_all();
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
        let (code, error_buf) = if status.is_null() {
            (
                -1,
                RustBufferC {
                    capacity: 0,
                    len: 0,
                    data: std::ptr::null_mut(),
                },
            )
        } else {
            // SAFETY: a non-null status points at the complete export's status
            // for the length of this call.
            let s = unsafe { &*status };
            (
                s.code,
                RustBufferC {
                    capacity: s.error_buf_capacity,
                    len: s.error_buf_len,
                    data: s.error_buf_data,
                },
            )
        };
        let ret_aligned = (ret as usize).is_multiple_of(8);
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
            error_buf,
            ret,
            ret_aligned,
        });
    }

    impl FakeHost {
        /// Leaked, because a wake from another thread may schedule after a
        /// failing test has returned.
        fn new() -> &'static FakeHost {
            Box::leak(Box::default())
        }

        fn host(&'static self) -> FutureHost {
            FutureHost {
                schedule: fake_schedule,
                on_complete: fake_complete,
                host_data: self as *const FakeHost as *const c_void,
            }
        }

        fn queued(&self) -> usize {
            self.tasks.lock().unwrap().len()
        }

        fn completed(&self) -> usize {
            self.completions.lock().unwrap().len()
        }

        /// Runs the oldest queued task, outside the queue's lock, since the
        /// task may schedule another. False if none was queued.
        fn run_one(&self) -> bool {
            let next = self.tasks.lock().unwrap().pop_front();
            match next {
                Some((task, data)) => {
                    task(data as *mut c_void);
                    true
                }
                None => false,
            }
        }

        /// Runs tasks, including those they queue, until none is left.
        fn run_all(&self) {
            while self.run_one() {}
        }

        /// Waits up to `timeout` for a task to be queued.
        fn wait_for_task(&self, timeout: Duration) -> bool {
            let deadline = Instant::now() + timeout;
            let mut tasks = self.tasks.lock().unwrap();
            while tasks.is_empty() {
                let now = Instant::now();
                if now >= deadline {
                    return false;
                }
                tasks = self
                    .task_queued
                    .wait_timeout(tasks, deadline - now)
                    .unwrap()
                    .0;
            }
            true
        }

        fn only_completion(&self) -> Completion {
            let mut completions = self.completions.lock().unwrap();
            assert_eq!(completions.len(), 1, "exactly one completion");
            completions.pop().unwrap()
        }
    }

    /// Calls a start export, as a bridge does before `drive_future`, and
    /// returns the future's handle.
    fn start(m: &Module, start_fn: &str, args: &[u32]) -> u64 {
        let mut call = m.prepare_call(start_fn).expect("prepare start");
        for (i, arg) in args.iter().enumerate() {
            slot::write_u32(call.arg_slot(i).unwrap(), *arg);
        }
        let mut out = [0u8; 8];
        m.call(call, &mut out).expect("start");
        slot::read_u64(&out)
    }

    fn is_live(m: &Module, handle: u64) -> bool {
        let mut call = m.prepare_call("uniffi_test_future_is_live").unwrap();
        slot::write_u64(call.arg_slot(0).unwrap(), handle);
        let mut status = RustCallStatusC::default();
        slot::write_pointer(
            call.rust_call_status_slot().unwrap(),
            &mut status as *mut RustCallStatusC as *const c_void,
        );
        let mut out = [0u8; 1];
        m.call(call, &mut out).unwrap();
        out[0] != 0
    }

    fn ret_u32(c: &Completion) -> u32 {
        slot::read_u32(&c.ret)
    }

    const CALL_DATA: usize = 0x5eed;

    /// Starts `start_fn(args)` and drives it on a fresh host.
    fn drive(
        start_fn: &str,
        args: &[u32],
    ) -> (std::sync::Arc<Module>, &'static FakeHost, u64, u64) {
        let m = test_lib_module();
        let host = FakeHost::new();
        let handle = start(&m, start_fn, args);
        let id = m
            .drive_future(start_fn, handle, host.host(), CALL_DATA as *mut c_void)
            .expect("drive");
        (m, host, handle, id)
    }

    #[test]
    fn a_ready_future_completes_in_a_scheduled_task_not_inside_drive() {
        let (m, host, handle, _) = drive("uniffi_test_fn_future_u32", &[7]);
        assert_eq!(host.completed(), 0, "drive_future must not complete");
        assert_eq!(host.queued(), 1, "the first poll's continuation is queued");
        assert_eq!(m.futures_in_flight(), 1);

        host.run_all();
        let c = host.only_completion();
        assert_eq!(c.call_data, CALL_DATA);
        assert_eq!(c.outcome, FUTURE_COMPLETED);
        assert_eq!(c.code, 0);
        assert_eq!(ret_u32(&c), 7);
        assert!(c.ret_aligned);
        assert_eq!(m.futures_in_flight(), 0);
        assert!(!is_live(&m, handle), "the future is freed");
    }

    #[test]
    fn a_future_woken_from_another_thread_completes() {
        // Long enough that the waker does not fire before the check below,
        // even with every other test competing for the CPU.
        let (m, host, _, _) = drive("uniffi_test_fn_future_from_thread", &[9, 200]);
        assert_eq!(host.queued(), 0, "pending until the waker thread wakes it");
        assert!(host.wait_for_task(Duration::from_secs(5)), "no wake");
        host.run_all();
        let c = host.only_completion();
        assert_eq!(c.outcome, FUTURE_COMPLETED);
        assert_eq!(c.code, 0);
        assert_eq!(ret_u32(&c), 9);
        assert_eq!(m.futures_in_flight(), 0);
    }

    #[test]
    fn a_future_that_wakes_itself_is_polled_once_per_task() {
        let (m, host, _, _) = drive("uniffi_test_fn_future_yield", &[3]);
        for task in 1..=3 {
            assert_eq!(host.queued(), 1, "before task {task}");
            assert!(host.run_one());
            assert_eq!(host.completed(), 0, "after task {task}");
        }
        assert_eq!(host.queued(), 1);
        assert!(host.run_one());
        let c = host.only_completion();
        assert_eq!(c.outcome, FUTURE_COMPLETED);
        assert_eq!(ret_u32(&c), 3);
        assert_eq!(host.queued(), 0);
        assert_eq!(m.futures_in_flight(), 0);
    }

    #[test]
    fn an_errored_future_completes_with_its_status() {
        let (m, host, _, _) = drive("uniffi_test_fn_future_error", &[]);
        host.run_all();
        let c = host.only_completion();
        assert_eq!(c.outcome, FUTURE_COMPLETED);
        assert_eq!(c.code, 1);
        // SAFETY: the status's error buffer holds `len` bytes until it is freed below.
        let bytes =
            unsafe { std::slice::from_raw_parts(c.error_buf.data, c.error_buf.len as usize) };
        assert_eq!(bytes, [1, 2, 3]);
        assert!(c.ret_aligned, "a RustBuffer return is readable in place");
        // The bridge owns both buffers once `on_complete` has them.
        m.rustbuffer_free(c.error_buf).unwrap();
        m.rustbuffer_free(slot::read_rust_buffer(&c.ret)).unwrap();
        assert_eq!(m.futures_in_flight(), 0);
    }

    #[test]
    fn cancel_completes_a_parked_future_as_cancelled() {
        let (m, host, handle, id) = drive("uniffi_test_fn_future_parked", &[]);
        assert_eq!(host.queued(), 0);
        m.cancel_future(id);
        host.run_all();
        let c = host.only_completion();
        assert_eq!(c.outcome, FUTURE_COMPLETED);
        assert_eq!(c.code, 3, "CALL_CANCELLED");
        assert_eq!(m.futures_in_flight(), 0);
        assert!(!is_live(&m, handle), "the future is freed");
    }

    #[test]
    fn cancel_after_completion_does_nothing() {
        let (m, host, _, id) = drive("uniffi_test_fn_future_u32", &[1]);
        host.run_all();
        assert_eq!(host.completed(), 1);
        m.cancel_future(id);
        assert_eq!(host.queued(), 0);
        assert_eq!(host.completed(), 1);
        assert_eq!(m.futures_in_flight(), 0);
    }

    #[test]
    fn a_completed_call_leaves_nothing_for_unload() {
        let (m, host, _, _) = drive("uniffi_test_fn_future_u32", &[1]);
        host.run_all();
        assert_eq!(host.completed(), 1);
        // A call still in the table after settling would get an abandon task.
        m.unload().unwrap();
        assert_eq!(host.queued(), 0);
        assert_eq!(host.completed(), 1);
    }

    #[test]
    fn drive_on_an_unloading_module_abandons_the_call_in_a_task() {
        let m = test_lib_module();
        let host = FakeHost::new();
        // The unloaded module would refuse the start export, so start the
        // future through another module on the same library.
        let other = test_lib_module();
        let handle = start(&other, "uniffi_test_fn_future_parked", &[]);
        m.unload().unwrap();

        m.drive_future(
            "uniffi_test_fn_future_parked",
            handle,
            host.host(),
            CALL_DATA as *mut c_void,
        )
        .expect("drive");
        assert_eq!(host.completed(), 0, "drive_future must not report");
        assert_eq!(host.queued(), 1, "the refused poll schedules a task");

        host.run_all();
        assert_all_abandoned(host, 1);
        assert_eq!(m.futures_in_flight(), 0);
    }

    #[test]
    fn an_unknown_start_function_is_an_error() {
        let m = test_lib_module();
        let host = FakeHost::new();
        let result = m.drive_future("nope", 0, host.host(), std::ptr::null_mut());
        assert!(matches!(result, Err(Error::UnknownFunction(name)) if name == "nope"));
        assert_eq!(host.queued(), 0);
        assert_eq!(m.futures_in_flight(), 0);
    }

    fn assert_all_abandoned(host: &FakeHost, expected: usize) {
        let completions = host.completions.lock().unwrap();
        assert_eq!(completions.len(), expected, "completions");
        for c in completions.iter() {
            assert_eq!(c.call_data, CALL_DATA);
            assert_eq!(c.outcome, FUTURE_ABANDONED);
            assert_eq!(c.code, -1, "an abandoned call has no status");
            assert!(c.ret.is_empty(), "an abandoned call has no return");
        }
    }

    #[test]
    fn unload_reports_each_call_in_flight_as_abandoned() {
        let m = test_lib_module();
        let host = FakeHost::new();
        for _ in 0..2 {
            let handle = start(&m, "uniffi_test_fn_future_parked", &[]);
            m.drive_future(
                "uniffi_test_fn_future_parked",
                handle,
                host.host(),
                CALL_DATA as *mut c_void,
            )
            .expect("drive");
        }
        assert_eq!(m.futures_in_flight(), 2);

        m.unload().unwrap();
        host.run_all();
        assert_all_abandoned(host, 2);
        assert_eq!(m.futures_in_flight(), 0);
    }

    #[test]
    fn a_wake_after_unload_is_dropped() {
        // The waker is slow enough to fire only after `unload`, even under a
        // loaded parallel run, and the sleep long enough that it has fired.
        let (m, host, _, _) = drive("uniffi_test_fn_future_from_thread", &[1, 200]);
        m.unload().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(host.queued(), 1, "only unload's task; the wake queued none");
        host.run_all();
        assert_all_abandoned(host, 1);
        assert_eq!(m.futures_in_flight(), 0);
    }

    #[test]
    fn unload_with_a_task_already_queued_reports_once() {
        let (m, host, _, _) = drive("uniffi_test_fn_future_u32", &[7]);
        assert_eq!(host.queued(), 1, "the ready poll's task is queued");
        m.unload().unwrap();
        host.run_all();
        assert_all_abandoned(host, 1);
        assert_eq!(m.futures_in_flight(), 0);
    }

    #[test]
    fn disarm_reports_nothing() {
        let (m, host, _, _) = drive("uniffi_test_fn_future_parked", &[]);
        m.disarm().unwrap();
        host.run_all();
        assert_eq!(host.completed(), 0);
        assert_eq!(m.futures_in_flight(), 0);
    }

    #[test]
    fn disarm_with_a_task_already_queued_reports_nothing() {
        let (m, host, _, _) = drive("uniffi_test_fn_future_u32", &[7]);
        assert_eq!(host.queued(), 1, "the ready poll's task is queued");
        m.disarm().unwrap();
        host.run_all();
        assert_eq!(host.completed(), 0);
        assert_eq!(m.futures_in_flight(), 0);
    }

    #[test]
    fn nothing_is_called_in_the_library_after_unload() {
        let (m, host, handle, _) = drive("uniffi_test_fn_future_parked", &[]);
        m.unload().unwrap();
        host.run_all();
        assert_all_abandoned(host, 1);
        // The unloaded module refuses every call, so ask through another
        // module on the same library, whose futures are shared.
        let probe = test_lib_module();
        assert!(
            is_live(&probe, handle),
            "free must not be called after unload; the future leaks by design"
        );
    }
}
