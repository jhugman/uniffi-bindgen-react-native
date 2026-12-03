/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

#[cfg(target_arch = "wasm32")]
extern crate uniffi_runtime_wasm as _;

mod platform_specific;
use platform_specific::acquire_with_timeout;
use ubrn_testing::timer::{TimerFuture, TimerService};

use std::{
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::Duration,
};

/// Sync function.
#[uniffi::export]
pub fn greet(who: String) -> String {
    format!("Hello, {who}")
}

/// Async function that is immediately ready.
///
/// (This one is defined in the UDL to test UDL support)
pub async fn always_ready() -> bool {
    true
}

#[uniffi::export]
pub async fn void() {}

/// Async function that says something after 2s.
#[uniffi::export]
pub async fn say() -> String {
    TimerFuture::sleep(Duration::from_secs(2)).await;

    "Hello, Future!".to_string()
}

/// Async function that says something after a certain time.
#[uniffi::export]
pub async fn say_after(ms: u16, who: String) -> String {
    TimerFuture::sleep(Duration::from_millis(ms.into())).await;

    format!("Hello, {who}!")
}

/// Async function that sleeps!
#[uniffi::export]
pub async fn sleep(ms: u16) -> bool {
    TimerFuture::sleep(Duration::from_millis(ms.into())).await;

    true
}

/// Async function that sleeps with no return type
#[uniffi::export]
pub async fn sleep_no_return(ms: u16) {
    TimerFuture::sleep(Duration::from_millis(ms.into())).await;
}

/// Async function that wakes itself `times` times, from inside its own poll,
/// before it completes with `times`: a future that yields to let other work
/// run, and so must not starve the microtasks queued beside it.
#[uniffi::export]
pub async fn wake_itself(times: u32) -> u32 {
    WakeItself { remaining: times }.await;
    times
}

struct WakeItself {
    remaining: u32,
}

impl Future for WakeItself {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.remaining == 0 {
            return Poll::Ready(());
        }
        self.remaining -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

// Our error.
#[derive(thiserror::Error, uniffi::Error, Debug)]
pub enum MyError {
    #[error("Foo")]
    Foo,
}

// An async function that can throw.
#[uniffi::export]
pub async fn fallible_me(do_fail: bool) -> Result<u8, MyError> {
    if do_fail {
        Err(MyError::Foo)
    } else {
        Ok(42)
    }
}

// An async function returning a struct that can throw.
#[uniffi::export]
pub async fn fallible_struct(do_fail: bool) -> Result<Arc<Megaphone>, MyError> {
    if do_fail {
        Err(MyError::Foo)
    } else {
        Ok(new_megaphone())
    }
}

/// Sync function that generates a new `Megaphone`.
///
/// It builds a `Megaphone` which has async methods on it.
#[uniffi::export]
pub fn new_megaphone() -> Arc<Megaphone> {
    Arc::new(Megaphone)
}

/// Async function that generates a new `Megaphone`.
#[uniffi::export]
pub async fn async_new_megaphone() -> Arc<Megaphone> {
    new_megaphone()
}

/// Async function that possibly generates a new `Megaphone`.
#[uniffi::export]
pub async fn async_maybe_new_megaphone(y: bool) -> Option<Arc<Megaphone>> {
    if y {
        Some(new_megaphone())
    } else {
        None
    }
}

/// Async function that inputs `Megaphone`.
#[uniffi::export]
pub async fn say_after_with_megaphone(megaphone: Arc<Megaphone>, ms: u16, who: String) -> String {
    megaphone.say_after(ms, who).await
}

/// A megaphone. Be careful with the neighbours.
#[derive(uniffi::Object)]
pub struct Megaphone;

#[uniffi::export]
impl Megaphone {
    // the default constructor - many bindings will not support this.
    #[uniffi::constructor]
    pub async fn new() -> Arc<Self> {
        TimerFuture::sleep(Duration::from_millis(0)).await;
        Arc::new(Self {})
    }

    // most should support this.
    #[uniffi::constructor]
    pub async fn secondary() -> Arc<Self> {
        TimerFuture::sleep(Duration::from_millis(0)).await;
        Arc::new(Self {})
    }

    /// An async method that yells something after a certain time.
    pub async fn say_after(self: Arc<Self>, ms: u16, who: String) -> String {
        say_after(ms, who).await.to_uppercase()
    }

    /// An async method without any extra arguments.
    pub async fn silence(&self) -> String {
        String::new()
    }

    /// An async method that can throw.
    pub async fn fallible_me(self: Arc<Self>, do_fail: bool) -> Result<u8, MyError> {
        if do_fail {
            Err(MyError::Foo)
        } else {
            Ok(42)
        }
    }
}

#[derive(uniffi::Object)]
pub struct FallibleMegaphone;

#[uniffi::export]
impl FallibleMegaphone {
    // the default constructor - many bindings will not support this.
    #[uniffi::constructor]
    pub async fn new() -> Result<Arc<Self>, MyError> {
        Err(MyError::Foo)
    }
}

pub struct UdlMegaphone;

impl UdlMegaphone {
    pub async fn new() -> Self {
        Self {}
    }

