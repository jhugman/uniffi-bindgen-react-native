/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 9: cancel and abort. Futures parked on a gate or on an async callback,
// for JS to abort, and one that drops a callback's future Rust no longer needs.
// Every body holds a `LiveFuture`, so a case can see that its future was
// dropped.
use std::future::{poll_fn, Future};
use std::task::Poll;

use crate::harness::LiveFuture;
use crate::r08::R08Error;

/// Returns `gate` once the harness gate `gate` is open.
#[uniffi::export]
pub async fn r09_parked(gate: u32) -> u32 {
    let _live = LiveFuture::new();
    crate::harness::gate(gate).await;
    gate
}

/// Fallible, as rung 8's methods are, so a failure has somewhere to go.
#[uniffi::export(callback_interface)]
#[async_trait::async_trait]
pub trait R09Awaited: Send + Sync {
    async fn wait(&self, v: u32) -> Result<u32, R08Error>;
}

#[uniffi::export]
pub async fn r09_await(cb: Box<dyn R09Awaited>, v: u32) -> Result<u32, R08Error> {
    let _live = LiveFuture::new();
    cb.wait(v).await
}

/// True if the gate opened before the callback completed, in which case the
/// callback's future is dropped unfinished. The callback is polled first, so
/// with the gate already open Rust calls the method and drops its future in
/// one poll.
#[uniffi::export]
pub async fn r09_await_or_gate(cb: Box<dyn R09Awaited>, gate: u32) -> bool {
    let _live = LiveFuture::new();
    let mut wait = Some(cb.wait(0));
    let mut gate = std::pin::pin!(crate::harness::gate(gate));
    poll_fn(move |cx| {
        if let Some(w) = wait.as_mut() {
            if w.as_mut().poll(cx).is_ready() {
                return Poll::Ready(false);
            }
        }
        if gate.as_mut().poll(cx).is_ready() {
            wait = None;
            return Poll::Ready(true);
        }
        Poll::Pending
    })
    .await
}
