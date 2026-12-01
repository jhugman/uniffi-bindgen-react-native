/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

//! The threads a conformance case starts. A case spawns a job, polls
//! `finished`, and joins only once it says so.
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

// Shared by every table, so a job id names one job across the library. Each
// fixture cdylib links its own copy of this crate, so each has its own.
static NEXT_JOB: AtomicU32 = AtomicU32::new(1);
static LIVE_THREADS: AtomicU32 = AtomicU32::new(0);

/// Jobs spawned and not yet joined, across every `Jobs`.
pub fn live_threads() -> u32 {
    LIVE_THREADS.load(Ordering::SeqCst)
}

/// A table of spawned threads. A `Vec` needs no hasher, so a table can be a
/// `static`.
pub struct Jobs<T> {
    table: Mutex<Vec<(u32, JoinHandle<T>)>>,
}

impl<T: Send + 'static> Default for Jobs<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Send + 'static> Jobs<T> {
    pub const fn new() -> Self {
        Self {
            table: Mutex::new(Vec::new()),
        }
    }

    fn table(&self) -> MutexGuard<'_, Vec<(u32, JoinHandle<T>)>> {
        self.table.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts `f` on a new thread, and returns its job id, never 0.
    pub fn spawn(&self, f: impl FnOnce() -> T + Send + 'static) -> u32 {
        let job = NEXT_JOB.fetch_add(1, Ordering::SeqCst);
        let handle = thread::spawn(f);
        LIVE_THREADS.fetch_add(1, Ordering::SeqCst);
        self.table().push((job, handle));
        job
    }

    /// False for an unknown job.
    pub fn finished(&self, job: u32) -> bool {
        self.table()
            .iter()
            .any(|(id, handle)| *id == job && handle.is_finished())
    }

    /// `None` for an unknown job, and for one still running. A thread's
    /// callback needs the JS thread, so a join that waited on one still
    /// calling back would deadlock the caller, where no JS timer can fire.
    fn join(&self, job: u32) -> Option<thread::Result<T>> {
        let handle = {
            let mut table = self.table();
            let i = table
                .iter()
                .position(|(id, handle)| *id == job && handle.is_finished())?;
            table.remove(i).1
        };
        let result = handle.join();
        LIVE_THREADS.fetch_sub(1, Ordering::SeqCst);
        Some(result)
    }

    /// `join`, with each way it can fail given as the reason a rung's
    /// `*_join` export reports, so every rung words them alike.
    pub fn join_or_reason(&self, job: u32) -> Result<T, String> {
        match self.join(job) {
            Some(Ok(result)) => Ok(result),
            Some(Err(_)) => Err(format!("job {job} panicked")),
            None => Err(format!("job {job} is unknown or still running")),
        }
    }
}
