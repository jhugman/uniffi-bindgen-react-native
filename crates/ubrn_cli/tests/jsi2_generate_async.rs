/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
//! `ubrn generate jsi2 all --async`: every crate of the library under
//! `asyncDelivery`. A test binary of its own, because the recording harness
//! changes the process's working directory.
use anyhow::Result;

use ubrn_cli::test_utils::{cargo_build, fixtures_dir, run_cli};
use ubrn_cli_testing::{assert_files, shim_path, with_fixture, File};
use ubrn_common::get_recorded_files;

#[test]
fn jsi2_all_async_defers_initialisation_and_posts() -> Result<()> {
    let target_crate = cargo_build("arithmetic")?;
    let fixtures = fixtures_dir();
    with_fixture(fixtures.clone(), "jsi2", |_fixture_dir| {
        shim_path("package.json", fixtures.join("jsi2/package.json"));
        shim_path("ubrn.config.yaml", fixtures.join("jsi2/ubrn.config.yaml"));
        shim_path("rust/shim/Cargo.toml", target_crate.manifest_path());
        shim_path("rust/shim", target_crate.project_root());
        shim_path(
            "libarithmetical.dylib",
            target_crate.library_path(None, "debug", Some(true)),
        );

        run_cli("ubrn generate jsi2 all --async --config ubrn.config.yaml libarithmetical.dylib")?;

        assert_files(&[
            File::new("src/generated/index.ts")
                .contains("export function uniffiInitAsync(): Promise<void>")
                .contains("await arithmetic.default.initialize();"),
            // The key that makes the shim post each call; without it every
            // `await` still resolves and nothing leaves the JS thread.
            File::new("src/generated/arithmetic-ffi.ts")
                .contains("asyncDelivery: true,")
                .contains("): Promise<"),
            // A player that predates `asyncDelivery` answers synchronously;
            // initialisation is where the bindings notice.
            File::new("src/generated/arithmetic.ts")
                .contains("throw new UniffiInternalError.IncompatiblePlayer();"),
        ]);

        let recorded = get_recorded_files();
        let index = recorded
            .iter()
            .find(|f| f.path.ends_with("src/generated/index.ts"))
            .expect("index.ts was recorded");
        let calls = index
            .content
            .matches("arithmetic.default.initialize()")
            .count();
        assert!(calls > 0, "{}", index.content);
        assert_eq!(
            calls,
            index
                .content
                .matches("await arithmetic.default.initialize()")
                .count(),
            "every initialize() is awaited:\n{}",
            index.content
        );

        // The port entry imports `@ubjs/worker`, which a jsi2 app does not
        // install, and names exports jsi2's tables do not have.
        for file in &recorded {
            for port_file in ["index.port.ts", "player-definitions.ts"] {
                assert!(
                    !file.path.ends_with(port_file),
                    "jsi2 wrote wasm2's port entry: {}",
                    file.path
                );
            }
        }
        Ok(())
    })
}
