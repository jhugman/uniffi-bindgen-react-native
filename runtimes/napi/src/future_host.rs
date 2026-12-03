/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! The host napi gives core's poll loop: it runs core's tasks on the JS thread that
//! registered the module.
//!
//! A task scheduled on that thread runs on the microtask queue, so a future that is ready
//! to progress polls again, and resolves, inside the caller's task, before any timer or I/O.
//! A task scheduled from another thread is posted through a threadsafe function, as a wake
//! from another thread always has been.

use std::ffi::c_void;
use std::mem::{self, MaybeUninit};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};

use napi::threadsafe_function::{
    ErrorStrategy, ThreadSafeCallContext, ThreadsafeFunction, ThreadsafeFunctionCallMode,
};
use napi::{Env, JsFunction, JsUnknown, NapiRaw};
use uniffi_runtime_core::{FutureHost, FutureTaskFn};

use crate::EnvState;

/// What the threadsafe function carries to the JS thread.
pub(crate) enum Posted {
    /// A task scheduled from another thread.
    Task(FutureTaskFn, usize),
    /// The drain, when `queueMicrotask` could not be called.
    Drain,
}

/// One per registration with async functions. Leaked, because a continuation that passed its
/// checks just before the registration went away can still reach `schedule` afterwards, and
/// everything it reads must still be there.
pub(crate) struct FutureHostState {
    /// The JS thread that registered the module, the only one that may touch the napi handles
    /// below.
    owner: ThreadId,
    /// Never freed, unlike the env, so `schedule` and `on_complete` can always ask whether the
    /// env is shutting down.
    env_state: Arc<EnvState>,
    raw_env: napi::sys::napi_env,
    /// A strong ref to the JS function that runs `drain`, the one `queueMicrotask` is given.
    drain: napi::sys::napi_ref,
    /// The global `queueMicrotask` as it was at registration.
    queue_microtask: napi::sys::napi_ref,
    /// Tasks scheduled on the owner thread that no drain has taken yet.
    queue: Mutex<Vec<(FutureTaskFn, usize)>>,
    /// Whether a drain is already on its way, by microtask or by post, so the queue needs
    /// no other.
    drain_queued: AtomicBool,
    tsfn: Mutex<ThreadsafeFunction<Posted, ErrorStrategy::Fatal>>,
    /// Calls started and not yet finished; the threadsafe function is ref'd while it is
    /// above 0.
    in_flight: AtomicU32,
}

// SAFETY: other threads only reach `schedule`, which reads `owner`, `env_state` and `tsfn`,
// all of which are safe to share. The raw napi handles, the queue and `drain_queued` are only
// used on `owner`, which every path that touches them checks or is guaranteed by core's
// contract that `on_complete` and tasks run on the host's thread.
unsafe impl Sync for FutureHostState {}

impl FutureHostState {
    /// Whether the env that registered the module is shutting down, after which nothing may
    /// call into it.
    pub(crate) fn is_shutting_down(&self) -> bool {
        self.env_state.is_shutting_down()
    }

    pub(crate) fn raw_env(&self) -> napi::sys::napi_env {
        self.raw_env
    }

    /// Refs the threadsafe function when the first call starts, so Node's event loop stays
    /// open while any call is in flight: a wake from another thread arrives through it, and
    /// nothing else may be keeping the loop alive.
    pub(crate) fn call_started(&self, env: &Env) {
        if self.in_flight.fetch_add(1, Ordering::AcqRel) == 0 {
            let _ = self.tsfn().refer(env);
        }
    }

    /// Unrefs the threadsafe function when the last call in flight finishes.
    pub(crate) fn call_finished(&self, env: &Env) {
        if self.in_flight.fetch_sub(1, Ordering::AcqRel) == 1 {
            let _ = self.tsfn().unref(env);
        }
    }

