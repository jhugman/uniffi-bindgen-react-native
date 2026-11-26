/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! An async function's entry, `(...args, status, signal) => Promise`.
//!
//! The entry starts the future and hands it to core's poll loop, which reports back once
//! through [`on_future_complete`]. The Promise is a raw napi deferred, settled from inside
//! the task core runs: napi-rs's `JsDeferred` settles through a threadsafe function, which
//! would put a macrotask between a ready future and its result.

use std::ffi::c_void;
use std::sync::Arc;

use napi::{Env, JsFunction, JsObject, JsUnknown, NapiRaw, NapiValue, Result, ValueType};
use uniffi_runtime_core::ffi_c_types::RustCallStatusC;
use uniffi_runtime_core::{FfiTypeDesc, Module, FUTURE_COMPLETED};

use super::{lower_args, marshal, return_to_js, write_status};
use crate::buffers::BufferViews;
use crate::core_err;
use crate::future_host::{self, FutureHostState};
use crate::napi_utils::{clear_pending_exception, take_pending_exception};
use crate::register::Registration;

const ABANDONED: &str = "uniffi: the library was unloaded while this call was in flight";

/// One call in flight, owned by core as its `call_data` until [`on_future_complete`] takes it
/// back.
struct AsyncCall {
    deferred: napi::sys::napi_deferred,
    /// The `{ code, errorBuf }` object `complete`'s status is written into.
    status: napi::sys::napi_ref,
    /// The signal and the `abort` listener added to it, removed when the call finishes.
    abort: Option<(napi::sys::napi_ref, napi::sys::napi_ref)>,
    ret_desc: FfiTypeDesc,
    module: Arc<Module>,
    registration: Arc<Registration>,
    host: &'static FutureHostState,
}

/// Starts `fn_name`'s future with the call's arguments and returns a Promise of its result.
///
/// The future starts before this returns, because lowered arguments may alias memory only for
/// the length of the call.
#[allow(clippy::too_many_arguments)]
pub(crate) fn call_async_entry(
    env: &Env,
    ctx: &napi::CallContext<'_>,
    fn_name: &str,
    module: &Arc<Module>,
    arg_types: &[FfiTypeDesc],
    ret_desc: &FfiTypeDesc,
    registration: &Arc<Registration>,
    host: &'static FutureHostState,
) -> Result<JsObject> {
    let raw_env = env.raw();
    let argc = arg_types.len();
    // Checked before the future starts, so a missing or non-object status throws with nothing
    // to clean up.
    let status: JsUnknown = ctx.get(argc)?;
    if status.get_type()? != ValueType::Object {
        return Err(napi::Error::from_reason(format!(
            "async function {fn_name} needs a status object after its arguments"
        )));
    }
    // SAFETY: an object, just checked, in the env of this call.
    let status: JsObject = unsafe { status.cast() };
    let signal = signal_arg(ctx, argc + 1)?;

    let mut call = module.prepare_call(fn_name).map_err(core_err)?;
    // UniFFI's start functions take none, and an unwritten status slot would be a null write.
    if call.rust_call_status_slot().is_some() {
        return Err(napi::Error::from_reason(format!(
            "async function {fn_name} is declared with a RustCallStatus"
        )));
    }
    lower_args(env, ctx, module, arg_types, registration, &mut call)?;
    let mut handle = [0u8; size_of::<u64>()];
    let n = module.call(call, &mut handle).map_err(core_err)?;
    if n < handle.len() {
        return Err(marshal::short_return(handle.len(), n));
    }
    let rust_future = u64::from_ne_bytes(handle);

    let mut deferred = std::ptr::null_mut();
    let mut promise = std::ptr::null_mut();
    // SAFETY: `raw_env` is the env of this call, and both out-pointers are locals.
    check(unsafe { napi::sys::napi_create_promise(raw_env, &mut deferred, &mut promise) })?;

    let status = match strong_ref(raw_env, &status) {
        Ok(status) => status,
        Err(e) => {
            drop_deferred(raw_env, deferred);
            return Err(e);
        }
    };

    host.call_started(env);
    let call = Box::into_raw(Box::new(AsyncCall {
        deferred,
        status,
        abort: None,
        ret_desc: ret_desc.clone(),
        module: Arc::clone(module),
        registration: Arc::clone(registration),
        host,
    }));
    let id = match module.drive_future(fn_name, rust_future, future_host::host(host), call.cast()) {
        Ok(id) => id,
        Err(e) => {
            // SAFETY: `drive_future` failed, so core kept nothing and this is the only owner.
            let call = unsafe { Box::from_raw(call) };
            host.call_finished(env);
            delete_ref(raw_env, call.status);
            drop_deferred(raw_env, call.deferred);
            return Err(core_err(e));
        }
    };
    // The first poll ran inside `drive_future`. Cleared as a later poll's is, so the caller
    // gets the Promise rather than an exception with the call still in flight behind it.
    // SAFETY: `raw_env` is the live env of this call, on its own thread.
    unsafe { clear_pending_exception(raw_env, "an async call's first poll") };

    if let Some(signal) = signal {
        // A failure here throws, so the call is cancelled rather than left running unseen;
        // it still settles, and cleans up, through `on_future_complete`.
        let listened = listen_for_abort(env, &signal, module, id).and_then(|abort| {
            // SAFETY: core reports a call only from a task, which runs on this thread after
            // this entry has returned to JS, so the box is still live and nothing else is
            // using it.
            unsafe { (*call).abort = Some(abort) };
            // A sync callback reached during the first poll may have aborted the signal before
            // the listener existed, and events don't replay.
            signal
                .get_named_property::<JsUnknown>("aborted")?
                .coerce_to_bool()?
                .get_value()
        });
        match listened {
            Ok(true) => module.cancel_future(id),
            Ok(false) => {}
            Err(e) => {
                module.cancel_future(id);
                return Err(e);
            }
        }
    }

    // SAFETY: `promise` was just made in this env.
    unsafe { JsObject::from_raw(raw_env, promise) }
}

