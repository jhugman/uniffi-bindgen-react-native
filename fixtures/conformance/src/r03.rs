/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 3: errors and panics. One variant without fields and two with, so the
// script reads every shape of serialised error the player hands back.

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum R03Error {
    #[error("plain")]
    Plain,
    #[error("with code {code}")]
    WithCode { code: u32 },
    #[error("with message {message}")]
    WithMessage { message: String },
}

/// `variant` 0 succeeds with `code`; 1, 2 and 3 fail with each variant in turn.
#[uniffi::export]
pub fn r03_fail_with(variant: u32, code: u32, message: String) -> Result<u32, R03Error> {
    match variant {
        0 => Ok(code),
        1 => Err(R03Error::Plain),
        2 => Err(R03Error::WithCode { code }),
        _ => Err(R03Error::WithMessage { message }),
    }
}

#[uniffi::export]
pub fn r03_panic_with(message: String) -> u32 {
    panic!("{message}");
}
