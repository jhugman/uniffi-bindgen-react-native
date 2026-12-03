/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
mod metadata;
mod paths;
pub mod typescript;

pub mod async_electron;
pub mod async_jsi2;
pub mod async_napi;
pub mod async_wasm;
pub mod conformance;
pub mod jsi;
pub mod jsi2;
pub mod napi;
pub mod ts;
pub mod wasm;
pub mod wasm2;

/// Test flavor: JSI (Hermes native), Jsi2 (generic JSI player shim), WASM
/// (Node.js), Napi (Node.js N-API), Wasm2 (player-based WASM), AsyncWasm
/// (Wasm2 player behind a `@ubjs/worker` receiver, driven over a node
/// `MessageChannel` with `--async` bindings), AsyncNapi (as AsyncWasm, with
/// the Napi player and the native library behind the receiver),
/// AsyncElectron (as AsyncNapi, through `@ubjs/electron`: the script in a
/// sandboxed page, the player in a utility process), or AsyncJsi2 (Jsi2 with
/// `--async` bindings, on the same Hermes test-runner: every call runs on the
/// player thread).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    Jsi,
    Jsi2,
    Wasm,
    Napi,
    Wasm2,
    AsyncWasm,
    AsyncNapi,
    AsyncElectron,
    AsyncJsi2,
}

impl Flavor {
    pub fn as_str(&self) -> &'static str {
        match self {
            Flavor::Jsi => "jsi",
            Flavor::Jsi2 => "jsi2",
            Flavor::Wasm => "wasm",
            Flavor::Napi => "napi",
            Flavor::Wasm2 => "wasm2",
            Flavor::AsyncWasm => "async-wasm",
            Flavor::AsyncNapi => "async-napi",
            Flavor::AsyncElectron => "async-electron",
            Flavor::AsyncJsi2 => "async-jsi2",
        }
    }

    /// The `generate wasm2 bindings` or `generate jsi2 bindings` switches
    /// this flavor asks for.
    pub fn bindgen_args(&self) -> &'static [&'static str] {
        match self {
            Flavor::AsyncWasm | Flavor::AsyncNapi | Flavor::AsyncElectron | Flavor::AsyncJsi2 => {
                &["--async"]
            }
            _ => &[],
        }
    }
}

use std::ffi::OsStr;
use std::process::Command;
use std::sync::Mutex;

use camino::{Utf8Path, Utf8PathBuf};

/// Serialize test flavors within a fixture.
///
/// Both JSI and WASM generate TypeScript bindings into the fixture's
/// `generated/` directory, so tests for different flavors of the same
/// fixture must not run concurrently. Since all tests for a fixture run
/// in the same test binary, an in-process mutex suffices.
static FIXTURE_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn lock_fixture() -> std::sync::MutexGuard<'static, ()> {
    FIXTURE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// RAII guard that removes a file when dropped, ensuring cleanup even on panic.
pub(crate) struct CleanupFile(camino::Utf8PathBuf);

impl CleanupFile {
    pub(crate) fn new(path: camino::Utf8PathBuf) -> Self {
        Self(path)
    }
}

impl Drop for CleanupFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Extension trait to convert paths to forward slashes for use in file content.
///
/// On Windows, paths use backslashes which break certain tools.
pub(crate) trait ForwardSlashPath {
    fn to_forward_slash(&self) -> String;
}

impl ForwardSlashPath for Utf8Path {
    fn to_forward_slash(&self) -> String {
        self.as_str().replace('\\', "/")
    }
}

impl ForwardSlashPath for Utf8PathBuf {
    fn to_forward_slash(&self) -> String {
        self.as_path().to_forward_slash()
    }
}

/// Compute a relative path between two paths, using forward slashes.
///
/// On Windows, `diff_utf8_paths` returns backslash paths which break
/// certain tools
pub(crate) fn relative_path(path: impl AsRef<Utf8Path>, base: impl AsRef<Utf8Path>) -> Utf8PathBuf {
    let rel = pathdiff::diff_utf8_paths(path.as_ref(), base.as_ref()).unwrap_or_else(|| {
        panic!(
            "cannot compute relative path from {} to {}",
            base.as_ref(),
            path.as_ref()
        )
    });
    Utf8PathBuf::from(rel.to_forward_slash())
}

/// Create a [`Command`] that works on Windows for `.cmd`/`.bat` scripts.
pub(crate) fn command(program: impl AsRef<OsStr>) -> Command {
    if cfg!(target_os = "windows") {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(program);
        cmd
    } else {
        Command::new(program)
    }
}

/// Run a command, inheriting stdout/stderr so output is visible.
pub(crate) fn run_cmd(cmd: &mut Command) {
    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("failed to launch {:?}: {e}", cmd.get_program()));

    if !status.success() {
        panic!("{:?} failed (exit status: {})", cmd.get_program(), status);
    }
}

