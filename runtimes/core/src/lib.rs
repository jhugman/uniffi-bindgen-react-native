/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! uniffi-runtime-core: engine-agnostic FFI mechanics for UniFFI player backends.
#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks)]

mod call;
mod callback;
mod cif;
mod completion_queue;
mod error;
mod ffi_type;
mod future;
mod future_driver;
mod library;
mod lifecycle;
mod module;
mod player_thread;
mod watchdog;

pub mod ffi_c_types;
pub mod slot;
pub mod spec;

#[cfg(test)]
mod test_support;

pub use call::{return_size, slot_size_align, ArgLayout, PreparedCall, SlotLayout};
pub use callback::{CallbackFnPtr, DispatchFn, IsJsThreadFn, OnJsThreadFn, VTableField};
pub use completion_queue::{CompletionQueue, DrainSoonFn};
pub use error::{Error, Result};
pub use ffi_type::{desc_from_name, tag_name_of, FfiTypeDesc, ALL_TAG_NAMES};
pub use future::{AsyncFunctionDef, RUST_FUTURE_CONTINUATION};
pub use future_driver::{
    FutureCompleteFn, FutureHost, FutureScheduleFn, FutureTaskFn, FUTURE_ABANDONED,
    FUTURE_COMPLETED,
};
pub use library::LibraryHandle;
pub use module::{
    slot_size_align_for_name, AbortCallbacksFn, Module, StructFieldLayout, StructLayout,
};
pub use player_thread::{
    label_current_task, player_thread_host, player_thread_schedule, watchdog_for_testing,
    PLAYER_THREAD_NAME,
};
pub use spec::{CallbackDef, FunctionDef, ModuleSpec, RustBufferSymbols, StructDef, StructField};
pub use watchdog::{platform_sink as watchdog_platform_sink, WatchdogSink, WATCHDOG_THREAD_NAME};
