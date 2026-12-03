/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 11: sync callback methods called from another thread. Each
// `*_on_thread` export moves the script's implementation onto a new thread,
// which calls it and drops it, and returns the job id at once. The thread
// reports what it saw through `r11_join`. These exports exist on every
// target, wasm32 included, where spawning a thread traps. No wasm2 case calls
// them, because every rung 11 case needs `threads`.
use std::sync::Arc;

use conformance_alloc::Jobs;

use crate::r06::R06Error;

#[uniffi::export(callback_interface)]
pub trait R11Methods: Send + Sync {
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
    fn checked(&self, v: u32) -> Result<u32, R06Error>;
    /// Returns nothing, but has a status, as every void sync method does. It
    /// must block like the others, or its error is lost.
    fn note(&self, v: u32) -> Result<(), R06Error>;
    /// Lowering `t` calls the token's `uniffi_clone` on the calling thread.
    fn take(&self, t: Arc<dyn R11Token>);
}

/// Its vtable's `uniffi_clone` is the one generated callback that returns its
/// value directly, not through an out-return.
#[uniffi::export(with_foreign)]
pub trait R11Token: Send + Sync {}

struct RustToken;

impl R11Token for RustToken {}

#[uniffi::export]
pub fn r11_rust_token() -> Arc<dyn R11Token> {
    Arc::new(RustToken)
}

static JOBS: Jobs<Result<String, R06Error>> = Jobs::new();

#[uniffi::export]
pub fn r11_finished(job: u32) -> bool {
    JOBS.finished(job)
}

/// The thread's result, once it has finished. A running job is refused
/// rather than waited on.
#[uniffi::export]
pub fn r11_join(job: u32) -> Result<String, R06Error> {
    JOBS.join_or_reason(job)
        .unwrap_or_else(|reason| Err(R06Error::Unexpected { reason }))
}

// Each width's non-zero value comes first: a rendezvous that gives up hands
// Rust zeros with status 0, which would otherwise pass for a first answer.
// Floats compare by bits, so `-0.0` counts.
fn widths(m: &dyn R11Methods) -> Vec<&'static str> {
    let mut wrong = Vec::new();
    let mut check = |name: &'static str, right: bool| {
        if !right && !wrong.contains(&name) {
            wrong.push(name);
        }
    };
    for v in [u8::MAX, 0] {
        check("u8", m.echo_u8(v) == v);
    }
    for v in [i8::MAX, i8::MIN] {
        check("i8", m.echo_i8(v) == v);
    }
    for v in [u16::MAX, 0] {
        check("u16", m.echo_u16(v) == v);
    }
    for v in [i16::MAX, i16::MIN] {
        check("i16", m.echo_i16(v) == v);
    }
    for v in [u32::MAX, 0] {
        check("u32", m.echo_u32(v) == v);
    }
    for v in [i32::MAX, i32::MIN] {
        check("i32", m.echo_i32(v) == v);
    }
    for v in [u64::MAX, 0] {
        check("u64", m.echo_u64(v) == v);
    }
    for v in [i64::MAX, i64::MIN] {
        check("i64", m.echo_i64(v) == v);
    }
    for v in [f32::MAX, f32::MIN, -0.0] {
        check("f32", m.echo_f32(v).to_bits() == v.to_bits());
    }
    for v in [f64::MAX, f64::MIN, -0.0] {
        check("f64", m.echo_f64(v).to_bits() == v.to_bits());
    }
    for v in [true, false] {
        check("bool", m.echo_bool(v) == v);
    }
    wrong
}

/// Calls every `echo_<w>`, and reports the widths that came back wrong,
/// comma-joined.
#[uniffi::export]
pub fn r11_widths_on_thread(m: Box<dyn R11Methods>) -> u32 {
    JOBS.spawn(move || Ok(widths(m.as_ref()).join(",")))
}

#[uniffi::export]
pub fn r11_concat_on_thread(m: Box<dyn R11Methods>, a: String, b: String) -> u32 {
    JOBS.spawn(move || Ok(m.concat(a, b)))
}

#[uniffi::export]
pub fn r11_checked_on_thread(m: Box<dyn R11Methods>, v: u32) -> u32 {
    JOBS.spawn(move || m.checked(v).map(|r| r.to_string()))
}

#[uniffi::export]
pub fn r11_note_on_thread(m: Box<dyn R11Methods>, v: u32) -> u32 {
    JOBS.spawn(move || m.note(v).map(|()| String::new()))
}

/// Calls `echo_u32(from + k)` for each `k` below `count`, and reports the
/// values that came back wrong, comma-joined.
#[uniffi::export]
pub fn r11_echo_many_on_thread(m: Box<dyn R11Methods>, from: u32, count: u32) -> u32 {
    JOBS.spawn(move || {
        let wrong: Vec<String> = (from..from + count)
            .filter(|v| m.echo_u32(*v) != *v)
            .map(|v| v.to_string())
            .collect();
        Ok(wrong.join(","))
    })
}

#[uniffi::export]
pub fn r11_take_on_thread(m: Box<dyn R11Methods>, t: Arc<dyn R11Token>) -> u32 {
    JOBS.spawn(move || {
        m.take(t.clone());
        drop(t);
        Ok(String::new())
    })
}
