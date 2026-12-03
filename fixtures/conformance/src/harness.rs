/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// A counting global allocator, for the runner's leak checks. RSS and heap
// sampling are too noisy to see one leaked buffer, so a leak-checked case
// compares exact live counts across a second run of itself. A global
// allocator is per cdylib, so this crate carries its own.
//
// The counts are signed and never clamped: a negative count means something
// freed memory it did not allocate here, and hiding that would hide a bug.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Mutex;

static LIVE: AtomicI32 = AtomicI32::new(0);

struct CountingAlloc;

// SAFETY: delegates every allocation to the System allocator unchanged; the
// counter only observes each call and never alters the returned pointer.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() {
            LIVE.fetch_add(1, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
        System.dealloc(ptr, layout);
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// Every allocation this crate currently owns.
#[uniffi::export]
pub fn harness_live_allocations() -> i32 {
    LIVE.load(Ordering::Relaxed)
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
