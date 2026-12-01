/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! Completions waiting for a host's JS thread.
//!
//! A host whose futures finish off its JS thread pushes each completion here,
//! and core asks the host to drain only when the queue goes from empty to
//! non-empty, so a burst of completions costs one JS task, not one each.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::future_driver::FutureTaskFn;

/// Asks the host to call [`CompletionQueue::drain`] soon on its JS thread.
/// It is called from whichever thread pushed, so it must not block.
pub type DrainSoonFn = extern "C" fn(user_data: *const c_void);

/// A FIFO of opaque `(task, task_data)` completions, run by
/// [`drain`](Self::drain) on the host's JS thread.
///
/// The host must run `drain` soon after each `drain_soon`. Until a drain
/// empties the queue, later pushes do not ask again, so a host that drops a
/// request never drains this queue again; that is acceptable only while the
/// runtime is going away.
pub struct CompletionQueue {
    /// `task_data` travels as a `usize` because a raw pointer is not `Send`.
    entries: Mutex<VecDeque<(FutureTaskFn, usize)>>,
    drain_soon: DrainSoonFn,
    user_data: *const c_void,
}

// SAFETY: `user_data` and each `task_data` are opaque to the queue: it never
// dereferences them, only hands them back to the host's own functions. The
// host that supplies them answers for using them from the threads it pushes
// and drains on.
unsafe impl Send for CompletionQueue {}
// SAFETY: as for `Send`; the entries themselves are behind the mutex.
unsafe impl Sync for CompletionQueue {}

