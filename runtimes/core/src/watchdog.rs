/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! The player thread's watchdog: a line that names a task holding `ubrn-player`
//! for 5 s, and again at 30 s, so a player thread waiting on work queued behind
//! it is not a silent hang. It never stops or recovers the task.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Where a line goes. It runs on the `ubrn-watchdog` thread and must
/// not panic: the monitor catches an unwinding sink and drops that line, but
/// under `panic = "abort"` the panic still ends the app.
pub type WatchdogSink = Arc<dyn Fn(&str) + Send + Sync>;

/// At most 15 bytes: Linux and Android keep only the first 15 bytes of a
/// thread's name.
pub const WATCHDOG_THREAD_NAME: &str = "ubrn-watchdog";
const _: () = assert!(WATCHDOG_THREAD_NAME.len() <= 15);
pub(crate) const FIRST_REPORT: Duration = Duration::from_secs(5);
pub(crate) const SECOND_REPORT: Duration = Duration::from_secs(30);

pub(crate) struct Watchdog {
    state: Mutex<State>,
    wake: Condvar,
    /// Tasks still in the player thread's FIFO, behind the running one.
    queued: AtomicUsize,
}

struct State {
    /// The running task: its sequence number and start time.
    running: Option<(u64, Instant)>,
    /// Empty while the running task is unnamed; reused, so naming one rarely allocates.
    label: String,
    next_seq: u64,
    /// The monitor is in its untimed wait. Whoever notifies it clears this,
    /// so `begin` sends at most one notify per park.
    monitor_parked: bool,
    first: Duration,
    second: Duration,
    /// `None` is the platform sink.
    sink: Option<WatchdogSink>,
    #[cfg(test)]
    wakes: usize,
}

