/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

//! The player conformance suite's Rust side. Each module holds the exports
//! one rung's script calls, named `r<NN>_…` so the runner can tell which rung
//! owns them; `harness` holds the leak counter every rung shares.

#[cfg(target_arch = "wasm32")]
extern crate uniffi_runtime_wasm as _;

uniffi::setup_scaffolding!("conformance");

mod harness;
mod r01;
mod r02;
mod r03;
mod r04;
mod r05;
