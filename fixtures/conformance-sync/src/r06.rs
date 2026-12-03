/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 6: sync callback methods. Each export takes the script's
// implementation, calls one method with its own arguments, and hands back
// what the method returned, so the script sees both sides of the crossing.

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum R06Error {
    #[error("rejected with code {code}")]
    Rejected { code: u32 },
    #[error("unexpected: {reason}")]
    Unexpected { reason: String },
}

// A method whose error converts turns the foreign side's unexpected failure
// into its own error; one whose error does not (`plain`) panics instead.
impl From<uniffi::UnexpectedUniFFICallbackError> for R06Error {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> R06Error {
        R06Error::Unexpected { reason: e.reason }
    }
}

#[uniffi::export(callback_interface)]
pub trait R06Methods: Send + Sync {
    fn echo_u8(&self, v: u8) -> u8;
    fn echo_i8(&self, v: i8) -> i8;
    fn echo_u16(&self, v: u16) -> u16;
    fn echo_i16(&self, v: i16) -> i16;
    fn echo_u32(&self, v: u32) -> u32;
    fn echo_i32(&self, v: i32) -> i32;
    fn echo_u64(&self, v: u64) -> u64;
    fn echo_i64(&self, v: i64) -> i64;
    fn echo_f32(&self, v: f32) -> f32;
    fn echo_f64(&self, v: f64) -> f64;
    fn echo_bool(&self, v: bool) -> bool;
    fn concat(&self, a: String, b: String) -> String;
    fn sum(&self, data: Vec<u8>) -> u32;
    fn data(&self, len: u32) -> Vec<u8>;
    fn record(&self, v: u32);
    fn checked(&self, v: u32) -> Result<u32, R06Error>;
    fn plain(&self, v: u32) -> u32;
}

#[uniffi::export]
pub fn r06_echo_u8(m: Box<dyn R06Methods>, v: u8) -> u8 {
    m.echo_u8(v)
}

#[uniffi::export]
pub fn r06_echo_i8(m: Box<dyn R06Methods>, v: i8) -> i8 {
    m.echo_i8(v)
}

#[uniffi::export]
pub fn r06_echo_u16(m: Box<dyn R06Methods>, v: u16) -> u16 {
    m.echo_u16(v)
}

#[uniffi::export]
pub fn r06_echo_i16(m: Box<dyn R06Methods>, v: i16) -> i16 {
    m.echo_i16(v)
}

#[uniffi::export]
pub fn r06_echo_u32(m: Box<dyn R06Methods>, v: u32) -> u32 {
    m.echo_u32(v)
}

#[uniffi::export]
pub fn r06_echo_i32(m: Box<dyn R06Methods>, v: i32) -> i32 {
    m.echo_i32(v)
}

#[uniffi::export]
pub fn r06_echo_u64(m: Box<dyn R06Methods>, v: u64) -> u64 {
    m.echo_u64(v)
}

#[uniffi::export]
pub fn r06_echo_i64(m: Box<dyn R06Methods>, v: i64) -> i64 {
    m.echo_i64(v)
}

#[uniffi::export]
pub fn r06_echo_f32(m: Box<dyn R06Methods>, v: f32) -> f32 {
    m.echo_f32(v)
}

#[uniffi::export]
pub fn r06_echo_f64(m: Box<dyn R06Methods>, v: f64) -> f64 {
    m.echo_f64(v)
}

#[uniffi::export]
pub fn r06_echo_bool(m: Box<dyn R06Methods>, v: bool) -> bool {
    m.echo_bool(v)
}

#[uniffi::export]
pub fn r06_concat(m: Box<dyn R06Methods>, a: String, b: String) -> String {
    m.concat(a, b)
}

#[uniffi::export]
pub fn r06_sum(m: Box<dyn R06Methods>, data: Vec<u8>) -> u32 {
    m.sum(data)
}

#[uniffi::export]
pub fn r06_data(m: Box<dyn R06Methods>, len: u32) -> Vec<u8> {
    m.data(len)
}

#[uniffi::export]
pub fn r06_record(m: Box<dyn R06Methods>, v: u32) {
    m.record(v)
}

#[uniffi::export]
pub fn r06_checked(m: Box<dyn R06Methods>, v: u32) -> Result<u32, R06Error> {
    m.checked(v)
}

#[uniffi::export]
pub fn r06_plain(m: Box<dyn R06Methods>, v: u32) -> u32 {
    m.plain(v)
}
