/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! Low-level napi helpers.
//!
//! This module provides thin wrappers around the raw napi C API for operations
//! that the napi-rs high-level API does not expose directly. These functions
//! operate on raw `napi_env` and `napi_value` handles, bypassing napi-rs's type
//! system to perform buffer operations that would otherwise require verbose,
//! duplicated boilerplate.
//!
//! # Why raw napi?
//!
//! The napi-rs crate provides safe wrappers for most operations, but its
//! TypedArray support is limited. Creating a `Uint8Array` from raw bytes
//! requires three raw napi calls in sequence (create `ArrayBuffer`, copy data,
//! create `TypedArray` view), and reading TypedArray data requires a
//! five-out-parameter call to `napi_get_typedarray_info`. These operations
//! appear throughout the crate—in callback argument marshalling, return value
//! handling, error buffer extraction, and `RustBuffer` conversion—making
//! shared helpers essential.

use std::ffi::c_void;

use uniffi_runtime_core::ffi_c_types::{
    ForeignBytesC, RustBufferC, RustBufferFreeFn, RustBufferFromBytesFn, RustCallStatusC,
};

/// A per-registration JS Symbol used as a hidden property key for stashing a
/// RustBuffer's capacity on the `Uint8Array` views the runtime hands out.
///
/// What each value means, and who frees what, is set out in [`crate::buffers`].
///
/// The symbol is created once when the module registers and lives as long as the JS-side
/// module facade.
///
/// Mirrors wasm2's `CAPACITY_HINT` symbol in `runtimes/wasm/core/src/call.ts`.
pub struct CapacitySymbol {
    /// `napi_ref` keeping the Symbol alive across JS callbacks. Symbols are GC-
    /// managed; we hold a strong reference (initial refcount 1) so the symbol
    /// remains valid for the lifetime of this struct.
    sym_ref: napi::sys::napi_ref,
    /// Captured at creation time so `Drop` can release the reference against
    /// the env that owns it.
    raw_env: napi::sys::napi_env,
}

// SAFETY: `napi_ref` and `napi_env` are raw pointers that the napi runtime
// manages. They're only ever dereferenced from the JS thread (where this
// `CapacitySymbol` is constructed and used). `Send`/`Sync` is required because
// the symbol is parked inside an `Arc` shared with closures captured by
// `env.create_function_from_closure`, and napi-rs requires those closures to
// be `Send`. The pointers themselves never cross threads.
unsafe impl Send for CapacitySymbol {}
// SAFETY: see above.
unsafe impl Sync for CapacitySymbol {}

impl CapacitySymbol {
    /// Create a new capacity-hint Symbol with a descriptive label and stash a
    /// reference to it.
    ///
    /// # Safety
    ///
    /// `raw_env` must be a valid `napi_env` for the current callback scope.
    pub unsafe fn new(raw_env: napi::sys::napi_env) -> napi::Result<Self> {
        // Create a JS string for the symbol's description (debug aid only).
        let desc = b"uniffi.rustbuffer.capacity\0";
        let mut desc_val: napi::sys::napi_value = std::ptr::null_mut();
        // SAFETY: raw_env is valid per this function's contract; desc is a
        // static NUL-terminated literal and desc.len() - 1 excludes the NUL.
        let status = unsafe {
            napi::sys::napi_create_string_utf8(
                raw_env,
                desc.as_ptr() as *const _,
                desc.len() - 1,
                &mut desc_val,
            )
        };
        if status != napi::sys::Status::napi_ok {
            return Err(napi::Error::from_reason(
                "Failed to create symbol description string".to_string(),
            ));
        }

        let mut sym_val: napi::sys::napi_value = std::ptr::null_mut();
        // SAFETY: raw_env is valid per this function's contract; desc_val is
        // the napi_value just created above.
        let status = unsafe { napi::sys::napi_create_symbol(raw_env, desc_val, &mut sym_val) };
        if status != napi::sys::Status::napi_ok {
            return Err(napi::Error::from_reason(
                "Failed to create capacity-hint Symbol".to_string(),
            ));
        }

        // Keep the symbol alive past the current callback scope.
        let mut sym_ref: napi::sys::napi_ref = std::ptr::null_mut();
        // SAFETY: raw_env is valid per this function's contract; sym_val is
        // the napi_value just created above.
        let status = unsafe { napi::sys::napi_create_reference(raw_env, sym_val, 1, &mut sym_ref) };
        if status != napi::sys::Status::napi_ok {
            return Err(napi::Error::from_reason(
                "Failed to create reference to capacity-hint Symbol".to_string(),
            ));
        }
        Ok(Self { sym_ref, raw_env })
    }

