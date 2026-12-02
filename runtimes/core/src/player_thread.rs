/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! `ubrn-player`: one thread per process that runs future tasks in order, so
//! a host can poll async calls off its JS thread.
//!
//! One thread, not a pool, so tasks run in the order they were scheduled and
//! there is one thing to reason about on reload. A library that wants real
//! parallelism has its own runtime for that.
//!
//! It starts on first use and is never joined. A wake can reach `schedule`
//! after [`Module::disarm`](crate::Module::disarm) has returned, so the thread
//! must outlive every module; and joining it on reload could wait on a body
//! that is itself waiting for the dying JS thread.
//!
//! Tasks are `extern "C"`, so a panic in one aborts the process rather than
//! unwinding into this loop. The thread never dies quietly, which would leave
//! every later call unsettled.
//!
//! A watchdog logs a task that holds the player thread past 5 s and 30 s,
//! naming it, since Rust code on the player thread that waits for work queued
//! behind it otherwise hangs silently. It is on in every build: core ships
//! prebuilt, so an app's debug build never recompiles it.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use crate::future_driver::{FutureCompleteFn, FutureHost, FutureTaskFn};
use crate::watchdog::{Watchdog, WatchdogSink, FIRST_REPORT, SECOND_REPORT, WATCHDOG_THREAD_NAME};

pub const PLAYER_THREAD_NAME: &str = "ubrn-player";

/// Async bodies that ran on the JS thread now run here, and some (matrix-sdk)
/// nest deeply; an overflow on the player thread aborts the app. Untouched
/// pages cost address space, not memory.
const PLAYER_THREAD_STACK_SIZE: usize = 8 * 1024 * 1024;

/// `task_data` travels as a `usize` because a raw pointer is not `Send`.
type Task = (FutureTaskFn, usize);

static PLAYER_THREAD: OnceLock<Sender<Task>> = OnceLock::new();
static WATCHDOG: Watchdog = Watchdog::new(FIRST_REPORT, SECOND_REPORT, None);

thread_local! {
    // Clippy misreads this `const` initializer on targets without native
    // thread-locals, such as Android.
    #[allow(clippy::missing_const_for_thread_local)]
    static ON_PLAYER_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// A [`FutureScheduleFn`](crate::FutureScheduleFn) that queues the task at the
/// back of the player thread's FIFO. It never blocks and never runs the task
/// itself, though the player thread may start it before this returns.
/// `host_data` is ignored: each task's own data says which host it belongs to.
pub extern "C" fn player_thread_schedule(
    task: FutureTaskFn,
    task_data: *mut c_void,
    _host_data: *const c_void,
) {
    let player_thread = PLAYER_THREAD.get_or_init(start_player_thread);
    // Before the send, or the player thread could begin the task first.
    WATCHDOG.enqueued();
    player_thread
        .send((task, task_data as usize))
        .expect("the ubrn-player thread never exits");
}

/// Names the task the player thread is running, for the watchdog's line. The
/// label is copied. Does nothing on any other thread.
pub fn label_current_task(label: &str) {
    if ON_PLAYER_THREAD.with(Cell::get) {
        WATCHDOG.label(label);
    }
}

/// For tests: sets the watchdog's thresholds and sink for the whole process.
/// `None` restores the platform sink.
#[doc(hidden)]
pub fn watchdog_for_testing(first: Duration, second: Duration, sink: Option<WatchdogSink>) {
    WATCHDOG.set_for_testing(first, second, sink);
}

#[cfg(test)]
pub(crate) fn running_label() -> Option<String> {
    WATCHDOG.running_label()
}

#[cfg(test)]
pub(crate) fn queued() -> usize {
    WATCHDOG.queued()
}

/// A host whose tasks run on the player thread, reporting to `on_complete`
/// there.
pub fn player_thread_host(on_complete: FutureCompleteFn, host_data: *const c_void) -> FutureHost {
    FutureHost {
        schedule: player_thread_schedule,
        on_complete,
        host_data,
    }
}

fn start_player_thread() -> Sender<Task> {
    let (tx, rx) = mpsc::channel::<Task>();
    // The `JoinHandle` is dropped: the thread is never joined.
    thread::Builder::new()
        .name(PLAYER_THREAD_NAME.into())
        .stack_size(PLAYER_THREAD_STACK_SIZE)
        .spawn(move || {
            set_player_thread_priority();
            // Spawned here so it inherits the player thread's priority, not the
            // JS thread's.
            let _ = thread::Builder::new()
                .name(WATCHDOG_THREAD_NAME.into())
                .spawn(|| WATCHDOG.monitor());
            ON_PLAYER_THREAD.with(|on| on.set(true));
            for (task, task_data) in rx {
                WATCHDOG.begin();
                {
                    let _pool = AutoreleasePool::push();
                    task(task_data as *mut c_void);
                }
                WATCHDOG.end();
            }
        })
        .expect("spawn the ubrn-player thread");
    tx
}

/// One step below the JS thread, so the player thread never competes with
/// rendering and is not starved by background work.
#[cfg(target_vendor = "apple")]
fn set_player_thread_priority() {
    // SAFETY: it sets only the calling thread's QoS class and takes no
    // pointers. A failure leaves the default class, which still works.
    unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0) };
}

