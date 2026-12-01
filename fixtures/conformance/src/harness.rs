/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// The runner's own exports, which no rung owns, and the live-futures guard and
// gates that the async rungs share. The counting allocator lives in
// `conformance-alloc`, which every conformance crate links, so the leak checks
// count the same way in each.
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

/// Every allocation this crate currently owns.
#[uniffi::export]
pub fn harness_live_allocations() -> i32 {
    conformance_alloc::live_allocations()
}

/// The jobs this crate spawned and has not yet joined. A plain atomic load,
/// so it is safe on wasm2, where spawning a thread traps.
#[uniffi::export]
pub fn harness_live_threads() -> u32 {
    conformance_alloc::live_threads()
}

// Kept reachable rather than `mem::forget`-ten: the wasm32 build is
// `--release`, and the optimiser may remove an allocation nothing uses, and
// the count with it. `GlobalAlloc`'s docs say not to rely on an allocation
// happening at all.
static LEAKED: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// Leak `len` bytes for good, for a leak canary that needs a leak in Rust.
#[uniffi::export]
pub fn harness_leak(len: u32) {
    LEAKED.lock().unwrap().push(vec![0u8; len as usize]);
}

// Every async export holds one of these for as long as its body lives, so a
// case can see that each future it started was dropped.
static LIVE_FUTURES: AtomicU32 = AtomicU32::new(0);

pub(crate) struct LiveFuture;

impl LiveFuture {
    pub(crate) fn new() -> Self {
        LIVE_FUTURES.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for LiveFuture {
    fn drop(&mut self) {
        LIVE_FUTURES.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The async export bodies not yet dropped.
#[uniffi::export]
pub fn harness_live_futures() -> u32 {
    LIVE_FUTURES.load(Ordering::SeqCst)
}

// A gate is a future that JS opens, so a case can hold a future parked
// without threads, which wasm2 lacks. A `Vec` needs no hasher, so it can be a
// `static`.
struct GateState {
    id: u32,
    open: bool,
    waker: Option<Waker>,
}

static GATES: Mutex<Vec<GateState>> = Mutex::new(Vec::new());
static NEXT_GATE: AtomicU32 = AtomicU32::new(1);

fn gates() -> MutexGuard<'static, Vec<GateState>> {
    GATES.lock().unwrap_or_else(|e| e.into_inner())
}

/// The gates not yet removed, opened or not. A gate nobody waits on holds no
/// heap memory of its own, so the allocation count can't see one left behind.
#[uniffi::export]
pub fn harness_live_gates() -> u32 {
    gates().len() as u32
}

/// Adds a closed gate, and returns its id.
#[uniffi::export]
pub fn harness_gate_new() -> u32 {
    let id = NEXT_GATE.fetch_add(1, Ordering::SeqCst);
    gates().push(GateState {
        id,
        open: false,
        waker: None,
    });
    id
}

/// Opens a gate, and returns false if there is no such gate. A gate nobody
/// waits on yet is removed instead, because an aborted future may never have
/// polled its body, and nothing else would remove it.
#[uniffi::export]
pub fn harness_gate_open(gate: u32) -> bool {
    let waker = {
        let mut gates = gates();
        let Some(i) = gates.iter().position(|g| g.id == gate) else {
            return false;
        };
        match gates[i].waker.take() {
            Some(waker) => {
                gates[i].open = true;
                waker
            }
            None => {
                gates.remove(i);
                return true;
            }
        }
    };
    // On a sync player the wake runs JS, which may call back in, so the lock
    // is released first.
    waker.wake();
    true
}

/// Ready at once when gate `id` is absent, and otherwise once it is open.
/// Dropping it removes the gate, whether it was opened or not.
pub(crate) fn gate(id: u32) -> impl Future<Output = ()> {
    Gate { id }
}

struct Gate {
    id: u32,
}

impl Future for Gate {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut gates = gates();
        match gates.iter_mut().find(|g| g.id == self.id) {
            Some(g) if !g.open => {
                g.waker = Some(cx.waker().clone());
                Poll::Pending
            }
            _ => Poll::Ready(()),
        }
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        let mut gates = gates();
        if let Some(i) = gates.iter().position(|g| g.id == self.id) {
            gates.remove(i);
        }
    }
}
