/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// The runner's own exports, which no rung owns. This crate is its own cdylib,
// so it links its own copy of the counter and needs its own canary leak.
use std::sync::Mutex;

/// Every allocation this crate currently owns.
#[uniffi::export]
pub fn harness_live_allocations() -> i32 {
    conformance_alloc::live_allocations()
}

/// The jobs this crate spawned and has not yet joined. A plain atomic load,
/// so it is safe on wasm2, where spawning a thread traps.
#[uniffi::export]
pub fn harness_live_threads() -> u32 {
    conformance_alloc::live_threads()
}

// Kept reachable rather than `mem::forget`-ten: the wasm32 build is
// `--release`, and the optimiser may remove an allocation nothing uses, and
// the count with it. `GlobalAlloc`'s docs say not to rely on an allocation
// happening at all.
static LEAKED: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// Leak `len` bytes for good, for a leak canary that needs a leak in Rust.
#[uniffi::export]
pub fn harness_leak(len: u32) {
    LEAKED.lock().unwrap().push(vec![0u8; len as usize]);
}
