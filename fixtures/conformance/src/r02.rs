/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 2: RustBuffers. A String travels as its bare UTF-8 bytes and a
// Vec<u8> as an i32 length then the bytes, so the script can build and read
// both layouts itself.

#[uniffi::export]
pub fn r02_echo_string(s: String) -> String {
    s
}

#[uniffi::export]
pub fn r02_concat_strings(a: String, b: String) -> String {
    a + &b
}

#[uniffi::export]
pub fn r02_string_len(s: String) -> u32 {
    s.len() as u32
}

/// An empty string whose buffer still holds `capacity` bytes, which the
/// player must release though it has no payload to show for them.
#[uniffi::export]
pub fn r02_empty_with_capacity(capacity: u32) -> String {
    String::with_capacity(capacity as usize)
}

#[uniffi::export]
pub fn r02_echo_bytes(v: Vec<u8>) -> Vec<u8> {
    v
}

#[uniffi::export]
pub fn r02_bytes_len(v: Vec<u8>) -> u32 {
    v.len() as u32
}

/// Sums `a` and ignores `b`: `b` is there to be allocated after `a`, so a
/// player that loses `a` to that allocation either fails to lift it (status
/// 2) or returns the wrong sum.
#[uniffi::export]
pub fn r02_digest_first(a: Vec<u8>, b: Vec<u8>) -> u32 {
    drop(b);
    a.iter().map(|&x| u32::from(x)).sum()
}
