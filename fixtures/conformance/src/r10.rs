/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 10: futures woken from another thread, and async callbacks awaited
// from one. These exports exist on every target, wasm32 included, where
// spawning a thread traps. No wasm2 case calls them, because every rung 10
// case needs `threads`.
use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Wake};
use std::thread::{self, Thread};

use conformance_alloc::Jobs;

use crate::r08::R08Error;

// Every rung 10 thread reports a `String` or an `R08Error`.
static JOBS: Jobs<Result<String, R08Error>> = Jobs::new();

/// Opens each gate from a new thread, in the order given, and returns the
/// job id at once. The thread reports how many gates it found.
#[uniffi::export]
pub fn r10_open_on_thread(gates: Vec<u32>) -> u32 {
    JOBS.spawn(move || {
        let opened = gates
            .into_iter()
            .filter(|g| crate::harness::harness_gate_open(*g))
            .count();
        Ok(opened.to_string())
    })
}

#[uniffi::export]
pub fn r10_finished(job: u32) -> bool {
    JOBS.finished(job)
}

/// The thread's result, once it has finished. A running job is refused
/// rather than waited on.
#[uniffi::export]
pub fn r10_join(job: u32) -> Result<String, R08Error> {
    JOBS.join_or_reason(job)
        .unwrap_or_else(|reason| Err(R08Error::Unexpected { reason }))
}

/// Fallible, as rung 8's methods are, so a failure has somewhere to go.
#[uniffi::export(callback_interface)]
#[async_trait::async_trait]
pub trait R10Awaited: Send + Sync {
    async fn echo_string(&self, s: String) -> Result<String, R08Error>;
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

// The crate has no executor dependency, and this is enough for one future on
// its own thread: a spurious unpark just polls again. On wasm32 it compiles,
// and is never called.
fn block_on<F: Future>(f: F) -> F::Output {
    let waker = Arc::new(Unpark(thread::current())).into();
    let mut cx = Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        thread::park();
    }
}

/// Awaits `cb.echo_string(s)` on a new thread, and returns the job id at once.
/// The foreign future and the callback object are both dropped on the thread
/// before it finishes, so their frees are posted before `r10_finished` can say
/// true.
#[uniffi::export]
pub fn r10_await_on_thread(cb: Box<dyn R10Awaited>, s: String) -> u32 {
    JOBS.spawn(move || {
        let r = block_on(cb.echo_string(s));
        drop(cb);
        r
    })
}
