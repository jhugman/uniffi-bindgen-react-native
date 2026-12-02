/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

//! Run a fixture as [`crate::jsi2`] does, but with `--async` bindings: the
//! app awaits `uniffiInitAsync()` before its first call, and every call runs
//! on the player thread. A generated bootstrap is the bundle's entry; it
//! initialises, then loads the test script.

use std::process::Command;

use camino::{Utf8Path, Utf8PathBuf};

use crate::{conformance, metadata, paths, typescript, Flavor};

const BOOTSTRAP_FILE: &str = "uniffi-bootstrap.async-jsi2.ts";

pub fn run_test(crate_name: &str, test_script: &str, target_tmpdir: &str) {
    // Serialize with other flavors for this fixture (they share generated/).
    let _lock = crate::lock_fixture();
    let p = prepare(crate_name, test_script, target_tmpdir);
    let bootstrap = write_bootstrap(&p.ts_dir, &p.ffi_modules[0], Utf8Path::new(test_script));
    crate::run_cmd(&mut p.runner_command(&bootstrap));
}

crate::conformance::conformance_entry_points!();

fn run_rung(
    crate_name: &str,
    test_script: &str,
    target_tmpdir: &str,
    filter: Option<&str>,
) -> Result<(), String> {
    let _lock = crate::lock_fixture();
    let p = prepare(crate_name, test_script, target_tmpdir);
    conformance::write_host_module(&p.ts_dir, &async_jsi2_host(filter));
    let mut cmd = p.runner_command(Utf8Path::new(test_script));
    // A second evaluation would print a second summary.
    cmd.env("UBRN_TEST_RUNNER_ITERATIONS", "1");
    conformance::check_conformance_run(&conformance::run_captured(
        &mut cmd,
        conformance::conformance_timeout(),
    )?)
}

/// The async-jsi2 `ConformanceHost`: as jsi2's, but the table asks the shim
/// for async delivery, so every export answers with a promise. The generated
/// `initialize()` never runs, so the host lifts the getter's guard itself.
fn async_jsi2_host(filter: Option<&str>) -> String {
    let filter = conformance::filter_literal(filter);
    format!(
        r#"import type {{ ConformanceHost }} from "@/conformance";
import getter, {{ uniffiFinalizationRegistry, uniffiInitStarted }} from "./conformance-ffi";
export const host: ConformanceHost = {{
  flavour: "async-jsi2", profile: "async", capabilities: ["threads", "unwind"], filter: {filter},
  open: async () => {{
    uniffiInitStarted();
    return getter() as any;
  }},
  finalizationRegistry: uniffiFinalizationRegistry,
  log: (line) => {{ console.log(line); }},
}};
"#
    )
}

/// A fixture built, with its `--async` bindings generated and checked.
struct Prepared {
    ts_dir: Utf8PathBuf,
    out_dir: Utf8PathBuf,
    lib_dir: Utf8PathBuf,
    /// The stem of each `-ffi.ts` table, sorted.
    ffi_modules: Vec<String>,
}

impl Prepared {
    /// Bundle `entry` with the bindings, and return the test-runner on it.
    fn runner_command(&self, entry: &Utf8Path) -> Command {
        let bundle = typescript::prepare_for_jsi(entry, &self.out_dir, Some(&self.ts_dir));
        crate::jsi2::runner_command(&bundle, &self.lib_dir)
    }
}

