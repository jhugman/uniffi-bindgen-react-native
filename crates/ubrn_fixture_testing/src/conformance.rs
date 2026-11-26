/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use camino::Utf8Path;

const DEFAULT_TIMEOUT_SECS: u64 = 300;

/// How long to wait for a reader thread after the child is gone. A
/// grandchild that escaped the group may still hold the pipe open; we
/// give up on the thread rather than block the test.
const READER_GRACE: Duration = Duration::from_secs(2);

/// A finished run: its exit status and everything it wrote to stdout.
pub struct Captured {
    pub status: ExitStatus,
    pub stdout: String,
}

/// The wall clock for one rung script, from `UBRN_CONFORMANCE_TIMEOUT_SECS`.
pub(crate) fn conformance_timeout() -> Duration {
    let secs = std::env::var("UBRN_CONFORMANCE_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(DEFAULT_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

/// Run a command to completion or to `timeout`, whichever is first.
///
/// Output is echoed to this process's stderr as it arrives (written
/// directly, so libtest's capture does not hold it back): when a script
/// hangs, the log shows how far it got. On timeout the whole process
/// group is killed, so a runner's own children do not outlive the test.
/// So is a group whose leader exits while a child still holds its output.
pub(crate) fn run_captured(cmd: &mut Command, timeout: Duration) -> Result<Captured, String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    // A background group that reads the tty is stopped by SIGTTIN, which
    // would show up as a timeout.
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch {:?}: {e}", cmd.get_program()))?;

    let stdout = Arc::new(Mutex::new(String::new()));
    let (done_tx, done_rx) = mpsc::channel();
    let readers = [
        spawn_tee(
            child.stdout.take().expect("stdout is piped"),
            Some(stdout.clone()),
            done_tx.clone(),
        ),
        spawn_tee(child.stderr.take().expect("stderr is piped"), None, done_tx),
    ];

    let began = Instant::now();
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if began.elapsed() >= timeout => break Err(None),
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(e) => break Err(Some(format!("failed to wait for child: {e}"))),
        }
    };
    if outcome.is_err() {
        kill_group(&mut child);
        let _ = child.wait();
    }
    // Each reader reports once when its pipe closes.
    let open_pipes = readers
        .iter()
        .filter(|_| done_rx.recv_timeout(READER_GRACE).is_err())
        .count();
    if open_pipes > 0 && outcome.is_ok() {
        kill_group(&mut child);
    }
    let stdout = stdout.lock().unwrap().clone();

    match outcome {
        Ok(status) if open_pipes > 0 => Err(format!(
            "{status}, but a process it started still held its output; killed its group"
        )),
        Ok(status) => Ok(Captured { status, stdout }),
        Err(Some(message)) => Err(message),
        Err(None) => {
            let last = stdout
                .lines()
                .rev()
                .find_map(|l| l.strip_prefix("start: "))
                .unwrap_or("none");
            Err(format!(
                "timed out after {} s; last started: {last}",
                timeout.as_secs()
            ))
        }
    }
}

/// Copy `pipe` to our stderr line by line, optionally keeping the text.
fn spawn_tee(
    pipe: impl Read + Send + 'static,
    keep: Option<Arc<Mutex<String>>>,
    done: mpsc::Sender<()>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut line = Vec::new();
        while let Ok(n) = reader.read_until(b'\n', &mut line) {
            if n == 0 {
                break;
            }
            let _ = std::io::stderr().write_all(&line);
            if let Some(keep) = &keep {
                keep.lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&line));
            }
            line.clear();
        }
        let _ = done.send(());
    })
}

#[cfg(unix)]
fn kill_group(child: &mut Child) {
    // The child is its own group leader, so `-pid` names the whole group.
    let killed = Command::new("kill")
        .args(["-KILL", "--", &format!("-{}", child.id())])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !killed {
        let _ = child.kill();
    }
}

#[cfg(not(unix))]
fn kill_group(child: &mut Child) {
    let _ = child.kill();
}

/// Run a rung with the filter from `UBRN_CONFORMANCE_FILTER`, panicking on
/// failure. Only the rung tests read the filter: a selftest that did would
/// match no cases and fail for the wrong reason.
pub(crate) fn run_filtered(run: impl FnOnce(Option<&str>) -> Result<(), String>) {
    let filter = std::env::var("UBRN_CONFORMANCE_FILTER").ok();
    if let Err(e) = run(filter.as_deref()) {
        panic!("{e}");
    }
}

/// A flavour's two public entry points, over the
/// `run_rung(crate_name, test_script, target_tmpdir, filter) -> Result<(), String>`
/// its module defines. Every flavour pairs them the same way, so only
/// `run_rung` differs.
macro_rules! conformance_entry_points {
    () => {
        /// Run a conformance rung script under this flavor, and check its summary.
        ///
        /// Called from `build_conformance_testcases!`-generated `#[test]` functions.
        pub fn run_conformance(crate_name: &str, test_script: &str, target_tmpdir: &str) {
            $crate::conformance::run_filtered(|filter| {
                run_rung(crate_name, test_script, target_tmpdir, filter)
            });
        }

        /// As [`run_conformance`], but unfiltered, and returning the failure so a
        /// selftest can expect one.
        pub fn try_run_conformance(
            crate_name: &str,
            test_script: &str,
            target_tmpdir: &str,
        ) -> Result<(), String> {
            run_rung(crate_name, test_script, target_tmpdir, None)
        }
    };
}
pub(crate) use conformance_entry_points;

