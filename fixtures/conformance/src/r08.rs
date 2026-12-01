/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 8: async entries. Every body holds a `LiveFuture`, so a case can see
// that each future it started was dropped.
use std::sync::Arc;

use crate::harness::LiveFuture;

#[uniffi::export]
pub async fn r08_echo_u32(v: u32) -> u32 {
    let _live = LiveFuture::new();
    v
}

#[uniffi::export]
pub async fn r08_echo_string(s: String) -> String {
    let _live = LiveFuture::new();
    s
}

/// `len` bytes, each `(i + seed) % 256`.
#[uniffi::export]
pub async fn r08_bytes(len: u32, seed: u8) -> Vec<u8> {
    let _live = LiveFuture::new();
    (0..len).map(|i| (i as u8).wrapping_add(seed)).collect()
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum R08Error {
    #[error("rejected with code {code}")]
    Rejected { code: u32 },
    #[error("unexpected: {reason}")]
    Unexpected { reason: String },
}

impl From<uniffi::UnexpectedUniFFICallbackError> for R08Error {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Unexpected { reason: e.reason }
    }
}

/// Always fails, with `Rejected { code }`.
#[uniffi::export]
pub async fn r08_fail(code: u32) -> Result<u32, R08Error> {
    let _live = LiveFuture::new();
    Err(R08Error::Rejected { code })
}

#[uniffi::export]
pub async fn r08_panic(message: String) -> u32 {
    let _live = LiveFuture::new();
    panic!("{message}");
}

/// Returns `s` once the harness gate `gate` is open.
#[uniffi::export]
pub async fn r08_after(gate: u32, s: String) -> String {
    let _live = LiveFuture::new();
    crate::harness::gate(gate).await;
    s
}

#[derive(uniffi::Object)]
pub struct R08Counter {
    start: u32,
}

#[uniffi::export]
impl R08Counter {
    #[uniffi::constructor]
    pub async fn new(start: u32) -> Arc<Self> {
        let _live = LiveFuture::new();
        Arc::new(Self { start })
    }

    pub async fn add(&self, n: u32) -> u32 {
        let _live = LiveFuture::new();
        self.start + n
    }
}

/// Async callbacks Rust awaits. Every method is async, which keeps the crate
/// fit for `generate --async`, and fallible, so a failure completes through
/// every result struct.
#[uniffi::export(callback_interface)]
#[async_trait::async_trait]
pub trait R08Awaited: Send + Sync {
    async fn echo_u8(&self, v: u8) -> Result<u8, R08Error>;
    async fn echo_i8(&self, v: i8) -> Result<i8, R08Error>;
    async fn echo_u16(&self, v: u16) -> Result<u16, R08Error>;
    async fn echo_i16(&self, v: i16) -> Result<i16, R08Error>;
    async fn echo_u32(&self, v: u32) -> Result<u32, R08Error>;
    async fn echo_i32(&self, v: i32) -> Result<i32, R08Error>;
    async fn echo_u64(&self, v: u64) -> Result<u64, R08Error>;
    async fn echo_i64(&self, v: i64) -> Result<i64, R08Error>;
    async fn echo_f32(&self, v: f32) -> Result<f32, R08Error>;
    async fn echo_f64(&self, v: f64) -> Result<f64, R08Error>;
    async fn echo_string(&self, s: String) -> Result<String, R08Error>;
    async fn nothing(&self, v: u32) -> Result<(), R08Error>;
}

#[uniffi::export]
pub async fn r08_await_echo_u8(cb: Box<dyn R08Awaited>, v: u8) -> Result<u8, R08Error> {
    let _live = LiveFuture::new();
    cb.echo_u8(v).await
}

#[uniffi::export]
pub async fn r08_await_echo_i8(cb: Box<dyn R08Awaited>, v: i8) -> Result<i8, R08Error> {
    let _live = LiveFuture::new();
    cb.echo_i8(v).await
}

#[uniffi::export]
pub async fn r08_await_echo_u16(cb: Box<dyn R08Awaited>, v: u16) -> Result<u16, R08Error> {
    let _live = LiveFuture::new();
    cb.echo_u16(v).await
}

#[uniffi::export]
pub async fn r08_await_echo_i16(cb: Box<dyn R08Awaited>, v: i16) -> Result<i16, R08Error> {
    let _live = LiveFuture::new();
    cb.echo_i16(v).await
}

#[uniffi::export]
pub async fn r08_await_echo_u32(cb: Box<dyn R08Awaited>, v: u32) -> Result<u32, R08Error> {
    let _live = LiveFuture::new();
    cb.echo_u32(v).await
}

#[uniffi::export]
pub async fn r08_await_echo_i32(cb: Box<dyn R08Awaited>, v: i32) -> Result<i32, R08Error> {
    let _live = LiveFuture::new();
    cb.echo_i32(v).await
}

#[uniffi::export]
pub async fn r08_await_echo_u64(cb: Box<dyn R08Awaited>, v: u64) -> Result<u64, R08Error> {
    let _live = LiveFuture::new();
    cb.echo_u64(v).await
}

#[uniffi::export]
pub async fn r08_await_echo_i64(cb: Box<dyn R08Awaited>, v: i64) -> Result<i64, R08Error> {
    let _live = LiveFuture::new();
    cb.echo_i64(v).await
}

#[uniffi::export]
pub async fn r08_await_echo_f32(cb: Box<dyn R08Awaited>, v: f32) -> Result<f32, R08Error> {
    let _live = LiveFuture::new();
    cb.echo_f32(v).await
}

#[uniffi::export]
pub async fn r08_await_echo_f64(cb: Box<dyn R08Awaited>, v: f64) -> Result<f64, R08Error> {
    let _live = LiveFuture::new();
    cb.echo_f64(v).await
}

#[uniffi::export]
pub async fn r08_await_echo_string(cb: Box<dyn R08Awaited>, s: String) -> Result<String, R08Error> {
    let _live = LiveFuture::new();
    cb.echo_string(s).await
}

#[uniffi::export]
pub async fn r08_await_nothing(cb: Box<dyn R08Awaited>, v: u32) -> Result<(), R08Error> {
    let _live = LiveFuture::new();
    cb.nothing(v).await
}