/// The signal at `index`, if one was given.
fn signal_arg(ctx: &napi::CallContext<'_>, index: usize) -> Result<Option<JsObject>> {
    if index >= ctx.length {
        return Ok(None);
    }
    let value: JsUnknown = ctx.get(index)?;
    if value.get_type()? != ValueType::Object {
        return Ok(None);
    }
    // SAFETY: an object, just checked, in the env of this call.
    Ok(Some(unsafe { value.cast() }))
}

/// Adds an `abort` listener that cancels call `id`, returning refs to the signal and listener.
fn listen_for_abort(
    env: &Env,
    signal: &JsObject,
    module: &Arc<Module>,
    id: u64,
) -> Result<(napi::sys::napi_ref, napi::sys::napi_ref)> {
    let cancel_module = Arc::clone(module);
    let listener = env.create_function_from_closure("uniffiAbortFuture", move |ctx| {
        cancel_module.cancel_future(id);
        ctx.env.get_undefined()
    })?;
    // Both refs before the listener is added, so a listener on the signal can always be
    // removed.
    let raw_env = env.raw();
    let signal_ref = strong_ref(raw_env, signal)?;
    let listener_ref = match strong_ref(raw_env, &listener) {
        Ok(listener_ref) => listener_ref,
        Err(e) => {
            delete_ref(raw_env, signal_ref);
            return Err(e);
        }
    };
    let added = signal
        .get_named_property::<JsFunction>("addEventListener")
        .and_then(|add| {
            add.call(
                Some(signal),
                &[
                    env.create_string("abort")?.into_unknown(),
                    listener.into_unknown(),
                ],
            )
        });
    match added {
        Ok(_) => Ok((signal_ref, listener_ref)),
        Err(e) => {
            delete_ref(raw_env, signal_ref);
            delete_ref(raw_env, listener_ref);
            Err(e)
        }
    }
}

