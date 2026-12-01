/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 13: close. Its cases close a channel of their own, so most of what
// they call is borrowed: they park `r08_after` on harness gates. Rung 13 owns
// these so that its coverage check has something to check.
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

static LIVE: AtomicU32 = AtomicU32::new(0);

#[derive(uniffi::Object)]
pub struct R13Object;

#[uniffi::export]
impl R13Object {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        LIVE.fetch_add(1, Ordering::SeqCst);
        Arc::new(Self)
    }
}

impl Drop for R13Object {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

#[uniffi::export]
pub fn r13_live_objects() -> u32 {
    LIVE.load(Ordering::SeqCst)
}