/// A thread inherits its creator's priority, and the player thread's creator is
/// React Native's JS thread, at `THREAD_PRIORITY_DISPLAY`. Without this reset
/// to the default the player thread would compete with rendering, and its
/// priority would depend on which thread first used it.
#[cfg(target_os = "android")]
fn set_player_thread_priority() {
    // SAFETY: it changes only this thread's nice value and takes no pointers.
    // Raising nice needs no privilege; a failure leaves the inherited
    // priority, which still works.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, 0) };
}

#[cfg(not(any(target_vendor = "apple", target_os = "android")))]
fn set_player_thread_priority() {}

/// Frees, when one task returns, what Apple frameworks autoreleased during
/// it. A thread's implicit pool drains only when the thread exits, and the
/// player thread never does.
#[cfg(target_vendor = "apple")]
struct AutoreleasePool(*mut c_void);

#[cfg(target_vendor = "apple")]
#[link(name = "objc")]
extern "C" {
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[cfg(target_vendor = "apple")]
impl AutoreleasePool {
    fn push() -> Self {
        // SAFETY: it takes no arguments; `drop` pops the token on this thread.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

#[cfg(target_vendor = "apple")]
impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        // SAFETY: the token came from `push` on this thread, and pools pushed
        // since are popped with it.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

#[cfg(not(target_vendor = "apple"))]
struct AutoreleasePool;

#[cfg(not(target_vendor = "apple"))]
impl AutoreleasePool {
    fn push() -> Self {
        Self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};
    use std::thread::{self, ThreadId};
    use std::time::{Duration, Instant};

    // These tests share the process's one player thread with every other core
    // test, so each asserts on its own data only. Nothing that runs on the
    // player thread asserts or unwraps: a panic there aborts the whole test
    // process.

    const WAIT: Duration = Duration::from_secs(10);

    type Job = Box<dyn FnOnce() + Send>;

    extern "C" fn run_boxed(data: *mut c_void) {
        // SAFETY: `run_on_player_thread` made `data` with `Box::into_raw`, and
        // the player thread runs each task once.
        let job = unsafe { Box::from_raw(data.cast::<Job>()) };
        job();
    }

    fn run_on_player_thread(f: impl FnOnce() + Send + 'static) {
        let job: Box<Job> = Box::new(Box::new(f));
        player_thread_schedule(run_boxed, Box::into_raw(job).cast(), std::ptr::null());
    }

    fn here() -> (Option<String>, ThreadId) {
        let me = thread::current();
        (me.name().map(String::from), me.id())
    }

    #[test]
    fn tasks_run_in_order_on_one_thread_named_ubrn_player() {
        let (tx, rx) = mpsc::channel();
        for seq in 0..1000 {
            let tx = tx.clone();
            run_on_player_thread(move || {
                let _ = tx.send((seq, here()));
            });
        }
        let got: Vec<_> = (0..1000)
            .map(|_| rx.recv_timeout(WAIT).expect("every task runs"))
            .collect();

        let seqs: Vec<_> = got.iter().map(|(seq, _)| *seq).collect();
        assert_eq!(seqs, (0..1000).collect::<Vec<_>>());
        assert!(got
            .iter()
            .all(|(_, (name, _))| name.as_deref() == Some(PLAYER_THREAD_NAME)));
        let threads: HashSet<_> = got.iter().map(|(_, (_, id))| *id).collect();
        assert_eq!(threads.len(), 1);
        assert!(!threads.contains(&thread::current().id()));
    }

    #[test]
    fn a_task_scheduled_from_a_task_runs_after_it_returns() {
        let (tx, rx) = mpsc::channel();
        run_on_player_thread(move || {
            let b_tx = tx.clone();
            run_on_player_thread(move || {
                let _ = b_tx.send("b");
            });
            let _ = tx.send("a-end");
        });
        let got = [rx.recv_timeout(WAIT), rx.recv_timeout(WAIT)].map(|r| r.expect("both ran"));
        assert_eq!(got, ["a-end", "b"]);
    }

    #[test]
    fn schedule_does_not_wait_for_a_busy_player_thread() {
        let (started_tx, started_rx) = mpsc::channel();
        // The drop guard: `release` drops here at the end, or while unwinding
        // from a failed assertion, and either way the blocked task returns.
        // Otherwise a failure here would stall the shared player thread, and
        // every other test on it would time out and hide it.
        let (release, release_rx) = mpsc::channel::<()>();
        run_on_player_thread(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        });
        started_rx
            .recv_timeout(WAIT)
            .expect("the blocking task starts");

        let count = Arc::new(AtomicUsize::new(0));
        let began = Instant::now();
        for _ in 0..10_000 {
            let count = count.clone();
            run_on_player_thread(move || {
                count.fetch_add(1, Ordering::SeqCst);
            });
        }
        assert!(began.elapsed() < Duration::from_secs(1));
        assert_eq!(count.load(Ordering::SeqCst), 0);

        drop(release);
        let deadline = Instant::now() + WAIT;
        while count.load(Ordering::SeqCst) < 10_000 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(count.load(Ordering::SeqCst), 10_000);
    }

    #[test]
    fn labels_name_only_the_task_on_the_player_thread_and_queued_tasks_are_counted() {
        /// Restores the production thresholds and sink, even while unwinding,
        /// so a failure here leaves no other test on lowered ones.
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                watchdog_for_testing(FIRST_REPORT, SECOND_REPORT, None);
            }
        }
        let (started_tx, started_rx) = mpsc::channel();
        // Declared before `_restore`, so it drops after: restore, then release.
        let (release, release_rx) = mpsc::channel::<()>();
        let _restore = Restore;
        run_on_player_thread(move || {
            label_current_task("p5-mine");
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        });
        started_rx.recv_timeout(WAIT).expect("the task starts");

        label_current_task("p5-intruder");
        // Other tests share the player thread, but nothing leaves the FIFO
        // while this task holds it.
        let q0 = queued();
        (0..3).for_each(|_| run_on_player_thread(|| {}));
        assert_eq!(running_label().as_deref(), Some("p5-mine"));
        let d = queued().wrapping_sub(q0);
        assert!((3..1 << 32).contains(&d), "{q0} +{d}");

        let secs = Duration::from_secs;
        assert_eq!(WATCHDOG.thresholds(), (secs(5), secs(30)));
        let (tx, rx) = mpsc::channel();
        // `try_running_label`, so a monitor that called this with its lock held fails, not hangs.
        let capture: WatchdogSink = Arc::new(move |line: &str| {
            let name = thread::current().name().map(String::from);
            let _ = tx.send((name, WATCHDOG.try_running_label(), line.to_string()));
        });
        watchdog_for_testing(Duration::from_millis(50), secs(60), Some(capture));
        let (name, label, line) = rx.recv_timeout(WAIT).expect("a report");
        assert_eq!(name.as_deref(), Some("ubrn-watchdog"));
        assert_eq!(label, Ok(Some("p5-mine".to_string())));
        assert!(
            line.starts_with("ubrn-player: p5-mine has run for 0 s"),
            "{line}"
        );
        // The second point is 60 s off, so a second line means a second monitor.
        let again = rx.recv_timeout(Duration::from_millis(300));
        assert!(again.is_err(), "{again:?}");
        drop(release);
    }

    #[test]
    fn the_player_thread_has_an_8_mib_stack() {
        let (tx, rx) = mpsc::channel();
        run_on_player_thread(move || {
            // By reference: `black_box(buf)` would move the array, and a debug
            // build copies it, doubling the frame. 7 MiB, not less: the frames
            // below this one are a few KiB, so any stack of 7 MiB or less
            // overflows, and that aborts the test process.
            let mut buf = [0u8; 7 << 20];
            std::hint::black_box(&mut buf);
            let _ = tx.send("ok");
        });
        assert_eq!(rx.recv_timeout(WAIT), Ok("ok"));
    }

    #[test]
    fn tasks_from_many_threads_each_run_once_in_their_producer_order() {
        let (tx, rx) = mpsc::channel();
        let producers: Vec<_> = (0..8)
            .map(|producer| {
                let tx = tx.clone();
                thread::spawn(move || {
                    for seq in 0..500 {
                        let tx = tx.clone();
                        run_on_player_thread(move || {
                            let _ = tx.send((producer, seq, thread::current().id()));
                        });
                    }
                })
            })
            .collect();
        for p in producers {
            p.join().expect("a producer finishes");
        }

        let got: Vec<_> = (0..4000)
            .map(|_| rx.recv_timeout(WAIT).expect("every task runs"))
            .collect();
        for producer in 0..8 {
            let seqs: Vec<_> = got
                .iter()
                .filter(|(p, _, _)| *p == producer)
                .map(|(_, seq, _)| *seq)
                .collect();
            assert_eq!(seqs, (0..500).collect::<Vec<_>>());
        }
        // A player thread per scheduling thread would keep each producer's
        // order too.
        let threads: HashSet<_> = got.iter().map(|(_, _, id)| *id).collect();
        assert_eq!(threads.len(), 1);
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn the_player_thread_runs_at_user_initiated_qos() {
        let (tx, rx) = mpsc::channel();
        run_on_player_thread(move || {
            // A `u32`, not a `qos_class_t`: a value outside that enum would be
            // undefined behaviour in Rust.
            let mut class: u32 = 0;
            let mut priority: libc::c_int = 0;
            // SAFETY: both out-pointers are live locals of the right size, and
            // `pthread_self` is this thread.
            unsafe {
                libc::pthread_get_qos_class_np(
                    libc::pthread_self(),
                    (&mut class as *mut u32).cast(),
                    &mut priority,
                )
            };
            let _ = tx.send(class);
        });
        assert_eq!(
            rx.recv_timeout(WAIT),
            Ok(libc::qos_class_t::QOS_CLASS_USER_INITIATED as u32)
        );
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn what_a_task_autoreleases_is_freed_when_the_task_returns() {
        #[link(name = "objc")]
        extern "C" {
            fn objc_getClass(name: *const std::ffi::c_char) -> *mut c_void;
            fn sel_registerName(name: *const std::ffi::c_char) -> *mut c_void;
            fn objc_msgSend();
            fn objc_autorelease(obj: *mut c_void) -> *mut c_void;
            fn objc_initWeak(location: *mut *mut c_void, obj: *mut c_void) -> *mut c_void;
            fn objc_loadWeakRetained(location: *mut *mut c_void) -> *mut c_void;
            fn objc_release(obj: *mut c_void);
            fn objc_destroyWeak(location: *mut *mut c_void);
        }
        // A weak reference, boxed so its address is stable, watches an object
        // that the task makes and autoreleases, as an Apple API would.
        struct Weak(Box<*mut c_void>);
        // SAFETY: the runtime's weak functions are thread-safe.
        unsafe impl Send for Weak {}
        let weak = Weak(Box::new(std::ptr::null_mut()));
        let location = &*weak.0 as *const *mut c_void as usize;
        run_on_player_thread(move || {
            // SAFETY: `new` on NSObject takes no arguments and returns an object
            // at +1, which `objc_autorelease` hands to the current pool;
            // `location` points into `weak`, which the test keeps alive.
            unsafe {
                let send: extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                    std::mem::transmute(objc_msgSend as *const ());
                let obj = send(
                    objc_getClass(c"NSObject".as_ptr()),
                    sel_registerName(c"new".as_ptr()),
                );
                objc_initWeak(location as *mut *mut c_void, obj);
                objc_autorelease(obj);
            }
        });
        // Tasks run in order, so this one runs after the first has returned.
        let (tx, rx) = mpsc::channel();
        run_on_player_thread(move || {
            let _ = tx.send(());
        });
        rx.recv_timeout(WAIT).unwrap();
        // SAFETY: `location` was initialised by `objc_initWeak` on the player
        // thread, which has finished with it.
        let alive = unsafe {
            let location = location as *mut *mut c_void;
            let obj = objc_loadWeakRetained(location);
            if !obj.is_null() {
                objc_release(obj);
            }
            objc_destroyWeak(location);
            !obj.is_null()
        };
        drop(weak);
        assert!(!alive, "an object autoreleased in a task outlived the task");
    }
}
