/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

#[cfg(target_arch = "wasm32")]
extern crate uniffi_runtime_wasm as _;

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, LazyLock, Mutex,
    },
    time::Duration,
};

use futures::future::{AbortHandle, Abortable, Aborted};
use ubrn_testing::timer::{TimerFuture, TimerService};

// Async callback interface implemented in foreign code
#[uniffi::export(with_foreign)]
#[async_trait::async_trait]
pub trait AsyncParser: Send + Sync {
    // Simple async method
    async fn as_string(&self, delay_ms: i32, value: i32) -> String;
    // Async method that can throw
    async fn try_from_string(&self, delay_ms: i32, value: String) -> Result<i32, ParserError>;
    // Void return, which requires special handling
    async fn delay(&self, delay_ms: i32);
    // Void return that can also throw
    async fn try_delay(&self, delay_ms: String) -> Result<(), ParserError>;
}

#[derive(thiserror::Error, uniffi::Error, Debug)]
pub enum ParserError {
    #[error("NotAnInt")]
    NotAnInt,
    #[error("UnexpectedError")]
    UnexpectedError,
}

impl From<uniffi::UnexpectedUniFFICallbackError> for ParserError {
    fn from(_: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::UnexpectedError
    }
}

#[uniffi::export]
async fn as_string_using_trait(obj: Arc<dyn AsyncParser>, delay_ms: i32, value: i32) -> String {
    obj.as_string(delay_ms, value).await
}

#[uniffi::export]
async fn try_from_string_using_trait(
    obj: Arc<dyn AsyncParser>,
    delay_ms: i32,
    value: String,
) -> Result<i32, ParserError> {
    obj.try_from_string(delay_ms, value).await
}

#[uniffi::export]
async fn delay_using_trait(obj: Arc<dyn AsyncParser>, delay_ms: i32) {
    obj.delay(delay_ms).await
}

#[uniffi::export]
async fn try_delay_using_trait(
    obj: Arc<dyn AsyncParser>,
    delay_ms: String,
) -> Result<(), ParserError> {
    obj.try_delay(delay_ms).await
}

#[uniffi::export]
async fn cancel_delay_using_trait(obj: Arc<dyn AsyncParser>, delay_ms: i32) {
    let (abort_handle, abort_registration) = AbortHandle::new_pair();
    let aborter = sleep_then_abort(abort_handle);

    let future = Abortable::new(obj.delay(delay_ms), abort_registration);

    let (_, delay_result) = futures::join!(aborter, future);

    // Check the result of the aborted future
    assert_eq!(delay_result, Err(Aborted));
}

async fn sleep_then_abort(abort_handle: AbortHandle) {
    TimerFuture::sleep(Duration::from_millis(1)).await;
    abort_handle.abort();
}

/// Async function that says something after a certain time.
#[uniffi::export]
pub async fn say_after(ms: u16, who: String) -> String {
    TimerFuture::sleep(Duration::from_millis(ms.into())).await;

    format!("Hello, {who}!")
}

// The order of calls under `asyncDelivery`, where each call runs on a player
// thread in the order JS made it, and over a port, where port order keeps it.

static STEP: AtomicU32 = AtomicU32::new(0);

/// Holds the calling thread, standing for a player thread busy with earlier
/// work. Nothing calls it on wasm32.
#[uniffi::export]
pub fn block_ms(ms: u32) {
    std::thread::sleep(Duration::from_millis(ms.into()));
}

#[uniffi::export]
pub fn set_step(n: u32) {
    STEP.store(n, Ordering::SeqCst);
}

/// Sleeps before it stores, so an executor that ran calls concurrently would
/// let the next `step_is` overtake it. Nothing calls it on wasm32.
#[uniffi::export]
pub fn set_step_slowly(n: u32) {
    std::thread::sleep(Duration::from_millis(2));
    STEP.store(n, Ordering::SeqCst);
}

#[uniffi::export]
pub fn step_is(n: u32) -> bool {
    STEP.load(Ordering::SeqCst) == n
}