impl CompletionQueue {
    pub fn new(drain_soon: DrainSoonFn, user_data: *const c_void) -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
            drain_soon,
            user_data,
        }
    }

    /// Queues `task(task_data)` for the next drain, and asks for one if the
    /// queue was empty. The emptiness check and the push share one lock: a
    /// push that saw a non-empty queue whose drain then took everything
    /// would otherwise strand its task with no drain coming.
    pub fn push(&self, task: FutureTaskFn, task_data: *mut c_void) {
        let was_empty = {
            let mut entries = self.entries();
            let was_empty = entries.is_empty();
            entries.push_back((task, task_data as usize));
            was_empty
        };
        // Outside the lock, so a host that drains inline cannot deadlock.
        if was_empty {
            (self.drain_soon)(self.user_data);
        }
    }

    /// Runs, in order, every task queued when it began. One pushed while it
    /// runs finds the queue empty and asks for a drain of its own, so a
    /// drain's work is bounded.
    pub fn drain(&self) {
        let taken = mem::take(&mut *self.entries());
        for (task, task_data) in taken {
            task(task_data as *mut c_void);
        }
    }

    /// Recovers a poisoned lock rather than panicking: hosts call `push` and
    /// `drain` from extern "C" fns that must not unwind, and the deque is
    /// valid after any panic in a holder.
    fn entries(&self) -> MutexGuard<'_, VecDeque<(FutureTaskFn, usize)>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{mpsc, Mutex, PoisonError};
    use std::thread;
    use std::time::Duration;

    // Tasks and `drain_soon` are extern "C", so nothing in them asserts or
    // unwraps: a panic there aborts the whole test process.

    const WAIT: Duration = Duration::from_secs(10);

    struct Probe {
        requests: AtomicUsize,
        ran: Mutex<Vec<usize>>,
        asked: Mutex<mpsc::Sender<()>>,
    }

    impl Probe {
        fn requests(&self) -> usize {
            self.requests.load(Ordering::SeqCst)
        }

        fn ran(&self) -> Vec<usize> {
            self.ran
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    extern "C" fn drain_soon(user_data: *const c_void) {
        // SAFETY: `fresh` made `user_data` from a leaked `Probe`.
        let probe = unsafe { &*user_data.cast::<Probe>() };
        probe.requests.fetch_add(1, Ordering::SeqCst);
        let asked = probe.asked.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = asked.send(());
    }

    /// A fresh queue, its probe, and the receiver its drain requests reach.
    fn fresh() -> (&'static Probe, &'static CompletionQueue, mpsc::Receiver<()>) {
        let (asked, asked_rx) = mpsc::channel();
        let probe: &'static Probe = Box::leak(Box::new(Probe {
            requests: AtomicUsize::new(0),
            ran: Mutex::new(Vec::new()),
            asked: Mutex::new(asked),
        }));
        let user_data = (probe as *const Probe).cast();
        let queue = Box::leak(Box::new(CompletionQueue::new(drain_soon, user_data)));
        (probe, queue, asked_rx)
    }

    struct TaskCtx {
        probe: &'static Probe,
        queue: &'static CompletionQueue,
        id: usize,
        then_push: Option<usize>,
        ran_tx: Option<mpsc::Sender<usize>>,
    }

    extern "C" fn record(task_data: *mut c_void) {
        // SAFETY: `push` made `task_data` with `Box::into_raw`, and the queue
        // runs each task once.
        let ctx = unsafe { Box::from_raw(task_data.cast::<TaskCtx>()) };
        let mut ran = ctx.probe.ran.lock().unwrap_or_else(PoisonError::into_inner);
        ran.push(ctx.id);
        drop(ran);
        if let Some(next) = ctx.then_push {
            push(ctx.probe, ctx.queue, next, None, None);
        }
        if let Some(tx) = &ctx.ran_tx {
            let _ = tx.send(ctx.id);
        }
    }

    fn push(
        probe: &'static Probe,
        queue: &'static CompletionQueue,
        id: usize,
        then_push: Option<usize>,
        ran_tx: Option<mpsc::Sender<usize>>,
    ) {
        let ctx = Box::new(TaskCtx {
            probe,
            queue,
            id,
            then_push,
            ran_tx,
        });
        queue.push(record, Box::into_raw(ctx).cast());
    }

    #[test]
    fn the_first_push_asks_for_one_drain_per_burst() {
        let (probe, queue, _asked) = fresh();
        for id in 1..=3 {
            push(probe, queue, id, None, None);
        }
        assert_eq!(probe.requests(), 1);
        assert_eq!(probe.ran(), Vec::<usize>::new());

        queue.drain();
        assert_eq!(probe.ran(), [1, 2, 3]);

        push(probe, queue, 4, None, None);
        assert_eq!(probe.requests(), 2);
    }

    #[test]
    fn drain_runs_only_what_was_queued_when_it_began() {
        let (probe, queue, _asked) = fresh();
        push(probe, queue, 1, Some(2), None);

        queue.drain();
        assert_eq!(probe.ran(), [1]);
        assert_eq!(probe.requests(), 2);

        queue.drain();
        assert_eq!(probe.ran(), [1, 2]);
    }

    #[test]
    fn an_empty_drain_runs_nothing_and_asks_for_nothing() {
        let (probe, queue, _asked) = fresh();
        queue.drain();
        assert_eq!(probe.ran(), Vec::<usize>::new());
        assert_eq!(probe.requests(), 0);
    }

    #[test]
    fn concurrent_pushes_never_strand_a_task() {
        const PRODUCERS: usize = 8;
        const PER_PRODUCER: usize = 2000;
        let (probe, queue, asked) = fresh();

        let stop = &*Box::leak(Box::new(AtomicBool::new(false)));
        let drainer = thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                if asked.recv_timeout(Duration::from_millis(50)).is_ok() {
                    queue.drain();
                }
            }
        });

        // Each producer waits for its task to run before pushing the next, so
        // every push is a tail push: a stranded task is never rescued by a
        // later push from its own producer.
        let producers: Vec<_> = (0..PRODUCERS)
            .map(|producer| {
                thread::spawn(move || {
                    let (ran_tx, ran_rx) = mpsc::channel();
                    for seq in 0..PER_PRODUCER {
                        let id = producer * PER_PRODUCER + seq;
                        push(probe, queue, id, None, Some(ran_tx.clone()));
                        if ran_rx.recv_timeout(WAIT) != Ok(id) {
                            return Err(id);
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        let outcomes: Vec<_> = producers
            .into_iter()
            .map(|p| p.join().expect("a producer finishes"))
            .collect();
        stop.store(true, Ordering::SeqCst);
        drainer.join().expect("the drainer finishes");

        assert!(
            outcomes.iter().all(Result::is_ok),
            "stranded tasks: {outcomes:?}"
        );
        let mut ran = probe.ran();
        ran.sort_unstable();
        assert_eq!(ran, (0..PRODUCERS * PER_PRODUCER).collect::<Vec<_>>());
        let requests = probe.requests();
        assert!((1..=PRODUCERS * PER_PRODUCER).contains(&requests));
    }
}