/// Run a command, capturing stdout/stderr. Only display output on failure.
pub(crate) fn run_cmd_quietly(cmd: &mut Command) {
    let output = cmd
        .output()
        .unwrap_or_else(|e| panic!("failed to launch {:?}: {e}", cmd.get_program()));

    if !output.status.success() {
        eprintln!("Command failed: {cmd:?}");
        eprintln!("{}", String::from_utf8_lossy(&output.stdout));
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
        panic!(
            "{:?} failed (exit status: {})",
            cmd.get_program(),
            output.status
        );
    }
}

/// `cargo build -p <crate_name>`
pub(crate) fn cargo_build(crate_name: &str) {
    let mut cmd = Command::new("cargo");
    cmd.arg("build").arg("-p").arg(crate_name).arg("--lib");
    if crate::metadata::cargo_profile() == "release" {
        cmd.arg("--release");
    }
    run_cmd_quietly(&mut cmd);
}

/// Write a minimal tsconfig.json into the fixture directory so that tsx
/// can resolve `@generated/*` and `@/*` imports.
///
/// `@generated/*` resolves to `./generated/$flavor/ts/*`.
pub(crate) fn write_fixture_tsconfig(
    fixture_dir: &camino::Utf8Path,
    flavor: Flavor,
) -> camino::Utf8PathBuf {
    let flavor_str = flavor.as_str();
    let repo_root = paths::repo_root();
    let rel_root = relative_path(repo_root, fixture_dir);

    let runtime_paths = tsconfig_runtimes(flavor, &rel_root);

    let tsconfig_path = fixture_dir.join("tsconfig.json");
    let contents = format!(
        r#"{{
  "compilerOptions": {{
    "baseUrl": ".",
    "paths": {{
      "@/generated": ["./generated/{flavor_str}/ts"],
      "@/generated/*": ["./generated/{flavor_str}/ts/*"],
      "@/*": ["{rel_root}/typescript/testing/*"],
      {runtime_paths}
    }}
  }}
}}
"#
    );
    std::fs::write(&tsconfig_path, contents).expect("failed to write fixture tsconfig.json");
    tsconfig_path
}

fn tsconfig_runtimes(flavor: Flavor, rel_root: &Utf8PathBuf) -> String {
    let mut runtime_paths = vec![
        format!(r#""@ubjs/core": ["{rel_root}/typescript/src/index"]"#),
        // Defensive: kept so mid-rollout fixtures still resolve. Drop
        // once all generated fixtures are regenerated to import @ubjs/core.
        format!(r#""uniffi-bindgen-react-native": ["{rel_root}/typescript/src/index"]"#),
    ];
    if matches!(flavor, Flavor::Napi | Flavor::AsyncNapi) {
        runtime_paths.push(format!(r#""@ubjs/node": ["{rel_root}/runtimes/napi/lib"]"#));
    }
    // Not AsyncNapi: neither side of its port may load the wasm player.
    if matches!(flavor, Flavor::Wasm2 | Flavor::AsyncWasm) {
        // `paths` bypasses the package `exports` map, so the bare specifier
        // the generated index imports needs pointing at the node build.
        runtime_paths.push(format!(
            r#""@ubjs/wasm": ["{rel_root}/runtimes/wasm/node/src/index"]"#
        ));
        runtime_paths.push(format!(
            r#""@ubjs/wasm/core": ["{rel_root}/runtimes/wasm/core/src/index"]"#
        ));
        runtime_paths.push(format!(
            r#""@ubjs/wasm/browser": ["{rel_root}/runtimes/wasm/browser/src/index"]"#
        ));
        runtime_paths.push(format!(
            r#""@ubjs/wasm/node": ["{rel_root}/runtimes/wasm/node/src/index"]"#
        ));
    }
    if matches!(flavor, Flavor::AsyncWasm | Flavor::AsyncNapi) {
        runtime_paths.push(format!(
            r#""@ubjs/worker": ["{rel_root}/channels/worker/src/index"]"#
        ));
    }
    runtime_paths.join(",\n      ")
}

/// Run a test script with tsx and experimental WASM module support.
///
/// `--expose-gc` is for the runner's own unit tests in `crates/ubrn_ts_tests`,
/// whose leak checks force a collection, as `__hermesGc` does under the Hermes
/// test-runner. Conformance rung scripts build their own command.
pub(crate) fn run_tsx(test_script: &camino::Utf8Path) {
    let tsx = paths::node_modules_bin().join("tsx");
    run_cmd(
        command(&tsx)
            .arg("--experimental-wasm-modules")
            .arg("--expose-gc")
            .arg(test_script.as_str()),
    );
}

/// As [`run_tsx`], but evaluates `preload` first. Node runs `--import` modules
/// to completion — including their top-level `await` — before the entry
/// module, which is what lets the preload finish opening the wasm before the
/// test script imports anything that needs it.
pub(crate) fn run_tsx_with_preload(test_script: &camino::Utf8Path, preload: &camino::Utf8Path) {
    let tsx = paths::node_modules_bin().join("tsx");
    run_cmd(
        command(&tsx)
            .arg("--experimental-wasm-modules")
            .arg("--expose-gc")
            .arg("--import")
            .arg(format!("file://{preload}"))
            .arg(test_script.as_str()),
    );
}