    /// Resolve the held reference to the live `napi_value` for the symbol.
    ///
    /// # Safety
    ///
    /// `raw_env` must match the env this symbol was created in (any active
    /// callback scope on the same JS thread satisfies this).
    pub unsafe fn value(
        &self,
        raw_env: napi::sys::napi_env,
    ) -> napi::Result<napi::sys::napi_value> {
        let mut sym_val: napi::sys::napi_value = std::ptr::null_mut();
        // SAFETY: raw_env is valid per this function's contract; self.sym_ref
        // was created by `new` and not yet deleted.
        let status =
            unsafe { napi::sys::napi_get_reference_value(raw_env, self.sym_ref, &mut sym_val) };
        if status != napi::sys::Status::napi_ok || sym_val.is_null() {
            return Err(napi::Error::from_reason(
                "Failed to resolve capacity-hint Symbol".to_string(),
            ));
        }
        Ok(sym_val)
    }

    /// Stash `capacity` on `obj` under the symbol-keyed hidden property.
    ///
    /// # Safety
    ///
    /// `raw_env` must be valid; `obj` must be a JS object (a `Uint8Array` is
    /// an object as far as napi property access is concerned).
    pub unsafe fn set(
        &self,
        raw_env: napi::sys::napi_env,
        obj: napi::sys::napi_value,
        capacity: u64,
    ) -> napi::Result<()> {
        // SAFETY: raw_env is valid per this function's contract, satisfying `value`'s contract.
        let sym_val = unsafe { self.value(raw_env)? };
        // Use a BigInt to hold the full u64 capacity without lossy f64 rounding
        // (matters for the >2^53 corner case; cheap enough in practice).
        let mut cap_val: napi::sys::napi_value = std::ptr::null_mut();
        // SAFETY: raw_env is valid per this function's contract; cap_val is a
        // local out-param.
        let status =
            unsafe { napi::sys::napi_create_bigint_uint64(raw_env, capacity, &mut cap_val) };
        if status != napi::sys::Status::napi_ok {
            return Err(napi::Error::from_reason(
                "Failed to create BigInt for capacity hint".to_string(),
            ));
        }
        // Own property, not inherited: the marker only ever lives on instances, and a
        // prototype-chain hit would send us down the `napi_set_property` branch, silently
        // creating an enumerable own property that shadows it.
        let mut has = false;
        // SAFETY: raw_env is valid and obj is a JS object per this function's
        // contract; sym_val is the resolved symbol from `value` above.
        let status = unsafe { napi::sys::napi_has_own_property(raw_env, obj, sym_val, &mut has) };
        if status != napi::sys::Status::napi_ok {
            return Err(napi::Error::from_reason(
                "Failed to inspect RustBuffer ownership metadata",
            ));
        }

        let status = if has {
            // Already defined non-enumerable below; a plain set keeps that descriptor.
            // SAFETY: raw_env is valid and obj is a JS object per this
            // function's contract; sym_val/cap_val are the values created above.
            unsafe { napi::sys::napi_set_property(raw_env, obj, sym_val, cap_val) }
        } else {
            // `writable` only, so the marker is non-enumerable. That is load-bearing:
            // lift now marks every handed-off view, and
            // `assert.deepStrictEqual(view, new Uint8Array([...]))` compares enumerable
            // own symbol properties — an enumerable marker would break every caller that
            // compares a returned buffer against a plain Uint8Array.
            let descriptor = napi::sys::napi_property_descriptor {
                utf8name: std::ptr::null(),
                name: sym_val,
                method: None,
                getter: None,
                setter: None,
                value: cap_val,
                attributes: napi::sys::PropertyAttributes::writable,
                data: std::ptr::null_mut(),
            };
            // SAFETY: raw_env is valid and obj is a JS object per this
            // function's contract; descriptor is a local value valid for the call.
            unsafe { napi::sys::napi_define_properties(raw_env, obj, 1, &descriptor) }
        };
        if status != napi::sys::Status::napi_ok {
            return Err(napi::Error::from_reason(
                "Failed to set RustBuffer ownership metadata",
            ));
        }
        Ok(())
    }