    /// Runs the tasks queued before it started, each once. A task they schedule lands in a
    /// fresh microtask, so other JS microtasks run between the polls of a future that keeps
    /// waking itself.
    fn drain(&self) {
        // Cleared before the swap, so a task scheduled after the swap always queues a drain.
        self.drain_queued.store(false, Ordering::Release);
        let tasks = mem::take(&mut *self.queue());
        let ok = napi::sys::Status::napi_ok;
        for (task, task_data) in tasks {
            // A scope per task: under the callback's one scope, every task of a long burst
            // would keep its values, result copies included, alive until the drain returned.
            let mut scope = std::ptr::null_mut();
            // SAFETY: the drain runs on the owner thread, inside the drain function's or the
            // threadsafe function's napi callback on this live env.
            let scoped =
                unsafe { napi::sys::napi_open_handle_scope(self.raw_env, &mut scope) == ok };
            task(task_data as *mut c_void);
            // SAFETY: as above; `scope` is the innermost open scope when `scoped`.
            unsafe {
                clear_task_exception(self.raw_env);
                if scoped {
                    napi::sys::napi_close_handle_scope(self.raw_env, scope);
                }
            }
        }
    }

    /// Asks `queueMicrotask` to run the drain. Fails when napi refuses the call: an exception
    /// is pending, or this is a finalizer that may not call JS.
    fn queue_drain(&self) -> bool {
        let env = self.raw_env;
        let mut queue_microtask = std::ptr::null_mut();
        let mut drain = std::ptr::null_mut();
        let mut global = std::ptr::null_mut();
        let mut result = std::ptr::null_mut();
        let ok = napi::sys::Status::napi_ok;
        // SAFETY: only called on the owner thread, from inside whichever napi call reached
        // `schedule` (an entry, a task, a cancel, an unload or a library call), so `env` is
        // live and a handle scope is open. Both refs are strong refs made on `env` that are
        // never deleted.
        unsafe {
            napi::sys::napi_get_reference_value(env, self.queue_microtask, &mut queue_microtask)
                == ok
                && napi::sys::napi_get_reference_value(env, self.drain, &mut drain) == ok
                && napi::sys::napi_get_global(env, &mut global) == ok
                && napi::sys::napi_call_function(
                    env,
                    global,
                    queue_microtask,
                    1,
                    &drain,
                    &mut result,
                ) == ok
        }
    }

    /// Posts to the JS thread without blocking: the caller may be a continuation that UniFFI
    /// runs under the future's scheduler lock, which the JS thread takes to poll.
    fn post(&self, posted: Posted) {
        let _status = self
            .tsfn()
            .call(posted, ThreadsafeFunctionCallMode::NonBlocking);
        #[cfg(debug_assertions)]
        if _status != napi::Status::Ok && !self.is_shutting_down() {
            eprintln!("uniffi-runtime-napi: could not post a future task: {_status}");
        }
    }

    /// Recovered rather than propagated: these run inside `extern "C"` functions, and the
    /// guarded values have no invariant a panic elsewhere could break.
    fn queue(&self) -> MutexGuard<'_, Vec<(FutureTaskFn, usize)>> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tsfn(&self) -> MutexGuard<'_, ThreadsafeFunction<Posted, ErrorStrategy::Fatal>> {
        self.tsfn.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Clears an exception a task left pending.
///
/// A sync callback reached during a poll has its own throw cleared where it is called, but
/// reading the status or result it handed back can still raise one, through a getter or a
/// proxy, and nothing in the task catches that. Left pending, it would make the next task's napi calls fail, so that call rejects with an
/// exception it never raised; or it would be thrown out of the drain microtask as uncaught,
/// or out of the threadsafe function, where napi-rs makes it fatal. Core does not say which
/// call a task belongs to, so the exception cannot reject its own call either.
///
/// # Safety
///
/// `raw_env` must be the live env of the current napi call, on its own thread.
unsafe fn clear_task_exception(raw_env: napi::sys::napi_env) {
    // SAFETY: as this function's own contract.
    unsafe {
        crate::napi_utils::clear_pending_exception(raw_env, "a callback during a future task")
    };
}

/// The state at `addr`, an address `create` took before writing it.
///
/// # Safety
///
/// `addr` must be the leaked allocation `create` returned, and `create` must have written it.
unsafe fn state_at(addr: usize) -> &'static FutureHostState {
    // SAFETY: per this function's contract, a leaked and initialised `FutureHostState`.
    unsafe { &*(addr as *const FutureHostState) }
}

/// Makes the host for one registration on `env`'s thread, and leaks it.
pub(crate) fn create(env: &Env) -> napi::Result<&'static FutureHostState> {
    // The drain function and the threadsafe function both need to find the state, and the
    // state holds both, so its address comes first and its contents last.
    let slot: &'static mut MaybeUninit<FutureHostState> = Box::leak(Box::new_uninit());
    let addr = slot.as_ptr() as usize;