/// Run `tsx <args> <test_script>` against the wall clock, and check its summary.
pub(crate) fn run_rung_script(args: &[&str], test_script: &str) -> Result<(), String> {
    let tsx = crate::paths::node_modules_bin().join("tsx");
    let mut cmd = crate::command(tsx.as_str());
    cmd.args(args).arg(test_script);
    check_conformance_run(&run_captured(&mut cmd, conformance_timeout())?)
}

/// The host's `filter` field: a string literal, or `undefined` for every case.
pub(crate) fn filter_literal(filter: Option<&str>) -> String {
    filter.map_or_else(|| "undefined".to_string(), json_string)
}

/// Write the flavour's `ConformanceHost` next to its generated bindings,
/// where a rung script imports it as `@/generated/conformance-host`.
pub(crate) fn write_host_module(ts_dir: &Utf8Path, source: &str) {
    let path = ts_dir.join("conformance-host.ts");
    std::fs::write(&path, source).unwrap_or_else(|e| panic!("failed to write {path}: {e}"));
}

/// `s` as a JSON (and so a TypeScript) string literal.
pub(crate) fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Check a finished run: a zero exit, and exactly one summary line, which
/// counts no failure. The exit code alone would pass a host that swallowed
/// the runner's failure.
///
/// A failed run's error carries its summary when it printed one, so a caller
/// can tell a rung that failed from a script that never ran.
pub(crate) fn check_conformance_run(captured: &Captured) -> Result<(), String> {
    let summaries: Vec<&str> = captured
        .stdout
        .lines()
        .filter(|l| is_summary_line(l))
        .collect();
    if !captured.status.success() {
        return Err(match summaries.as_slice() {
            [summary] => format!("exited with {}; {summary}", captured.status),
            _ => format!("exited with {}", captured.status),
        });
    }
    let n = summaries.len();
    if n != 1 {
        return Err(format!("expected one summary line, found {n}"));
    }
    if !summaries[0].contains(", 0 failed,") {
        return Err(format!(
            "exited with {}, but {}",
            captured.status, summaries[0]
        ));
    }
    Ok(())
}

/// `^conformance: \S+ rung \d+: `, without pulling in a regex engine.
fn is_summary_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("conformance: ") else {
        return false;
    };
    let Some((flavour, rest)) = rest.split_once(char::is_whitespace) else {
        return false;
    };
    if flavour.is_empty() {
        return false;
    }
    let Some(rest) = rest.strip_prefix("rung ") else {
        return false;
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && rest[digits..].starts_with(": ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str, timeout_secs: u64) -> Result<Captured, String> {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(script);
        run_captured(&mut cmd, Duration::from_secs(timeout_secs))
    }

    const SUMMARY: &str = "conformance: napi rung 1: 1 passed, 0 failed, 0 todo, 0 not applicable";

    #[test]
    fn a_missing_summary_fails() {
        let c = sh("echo hi", 10).unwrap();
        let e = check_conformance_run(&c).unwrap_err();
        assert!(e.contains("expected one summary line, found 0"), "{e}");
    }

    #[test]
    fn two_summaries_fail() {
        let c = sh(&format!("echo '{SUMMARY}'; echo '{SUMMARY}'"), 10).unwrap();
        let e = check_conformance_run(&c).unwrap_err();
        assert!(e.contains("found 2"), "{e}");
    }

    #[test]
    fn a_nonzero_exit_fails() {
        let c = sh("exit 3", 10).unwrap();
        let e = check_conformance_run(&c).unwrap_err();
        assert!(e.contains("exited"), "{e}");
    }

    #[test]
    fn a_summary_counting_a_failure_fails_a_zero_exit() {
        let failed = SUMMARY.replace("0 failed", "1 failed");
        let c = sh(&format!("echo '{failed}'"), 10).unwrap();
        let e = check_conformance_run(&c).unwrap_err();
        assert!(e.contains("1 failed"), "{e}");
    }

    #[test]
    fn a_near_miss_summary_does_not_count() {
        let c = sh(
            "echo 'conformance: napi rung x: nope'; echo ' conformance: a rung 1: no'",
            10,
        )
        .unwrap();
        let e = check_conformance_run(&c).unwrap_err();
        assert!(e.contains("found 0"), "{e}");
    }

    #[test]
    fn a_filter_is_quoted_as_json() {
        assert_eq!(json_string("r01.,r02\"\\\n"), r#""r01.,r02\"\\\u000a""#);
    }

    #[test]
    fn a_hang_is_killed_and_named() {
        let began = Instant::now();
        let e = sh("echo 'start: r07.reentry'; sleep 30", 1)
            .err()
            .expect("should time out");
        assert!(began.elapsed() < Duration::from_secs(5));
        assert!(
            e.contains("timed out after 1 s; last started: r07.reentry"),
            "{e}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_kill_takes_the_group() {
        let dir = std::env::temp_dir().join(format!("ubrn-conformance-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("pid");
        let script = format!("sleep 30 & echo $! > '{}'; wait", pid_file.display());
        assert!(sh(&script, 1).is_err());
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !outlives_the_kill(pid.trim()),
            "grandchild {pid} survived the kill"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_straggler_holding_the_output_is_killed() {
        let dir = std::env::temp_dir().join(format!("ubrn-straggler-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("pid");
        let script = format!("sleep 30 & echo $! > '{}'", pid_file.display());
        let e = sh(&script, 10)
            .err()
            .expect("a straggler should fail the run");
        assert!(e.contains("killed its group"), "{e}");
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!outlives_the_kill(pid.trim()), "straggler {pid} survived");
    }

    // A killed process can answer `kill -0` until it is reaped, so give it
    // a second to go.
    #[cfg(unix)]
    fn outlives_the_kill(pid: &str) -> bool {
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(1) {
            let alive = Command::new("kill")
                .args(["-0", pid])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success();
            if !alive {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
        true
    }
}
