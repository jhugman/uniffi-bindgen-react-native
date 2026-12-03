/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 7: re-entry. The script's callback calls back into the export that
// called it, so one export runs twice at once: the outer call waits in the
// callback while the inner one returns.

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum R07Error {
    #[error("shallow")]
    Shallow,
}

#[uniffi::export(callback_interface)]
pub trait R07Reenter: Send + Sync {
    fn again(&self, depth: u32) -> u32;
}

/// Fails at depth 0, without calling `cb`. Deeper, calls `cb.again(depth - 1)`
/// and then succeeds with 42, whatever the callback did.
#[uniffi::export]
pub fn r07_reenter(cb: Box<dyn R07Reenter>, depth: u32) -> Result<u32, R07Error> {
    if depth == 0 {
        return Err(R07Error::Shallow);
    }
    cb.again(depth - 1);
    Ok(42)
}