    let drain_fn = env.create_function_from_closure("uniffiRunFutureTasks", move |ctx| {
        // SAFETY: only the state's own `drain` ref reaches this function, and only once
        // `create` has written the state and handed it out.
        unsafe { state_at(addr) }.drain();
        ctx.env.get_undefined()
    })?;
    let drain = strong_ref(env, &drain_fn)?;

    let queue_microtask: JsFunction = env.get_global()?.get_named_property("queueMicrotask")?;
    let queue_microtask = strong_ref(env, &queue_microtask)?;

    let noop = env.create_function_from_closure("uniffiPostFutureTask", |_ctx| Ok(()))?;
    let mut tsfn =
        noop.create_threadsafe_function(0, move |ctx: ThreadSafeCallContext<Posted>| {
            match ctx.value {
                Posted::Task(task, task_data) => {
                    task(task_data as *mut c_void);
                    // SAFETY: `ctx.env` is the live env of this threadsafe function call.
                    unsafe { clear_task_exception(ctx.env.raw()) };
                }
                // SAFETY: nothing is posted before `create` has written the state and handed
                // it out.
                Posted::Drain => unsafe { state_at(addr) }.drain(),
            }
            Ok(Vec::<JsUnknown>::new())
        })?;
    // Unref'd until a call starts, so an idle registration never holds Node open.
    tsfn.unref(env)?;

    let env_state = crate::env_state(env.raw());
    // SAFETY: a live threadsafe function this env owns, handed over here so the env's cleanup
    // hook aborts it. The state that keeps `tsfn` is leaked, so napi-rs never releases it a
    // second time. Nothing after this can fail, so it is never dropped either.
    unsafe { env_state.register_tsfn(tsfn.raw()) };

    Ok(slot.write(FutureHostState {
        owner: thread::current().id(),
        env_state,
        raw_env: env.raw(),
        drain,
        queue_microtask,
        queue: Mutex::new(Vec::new()),
        drain_queued: AtomicBool::new(false),
        tsfn: Mutex::new(tsfn),
        in_flight: AtomicU32::new(0),
    }))
}

/// The `FutureHost` core drives `state`'s calls with.
pub(crate) fn host(state: &'static FutureHostState) -> FutureHost {
    FutureHost {
        schedule,
        on_complete: crate::call::on_future_complete,
        host_data: (state as *const FutureHostState).cast(),
    }
}

/// The state behind a `host_data` core passed back.
///
/// # Safety
///
/// `host_data` must be one that [`host`] made.
pub(crate) unsafe fn from_host_data(host_data: *const c_void) -> &'static FutureHostState {
    // SAFETY: per this function's contract, `host` made it from a leaked state.
    unsafe { &*host_data.cast::<FutureHostState>() }
}

/// Runs `task(task_data)` soon on the owner thread, and never before returning.
///
/// Each task ends up in exactly one place: the queue on the owner thread, or the threadsafe
/// function from any other. Once the env is shutting down it goes nowhere, and its call never
/// settles, because no JS is left to hear about it.
extern "C" fn schedule(task: FutureTaskFn, task_data: *mut c_void, host_data: *const c_void) {
    // SAFETY: core passes back the `host_data` of the `FutureHost` that `host` made.
    let state = unsafe { from_host_data(host_data) };
    if state.is_shutting_down() {
        return;
    }
    let task_data = task_data as usize;
    if thread::current().id() != state.owner {
        state.post(Posted::Task(task, task_data));
        return;
    }
    state.queue().push((task, task_data));
    // Left set if the post goes instead, so no second drain is queued before that one runs.
    if !state.drain_queued.swap(true, Ordering::AcqRel) && !state.queue_drain() {
        state.post(Posted::Drain);
    }
}

fn strong_ref(env: &Env, value: &impl NapiRaw) -> napi::Result<napi::sys::napi_ref> {
    let mut reference = std::ptr::null_mut();
    // SAFETY: `env` is the live env of the current napi call, and `value` a live value napi-rs
    // made in it.
    let status =
        unsafe { napi::sys::napi_create_reference(env.raw(), value.raw(), 1, &mut reference) };
    if status != napi::sys::Status::napi_ok {
        return Err(napi::Error::from_reason(
            "Failed to create a reference for the future host",
        ));
    }
    Ok(reference)
}