    pub async fn secondary() -> Self {
        Self {}
    }

    pub async fn say_after(self: Arc<Self>, ms: u16, who: String) -> String {
        say_after(ms, who).await.to_uppercase()
    }
}

#[derive(uniffi::Record)]
pub struct MyRecord {
    pub a: String,
    pub b: u32,
}

#[uniffi::export]
pub async fn new_my_record(a: String, b: u32) -> MyRecord {
    MyRecord { a, b }
}

#[derive(uniffi::Record)]
pub struct SharedResourceOptions {
    pub release_after_ms: u16,
    pub timeout_ms: u16,
}

// Our error.
#[derive(thiserror::Error, uniffi::Error, Debug)]
pub enum AsyncError {
    #[error("Timeout")]
    Timeout,
}

#[cfg_attr(target_arch = "wasm32", uniffi::export)]
#[cfg_attr(not(target_arch = "wasm32"), uniffi::export(async_runtime = "tokio"))]
pub async fn use_shared_resource(options: SharedResourceOptions) -> Result<(), AsyncError> {
    acquire_with_timeout(options).await
}

// Sync exports, and one async, for pinning where and in what order a player
// runs calls. None of them runs on wasm32 with a blocking body: `block_ms`,
// `block_body_ms` and `set_step_slowly` are never called there.

static STEP: AtomicU32 = AtomicU32::new(0);
// Apart from STEP, so a test can tell whether one particular call reached the
// library.
static MARK: AtomicU32 = AtomicU32::new(0);

#[uniffi::export]
pub fn set_step(n: u32) {
    STEP.store(n, Ordering::SeqCst);
}

/// Sleeps before it stores, so an executor that ran calls concurrently would
/// let the next `step_is` overtake it.
#[uniffi::export]
pub fn set_step_slowly(n: u32) {
    std::thread::sleep(Duration::from_millis(2));
    STEP.store(n, Ordering::SeqCst);
}

#[uniffi::export]
pub fn step_is(n: u32) -> bool {
    STEP.load(Ordering::SeqCst) == n
}

#[uniffi::export]
pub fn mark(n: u32) {
    MARK.store(n, Ordering::SeqCst);
}

#[uniffi::export]
pub fn marked() -> u32 {
    MARK.load(Ordering::SeqCst)
}

#[uniffi::export]
pub fn echo_u32(v: u32) -> u32 {
    v
}

#[uniffi::export]
pub fn echo_bytes(v: Vec<u8>) -> Vec<u8> {
    v
}

#[uniffi::export]
pub fn fail_sync(do_fail: bool) -> Result<u32, MyError> {
    if do_fail {
        Err(MyError::Foo)
    } else {
        Ok(0)
    }
}

/// Holds whichever thread runs it, so calls posted after it queue up.
#[uniffi::export]
pub fn block_ms(ms: u32) {
    std::thread::sleep(Duration::from_millis(ms.into()));
}

/// Holds the thread that polls it: an async call whose body blocks.
#[uniffi::export]
pub async fn block_body_ms(ms: u32) {
    std::thread::sleep(Duration::from_millis(ms.into()));
}

/// The calling thread's `ThreadId`, never its name: this cdylib links its own
/// copy of std, which spawned neither the player thread nor the JS thread, so
/// it sees both as unnamed. Ids are stable per thread, so labels compare.
#[uniffi::export]
pub fn current_thread_label() -> String {
    format!("{:?}", std::thread::current().id())
}

#[uniffi::export]
pub async fn body_thread_label() -> String {
    current_thread_label()
}

/// A sync call whose argument lowers through the object's `clonePointer`:
/// every `Megaphone` method is async.
#[uniffi::export]
pub fn touch_megaphone(_m: Arc<Megaphone>) -> u32 {
    1
}

/// The step its body sees, so a test can tell which calls ran before it.
#[uniffi::export]
pub async fn step_async() -> u32 {
    STEP.load(Ordering::SeqCst)
}

/// A `u32` whose lift ignores the value and records the step instead. uniffi
/// lifts an async function's arguments in its start export, before the future
/// exists, so the probe tells when the start ran, not when the body did.
pub struct StepProbe(u32);

uniffi::custom_type!(StepProbe, u32, {
    lower: |p| p.0,
    try_lift: |_value| Ok(StepProbe(STEP.load(Ordering::SeqCst))),
});

#[uniffi::export]
pub async fn step_seen_at_lift(p: StepProbe) -> u32 {
    p.0
}

uniffi::include_scaffolding!("async-calls");
