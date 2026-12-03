/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! The poll loop for a UniFFI future, run on a host's thread through the
//! host's own scheduler.
//!
//! A bridge starts the future, hands it to [`Module::drive_future`] with a
//! [`FutureHost`], or to [`Module::drive_future_in_task`] when the host's
//! thread is not the caller's, and hears back once through `on_complete`.
//! Between those, core polls, completes and frees the future. The host only
//! supplies a way to run a task on its thread, so the loop serves any engine,
//! and any thread: a JS thread, or the player thread.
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

/// Runs `task(task_data)` soon on the host's thread, after the current task:
/// a JS host on its microtask queue, the player thread at the back of its FIFO.
/// Never inline, inside `schedule`; but a host whose thread is not the
/// caller's may start the task at once, while `schedule` is still returning.
/// Core calls it from any thread, including from inside a poll on the host's
/// thread, so it must not block. Each task it is given must run exactly once;
/// see [`FutureTaskFn`].
///
/// A host runs its tasks one at a time, on a single thread. Core relies on
/// that: a task that checks whether its call has settled cannot then race
/// the task that frees the call's future.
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

/// How core reaches the thread a bridge's calls are polled on: its JS
/// thread, or one of its own, such as the player thread
/// ([`player_thread_host`](crate::player_thread_host)). `host_data` is passed back to both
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
/// `drive_future` or `drive_future_in_task` adds after this has looked fails
/// its first poll, or, in a task, finds the module unloading, and so settles
/// in its own task. Every call ends up with one.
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
    // A no-op off the player thread, so napi's host pays a thread-local read.
    crate::player_thread::label_current_task(&state.start_fn);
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
    /// Polls once before returning, on the caller's thread, so it is for a
    /// host whose thread is the caller's. For any other host, such as the
    /// player thread, use [`Module::drive_future_in_task`].
    ///
    /// Never calls `on_complete` before returning: a future that is ready at
    /// once still completes in a task `host.schedule` runs, and this host runs
    /// its tasks on the caller's thread, after the current one. Returns
    /// `Err(Error::UnknownFunction)`, having scheduled nothing, if `start_fn`
    /// has no async definition. That leaves the future the bridge already
    /// started with nothing to poll or free it, so a bridge checks
    /// [`Module::async_function_def`] before it calls the start export.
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
        self.drive(start_fn, rust_future, host, call_data, true)
    }

    /// Runs the poll loop for `rust_future`, as [`Module::drive_future`] does,
    /// but polls nothing before returning: the first poll is the call's first
    /// task. This is the entry for a host whose thread is not the caller's,
    /// such as [`player_thread_host`](crate::player_thread_host), so that none
    /// of the body runs on the caller's thread, even for a future that is ready
    /// at once.
    ///
    /// On such a host the call can be polled, finish and be reported while
    /// this is still returning, so `on_complete` may have run with
    /// `call_data` before it returns. A bridge must not need `call_data`
    /// after this returns unless its `on_complete` leaves it alive, as one
    /// does that only queues work to run later on the caller's thread.
    ///
    /// Its errors, its call ids, and what `on_complete` is given, when and on
    /// which thread, are otherwise as `drive_future` describes.
    pub fn drive_future_in_task(
        self: &Arc<Self>,
        start_fn: &str,
        rust_future: u64,
        host: FutureHost,
        call_data: *mut c_void,
    ) -> Result<u64> {
        self.drive(start_fn, rust_future, host, call_data, false)
    }

    fn drive(
        self: &Arc<Self>,
        start_fn: &str,
        rust_future: u64,
        host: FutureHost,
        call_data: *mut c_void,
        poll_inline: bool,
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
            // Without an inline poll, this makes the first task poll.
            poll_result: AtomicI8::new(POLL_MAYBE_READY),
        });
        // Counted and in the table before anything can poll, in this order.
        // On a host whose thread is not this one, the call can be polled,
        // finish and settle before `schedule` returns: a call not yet in the
        // table would lose its continuation's wake and never settle, and one
        // not yet counted would take `settle`'s decrement below zero.
        self.futures_in_flight.fetch_add(1, Ordering::AcqRel);
        calls().insert(id, Arc::clone(&state));
        // Without an inline poll, the first poll is this task. After a failed
        // inline poll, settling here would report before returning, so the
        // task finds the module unloading, or fails the same poll, and
        // abandons the call.
        if !poll_inline || poll(&state).is_err() {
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
        let Some(state) = self.call_in_flight(call_id) else {
            return;
        };
        // An unloading module refuses the call; unload or disarm settles it.
        let _ = cancel(&state);
    }

    /// Cancels a call this module is driving, in a task on the call's own
    /// host. Safe from any thread.
    ///
    /// Posted rather than made here because the host's thread frees the
    /// future when the call finishes. A cancel made on another thread could
    /// find the call unsettled and then reach a future that thread had freed
    /// in between; on the host's thread the check and the free cannot
    /// interleave. Does nothing if the call is settled or not this module's.
    /// As with [`Module::cancel_future`], the loop then runs on to
    /// `complete`, which reports the cancellation in its status.
    pub fn cancel_future_in_task(&self, call_id: u64) {
        let Some(state) = self.call_in_flight(call_id) else {
            return;
        };
        let host = state.host;
        (host.schedule)(
            run_cancel_task,
            Arc::into_raw(state) as *mut c_void,
            host.host_data,
        );
    }

    /// Calls `drive_future` or `drive_future_in_task` has taken and not yet
    /// reported.
    pub fn futures_in_flight(&self) -> u64 {
        self.futures_in_flight.load(Ordering::Acquire)
    }

    /// This module's call `call_id`, unless it has settled.
    fn call_in_flight(&self, call_id: u64) -> Option<Arc<CallState>> {
        lookup(call_id).filter(|state| {
            std::ptr::eq(Arc::as_ptr(&state.module), self) && !state.settled.load(Ordering::Acquire)
        })
    }
}