    /// Read the capacity hint from `obj`. Returns `None` when no hint is set, which means
    /// the memory is not the library's — an ordinary V8-backed `Uint8Array`. `Some(0)` means
    /// a library-owned view whose allocation has already been adopted by a callee.
    ///
    /// # Safety
    ///
    /// `raw_env` must be valid; `obj` must be a JS object.
    pub unsafe fn get(
        &self,
        raw_env: napi::sys::napi_env,
        obj: napi::sys::napi_value,
    ) -> napi::Result<Option<u64>> {
        // SAFETY: raw_env is valid per this function's contract, satisfying `value`'s contract.
        let sym_val = unsafe { self.value(raw_env)? };
        let mut has = false;
        // SAFETY: raw_env is valid and obj is a JS object per this function's
        // contract; sym_val is the resolved symbol from `value` above.
        let status = unsafe { napi::sys::napi_has_own_property(raw_env, obj, sym_val, &mut has) };
        if status != napi::sys::Status::napi_ok {
            return Err(napi::Error::from_reason(
                "Failed to inspect RustBuffer ownership metadata",
            ));
        }
        if !has {
            return Ok(None);
        }

        let mut cap_val: napi::sys::napi_value = std::ptr::null_mut();
        // SAFETY: raw_env is valid and obj is a JS object per this function's
        // contract; sym_val is the resolved symbol from `value` above.
        let status = unsafe { napi::sys::napi_get_property(raw_env, obj, sym_val, &mut cap_val) };
        if status != napi::sys::Status::napi_ok || cap_val.is_null() {
            return Err(napi::Error::from_reason(
                "Failed to read RustBuffer ownership metadata",
            ));
        }

        let mut value: u64 = 0;
        let mut lossless = false;
        // SAFETY: raw_env is valid per this function's contract; cap_val was
        // just read as this object's own property, so it is live.
        let status = unsafe {
            napi::sys::napi_get_value_bigint_uint64(raw_env, cap_val, &mut value, &mut lossless)
        };
        if status != napi::sys::Status::napi_ok || !lossless {
            return Err(napi::Error::from_reason(
                "Invalid RustBuffer ownership metadata",
            ));
        }
        Ok(Some(value))
    }
}

impl Drop for CapacitySymbol {
    fn drop(&mut self) {
        if !self.sym_ref.is_null() && !self.raw_env.is_null() {
            // SAFETY: `sym_ref` was created from `raw_env` by `napi_create_reference`
            // and has not been deleted yet. Releasing it tells napi the symbol is
            // free to GC.
            unsafe {
                napi::sys::napi_delete_reference(self.raw_env, self.sym_ref);
            }
        }
    }
}