fn prepare(crate_name: &str, test_script: &str, target_tmpdir: &str) -> Prepared {
    paths::assert_jsi2_bootstrap();

    let flavor = Flavor::AsyncJsi2;
    let test_stem = Utf8Path::new(test_script).file_stem().unwrap_or("test");
    let out_dir = Utf8PathBuf::from(target_tmpdir).join(format!(
        "ubrn-tests/{crate_name}-{test_stem}-{}",
        flavor.as_str()
    ));
    std::fs::create_dir_all(&out_dir).expect("failed to create output dir");

    crate::cargo_build(crate_name);

    let lib_name = metadata::find_cdylib_name(crate_name);
    let cdylib_path = metadata::find_cdylib_from_name(&lib_name);
    let fixture_dir = metadata::find_package_dir(crate_name);
    let generated = fixture_dir.join("generated").join(flavor.as_str());
    let _ = std::fs::remove_dir_all(&generated);
    let ts_dir = generated.join("ts");
    crate::jsi2::generate_bindings(&cdylib_path, &lib_name, &ts_dir, flavor.bindgen_args());
    let ffi_modules = assert_async_delivery(&ts_dir);

    let lib_dir = cdylib_path.parent().expect("cdylib has a parent dir");
    Prepared {
        ts_dir,
        out_dir,
        lib_dir: lib_dir.to_owned(),
        ffi_modules,
    }
}

/// Without `asyncDelivery: true` in a table the shim answers that module
/// synchronously, and every `await` in the test still passes; an `index.ts`
/// that initialises at import would let the test run before initialisation.
/// Either would let a broken `--async` pass as async, so refuse both. Returns
/// the stem of each table, sorted.
fn assert_async_delivery(ts_dir: &Utf8Path) -> Vec<String> {
    let read = |path: &Utf8Path| {
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"))
    };
    let index = read(&ts_dir.join("index.ts"));
    assert!(
        index.contains("export function uniffiInitAsync(): Promise<void>"),
        "{ts_dir}/index.ts does not defer initialisation to uniffiInitAsync()"
    );

    let mut tables = Vec::new();
    for entry in std::fs::read_dir(ts_dir).unwrap_or_else(|e| panic!("read {ts_dir}: {e}")) {
        let path = Utf8PathBuf::try_from(entry.expect("dir entry").path()).expect("utf8 path");
        if path.as_str().ends_with("-ffi.ts") {
            assert!(
                read(&path).contains("asyncDelivery: true,"),
                "{path} does not ask the shim for async delivery"
            );
            tables.push(path.file_stem().expect("a file stem").to_string());
        }
    }
    // Zero tables would pass "every table" above, so a wrong suffix or
    // directory has to fail here: one table per namespace the index opens.
    let namespaces = index.matches(".default.initialize()").count();
    assert!(
        !tables.is_empty() && tables.len() == namespaces,
        "found {} -ffi.ts tables in {ts_dir} for {namespaces} namespaces",
        tables.len()
    );
    tables.sort();
    tables
}

/// Write the bundle's entry: check that a call ahead of initialisation is
/// refused, initialise, then load the test script.
fn write_bootstrap(ts_dir: &Utf8Path, ffi_module: &str, test_script: &Utf8Path) -> Utf8PathBuf {
    let script = crate::relative_path(test_script.with_extension(""), ts_dir);
    let src = format!(
        r#"import {{ uniffiInitAsync }} from "./index";
import nativeModule from "./{ffi_module}";

// An app that forgets `uniffiInitAsync()` must hear of it at its first call:
// the library would answer, with its checksums unchecked and its callbacks
// unregistered.
let early = "returned";
try {{
  nativeModule();
}} catch (e) {{
  early = String(e);
}}
if (!/not initialised/.test(early)) {{
  throw new Error(`a call before uniffiInitAsync() ${{early}}`);
}}

// The runner leaves its loop once no timer is pending, and initialisation
// settles only through invokeAsync, so a timer holds the loop open until the
// test script has loaded and armed its own. A failure is rethrown from a
// timer, which fails the run; a rejected promise alone would not.
const fail = (e: unknown) => setTimeout(() => {{ throw e; }}, 0);
const guard = setTimeout(() => {{
  throw new Error("uniffiInitAsync() or the test script's import did not settle within 10 s");
}}, 10_000);
uniffiInitAsync()
  .then(() => import("{script}"))
  .then(
    () => clearTimeout(guard),
    (e) => {{
      clearTimeout(guard);
      fail(e);
    }},
  );
"#
    );
    let path = ts_dir.join(BOOTSTRAP_FILE);
    std::fs::write(&path, src).unwrap_or_else(|e| panic!("write {path}: {e}"));
    path
}