// Live tokens per id. Per id, not one count, because a token an earlier test
// left to the garbage collector is freed at a moment no test controls.
static TOKENS: LazyLock<Mutex<HashMap<u32, i32>>> = LazyLock::new(Default::default);

fn adjust_token_count(id: u32, by: i32) {
    *TOKENS.lock().unwrap().entry(id).or_insert(0) += by;
}

#[derive(uniffi::Object)]
pub struct Token {
    id: u32,
}

#[uniffi::export]
impl Token {
    pub fn id(&self) -> u32 {
        self.id
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        adjust_token_count(self.id, -1);
    }
}

#[uniffi::export]
pub fn make_token(id: u32) -> Arc<Token> {
    adjust_token_count(id, 1);
    Arc::new(Token { id })
}

/// Signed, so a lift that drops a count JS never gave shows below 0 while the
/// token's memory is still live. It cannot see a use after free: a freed
/// token's refcount no longer reads 0, so no second `Drop` follows.
#[uniffi::export]
pub fn token_count(id: u32) -> i32 {
    TOKENS.lock().unwrap().get(&id).copied().unwrap_or(0)
}

#[uniffi::export]
pub fn consume_token(token: Arc<Token>) -> u32 {
    token.id
}

/// Reads the count while the call holds `t`, from the map alone, never from
/// `t`, which a `free` that ran first has already freed. That `free` was the
/// legitimate last decrement, so only a count read now can see it.
#[uniffi::export]
pub fn count_while_held(t: Arc<Token>, id: u32) -> i32 {
    let _held = t;
    token_count(id)
}

#[uniffi::export(with_foreign)]
#[async_trait::async_trait]
pub trait TokenSource: Send + Sync {
    async fn make(&self) -> Arc<Token>;
}

/// The Rust that awaits `make` runs on a thread of its own, so it uses the
/// returned handle the moment `complete` reaches Rust: before the object's
/// `clone`, unless both go through one queue in JS order.
#[uniffi::export]
pub async fn take_token_on_another_thread(source: Arc<dyn TokenSource>) -> u32 {
    let (tx, rx) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let token = futures::executor::block_on(source.make());
        let _ = tx.send(token.id);
    });
    rx.await.unwrap_or(0)
}

/// A `u32` whose lift always fails.
pub struct Rejecting(u32);

uniffi::custom_type!(Rejecting, u32, {
    lower: |r| r.0,
    try_lift: |_value| Err(uniffi::deps::anyhow::anyhow!("Rejecting always fails to lift")),
});

/// uniffi lifts `t`, then fails on `r`, inside the start export, before any
/// future exists, and drops `t`'s `Arc` there. Started before `t`'s `clone`
/// lands, that drop frees a token JS still holds.
#[uniffi::export]
pub async fn consume_token_and_rejecting(t: Arc<Token>, r: Rejecting) -> u32 {
    t.id + r.0
}

#[uniffi::export(with_foreign)]
#[async_trait::async_trait]
pub trait AsyncListener: Send + Sync {
    async fn on_progress(&self, value: u32);
    async fn on_event(&self, value: u32) -> u32;
}

static PROGRESS: AtomicU32 = AtomicU32::new(0);

#[uniffi::export]
pub fn record_progress() {
    PROGRESS.fetch_add(1, Ordering::SeqCst);
}

#[derive(uniffi::Record)]
pub struct NotifyOutcome {
    pub reply_sum: u32,
    pub progress_lagged: u32,
}

/// Awaits each listener method in turn. `progress_lagged` counts the times a
/// `record_progress()` the listener made had not landed when the body resumed.
#[uniffi::export]
pub async fn notify_then_return(listener: Arc<dyn AsyncListener>, times: u32) -> NotifyOutcome {
    let mut out = NotifyOutcome {
        reply_sum: 0,
        progress_lagged: 0,
    };
    for i in 1..=times {
        let before = PROGRESS.load(Ordering::SeqCst);
        listener.on_progress(i).await;
        if PROGRESS.load(Ordering::SeqCst) != before + 1 {
            out.progress_lagged += 1;
        }
        out.reply_sum += listener.on_event(i).await;
    }
    out
}

uniffi::setup_scaffolding!();
