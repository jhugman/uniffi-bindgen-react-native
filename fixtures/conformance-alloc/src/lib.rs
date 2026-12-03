/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

//! What both conformance crates link: a counting global allocator, and
//! `Jobs`, the table of threads a case starts.
//!
//! The allocator is for the conformance runner's leak checks.
//! RSS and heap sampling are too noisy to see one leaked buffer, so a
//! leak-checked case compares exact live counts across a second run of
//! itself.
//!
//! A global allocator is per cdylib, so each conformance crate links this
//! one and exports the count through its own harness. On wasm2 the player
//! allocates through the crate's allocator too (`rustbuffer_alloc`, vtable
//! structs), so each cdylib links exactly one counter, and it sees the
//! player's allocations as well as Rust's.
//!
//! The count is signed and never clamped: a negative count means something
//! freed memory it did not allocate here, and hiding that would hide a bug.
mod jobs;

pub use jobs::{live_threads, Jobs};

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicI32, Ordering};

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

/// Every allocation the linking cdylib currently owns.
pub fn live_allocations() -> i32 {
    LIVE.load(Ordering::Relaxed)
}
