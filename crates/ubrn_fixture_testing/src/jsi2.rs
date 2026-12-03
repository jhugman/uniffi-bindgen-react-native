/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

use std::process::Command;

use camino::{Utf8Path, Utf8PathBuf};

use crate::{conformance, metadata, paths, run_cmd, run_cmd_quietly, typescript};

/// Run a fixture test under the Jsi2 (generic JSI player) flavor.
///
/// Called from proc-macro-generated `#[test]` functions.
pub fn run_test(crate_name: &str, test_script: &str, target_tmpdir: &str) {
    // Serialize with other flavors for this fixture (they share generated/).
    let _lock = crate::lock_fixture();
    run_cmd(&mut test_runner_command(
        crate_name,
        test_script,
        target_tmpdir,
        None,
    ));
}

crate::conformance::conformance_entry_points!();

fn run_rung(
    crate_name: &str,
    test_script: &str,
    target_tmpdir: &str,
    filter: Option<&str>,
) -> Result<(), String> {
    let _lock = crate::lock_fixture();
    let host = jsi2_host(filter);
    let mut cmd = test_runner_command(crate_name, test_script, target_tmpdir, Some(&host));
    // A second evaluation would print a second summary.
    cmd.env("UBRN_TEST_RUNNER_ITERATIONS", "1");
    conformance::check_conformance_run(&conformance::run_captured(
        &mut cmd,
        conformance::conformance_timeout(),
    )?)
}

/// The jsi2 `ConformanceHost`: the registered player from the generated
/// getter, which never runs the generated `initialize()`. Hermes has no
/// `FinalizationRegistry`, so the host hands out generated code's registry,
/// which falls back to the player's. A script under the
/// test-runner reads neither env nor argv, so the filter is written in here.
/// Its `console.log` is `print`, which flushes each line.
fn jsi2_host(filter: Option<&str>) -> String {
    let filter = conformance::filter_literal(filter);
    format!(
        r#"import type {{ ConformanceHost }} from "@/conformance";
import getter, {{ uniffiFinalizationRegistry }} from "./conformance-ffi";
export const host: ConformanceHost = {{
  flavour: "jsi2", profile: "sync", capabilities: ["threads", "unwind"], filter: {filter},
  open: async () => getter() as any,
  finalizationRegistry: uniffiFinalizationRegistry,
  log: (line) => {{ console.log(line); }},
}};
"#
    )
}

/// Build the fixture, generate its bindings, write `host_module` (if any)
/// beside them, bundle `test_script`, and return the test-runner command.
fn test_runner_command(
    crate_name: &str,
    test_script: &str,
    target_tmpdir: &str,
    host_module: Option<&str>,
) -> Command {
    // Step 0: Bootstrap check (Hermes test-runner + prebuilt player shim).
    paths::assert_jsi2_bootstrap();

    let test_script = Utf8Path::new(test_script);
    let test_stem = test_script.file_stem().unwrap_or("test");

    // Per-test output directory.
    let out_dir =
        Utf8PathBuf::from(target_tmpdir).join(format!("ubrn-tests/{crate_name}-{test_stem}-jsi2"));
    std::fs::create_dir_all(&out_dir).expect("failed to create output dir");

    // Step 1: Build the fixture crate (produces the cdylib the player dlopens).
    crate::cargo_build(crate_name);

    // Step 2: Generate TypeScript-only bindings with the player ffi.ts. The
    // generated getter names the cdylib; the test-runner's resolver turns that
    // name into a path.
    let lib_name = metadata::find_cdylib_name(crate_name);
    let cdylib_path = metadata::find_cdylib_from_name(&lib_name);
    let fixture_dir = metadata::find_package_dir(crate_name);
    let generated = fixture_dir.join("generated/jsi2");
    let _ = std::fs::remove_dir_all(&generated);
    let ts_dir = generated.join("ts");
    generate_bindings(&cdylib_path, &lib_name, &ts_dir, &[]);
    // The bundle is compiled with the host in it.
    if let Some(source) = host_module {
        conformance::write_host_module(&ts_dir, source);
    }

    // Step 3: Compile + bundle the TypeScript (reuse the JSI bundling path).
    let bundle = typescript::prepare_for_jsi(test_script, &out_dir, Some(&ts_dir));

    // Step 4: The test-runner.
    let lib_dir = cdylib_path.parent().expect("cdylib has a parent dir");
    runner_command(&bundle, lib_dir)
}

/// The test-runner on `bundle`, with the prebuilt player shim as the native
/// lib and `lib_dir` as where the shim finds the fixture's cdylib.
pub(crate) fn runner_command(bundle: &Utf8Path, lib_dir: &Utf8Path) -> Command {
    let runner = paths::test_runner_binary();
    let mut cmd = Command::new(runner.as_str());
    cmd.arg(bundle.as_str())
        .arg(paths::jsi_player_shim_lib().as_str());
    cmd.env("UBRN_JSI_LIB_DIR", lib_dir.as_str());
    paths::add_hermes_dll_paths(&mut cmd);
    cmd
}

/// Generate player bindings via the CLI with the jsi2 flavor, passing
/// `extra_args` (such as `--async`) to `generate jsi2 bindings`.
pub(crate) fn generate_bindings(
    cdylib_path: &Utf8Path,
    lib_name: &str,
    ts_dir: &Utf8Path,
    extra_args: &[&str],
) {
    // `--library` still points bindgen at the cdylib for its metadata; the
    // generated code names that one cdylib — every namespace in it, so its
    // uniffi statics are opened once — and the test-runner resolves the name
    // via UBRN_JSI_LIB_DIR, the same seam the React Native installers use.
    run_cmd_quietly(
        Command::new("cargo")
            .arg("run")
            .arg("-p")
            .arg("uniffi-bindgen-react-native")
            .arg("--")
            .arg("generate")
            .arg("jsi2")
            .arg("bindings")
            .arg("--lib-name")
            .arg(lib_name)
            .arg("--library")
            .arg("--ts-dir")
            .arg(ts_dir.as_str())
            .args(extra_args)
            .arg(cdylib_path.as_str()),
    );
}
