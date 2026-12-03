/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! State that outlives a JS runtime.
//!
//! The test-runner evaluates each script against two runtimes in one process
//! and never unloads this library between them, which is the shape of a React
//! Native full reload. Everything here is process-global on purpose: it is the
//! only way a test can hold something built by the first runtime and reach it
//! from the second.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

uniffi::setup_scaffolding!();

static ITERATIONS: AtomicU32 = AtomicU32::new(0);

/// How many runtimes have run the test script in this process, counting this
/// one. Each runtime gets a fresh module graph, so Rust state is the only thing
/// that can tell the two apart.
#[uniffi::export]
pub fn note_iteration() -> u32 {
    ITERATIONS.fetch_add(1, Ordering::Relaxed) + 1
}

#[uniffi::export(with_foreign)]
pub trait Greeter: Send + Sync {
    fn greet(&self) -> String;
}

static STASHED: Mutex<Option<Arc<dyn Greeter>>> = Mutex::new(None);

/// Keep `greeter` alive past the runtime that created it.
///
/// Whatever was stashed before is leaked rather than dropped. Dropping it calls
/// the foreign `uniffi_free` for a handle minted by a runtime that no longer
/// exists, and each runtime's handle map numbers from 1 again, so that free
/// lands on a live handle belonging to the runtime doing the dropping.
#[uniffi::export]
pub fn stash_greeter(greeter: Arc<dyn Greeter>) {
    let previous = STASHED.lock().expect("stash poisoned").replace(greeter);
    std::mem::forget(previous);
}

/// Call whatever is stashed, or `None` if nothing is.
#[uniffi::export]
pub fn invoke_stashed_greeter() -> Option<String> {
    let greeter = STASHED.lock().expect("stash poisoned").clone();
    greeter.map(|g| g.greet())
}

static PINGER_STARTED: AtomicBool = AtomicBool::new(false);
static PINGER_RETURNED: AtomicBool = AtomicBool::new(false);

/// Ping `greeter` from a Rust-owned thread until it stops answering.
///
/// Every call crosses threads, so each one is posted onto the JS thread and the
/// worker blocks until it runs. A runtime destroyed mid-rendezvous is what
/// strands the worker; a disarmed trampoline answers with an empty string,
/// which is the signal to stop.
#[uniffi::export]
pub fn start_foreign_thread_pinger(greeter: Arc<dyn Greeter>) {
    PINGER_STARTED.store(true, Ordering::Release);
    std::thread::spawn(move || {
        while greeter.greet() == "pong" {}
        PINGER_RETURNED.store(true, Ordering::Release);
    });
}

#[uniffi::export]
pub fn pinger_started() -> bool {
    PINGER_STARTED.load(Ordering::Acquire)
}

/// True once the pinger's thread has left its loop — the proof that a parked
/// rendezvous was released rather than waited on forever.
#[uniffi::export]
pub fn pinger_returned() -> bool {
    PINGER_RETURNED.load(Ordering::Acquire)
}

static ASYNC_PINGER_STARTED: AtomicBool = AtomicBool::new(false);
static ASYNC_PINGER_RETURNED: AtomicBool = AtomicBool::new(false);

/// Ping `greeter` from an async body until it stops answering, and return how
/// many answers it got.
///
/// The body runs on the player thread, so every call is a cross-thread
/// rendezvous, as `start_foreign_thread_pinger`'s are. The time bound turns a
/// body that ran on the JS thread, where the rendezvous cannot happen, into a
/// failure rather than a hang.
#[uniffi::export]
pub async fn ping_from_async_body(greeter: Arc<dyn Greeter>) -> u32 {
    ASYNC_PINGER_STARTED.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut count = 0;
    while Instant::now() < deadline && greeter.greet() == "pong" {
        count += 1;
    }
    ASYNC_PINGER_RETURNED.store(true, Ordering::Release);
    count
}

#[uniffi::export]
pub fn async_pinger_started() -> bool {
    ASYNC_PINGER_STARTED.load(Ordering::Acquire)
}

/// True once the async body has left its loop: the proof that its parked
/// rendezvous was released, and so that the player thread is free again.
#[uniffi::export]
pub fn async_pinger_returned() -> bool {
    ASYNC_PINGER_RETURNED.load(Ordering::Acquire)
}

#[derive(uniffi::Object)]
pub struct Token;

#[uniffi::export]
impl Token {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self)
    }
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum TokenError {
    #[error("the source did not answer")]
    Unanswered,
}

// Without this, a source that does not answer panics in the caller instead.
impl From<uniffi::UnexpectedUniFFICallbackError> for TokenError {
    fn from(_: uniffi::UnexpectedUniFFICallbackError) -> Self {
        TokenError::Unanswered
    }
}

/// A callback that hands back an object. Unlike a string, a handle has no
/// empty value for a dead runtime's callback to answer with.
#[uniffi::export(with_foreign)]
pub trait TokenSource: Send + Sync {
    fn next_token(&self) -> Result<Arc<Token>, TokenError>;
}

static TOKEN_TAKER_STARTED: AtomicBool = AtomicBool::new(false);
static TOKEN_TAKER_RETURNED: AtomicBool = AtomicBool::new(false);

/// Take tokens from `source` in an async body until it fails, and return how
/// many it gave. Each token is dropped as it arrives, which is where a null
/// handle lifted as a success would crash.
///
/// Time-bounded as `ping_from_async_body` is, and for the same reason.
#[uniffi::export]
pub async fn take_tokens_from_async_body(source: Arc<dyn TokenSource>) -> u32 {
    TOKEN_TAKER_STARTED.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut count = 0;
    while Instant::now() < deadline && source.next_token().is_ok() {
        count += 1;
    }
    TOKEN_TAKER_RETURNED.store(true, Ordering::Release);
    count
}

#[uniffi::export]
pub fn token_taker_started() -> bool {
    TOKEN_TAKER_STARTED.load(Ordering::Acquire)
}

/// True once the async body has left its loop: its source failed, as a dead
/// runtime's must, and the player thread is free again.
#[uniffi::export]
pub fn token_taker_returned() -> bool {
    TOKEN_TAKER_RETURNED.load(Ordering::Acquire)
}

static FIRST_ASYNC_BODY_THREAD: OnceLock<String> = OnceLock::new();

/// The label of the thread this async body runs on. The first one is kept, so
/// the next runtime can check it is served by the same thread.
#[uniffi::export]
pub async fn async_body_thread() -> String {
    let label = current_thread_label();
    FIRST_ASYNC_BODY_THREAD.get_or_init(|| label.clone());
    label
}

#[uniffi::export]
pub fn first_async_body_thread() -> String {
    FIRST_ASYNC_BODY_THREAD.get().cloned().unwrap_or_default()
}

/// The calling thread's label: its `ThreadId`, never its name. This cdylib
/// links its own copy of std, which spawned neither the player thread nor the
/// test-runner's JS thread, so it sees both as unnamed. The id is stable per
/// thread, so labels can still be compared.
#[uniffi::export]
pub fn current_thread_label() -> String {
    format!("{:?}", thread::current().id())
}
