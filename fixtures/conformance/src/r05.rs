/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 5: vtables. Both traits are method-less: a sync method would make
// `generate --async` fail for the channel flavours, and an async one belongs
// to rung 8. Handles alone exercise registration, clone and free.
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

static LIVE: AtomicU32 = AtomicU32::new(0);
static HELD: Mutex<Vec<Arc<dyn R05Token>>> = Mutex::new(Vec::new());

#[uniffi::export(with_foreign)]
pub trait R05Token: Send + Sync {}

/// A second interface, so a script can tell two traits' handles apart.
#[uniffi::export(callback_interface)]
pub trait R05Probe: Send + Sync {}

struct RustToken;

impl R05Token for RustToken {}

impl Drop for RustToken {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

#[uniffi::export]
pub fn r05_rust_token() -> Arc<dyn R05Token> {
    LIVE.fetch_add(1, Ordering::SeqCst);
    Arc::new(RustToken)
}

#[uniffi::export]
pub fn r05_live_rust_tokens() -> u32 {
    LIVE.load(Ordering::SeqCst)
}

#[uniffi::export]
pub fn r05_drop(_t: Arc<dyn R05Token>) {}

#[uniffi::export]
pub fn r05_echo(t: Arc<dyn R05Token>) -> Arc<dyn R05Token> {
    t
}

#[uniffi::export]
pub fn r05_hold(t: Arc<dyn R05Token>) {
    HELD.lock().unwrap().push(t);
}

#[uniffi::export]
pub fn r05_held() -> u32 {
    HELD.lock().unwrap().len() as u32
}

/// Returns a clone of the last token held.
#[uniffi::export]
pub fn r05_echo_held() -> Arc<dyn R05Token> {
    HELD.lock()
        .unwrap()
        .last()
        .expect("r05_echo_held with nothing held")
        .clone()
}

#[uniffi::export]
pub fn r05_release() {
    HELD.lock().unwrap().clear();
}

#[uniffi::export]
pub fn r05_drop_probe(_p: Box<dyn R05Probe>) {}