extern "C" fn run_cancel_task(task_data: *mut c_void) {
    // SAFETY: `task_data` is the `Arc::into_raw` that `cancel_future_in_task`
    // handed the host, and the host runs each task once.
    let state = unsafe { Arc::from_raw(task_data as *const CallState) };
    crate::player_thread::label_current_task(&state.start_fn);
    // The call's finish, which frees the future, may have run since the
    // cancel was posted, and a cancel on a freed UniFFI future is a
    // use-after-free. This check is the only guard, and it holds because a
    // host runs its tasks one at a time on one thread, so `finish` and
    // `settle` cannot run while it does. On a host that ran tasks on a pool
    // it could read the call unsettled while `finish` frees the future.
    if state.settled.load(Ordering::Acquire) || state.module.is_unloading() {
        return;
    }
    let _ = cancel(&state);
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
    use std::collections::{HashSet, VecDeque};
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
        probe(m, "uniffi_test_future_is_live", handle)
    }

    /// Whether test_lib's `cancel` was given `handle` after it was freed.
    fn cancelled_after_free(m: &Module, handle: u64) -> bool {
        probe(m, "uniffi_test_future_cancelled_after_free", handle)
    }

    fn probe(m: &Module, probe_fn: &str, handle: u64) -> bool {
        let mut call = m.prepare_call(probe_fn).unwrap();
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

    /// As [`drive`], but through `drive_future_in_task`.
    fn drive_in_task(
        start_fn: &str,
        args: &[u32],
    ) -> (std::sync::Arc<Module>, &'static FakeHost, u64, u64) {
        let m = test_lib_module();
        let host = FakeHost::new();
        let handle = start(&m, start_fn, args);
        let id = m
            .drive_future_in_task(start_fn, handle, host.host(), CALL_DATA as *mut c_void)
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

    // --- The first poll, and cancel, in a task ---

    #[test]
    fn drive_future_in_task_polls_nothing_before_returning() {
        let (m, host, _, id) = drive_in_task("uniffi_test_fn_future_parked", &[]);
        assert_eq!(host.queued(), 1, "the first poll is a task");
        assert_eq!(host.completed(), 0);
        assert_eq!(m.futures_in_flight(), 1);
        assert!(host.run_one());
        assert_eq!(host.queued(), 0, "polled, and parked");
        m.cancel_future(id);
        host.run_all();

        // `drive_future` polls the same future inline, so nothing is queued.
        let (m, host, _, id) = drive("uniffi_test_fn_future_parked", &[]);
        assert_eq!(host.queued(), 0);
        m.cancel_future(id);
        host.run_all();
    }

    #[test]
    fn a_ready_future_driven_in_a_task_completes_in_its_second_task() {
        let (m, host, handle, _) = drive_in_task("uniffi_test_fn_future_u32", &[7]);
        assert_eq!(host.queued(), 1);
        assert!(host.run_one());
        assert_eq!(host.completed(), 0, "the first task only polls");
        assert_eq!(host.queued(), 1, "the ready poll's continuation is queued");
        assert!(host.run_one());
        let c = host.only_completion();
        assert_eq!(c.call_data, CALL_DATA);
        assert_eq!(c.outcome, FUTURE_COMPLETED);
        assert_eq!(c.code, 0);
        assert_eq!(ret_u32(&c), 7);
        assert_eq!(m.futures_in_flight(), 0);
        assert!(!is_live(&m, handle), "the future is freed");
    }

    #[test]
    fn cancel_future_in_task_cancels_in_a_task_not_inline() {
        let (m, host, handle, id) = drive_in_task("uniffi_test_fn_future_parked", &[]);
        host.run_all();
        m.cancel_future_in_task(id);
        assert_eq!(host.queued(), 1, "the cancel is a task");
        assert_eq!(host.completed(), 0);
        assert!(is_live(&m, handle));
        assert!(host.run_one());
        // That task cancelled, which queued the finish. Had the cancel been
        // inline, the finish would have been the task just run.
        assert_eq!(host.completed(), 0, "the cancel ran in a task");
        assert_eq!(host.queued(), 1, "the cancelled future's finish");
        host.run_all();
        let c = host.only_completion();
        assert_eq!(c.outcome, FUTURE_COMPLETED);
        assert_eq!(c.code, 3, "CALL_CANCELLED");
        assert_eq!(m.futures_in_flight(), 0);
        assert!(!is_live(&m, handle), "the future is freed");
    }

    #[test]
    fn cancel_future_in_task_after_completion_schedules_nothing() {
        let (m, host, handle, id) = drive_in_task("uniffi_test_fn_future_u32", &[7]);
        host.run_all();
        assert_eq!(host.completed(), 1);
        // A late abort: one that lands between the call settling and the
        // bridge hearing of it.
        m.cancel_future_in_task(id);
        assert_eq!(host.queued(), 0);
        let c = host.only_completion();
        assert_eq!(c.code, 0);
        assert_eq!(ret_u32(&c), 7);
        assert_eq!(m.futures_in_flight(), 0);
        assert!(!cancelled_after_free(&m, handle));
    }

    #[test]
    fn a_cancel_queued_behind_finish_never_reaches_the_freed_future() {
        let (m, host, handle, id) = drive_in_task("uniffi_test_fn_future_u32", &[7]);
        assert!(host.run_one(), "the first poll, which queues the finish");
        m.cancel_future_in_task(id);
        assert_eq!(host.queued(), 2, "the finish, then the cancel");
        host.run_all();
        let c = host.only_completion();
        assert_eq!(c.code, 0);
        assert_eq!(ret_u32(&c), 7);
        assert_eq!(m.futures_in_flight(), 0);
        assert!(
            !cancelled_after_free(&m, handle),
            "the cancel ran after the finish freed the future"
        );
    }

    #[test]
    fn cancel_future_in_task_ignores_another_modules_call() {
        let (a, host, _, id) = drive_in_task("uniffi_test_fn_future_parked", &[]);
        host.run_all();
        let b = test_lib_module();
        b.cancel_future_in_task(id);
        assert_eq!(host.queued(), 0);
        a.cancel_future(id);
        host.run_all();
    }

    #[test]
    fn disarm_with_a_cancel_task_queued_reports_nothing() {
        let (m, host, _, id) = drive_in_task("uniffi_test_fn_future_parked", &[]);
        host.run_all();
        m.cancel_future_in_task(id);
        assert_eq!(host.queued(), 1);
        m.disarm().unwrap();
        host.run_all();
        assert_eq!(host.completed(), 0);
        assert_eq!(m.futures_in_flight(), 0);
    }

    #[test]
    fn drive_future_in_task_on_an_unloading_module_abandons_in_a_task() {
        let m = test_lib_module();
        let host = FakeHost::new();
        let other = test_lib_module();
        let handle = start(&other, "uniffi_test_fn_future_parked", &[]);
        m.unload().unwrap();

        m.drive_future_in_task(
            "uniffi_test_fn_future_parked",
            handle,
            host.host(),
            CALL_DATA as *mut c_void,
        )
        .expect("drive");
        assert_eq!(host.completed(), 0, "drive_future_in_task must not report");
        assert_eq!(host.queued(), 1);

        host.run_all();
        assert_all_abandoned(host, 1);
        assert_eq!(m.futures_in_flight(), 0);
    }

    // --- On the player thread ---

    const WAIT: Duration = Duration::from_secs(10);

    /// call_data, outcome, status code (-1 for none), the u32 returned, and
    /// the name of the thread that reported it.
    type Record = (usize, u8, i8, u32, String);

    /// An `on_complete` host for calls on the player thread.
    #[derive(Default)]
    struct Recorder {
        done: Mutex<Vec<Record>>,
        cv: Condvar,
    }

    /// An `on_complete`'s status code (-1 for none) and u32 return (0 for
    /// none). Neither asserts nor unwraps, so it is safe on the player thread.
    fn code_and_u32(status: *const RustCallStatusC, ret: *const u8, ret_len: usize) -> (i8, u32) {
        // SAFETY: a non-null status is valid for the length of on_complete.
        let code = unsafe { status.as_ref() }.map_or(-1, |s| s.code);
        let value = if ret.is_null() || ret_len != size_of::<u32>() {
            0
        } else {
            // SAFETY: a non-null ret holds ret_len bytes for the length of
            // on_complete.
            slot::read_u32(unsafe { std::slice::from_raw_parts(ret, ret_len) })
        };
        (code, value)
    }

    /// Runs on the player thread, so it neither asserts nor unwraps: a panic
    /// there aborts the whole test process.
    extern "C" fn record_completion(
        call_data: *mut c_void,
        outcome: u8,
        status: *const RustCallStatusC,
        ret: *const u8,
        ret_len: usize,
        host_data: *const c_void,
    ) {
        // SAFETY: every host_data these tests pass is a leaked `Recorder`.
        let recorder = unsafe { &*(host_data as *const Recorder) };
        let (code, value) = code_and_u32(status, ret, ret_len);
        let thread = std::thread::current().name().unwrap_or("").to_string();
        recorder
            .done
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((call_data as usize, outcome, code, value, thread));
        recorder.cv.notify_all();
    }

    impl Recorder {
        /// Leaked, as a bridge leaks its host state.
        fn new() -> &'static Recorder {
            Box::leak(Box::default())
        }

        fn host(&'static self) -> FutureHost {
            crate::player_thread_host(record_completion, self as *const Recorder as *const c_void)
        }

        fn records(&self) -> Vec<Record> {
            self.done.lock().unwrap().clone()
        }

        fn recorded(&self) -> usize {
            self.done.lock().unwrap().len()
        }

        fn wait_for(&self, n: usize, timeout: Duration) -> bool {
            let done = self.done.lock().unwrap();
            let (done, _) = self
                .cv
                .wait_timeout_while(done, timeout, |done| done.len() < n)
                .unwrap();
            done.len() >= n
        }
    }

    /// Starts `start_fn(args)` and drives it on the player thread, reporting to
    /// `r`. Returns the future's handle and the call's id.
    fn on_player_thread(
        m: &Arc<Module>,
        r: &'static Recorder,
        start_fn: &str,
        args: &[u32],
        call_data: usize,
    ) -> (u64, u64) {
        let handle = start(m, start_fn, args);
        let id = m
            .drive_future_in_task(start_fn, handle, r.host(), call_data as *mut c_void)
            .expect("drive");
        (handle, id)
    }

    /// Returns once the player thread has run everything queued before this
    /// call.
    fn player_thread_barrier() -> bool {
        extern "C" fn send(data: *mut c_void) {
            // SAFETY: `data` is the `Box::into_raw` below, and the task runs once.
            let tx = unsafe { Box::from_raw(data as *mut std::sync::mpsc::Sender<()>) };
            let _ = tx.send(());
        }
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        crate::player_thread_schedule(
            send,
            Box::into_raw(Box::new(tx)) as *mut c_void,
            std::ptr::null(),
        );
        rx.recv_timeout(WAIT).is_ok()
    }

    #[test]
    fn calls_on_the_player_thread_complete_once_each_there() {
        for round in 0..20 {
            let m = test_lib_module();
            let r = Recorder::new();
            let mut expected = HashMap::new();
            for i in 0..16u32 {
                let calls = [
                    ("uniffi_test_fn_future_u32", vec![i], i),
                    ("uniffi_test_fn_future_from_thread", vec![i, i % 4], i),
                    ("uniffi_test_fn_future_yield", vec![3], 3),
                ];
                for (k, (start_fn, args, value)) in calls.into_iter().enumerate() {
                    let call_data = i as usize * 3 + k + 1;
                    on_player_thread(&m, r, start_fn, &args, call_data);
                    expected.insert(call_data, value);
                }
            }
            assert!(
                r.wait_for(48, WAIT),
                "round {round}: {} of 48",
                r.recorded()
            );
            let records = r.records();
            assert_eq!(records.len(), 48, "round {round}");
            let mut seen = HashSet::new();
            for (call_data, outcome, code, value, thread) in records {
                assert!(seen.insert(call_data), "call {call_data} reported twice");
                assert_eq!(outcome, FUTURE_COMPLETED);
                assert_eq!(code, 0);
                assert_eq!(value, expected[&call_data], "call {call_data}");
                assert_eq!(thread, crate::PLAYER_THREAD_NAME);
            }
            assert_eq!(m.futures_in_flight(), 0);
        }
    }

    #[test]
    fn a_future_task_on_the_player_thread_names_itself_by_its_start_fn() {
        type Tx = std::sync::mpsc::Sender<Option<String>>;
        /// Runs inside `run_task`, so the task's label is still set.
        extern "C" fn send_label(
            _: *mut c_void,
            _: u8,
            _: *const RustCallStatusC,
            _: *const u8,
            _: usize,
            host_data: *const c_void,
        ) {
            // SAFETY: `host_data` is the leaked `Tx` below.
            let tx = unsafe { &*(host_data as *const Tx) };
            let _ = tx.send(crate::player_thread::running_label());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let tx: &'static Tx = Box::leak(Box::new(tx));
        let host = crate::player_thread_host(send_label, tx as *const Tx as *const c_void);
        let (m, f) = (test_lib_module(), "uniffi_test_fn_future_u32");
        let handle = start(&m, f, &[7]);
        m.drive_future_in_task(f, handle, host, std::ptr::null_mut())
            .expect("drive");
        let label = rx.recv_timeout(WAIT).expect("on_complete runs");
        assert_eq!(label.as_deref(), Some(f));
    }

    #[test]
    fn cancels_on_the_player_thread_complete_as_cancelled_there() {
        for round in 0..20 {
            let m = test_lib_module();
            let r = Recorder::new();
            let calls: Vec<(u64, u64)> = (1..=16)
                .map(|call_data| {
                    on_player_thread(&m, r, "uniffi_test_fn_future_parked", &[], call_data)
                })
                .collect();
            let ids: Vec<u64> = calls.iter().map(|&(_, id)| id).collect();
            let canceller = Arc::clone(&m);
            std::thread::spawn(move || {
                for id in ids {
                    canceller.cancel_future_in_task(id);
                }
            })
            .join()
            .unwrap();
            assert!(
                r.wait_for(16, WAIT),
                "round {round}: {} of 16",
                r.recorded()
            );
            let records = r.records();
            assert_eq!(records.len(), 16, "round {round}");
            let mut seen = HashSet::new();
            for (call_data, outcome, code, _, thread) in records {
                assert!(seen.insert(call_data), "call {call_data} reported twice");
                assert_eq!(outcome, FUTURE_COMPLETED);
                assert_eq!(code, 3, "CALL_CANCELLED");
                assert_eq!(thread, crate::PLAYER_THREAD_NAME);
            }
            assert_eq!(m.futures_in_flight(), 0);
            for (handle, _) in calls {
                assert!(!cancelled_after_free(&m, handle), "handle {handle}");
            }
        }
    }

    #[test]
    fn two_hosts_on_the_player_thread_each_hear_only_their_own_calls() {
        let m = test_lib_module();
        let (r1, r2) = (Recorder::new(), Recorder::new());
        for call_data in 1..=32usize {
            let r = if call_data % 2 == 1 { r1 } else { r2 };
            let value = call_data as u32;
            if call_data % 4 < 2 {
                on_player_thread(&m, r, "uniffi_test_fn_future_u32", &[value], call_data);
            } else {
                let args = [value, value % 3];
                on_player_thread(&m, r, "uniffi_test_fn_future_from_thread", &args, call_data);
            }
        }
        assert!(r1.wait_for(16, WAIT), "r1: {} of 16", r1.recorded());
        assert!(r2.wait_for(16, WAIT), "r2: {} of 16", r2.recorded());
        let (odd, even) = (r1.records(), r2.records());
        assert_eq!(odd.len(), 16);
        assert_eq!(even.len(), 16);
        assert!(odd.iter().all(|rec| rec.0 % 2 == 1), "{odd:?}");
        assert!(even.iter().all(|rec| rec.0 % 2 == 0), "{even:?}");
        assert!(odd.iter().chain(&even).all(|rec| rec.3 as usize == rec.0));
    }

    #[test]
    fn disarm_racing_the_player_thread_reports_at_most_one_call_after_it_returns() {
        for round in 0..20usize {
            let m = test_lib_module();
            let r = Recorder::new();
            for call_data in 1..=16usize {
                let value = call_data as u32;
                if call_data % 2 == 0 {
                    on_player_thread(&m, r, "uniffi_test_fn_future_u32", &[value], call_data);
                } else {
                    let args = [value, value % 3];
                    on_player_thread(&m, r, "uniffi_test_fn_future_from_thread", &args, call_data);
                }
            }
            // Let the disarm land while the player thread is busy with the
            // rest.
            let k = round % 15 + 1;
            assert!(
                r.wait_for(k, WAIT),
                "round {round}: {} of {k}",
                r.recorded()
            );
            m.disarm().unwrap();
            let before = r.recorded();
            let deadline = Instant::now() + Duration::from_secs(2);
            while m.futures_in_flight() != 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            // `settle` drops the count before it reports, so wait for the
            // player thread to finish the task it was in, too.
            assert!(
                player_thread_barrier(),
                "round {round}: the player thread is stuck"
            );
            let after = r.recorded();
            assert!(
                after - before <= 1,
                "round {round}: {} calls reported after disarm returned",
                after - before
            );
            let mut seen = HashSet::new();
            for (call_data, outcome, code, value, _) in r.records() {
                assert!(seen.insert(call_data), "call {call_data} reported twice");
                match outcome {
                    FUTURE_COMPLETED => {
                        assert_eq!(code, 0);
                        assert_eq!(value as usize, call_data);
                    }
                    FUTURE_ABANDONED => {}
                    other => panic!("call {call_data}: outcome {other}"),
                }
            }
            assert_eq!(m.futures_in_flight(), 0, "round {round}");
        }

        // The player thread still serves the next module.
        let m = test_lib_module();
        let r = Recorder::new();
        on_player_thread(&m, r, "uniffi_test_fn_future_u32", &[5], 1);
        assert!(r.wait_for(1, WAIT));
        assert_eq!(r.records()[0].3, 5);
    }

    /// A host whose `schedule` runs the task on another thread and waits for
    /// it, standing in for a player thread that wins the race against `drive`'s
    /// caller. Core cannot tell it from a fast player thread.
    struct EagerHost {
        module: Arc<Module>,
        /// Status code, the u32 returned, and the module's in-flight count
        /// as `on_complete` saw it.
        done: Mutex<Vec<(i8, u32, u64)>>,
    }

    extern "C" fn eager_schedule(
        task: FutureTaskFn,
        task_data: *mut c_void,
        _host_data: *const c_void,
    ) {
        let data = task_data as usize;
        // A nested schedule nests the same way; test_lib's poll drops its
        // lock before the continuation, so the nested join cannot deadlock.
        let _ = std::thread::spawn(move || task(data as *mut c_void)).join();
    }

    extern "C" fn eager_complete(
        _call_data: *mut c_void,
        _outcome: u8,
        status: *const RustCallStatusC,
        ret: *const u8,
        ret_len: usize,
        host_data: *const c_void,
    ) {
        // SAFETY: host_data is the leaked `EagerHost` below.
        let host = unsafe { &*(host_data as *const EagerHost) };
        let (code, value) = code_and_u32(status, ret, ret_len);
        host.done
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((code, value, host.module.futures_in_flight()));
    }

    #[test]
    fn a_schedule_that_runs_the_task_before_returning_still_settles_the_call() {
        let m = test_lib_module();
        let eager: &'static EagerHost = Box::leak(Box::new(EagerHost {
            module: Arc::clone(&m),
            done: Mutex::default(),
        }));
        let host = FutureHost {
            schedule: eager_schedule,
            on_complete: eager_complete,
            host_data: eager as *const EagerHost as *const c_void,
        };
        let handle = start(&m, "uniffi_test_fn_future_u32", &[7]);
        m.drive_future_in_task(
            "uniffi_test_fn_future_u32",
            handle,
            host,
            CALL_DATA as *mut c_void,
        )
        .expect("drive");
        assert_eq!(
            *eager.done.lock().unwrap(),
            vec![(0, 7, 0)],
            "one completion, counted out of flight before it was reported"
        );
        assert_eq!(m.futures_in_flight(), 0);
    }
}