/// Reports a finished call to JS: writes the status, then resolves or rejects the Promise.
///
/// Runs on the JS thread, inside a task core runs from the drain or a posted task.
pub(crate) extern "C" fn on_future_complete(
    call_data: *mut c_void,
    outcome: u8,
    status: *const RustCallStatusC,
    ret: *const u8,
    ret_len: usize,
    host_data: *const c_void,
) {
    // SAFETY: core passes back the `host_data` of the `FutureHost` `future_host::host` made.
    let host = unsafe { future_host::from_host_data(host_data) };
    if host.is_shutting_down() {
        // Left where it is: dropping the call would drop a `Registration`, whose refs are
        // deleted on an env that is going away.
        return;
    }
    // SAFETY: `call_data` is the `Box::into_raw` from `call_async_entry`, and core reports each
    // call once.
    let call = unsafe { Box::from_raw(call_data.cast::<AsyncCall>()) };
    let raw_env = host.raw_env();
    // SAFETY: core runs `on_complete` on the host's thread inside a task, which runs from a
    // drain microtask or a threadsafe function call: either way inside a napi callback of
    // this live env, with a handle scope open.
    let env = unsafe { Env::from_raw(raw_env) };
    // A sync callback reached from this task's `complete` or `free`, such as a JS object's
    // drop, may have thrown. That would fail every napi call below, so the status and result
    // would be lost; a failing free never decided a call's outcome before either.
    // SAFETY: as for `env` above.
    unsafe { clear_pending_exception(raw_env, "a callback during a future's complete or free") };

    let value = if outcome == FUTURE_COMPLETED {
        completed_value(&env, &call, status, ret, ret_len)
    } else {
        Err(napi::Error::from_reason(ABANDONED))
    };
    settle(raw_env, call.deferred, value);

    if let Some((signal, listener)) = call.abort {
        remove_listener(raw_env, signal, listener);
        delete_ref(raw_env, signal);
        delete_ref(raw_env, listener);
    }
    delete_ref(raw_env, call.status);
    // A task must not leave an exception behind: the drain would throw it out of a microtask.
    // SAFETY: as for `env` above.
    unsafe { take_pending_exception(raw_env) };
    call.host.call_finished(&env);
}

/// Resolves or rejects `deferred`, which this frees.
///
/// No exception is pending when it settles: one raised while making the value rejects the
/// call instead. That is what lets a failure here go unretried. napi refuses to settle with
/// an exception pending, and leaves the deferred alive; any later failure comes after napi
/// has freed it, so a second attempt would use freed memory.
fn settle(
    raw_env: napi::sys::napi_env,
    deferred: napi::sys::napi_deferred,
    value: Result<napi::sys::napi_value>,
) {
    // SAFETY: `raw_env` is live (see `on_future_complete`).
    let value = match (value, unsafe { take_pending_exception(raw_env) }) {
        (Ok(value), None) => Ok(value),
        (_, Some(exception)) => Err(exception),
        (Err(e), None) => Err(rejection(raw_env, e)),
    };
    // SAFETY: `deferred` came from `napi_create_promise` on this env, and this is the only
    // place it is settled.
    let _status = unsafe {
        match value {
            Ok(value) => napi::sys::napi_resolve_deferred(raw_env, deferred, value),
            Err(reason) => napi::sys::napi_reject_deferred(raw_env, deferred, reason),
        }
    };
    #[cfg(debug_assertions)]
    if _status != napi::sys::Status::napi_ok {
        eprintln!("uniffi-runtime-napi: could not settle an async call's Promise: {_status}");
    }
}

/// Writes `complete`'s status into the call's status object, and converts its return.
fn completed_value(
    env: &Env,
    call: &AsyncCall,
    status: *const RustCallStatusC,
    ret: *const u8,
    ret_len: usize,
) -> Result<napi::sys::napi_value> {
    if status.is_null() {
        return Err(napi::Error::from_reason(
            "uniffi: a completed call had no status",
        ));
    }
    // SAFETY: on `FUTURE_COMPLETED` core passes a live status, and `ret_len` bytes at `ret`,
    // both valid until this returns.
    let (status, ret) = unsafe {
        let ret: &[u8] = if ret.is_null() || ret_len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(ret, ret_len)
        };
        (&*status, ret)
    };
    let raw_env = env.raw();
    let written = ref_value(raw_env, call.status).and_then(|value| {
        // SAFETY: `value` is the status object the entry took a ref on, in this env.
        let mut js_status = unsafe { JsObject::from_raw_unchecked(raw_env, value) };
        write_status(env, &mut js_status, status, &call.module)
    });
    // Converted even when the status could not be written, so a `RustBuffer` is still freed.
    // Always a copy: the generated lift frees every async result.
    let value = return_to_js(
        env,
        &call.ret_desc,
        ret,
        &BufferViews::Copy,
        &call.module,
        &call.registration,
    );
    written?;
    // SAFETY: a value just made in this env.
    Ok(unsafe { value?.raw() })
}

