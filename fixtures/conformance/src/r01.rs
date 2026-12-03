/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 1: scalars. Each echo returns its argument unchanged, so a value that
// comes back different was changed by the player's lowering or lifting.

#[uniffi::export]
pub fn r01_echo_u8(v: u8) -> u8 {
    v
}

#[uniffi::export]
pub fn r01_echo_i8(v: i8) -> i8 {
    v
}

#[uniffi::export]
pub fn r01_echo_u16(v: u16) -> u16 {
    v
}

#[uniffi::export]
pub fn r01_echo_i16(v: i16) -> i16 {
    v
}

#[uniffi::export]
pub fn r01_echo_u32(v: u32) -> u32 {
    v
}

#[uniffi::export]
pub fn r01_echo_i32(v: i32) -> i32 {
    v
}

#[uniffi::export]
pub fn r01_echo_u64(v: u64) -> u64 {
    v
}

#[uniffi::export]
pub fn r01_echo_i64(v: i64) -> i64 {
    v
}

#[uniffi::export]
pub fn r01_echo_f32(v: f32) -> f32 {
    v
}

#[uniffi::export]
pub fn r01_echo_f64(v: f64) -> f64 {
    v
}

#[uniffi::export]
pub fn r01_echo_bool(v: bool) -> bool {
    v
}

#[uniffi::export]
pub fn r01_noop() {}

/// Returns argument `which` (1–6). Each argument has its own type and its own
/// value, so one that lands in the wrong slot comes back as the wrong value.
#[uniffi::export]
pub fn r01_pick(which: u8, a: u8, b: i16, c: u32, d: i64, e: f32, f: f64) -> f64 {
    match which {
        1 => a.into(),
        2 => b.into(),
        3 => c.into(),
        4 => d as f64,
        5 => e.into(),
        6 => f,
        _ => panic!("r01_pick: which must be 1 to 6, was {which}"),
    }
}
