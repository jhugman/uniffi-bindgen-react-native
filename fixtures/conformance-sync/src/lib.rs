/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

//! The player conformance suite's rungs that need sync callback methods:
//! rung 6's calls, rung 7's re-entry, and rung 11's calls from another
//! thread. The `--async` bindgen, which the channel flavours use, rejects a
//! sync callback method, so these rungs cannot share `fixtures/conformance`
//! with the rungs every flavour runs; only the sync players build this crate.
//!
//! The uniffi namespace is the main crate's, because the harness's host
//! modules import `./conformance-ffi` by that name. The symbol prefix comes
//! from the lib name, so the two crates' exports still differ.

#[cfg(target_arch = "wasm32")]
extern crate uniffi_runtime_wasm as _;

uniffi::setup_scaffolding!("conformance");

mod harness;
mod r06;
mod r07;
mod r11;
