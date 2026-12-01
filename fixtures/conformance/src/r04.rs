/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 4: object handles. The live count lets a script see when the last
// handle to an object is freed and the object is dropped.
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

static LIVE: AtomicU32 = AtomicU32::new(0);

#[derive(uniffi::Object)]
pub struct R04Counter {
    value: AtomicU32,
}

#[uniffi::export]
impl R04Counter {
    #[uniffi::constructor]
    pub fn new(start: u32) -> Arc<Self> {
        LIVE.fetch_add(1, Ordering::SeqCst);
        Arc::new(Self {
            value: AtomicU32::new(start),
        })
    }

    pub fn get(&self) -> u32 {
        self.value.load(Ordering::SeqCst)
    }

    /// Returns the new value.
    pub fn increment(&self) -> u32 {
        self.value.fetch_add(1, Ordering::SeqCst) + 1
    }
}

impl Drop for R04Counter {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

#[uniffi::export]
pub fn r04_counter_value(counter: Arc<R04Counter>) -> u32 {
    counter.get()
}

#[uniffi::export]
pub fn r04_live_counters() -> u32 {
    LIVE.load(Ordering::SeqCst)
}