/// Create a JS `Uint8Array` from raw bytes.
///
/// The two-step construction—first an `ArrayBuffer`, then a `TypedArray` view
/// over it—is the only way to create a `Uint8Array` via the napi C API.
/// The `ArrayBuffer` owns the backing memory; the `TypedArray` is a lightweight
/// view with zero additional allocation. We copy `len` bytes from `data` into
/// the newly allocated `ArrayBuffer` and return the `Uint8Array` view as a raw
/// `napi_value`. A null `data` copies nothing, leaving `len` zeroed bytes: this is how
/// `rustbuffer_alloc` makes a view where external buffers are refused.
///
/// # Safety
///
/// - `raw_env` must be a valid `napi_env` for the current callback scope.
/// - `data` must be null or point to at least `len` readable bytes (ignored when
///   `len == 0`).
pub unsafe fn create_uint8array(
    raw_env: napi::sys::napi_env,
    data: *const u8,
    len: usize,
) -> napi::Result<napi::sys::napi_value> {
    let mut arraybuffer_data: *mut c_void = std::ptr::null_mut();
    let mut arraybuffer = std::ptr::null_mut();
    // SAFETY: raw_env is valid (precondition); output pointers are to local
    // stack variables whose addresses remain stable for the duration of the call.
    let status = unsafe {
        napi::sys::napi_create_arraybuffer(raw_env, len, &mut arraybuffer_data, &mut arraybuffer)
    };
    if status != napi::sys::Status::napi_ok {
        return Err(napi::Error::from_reason("Failed to create ArrayBuffer"));
    }

    if len > 0 && !data.is_null() {
        // SAFETY: data points to at least `len` bytes (precondition);
        // arraybuffer_data points to the napi-allocated buffer of exactly `len`
        // bytes (guaranteed by napi_create_arraybuffer on success). The two
        // regions cannot overlap because one lives in Rust memory and the other
        // in the JS engine's heap.
        unsafe { std::ptr::copy_nonoverlapping(data, arraybuffer_data as *mut u8, len) };
    }

    let mut typedarray = std::ptr::null_mut();
    // SAFETY: arraybuffer is the napi_value just created above; byte_offset=0
    // and length=len match the ArrayBuffer's size, so the view covers exactly
    // the entire buffer with no out-of-bounds region.
    let status = unsafe {
        napi::sys::napi_create_typedarray(
            raw_env,
            napi::sys::TypedarrayType::uint8_array,
            len,
            arraybuffer,
            0,
            &mut typedarray,
        )
    };
    if status != napi::sys::Status::napi_ok {
        return Err(napi::Error::from_reason("Failed to create Uint8Array"));
    }

    Ok(typedarray)
}

/// Read the data pointer and byte length from a JS `TypedArray`.
///
/// On success, returns `Some((data_ptr, length))` where `data_ptr` points into
/// the `ArrayBuffer`'s backing store. **The returned pointer borrows the
/// ArrayBuffer's internal storage and is valid only while the JS value is
/// alive**—that is, within the current napi callback scope. Callers must
/// finish reading before returning control to the JS engine, because a GC cycle
/// could relocate or free the backing store afterward.
///
/// Returns `None` if `raw_val` is not a typed array (the napi call fails).
///
/// # Safety
///
/// - `raw_env` must be a valid `napi_env` for the current callback scope.
/// - `raw_val` must be a valid `napi_value` referring to a `TypedArray`.
pub unsafe fn read_typedarray_data(
    raw_env: napi::sys::napi_env,
    raw_val: napi::sys::napi_value,
) -> Option<(*const u8, usize)> {
    let mut length: usize = 0;
    let mut data: *mut c_void = std::ptr::null_mut();
    let mut ab = std::ptr::null_mut();
    let mut byte_offset: usize = 0;
    let mut ta_type: i32 = 0;
    // SAFETY: raw_env and raw_val are valid (precondition); output pointers
    // are to local stack variables. The returned data pointer is into the
    // ArrayBuffer's backing store, which the JS engine manages—we do not
    // free it ourselves.
    let status = unsafe {
        napi::sys::napi_get_typedarray_info(
            raw_env,
            raw_val,
            &mut ta_type,
            &mut length,
            &mut data,
            &mut ab,
            &mut byte_offset,
        )
    };
    if status != napi::sys::Status::napi_ok {
        return None;
    }
    Some((data as *const u8, length))
}

