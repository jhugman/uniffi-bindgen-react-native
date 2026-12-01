/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

use std::process::Command;
use std::sync::Once;

use camino::Utf8Path;

use crate::{conformance, metadata, paths, run_cmd, run_cmd_quietly};

static BUILD_NAPI_RUNTIME: Once = Once::new();

/// Run a fixture test under the Napi (Node.js player) flavor.
///
/// Called from proc-macro-generated `#[test]` functions.
pub fn run_test(crate_name: &str, test_script: &str, _target_tmpdir: &str) {
    // Serialize with other flavors for this fixture (they share generated/).
    let _lock = crate::lock_fixture();
    let (fixture_dir, _) = build_and_generate(crate_name);

    // Write the fixture tsconfig, so `@generated/*` resolves, then run tsx.
    let _tsconfig_guard = crate::CleanupFile::new(crate::write_fixture_tsconfig(
        &fixture_dir,
        crate::Flavor::Napi,
    ));
    run_test_runner(Utf8Path::new(test_script));
}

/// Run a conformance rung script under the Napi flavor, and check its summary.
///
/// Called from `build_conformance_testcases!`-generated `#[test]` functions.
pub fn run_conformance(crate_name: &str, test_script: &str, _target_tmpdir: &str) {
    conformance::run_filtered(|filter| run_rung(crate_name, test_script, filter));
}

/// As [`run_conformance`], but unfiltered, and returning the failure so a
/// selftest can expect one.
pub fn try_run_conformance(
    crate_name: &str,
    test_script: &str,
    _target_tmpdir: &str,
) -> Result<(), String> {
    run_rung(crate_name, test_script, None)
}

fn run_rung(crate_name: &str, test_script: &str, filter: Option<&str>) -> Result<(), String> {
    let _lock = crate::lock_fixture();
    let (fixture_dir, ts_dir) = build_and_generate(crate_name);
    conformance::write_host_module(&ts_dir, &napi_host(filter));
    let _tsconfig_guard = crate::CleanupFile::new(crate::write_fixture_tsconfig(
        &fixture_dir,
        crate::Flavor::Napi,
    ));
    conformance::run_rung_script(&["--expose-gc"], test_script)
}

/// Bootstrap, build the fixture and generate its napi bindings afresh.
/// Returns the fixture's directory and the bindings' `ts` directory.
fn build_and_generate(crate_name: &str) -> (camino::Utf8PathBuf, camino::Utf8PathBuf) {
    // Step 0: Ensure napi runtime is built, then check bootstrap.
    ensure_napi_runtime_built();
    paths::assert_napi_bootstrap();

    // Step 1: Build the fixture crate.
    crate::cargo_build(crate_name);

    // Step 2: Generate bindings via CLI with napi flavor.
    let cdylib_path = metadata::find_cdylib(crate_name);
    let fixture_dir = metadata::find_package_dir(crate_name);
    let generated_napi = fixture_dir.join("generated/napi");
    let _ = std::fs::remove_dir_all(&generated_napi);
    let ts_dir = generated_napi.join("ts");
    generate_bindings(&cdylib_path, &ts_dir);
    (fixture_dir, ts_dir)
}

/// The napi `ConformanceHost`: the registered player from the generated
/// getter, which never runs the generated `initialize()`. The log writes
/// synchronously, so the last `start:` line names a hang.
fn napi_host(filter: Option<&str>) -> String {
    let filter = conformance::filter_literal(filter);
    format!(
        r#"import {{ writeSync }} from "node:fs";
import type {{ ConformanceHost }} from "@/conformance";
import getter from "./conformance-ffi";
export const host: ConformanceHost = {{
  flavour: "napi", profile: "sync", capabilities: ["threads", "unwind"],
  filter: {filter},
  open: async () => getter() as any,
  log: (line) => {{ writeSync(1, line + "\n"); }},
}};
"#
    )
}

/// Build the N-API runtime in the fixtures' cargo profile, if not already built.
pub(crate) fn ensure_napi_runtime_built() {
    BUILD_NAPI_RUNTIME.call_once(|| {
        let napi_dir = paths::napi_runtime_dir();
        // A release library behind a debug addon would skew a native benchmark.
        let script = if metadata::cargo_profile() == "release" {
            "build"
        } else {
            "build:debug"
        };
        run_cmd_quietly(
            crate::command("npm")
                .arg("run")
                .arg(script)
                .current_dir(napi_dir.as_str()),
        );
    });
}

/// Generate bindings via the CLI with --flavor napi.
fn generate_bindings(cdylib_path: &Utf8Path, ts_dir: &Utf8Path) {
    run_cmd_quietly(
        Command::new("cargo")
            .arg("run")
            .arg("-p")
            .arg("uniffi-bindgen-react-native")
            .arg("--")
            .arg("generate")
            .arg("napi")
            .arg("bindings")
            .arg("--lib-absolute")
            .arg("--library")
            .arg("--ts-dir")
            .arg(ts_dir.as_str())
            .arg(cdylib_path.as_str()),
    );
}

/// Run tsx to execute the test script.
fn run_test_runner(test_script: &Utf8Path) {
    let tsx = paths::node_modules_bin().join("tsx");
    run_cmd(crate::command(tsx.as_str()).arg(test_script.as_str()));
}
