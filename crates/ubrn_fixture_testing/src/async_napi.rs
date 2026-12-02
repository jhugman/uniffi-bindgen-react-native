/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

//! Run a fixture with `--async` bindings over `@ubjs/worker`, as
//! [`crate::async_wasm`] does, but with the napi player and the native
//! library behind the receiver. The bindings are `wasm2 --async`, generated
//! from the native cdylib, so no wasm32 build is needed.

use camino::{Utf8Path, Utf8PathBuf};

use crate::{conformance, metadata, paths, Flavor, ForwardSlashPath};

pub fn run_test(crate_name: &str, test_script: &str, _target_tmpdir: &str) {
    // Serialize with other flavors for this fixture (they share generated/).
    let _lock = crate::lock_fixture();
    let (fixture_dir, ts_dir, cdylib) = build_and_generate(crate_name);

    let bootstrap = crate::async_wasm::write_node_bootstrap(&ts_dir, worker_source(&cdylib));
    let _tsconfig_guard = crate::CleanupFile::new(crate::write_fixture_tsconfig(
        &fixture_dir,
        Flavor::AsyncNapi,
    ));
    crate::run_tsx_with_preload(Utf8Path::new(test_script), &bootstrap);
}

crate::conformance::conformance_entry_points!();

// No preload: the host spawns its own Workers, so the generated
// `uniffiInitAsync` never runs. No `fresh` Worker either: a panic unwinds, so
// no case needs a new instance. A case's own channel (`openChannel`) is a
// second Worker on the same process-wide native library, which is safe
// because it registers no vtable: registering the table is symbol lookup,
// but a vtable would re-point the trait's one static for every Worker.
fn run_rung(
    crate_name: &str,
    test_script: &str,
    _target_tmpdir: &str,
    filter: Option<&str>,
) -> Result<(), String> {
    let _lock = crate::lock_fixture();
    let (fixture_dir, ts_dir, cdylib) = build_and_generate(crate_name);
    crate::async_wasm::write_worker_files(&ts_dir, worker_source(&cdylib));
    conformance::write_host_module(
        &ts_dir,
        &crate::async_wasm::channel_host(
            "async-napi",
            "[\"channel\", \"threads\", \"unwind\"]",
            false,
            filter,
        ),
    );
    let _tsconfig_guard = crate::CleanupFile::new(crate::write_fixture_tsconfig(
        &fixture_dir,
        Flavor::AsyncNapi,
    ));
    conformance::run_rung_script(&["--expose-gc"], test_script)
}

/// Build the fixture and generate its `wasm2 --async` bindings afresh.
/// Returns the fixture's directory, the bindings' `ts` directory and the
/// cdylib. The caller holds the fixture lock.
fn build_and_generate(crate_name: &str) -> (Utf8PathBuf, Utf8PathBuf, Utf8PathBuf) {
    crate::napi::ensure_napi_runtime_built();
    paths::assert_napi_bootstrap();

    crate::cargo_build(crate_name);
    let cdylib = metadata::find_cdylib(crate_name);

    let fixture_dir = metadata::find_package_dir(crate_name);
    let generated = fixture_dir
        .join("generated")
        .join(Flavor::AsyncNapi.as_str());
    let _ = std::fs::remove_dir_all(&generated);
    let ts_dir = generated.join("ts");
    std::fs::create_dir_all(&ts_dir).expect("failed to create ts dir");
    crate::wasm2::generate_bindings(&cdylib, &ts_dir, Flavor::AsyncNapi.bindgen_args());
    (fixture_dir, ts_dir, cdylib)
}

/// The Worker entry: open the native library through `@ubjs/node` and put the
/// one receiver on the port it was handed.
fn worker_source(cdylib: &Utf8Path) -> String {
    let definitions = crate::async_wasm::DEFINITIONS_MODULE;
    // Debug quoting escapes `"` and `\`, so it makes a JS string literal.
    let lib_path = format!("{:?}", cdylib.to_forward_slash());
    format!(
        "import {{ workerData }} from \"node:worker_threads\";\n\
         import lib from \"@ubjs/node\";\n\
         import {{ createReceiver }} from \"@ubjs/worker\";\n\
         import {{ PLAYER_DEFINITIONS }} from \"./{definitions}.js\";\n\
         const player = lib.UniffiNativeModule.open({lib_path}).register(PLAYER_DEFINITIONS);\n\
         createReceiver(PLAYER_DEFINITIONS, player, workerData.port);\n"
    )
}