/// Allocate a [`RustBufferC`] by copying raw bytes through `rustbuffer_from_bytes`.
///
/// This is the shared core of all "bytes -> RustBuffer" conversions in the crate.
/// It wraps the provided bytes in a [`ForeignBytesC`] (a borrowed view) and calls
/// the library's `rustbuffer_from_bytes` to produce a Rust-owned copy.
///
/// # Safety
///
/// - `data` must point to at least `len` readable bytes (ignored when `len == 0`).
/// - `rb_from_bytes_ptr` must point to a valid `rustbuffer_from_bytes` function.
pub unsafe fn rustbuffer_from_raw_bytes(
    data: *const u8,
    len: usize,
    rb_from_bytes_ptr: *const c_void,
) -> napi::Result<RustBufferC> {
    if len > i32::MAX as usize {
        return Err(napi::Error::from_reason(
            "RustBuffer too large for ForeignBytes (max 2GB)".to_string(),
        ));
    }
    let foreign = ForeignBytesC {
        len: len as i32,
        data: if len > 0 { data } else { std::ptr::null() },
    };
    // SAFETY: `rb_from_bytes_ptr` was obtained via `dlsym` for the symbol whose name
    // was provided under `symbols.rustbuffer_from_bytes` in the JS definitions. We
    // transmute it to `RustBufferFromBytesFn`—the correct signature for UniFFI's
    // `rustbuffer_from_bytes`.
    let from_bytes: RustBufferFromBytesFn = unsafe { std::mem::transmute(rb_from_bytes_ptr) };
    let mut call_status = RustCallStatusC::default();
    // SAFETY: from_bytes is the library's `rustbuffer_from_bytes` (per the
    // transmute above); foreign borrows `data` for at least `len` bytes
    // (this function's contract) and call_status is a valid out-param.
    let rb = unsafe { from_bytes(foreign, &mut call_status as *mut RustCallStatusC) };
    if call_status.code != 0 {
        return Err(napi::Error::from_reason(
            "rustbuffer_from_bytes failed".to_string(),
        ));
    }
    Ok(rb)
}

/// Wrap externally-managed memory as a JS `Uint8Array` (via napi external ArrayBuffer).
///
/// Only under [`crate::buffers::BufferViews::Alias`]: Electron's memory cage refuses it.
///
/// Unlike [`create_uint8array`], this **does not copy**: the returned typed array is a
/// view directly over `data`. The caller is responsible for keeping the memory alive
/// for as long as JS holds the view—we pass a no-op finalizer because the codegen-emitted
/// wrapper drops the JS reference before the corresponding `rustbuffer_free` runs.
///
/// # Safety
///
/// - `raw_env` must be a valid `napi_env` for the current callback scope.
/// - `data` must point to at least `len` readable+writable bytes that remain alive
///   for the lifetime of the returned typed array (ignored when `len == 0`).
pub unsafe fn create_external_uint8array(
    raw_env: napi::sys::napi_env,
    data: *mut u8,
    len: usize,
) -> napi::Result<napi::sys::napi_value> {
    // No-op finalizer: ownership stays with the Rust library; codegen will call
    // `rustbuffer_free` explicitly. Using `napi_create_external_arraybuffer` with
    // a null finalizer is technically permitted, but napi engines (Node 18+) emit
    // a warning. A trivial extern "C" callback that does nothing is safer.
    extern "C" fn noop_finalize(_env: napi::sys::napi_env, _data: *mut c_void, _hint: *mut c_void) {
    }

    let mut arraybuffer = std::ptr::null_mut();
    // SAFETY: raw_env is valid (precondition); `data`+`len` describe a valid byte
    // range we intend to expose; the finalizer is a static extern "C" function.
    let status = unsafe {
        napi::sys::napi_create_external_arraybuffer(
            raw_env,
            data as *mut c_void,
            len,
            Some(noop_finalize),
            std::ptr::null_mut(),
            &mut arraybuffer,
        )
    };
    if status != napi::sys::Status::napi_ok {
        return Err(napi::Error::from_reason(
            "Failed to create external ArrayBuffer".to_string(),
        ));
    }

    let mut typedarray = std::ptr::null_mut();
    // SAFETY: arraybuffer is the napi_value just created above; byte_offset=0
    // and length=len match the ArrayBuffer's size, so the view covers exactly
    // the entire buffer with no out-of-bounds region.
    let status = unsafe {
        napi::sys::napi_create_typedarray(
            raw_env,
            napi::sys::TypedarrayType::uint8_array,
            len,
            arraybuffer,
            0,
            &mut typedarray,
        )
    };
    if status != napi::sys::Status::napi_ok {
        return Err(napi::Error::from_reason(
            "Failed to create Uint8Array view".to_string(),
        ));
    }
    Ok(typedarray)
}