/// A plain `Error` carrying `err`'s reason, without napi-rs's `code` property.
fn rejection(raw_env: napi::sys::napi_env, err: napi::Error) -> napi::sys::napi_value {
    let mut message = std::ptr::null_mut();
    let mut error = std::ptr::null_mut();
    // SAFETY: `raw_env` is live (see `on_future_complete`), and the out-pointers are locals.
    unsafe {
        napi::sys::napi_create_string_utf8(
            raw_env,
            err.reason.as_ptr().cast(),
            err.reason.len(),
            &mut message,
        );
        napi::sys::napi_create_error(raw_env, std::ptr::null_mut(), message, &mut error);
    }
    error
}

/// Calls `signal.removeEventListener("abort", listener)`, ignoring any failure: the call has
/// settled, and a late abort only cancels a call core no longer has.
fn remove_listener(
    raw_env: napi::sys::napi_env,
    signal: napi::sys::napi_ref,
    listener: napi::sys::napi_ref,
) {
    let removed = (|| -> Result<()> {
        // SAFETY: both refs were made in this env and are still held.
        let (signal, listener) = unsafe {
            (
                JsObject::from_raw_unchecked(raw_env, ref_value(raw_env, signal)?),
                JsUnknown::from_raw_unchecked(raw_env, ref_value(raw_env, listener)?),
            )
        };
        // SAFETY: `raw_env` is live (see `on_future_complete`).
        let env = unsafe { Env::from_raw(raw_env) };
        let remove: JsFunction = signal.get_named_property("removeEventListener")?;
        remove.call(
            Some(&signal),
            &[env.create_string("abort")?.into_unknown(), listener],
        )?;
        Ok(())
    })();
    if removed.is_err() {
        // SAFETY: `raw_env` is live (see `on_future_complete`).
        unsafe { take_pending_exception(raw_env) };
    }
}

/// Frees a deferred whose Promise never reached JS. Resolved, not rejected: a rejection
/// nothing handles would surface as an unhandled rejection, which Node treats as fatal.
fn drop_deferred(raw_env: napi::sys::napi_env, deferred: napi::sys::napi_deferred) {
    let mut undefined = std::ptr::null_mut();
    // SAFETY: `deferred` came from `napi_create_promise` on `raw_env`, the env of the current
    // call, and is settled only here.
    unsafe {
        napi::sys::napi_get_undefined(raw_env, &mut undefined);
        napi::sys::napi_resolve_deferred(raw_env, deferred, undefined);
    }
}

fn strong_ref(raw_env: napi::sys::napi_env, value: &impl NapiRaw) -> Result<napi::sys::napi_ref> {
    let mut reference = std::ptr::null_mut();
    // SAFETY: `raw_env` is the env of the current call, and `value` a live value napi-rs made
    // in it.
    check(unsafe { napi::sys::napi_create_reference(raw_env, value.raw(), 1, &mut reference) })?;
    Ok(reference)
}

fn ref_value(
    raw_env: napi::sys::napi_env,
    reference: napi::sys::napi_ref,
) -> Result<napi::sys::napi_value> {
    let mut value = std::ptr::null_mut();
    // SAFETY: `reference` is a strong ref made in `raw_env`, the env of the current call.
    check(unsafe { napi::sys::napi_get_reference_value(raw_env, reference, &mut value) })?;
    Ok(value)
}

fn delete_ref(raw_env: napi::sys::napi_env, reference: napi::sys::napi_ref) {
    // SAFETY: `reference` was made in `raw_env`, the env of the current call, and each caller
    // deletes it once.
    unsafe { napi::sys::napi_delete_reference(raw_env, reference) };
}

fn check(status: napi::sys::napi_status) -> Result<()> {
    if status == napi::sys::Status::napi_ok {
        Ok(())
    } else {
        Err(napi::Error::new(
            napi::Status::from(status),
            "napi call failed in an async entry".to_owned(),
        ))
    }
}
