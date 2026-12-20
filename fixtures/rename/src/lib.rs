/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};

/// An object renamed to `RenamedCounter` in `uniffi.toml`.
///
/// Every way of getting one from Rust (the constructor, a function, a method) blesses the
/// pointer, so each of them checks the name of the `bless_pointer` FFI function.
#[derive(uniffi::Object)]
pub struct Counter {
    count: AtomicU32,
}

#[uniffi::export]
impl Counter {
    #[uniffi::constructor]
    pub fn new(start: u32) -> Self {
        Self {
            count: AtomicU32::new(start),
        }
    }

    pub fn increment(&self) -> u32 {
        self.count.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn count(&self) -> u32 {
        self.count.load(Ordering::SeqCst)
    }

    pub fn copy(&self) -> Arc<Counter> {
        Arc::new(Counter::new(self.count()))
    }
}

#[uniffi::export]
pub fn make_counter(start: u32) -> Arc<Counter> {
    Arc::new(Counter::new(start))
}

uniffi::setup_scaffolding!();