impl Watchdog {
    pub(crate) const fn new(first: Duration, second: Duration, sink: Option<WatchdogSink>) -> Self {
        Self {
            state: Mutex::new(State {
                running: None,
                label: String::new(),
                next_seq: 0,
                monitor_parked: false,
                first,
                second,
                sink,
                #[cfg(test)]
                wakes: 0,
            }),
            wake: Condvar::new(),
            queued: AtomicUsize::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One more task in the FIFO. Called before the task is sent, so the
    /// player thread cannot `begin` it first.
    pub(crate) fn enqueued(&self) {
        self.queued.fetch_add(1, Ordering::Relaxed);
    }

    /// A task left the FIFO and starts. The depth drops here because `<M>`
    /// counts what is still queued behind the running task. Only a parked
    /// monitor is woken, so a busy player thread pays no wake per task.
    pub(crate) fn begin(&self) {
        self.queued.fetch_sub(1, Ordering::Relaxed);
        let mut s = self.lock();
        s.next_seq = s.next_seq.wrapping_add(1);
        s.running = Some((s.next_seq, Instant::now()));
        if s.monitor_parked {
            s.monitor_parked = false;
            self.wake.notify_all();
        }
    }

    /// Names the running task. The label is copied, so the caller may free it.
    pub(crate) fn label(&self, label: &str) {
        let mut s = self.lock();
        if s.running.is_some() {
            s.label.clear();
            s.label.push_str(label);
        }
    }

    /// The running task is done. The one place a label is cleared.
    pub(crate) fn end(&self) {
        let mut s = self.lock();
        s.running = None;
        s.label.clear();
    }

    pub(crate) fn set_for_testing(
        &self,
        first: Duration,
        second: Duration,
        sink: Option<WatchdogSink>,
    ) {
        let mut s = self.lock();
        (s.first, s.second, s.sink) = (first, second, sink);
        s.monitor_parked = false;
        self.wake.notify_all();
    }

    /// The `ubrn-watchdog` loop. It parks while no task is due a report,
    /// so an idle player thread costs nothing. A timed wait is capped at the
    /// first threshold, because a task that begins during a wait toward an
    /// earlier task's second report wakes nobody; the 1 ms floor keeps a zero
    /// threshold from spinning. The sequence number decides "same task", so a
    /// task that starts between two looks is not reported for its predecessor's
    /// time.
    pub(crate) fn monitor(&self) -> ! {
        let mut s = self.lock();
        let (mut reported_seq, mut reports) = (0, 0);
        loop {
            // The deadline, and the start of the task it belongs to.
            let due = s.running.and_then(|(seq, started)| {
                if seq != reported_seq {
                    (reported_seq, reports) = (seq, 0);
                }
                let after = match reports {
                    0 => s.first,
                    1 => s.second,
                    _ => return None,
                };
                // An overflowing deadline is one never reached.
                Some((started.checked_add(after)?, started))
            });
            let now = Instant::now();
            match due {
                None => {
                    s.monitor_parked = true;
                    s = self.wake.wait(s).unwrap_or_else(PoisonError::into_inner);
                }
                Some((due, _)) if now < due => {
                    let cap = s.first.max(Duration::from_millis(1));
                    let wait = due.saturating_duration_since(now).min(cap);
                    s = self
                        .wake
                        .wait_timeout(s, wait)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                    // A wake far later than asked means the process was not
                    // running: frozen in the background, or paused in a
                    // debugger. The clock ran on, so charge none of that wait
                    // to the task, or it is reported for time nothing ran. A
                    // task that is truly stuck is reported one wait later.
                    let woke = Instant::now();
                    if woke.saturating_duration_since(now + wait) > cap {
                        if let Some((seq, started)) = &mut s.running {
                            if *seq == reported_seq {
                                let waited = woke.saturating_duration_since(now);
                                *started =
                                    started.checked_add(waited).map_or(woke, |t| t.min(woke));
                            }
                        }
                    }
                }
                Some((_, started)) => {
                    let label = Some(s.label.as_str()).filter(|l| !l.is_empty());
                    let queued = self.queued.load(Ordering::Relaxed);
                    let line = message(label, now.saturating_duration_since(started), queued);
                    reports += 1;
                    let sink = s.sink.clone();
                    drop(s);
                    // A sink that unwinds loses its line, not the monitor.
                    let _ = catch_unwind(AssertUnwindSafe(|| match &sink {
                        Some(sink) => sink(&line),
                        None => platform_sink(&line),
                    }));
                    s = self.lock();
                    continue;
                }
            }
            #[cfg(test)]
            {
                s.wakes += 1;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn running_label(&self) -> Option<String> {
        Self::label_of(&self.lock())
    }

    /// For a sink, which must never block on the lock the monitor might hold.
    #[cfg(test)]
    pub(crate) fn try_running_label(&self) -> Result<Option<String>, ()> {
        match self.state.try_lock() {
            Ok(s) => Ok(Self::label_of(&s)),
            Err(std::sync::TryLockError::Poisoned(p)) => Ok(Self::label_of(&p.into_inner())),
            Err(std::sync::TryLockError::WouldBlock) => Err(()),
        }
    }

    #[cfg(test)]
    fn label_of(s: &State) -> Option<String> {
        (s.running.is_some() && !s.label.is_empty()).then(|| s.label.clone())
    }

    #[cfg(test)]
    pub(crate) fn queued(&self) -> usize {
        self.queued.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn thresholds(&self) -> (Duration, Duration) {
        let s = self.lock();
        (s.first, s.second)
    }

    #[cfg(test)]
    pub(crate) fn parked(&self) -> bool {
        self.lock().monitor_parked
    }

    /// Counted in the same lock hold as the look that follows, so a test
    /// that sees it rise knows the monitor has looked.
    #[cfg(test)]
    pub(crate) fn wakes(&self) -> usize {
        self.lock().wakes
    }
}

/// The line for a task that has held the thread for `ran_for`. With nothing
/// queued, no task behind this one can be what it waits for, so the likelier
/// wait is on the JS thread: a callback, or a lock a sync call holds. That is
/// a guess, since the task that would release it may not be queued yet, hence
/// "may be".
pub(crate) fn message(label: Option<&str>, ran_for: Duration, queued: usize) -> String {
    let tasks = if queued == 1 { "task" } else { "tasks" };
    let why = if queued == 0 {
        "Rust code on ubrn-player may be waiting for the JS thread; see the jsi2 guide, \"Where async work runs\"."
    } else {
        "Rust code on ubrn-player is waiting for work queued behind it; see the jsi2 guide, \"Every call off the JS thread\"."
    };
    format!(
        "ubrn-player: {} has run for {} s with {queued} {tasks} queued behind it. If this never clears, {why}",
        label.unwrap_or("a task"),
        ran_for.as_secs()
    )
}

/// Where a line goes with no sink set: logcat, at warn under the tag `ubrn`.
/// Public so that a sink set for tests can still write here.
#[doc(hidden)]
#[cfg(target_os = "android")]
pub fn platform_sink(line: &str) {
    use std::ffi::{c_char, c_int, CString};
    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }
    let Ok(text) = CString::new(line) else {
        return;
    };
    // SAFETY: both pointers are NUL-terminated strings that outlive the call;
    // 5 is ANDROID_LOG_WARN.
    unsafe { __android_log_write(5, c"ubrn".as_ptr(), text.as_ptr()) };
}

/// Where a line goes with no sink set: the unified log, which Console.app
/// shows. iOS keeps an app's stderr out of the unified log, so a line written
/// there reaches only a debugger's console; syslog(3) lines land in it at the
/// default level. Public so that a sink set for tests can still write here.
#[doc(hidden)]
#[cfg(target_os = "ios")]
pub fn platform_sink(line: &str) {
    let Ok(text) = std::ffi::CString::new(line) else {
        return;
    };
    // SAFETY: the format is a literal `%s`, and `text` is a NUL-terminated
    // string that outlives the call.
    unsafe { libc::syslog(libc::LOG_WARNING, c"%s".as_ptr(), text.as_ptr()) };
}

/// Where a line goes with no sink set: stderr. Public so that a sink set for
/// tests can still write here. `writeln!`, not `eprintln!`, which panics on a
/// write error.
#[doc(hidden)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn platform_sink(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;

    const TEN_S: Duration = Duration::from_secs(10);

    type Lines = mpsc::Receiver<(Instant, String)>;

    /// A watchdog whose sink sends each line with the time it was written,
    /// and a monitor thread, left parked when the test ends.
    fn watched_for(first: Duration, second: Duration) -> (Arc<Watchdog>, WatchdogSink, Lines) {
        let (tx, rx) = mpsc::channel();
        // A send error is ignored: the monitor outlives its test's receiver.
        let sink: WatchdogSink = Arc::new(move |line: &str| {
            let _ = tx.send((Instant::now(), line.to_string()));
        });
        let wd = Arc::new(Watchdog::new(first, second, Some(sink.clone())));
        let monitored = wd.clone();
        thread::spawn(move || monitored.monitor());
        (wd, sink, rx)
    }

    fn watched(first_ms: u64, second_ms: u64) -> (Arc<Watchdog>, WatchdogSink, Lines) {
        watched_for(
            Duration::from_millis(first_ms),
            Duration::from_millis(second_ms),
        )
    }

    /// What the player thread does for every task: it was queued, then it
    /// begins.
    fn start(wd: &Watchdog) {
        wd.enqueued();
        wd.begin();
    }

    fn until(what: &str, cond: impl Fn() -> bool) {
        let give_up = Instant::now() + TEN_S;
        while !cond() {
            assert!(Instant::now() < give_up, "gave up waiting for {what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn until_parked(wd: &Watchdog) {
        until("parked", || wd.parked());
    }

    /// The line `what` arrived at `at`, within `range` milliseconds of `from`.
    fn within(what: &str, from: Instant, at: Instant, range: std::ops::Range<u128>) {
        let ms = at.saturating_duration_since(from).as_millis();
        assert!(range.contains(&ms), "{what} at {ms} ms");
    }

    /// The line is `ubrn-player: ` followed by `rest`.
    fn begins(line: &str, rest: &str) {
        assert!(line.starts_with(&format!("ubrn-player: {rest}")), "{line}");
    }

    #[test]
    fn the_message_is_the_fixed_copy() {
        assert_eq!(
            message(Some("uniffi_x_fn_func_slow"), Duration::from_millis(5_400), 3),
            "ubrn-player: uniffi_x_fn_func_slow has run for 5 s with 3 tasks queued behind it. If this never clears, Rust code on ubrn-player is waiting for work queued behind it; see the jsi2 guide, \"Every call off the JS thread\"."
        );
        // Nothing queued: the wait cannot be on a task behind this one.
        assert_eq!(
            message(None, Duration::from_secs(30), 0),
            "ubrn-player: a task has run for 30 s with 0 tasks queued behind it. If this never clears, Rust code on ubrn-player may be waiting for the JS thread; see the jsi2 guide, \"Where async work runs\"."
        );
        assert!(message(None, Duration::from_secs(5), 1)
            .starts_with("ubrn-player: a task has run for 5 s with 1 task queued behind it. "));
    }

    #[test]
    fn a_stuck_task_is_reported_at_each_threshold_then_never_again() {
        let (wd, _sink, rx) = watched(500, 1_000);
        until_parked(&wd);
        (0..2).for_each(|_| wd.enqueued());
        let t0 = Instant::now();
        let w = wd.wakes();
        // Two behind it. The task names itself after `begin`: let the woken
        // monitor look first, so a monitor that copied the label and `<M>` then fails.
        start(&wd);
        until("the monitor looked", || wd.wakes() > w);
        wd.label("slow_fn");
        wd.enqueued(); // three behind it: `<M>` is read when the line is written, not at `begin`
        let (at1, l1) = rx.recv_timeout(TEN_S).expect("first report");
        let (at2, l2) = rx.recv_timeout(TEN_S).expect("second report");
        // Below 900: not held to the second point. Below 1 400: the second point
        // is measured from the start, not from the first report (1 500).
        within("first", t0, at1, 500..900);
        within("second", t0, at2, 1_000..1_400);
        // `<N>` is the time elapsed: the second line says 1 s, not 0 s.
        begins(&l1, "slow_fn has run for 0 s with 3 tasks queued");
        begins(&l2, "slow_fn has run for 1 s with 3 tasks queued");
        // Past the 2 000 ms point, so a report at every multiple of `second` shows.
        let third = rx.recv_timeout(Duration::from_millis(1_400));
        assert!(third.is_err(), "a third report: {third:?}");
        wd.end();
    }

    #[test]
    fn each_task_is_reported_from_its_own_start() {
        // Scaled to 1 s and 3 s so each bug below lands at least 500 ms past its
        // upper bound, even when the receive and the 50 ms sleep run late.
        let (wd, _sink, rx) = watched(1_000, 3_000);
        start(&wd);
        wd.label("first");
        rx.recv_timeout(TEN_S).expect("first's first report");
        // Let the monitor return from the sink and start its capped wait (1 000 ms
        // from the report) before `first` ends, so it first sees `second` mid-wait.
        thread::sleep(Duration::from_millis(50));
        wd.end(); // reported once

        let t1 = Instant::now();
        start(&wd);
        wd.label("second");
        let (at, l) = rx.recv_timeout(TEN_S).expect("second's first report");
        // The monitor first sees `second` about 950 ms after its start. One that
        // measures from when it noticed `second` reports at about 1 950 ms; one
        // held to first's deadline (no cap), also at about 1 950; one that let
        // `second` inherit first's report count, at 3 000.
        within("second", t1, at, 1_000..1_400);
        begins(&l, "second has run for 1 s");
        let (at, l) = rx.recv_timeout(TEN_S).expect("second's second report");
        // From when it noticed `second`: about 3 950.
        within("second's second", t1, at, 3_000..3_400);
        begins(&l, "second has run for 3 s");
        wd.end(); // reported twice; the monitor has parked

        until_parked(&wd);
        let t2 = Instant::now();
        start(&wd);
        wd.label("third");
        let (at, l) = rx.recv_timeout(TEN_S).expect("third's first report");
        within("third", t2, at, 1_000..1_400);
        begins(&l, "third has run for 1 s");
        wd.end();
    }

    #[test]
    fn tasks_that_end_in_time_are_never_reported_and_cost_no_wakes() {
        let (wd, _sink, rx) = watched(200, 400);
        start(&wd);
        thread::sleep(Duration::from_millis(20));
        wd.end();
        // A busy app's stream starts from a parked monitor after its first idle moment.
        until_parked(&wd);
        let w0 = wd.wakes();
        let (stream, mut tasks) = (Instant::now(), 0);
        while stream.elapsed() < Duration::from_millis(600) {
            start(&wd);
            thread::sleep(Duration::from_millis(1));
            wd.end();
            tasks += 1;
        }
        let wakes = wd.wakes() - w0;
        assert!(wakes < tasks / 10, "{wakes} wakes for {tasks} tasks");
        let late = rx.recv_timeout(Duration::from_millis(800));
        assert!(late.is_err(), "{late:?}");
        until_parked(&wd);
        let w1 = wd.wakes();
        thread::sleep(Duration::from_millis(300));
        // Not 0: a condvar wait may return spuriously, and the monitor counts it and parks again.
        assert!(wd.wakes() - w1 <= 2, "{} wakes while idle", wd.wakes() - w1);
    }

    #[test]
    fn the_task_after_a_slow_one_is_not_reported() {
        let (wd, _sink, rx) = watched(1_000, 1_300);
        start(&wd);
        wd.label("slow");
        rx.recv_timeout(TEN_S).expect("slow's first report");
        wd.end();
        // Slow's 1 300 ms point falls inside `next`; next's own 1 000 ms point after it ends.
        start(&wd);
        wd.label("next");
        thread::sleep(Duration::from_millis(600));
        wd.end();
        let late = rx.recv_timeout(Duration::from_secs(1));
        assert!(late.is_err(), "{late:?}");
    }

    #[test]
    fn a_wait_that_overran_is_not_charged_to_the_task() {
        let (wd, _sink, rx) = watched(300, 60_000);
        until_parked(&wd);
        let w0 = wd.wakes();
        let t0 = Instant::now();
        start(&wd);
        wd.label("frozen");
        // The monitor has looked at the task, and is in its timed wait.
        until("the monitor's look", || wd.wakes() > w0);
        // A timed wait must take the lock again before it returns, so holding
        // the lock makes the monitor wake as late as a frozen process would.
        let held = wd.lock();
        thread::sleep(Duration::from_millis(1_000));
        drop(held);
        let (at, l) = rx.recv_timeout(TEN_S).expect("a report");
        // Charged, the line would come at once and read `1 s`.
        begins(&l, "frozen has run for 0 s");
        within("frozen", t0, at, 1_250..3_000);
        wd.end();
    }

    #[test]
    fn lowered_thresholds_reach_a_running_task_and_an_unlabelled_task_is_a_task() {
        let (wd, sink, rx) = watched(60_000, 120_000);
        start(&wd);
        wd.label("earlier");
        wd.end();
        start(&wd);
        // The monitor is waiting toward the 60 s point, and the task has run past 1 s.
        thread::sleep(Duration::from_millis(1_100));
        wd.set_for_testing(
            Duration::from_millis(100),
            Duration::from_secs(120),
            Some(sink.clone()),
        );
        let (_, l) = rx.recv_timeout(TEN_S).expect("a report");
        // `<N>` is the time elapsed, not the threshold just passed.
        begins(&l, "a task has run for 1 s with 0 tasks queued");
        wd.end();
    }

    #[test]
    fn thresholds_too_far_off_to_reach_do_not_stop_the_monitor() {
        let (wd, sink, rx) = watched_for(Duration::MAX, Duration::MAX);
        start(&wd);
        wd.label("far");
        // Parked again only once it has looked at `far`, whose deadline overflowed.
        until_parked(&wd);
        wd.set_for_testing(
            Duration::from_millis(100),
            Duration::from_secs(120),
            Some(sink.clone()),
        );
        let (_, l) = rx.recv_timeout(TEN_S).expect("a report");
        begins(&l, "far has run for 0 s");
        wd.end();
    }
}