/// Free a [`RustBufferC`] via the provided free function pointer.
///
/// The triple guard—data not null, capacity > 0, free pointer not null—
/// prevents double-frees and no-ops for empty buffers. A zero-capacity buffer
/// was never allocated, so there is nothing to free; a null data pointer
/// signals the same. A null `free_ptr` occurs when the symbol could not be
/// resolved (e.g., during early initialization), and calling through it would
/// be undefined behavior.
///
/// # Safety
///
/// - `free_ptr`, if non-null, must point to a valid `rustbuffer_free` function
///   with the signature `extern "C" fn(RustBufferC, *mut RustCallStatusC)`.
/// - `rb` must have been allocated by the same library whose `rustbuffer_free`
///   is pointed to by `free_ptr`.
pub unsafe fn free_rustbuffer(rb: RustBufferC, free_ptr: *const c_void) {
    if !rb.data.is_null() && rb.capacity > 0 && !free_ptr.is_null() {
        // SAFETY: free_ptr was resolved via dlsym from a loaded library and has
        // the signature `extern "C" fn(RustBufferC, *mut RustCallStatusC)`.
        // The transmute reinterprets the raw `*const c_void` as a function
        // pointer of the correct type. The non-null check above guarantees we
        // are not transmuting a null pointer.
        let free_fn: RustBufferFreeFn = unsafe { std::mem::transmute(free_ptr) };
        let mut status = RustCallStatusC::default();
        // SAFETY: rb is a valid RustBufferC that was allocated by the same
        // library's rustbuffer_alloc or rustbuffer_from_bytes (precondition).
        // We pass a stack-allocated RustCallStatusC for the function to write
        // its status into; its address is valid for the duration of the call.
        unsafe { free_fn(rb, &mut status as *mut _) };
    }
}

/// Clears and returns the pending JS exception, if there is one.
///
/// # Safety
///
/// `raw_env` must be the live env of the current napi call, on its own thread.
pub unsafe fn take_pending_exception(
    raw_env: napi::sys::napi_env,
) -> Option<napi::sys::napi_value> {
    let mut pending = false;
    let mut exception = std::ptr::null_mut();
    // SAFETY: `raw_env` is live and on this thread (precondition); the out-pointers are locals.
    unsafe {
        napi::sys::napi_is_exception_pending(raw_env, &mut pending);
        if !pending {
            return None;
        }
        napi::sys::napi_get_and_clear_last_exception(raw_env, &mut exception);
    }
    Some(exception)
}

/// Clears a JS exception that `what` left pending, logging it in debug builds.
///
/// Native code that runs several pieces of work in one napi callback needs this between
/// them: a pending exception makes every later napi call in the callback fail, and is thrown
/// out of the callback when it returns, far from whatever raised it.
///
/// # Safety
///
/// As for [`take_pending_exception`].
pub unsafe fn clear_pending_exception(raw_env: napi::sys::napi_env, what: &str) {
    // SAFETY: as this function's own contract.
    let Some(_exception) = (unsafe { take_pending_exception(raw_env) }) else {
        return;
    };
    #[cfg(debug_assertions)]
    {
        // SAFETY: `_exception` is a live value just taken from `raw_env`.
        let shown = unsafe {
            <napi::JsUnknown as napi::NapiValue>::from_raw_unchecked(raw_env, _exception)
        }
        .coerce_to_string()
        .and_then(|s| s.into_utf8())
        .and_then(|s| s.into_owned());
        // SAFETY: as above; coercing can throw, and that exception is not wanted either.
        unsafe { take_pending_exception(raw_env) };
        match shown {
            Ok(shown) => {
                eprintln!("uniffi-runtime-napi: {what} threw, and it was dropped: {shown}")
            }
            Err(_) => eprintln!("uniffi-runtime-napi: {what} threw, and it was dropped"),
        }
    }
    #[cfg(not(debug_assertions))]
    let _ = what;
}
