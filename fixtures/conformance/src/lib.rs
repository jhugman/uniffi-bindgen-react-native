/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

//! The player conformance suite's Rust side. Each module holds the exports
//! one rung's script calls, named `r<NN>_…` so the runner can tell which rung
//! owns them; `harness` holds what the rungs share: the leak counter, and the
//! live-futures count and gates of the async rungs. Rung 10 wakes futures
//! and awaits callbacks from Rust threads, so its exports trap if a wasm2
//! case ever calls them. Rung 12's objects are freed by finalizers, so they
//! count only what is alive. Rung 13 closes channels of its own.

#[cfg(target_arch = "wasm32")]
extern crate uniffi_runtime_wasm as _;

uniffi::setup_scaffolding!("conformance");

mod harness;
mod r01;
mod r02;
mod r03;
mod r04;
mod r05;
mod r08;
mod r09;
mod r10;
mod r12;
mod r13;
