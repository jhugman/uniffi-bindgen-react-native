/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// The runner's own exports, which no rung owns. The counting allocator lives
// in `conformance-alloc`, which every conformance crate links, so the leak
// checks count the same way in each.
use std::sync::Mutex;

/// Every allocation this crate currently owns.
#[uniffi::export]
pub fn harness_live_allocations() -> i32 {
    conformance_alloc::live_allocations()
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
