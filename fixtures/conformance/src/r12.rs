/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 12: frees that finalizers issue. The cases drop handles and let a
// collection free them, so Rust only counts what is alive.
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use crate::harness::LiveFuture;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static LIVE_RUST_TOKENS: AtomicU32 = AtomicU32::new(0);

// Method-less, as `R05Token` is: a sync method would make `generate --async`
// fail for the channel flavours.
#[uniffi::export(with_foreign)]
pub trait R12Token: Send + Sync {}

struct RustToken;

impl R12Token for RustToken {}

impl Drop for RustToken {
    fn drop(&mut self) {
        LIVE_RUST_TOKENS.fetch_sub(1, Ordering::SeqCst);
    }
}

#[uniffi::export]
pub fn r12_rust_token() -> Arc<dyn R12Token> {
    LIVE_RUST_TOKENS.fetch_add(1, Ordering::SeqCst);
    Arc::new(RustToken)
}

#[uniffi::export]
pub fn r12_live_rust_tokens() -> u32 {
    LIVE_RUST_TOKENS.load(Ordering::SeqCst)
}

#[derive(uniffi::Object)]
pub struct R12Object {
    value: u32,
    // Dropped with the fields, after `Drop::drop` and under no lock: dropping
    // a foreign token calls its vtable `uniffi_free`, which runs JS inside
    // this free on a sync player. Held only to be dropped.
    _token: Option<Arc<dyn R12Token>>,
}

impl R12Object {
    fn make(value: u32, token: Option<Arc<dyn R12Token>>) -> Arc<Self> {
        LIVE_OBJECTS.fetch_add(1, Ordering::SeqCst);
        Arc::new(Self {
            value,
            _token: token,
        })
    }
}

#[uniffi::export]
impl R12Object {
    #[uniffi::constructor]
    pub fn new(value: u32) -> Arc<Self> {
        Self::make(value, None)
    }

    #[uniffi::constructor]
    pub fn holding(token: Arc<dyn R12Token>) -> Arc<Self> {
        Self::make(0, Some(token))
    }
}

impl Drop for R12Object {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::SeqCst);
    }
}

#[uniffi::export]
pub fn r12_live_objects() -> u32 {
    LIVE_OBJECTS.load(Ordering::SeqCst)
}

/// Returns `o`'s value once the harness gate `gate` is open. The future holds
/// its own reference, as generated code's clone gives it, so a finalizer free
/// of the caller's handle while it waits must not drop the object.
#[uniffi::export]
pub async fn r12_wait(o: Arc<R12Object>, gate: u32) -> u32 {
    let _live = LiveFuture::new();
    crate::harness::gate(gate).await;
    o.value
}
