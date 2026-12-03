/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

use anyhow::Result;
use camino::{Utf8Path, Utf8PathBuf};
use clap::Args;
use serde::Deserialize;
use ubrn_common::{mk_dir, path_or_shim, CrateMetadata, Utf8PathBufExt as _};
use uniffi_bindgen::{
    cargo_metadata::CrateConfigSupplier, pipeline::general, BindgenLoader, BindgenPaths,
    ComponentInterface,
};

#[cfg(feature = "wasm")]
use super::{bindings::gen_rust, wasm::generate_rs, wasm_metadata};
use super::{
    bindings::{gen_cpp, gen_typescript, metadata::ModuleMetadata},
    react_native::generate_cpp,
    switches::{AbiFlavor, SwitchArgs},
};

#[derive(Args, Debug)]
pub struct BindingsArgs {
    #[command(flatten)]
    pub(crate) source: SourceArgs,
    #[command(flatten)]
    pub(crate) output: OutputArgs,
    #[command(flatten)]
    switches: SwitchArgs,

    /// Set by the napi CLI; required for the `Napi` flavor (other flavors ignore it).
    #[clap(skip)]
    pub(crate) lib_resolution: Option<gen_typescript::ffi_module_player::LibResolution>,
}

impl BindingsArgs {
    pub fn new(switches: SwitchArgs, source: SourceArgs, output: OutputArgs) -> Self {
        Self {
            switches,
            source,
            output,
            lib_resolution: None,
        }
    }

    pub fn with_lib_resolution(
        mut self,
        resolution: gen_typescript::ffi_module_player::LibResolution,
    ) -> Self {
        self.lib_resolution = Some(resolution);
        self
    }

    pub fn ts_dir(&self) -> &Utf8Path {
        &self.output.ts_dir
    }

    pub fn cpp_dir(&self) -> &Utf8Path {
        &self.output.cpp_dir
    }

    pub fn switches(&self) -> SwitchArgs {
        self.switches.clone()
    }
}

#[derive(Args, Clone, Debug)]
pub struct OutputArgs {
    /// By default, bindgen will attempt to format the code with prettier and clang-format.
    #[clap(long)]
    pub(crate) no_format: bool,

    /// The directory in which to put the generated Typescript.
    #[clap(long)]
    pub(crate) ts_dir: Utf8PathBuf,

    /// The directory in which to put the generated C++.
    #[clap(long, alias = "abi-dir")]
    pub(crate) cpp_dir: Utf8PathBuf,
}

impl OutputArgs {
    pub fn new(ts_dir: &Utf8Path, cpp_dir: &Utf8Path, no_format: bool) -> Self {
        Self {
            ts_dir: ts_dir.to_owned(),
            cpp_dir: cpp_dir.to_owned(),
            no_format,
        }
    }
}

#[derive(Args, Clone, Debug, Default)]
pub struct SourceArgs {
    /// The path to a dynamic library to attempt to extract the definitions from
    /// and extend the component interface with.
    #[clap(long)]
    pub(crate) lib_file: Option<Utf8PathBuf>,

    /// Override the default crate name that is guessed from UDL file path.
    #[clap(long = "crate")]
    pub(crate) crate_name: Option<String>,

    /// The location of the uniffi.toml file
    #[clap(long)]
    pub(crate) config: Option<Utf8PathBuf>,

    /// Treat the input file as a library, extracting any Uniffi definitions from that.
    #[clap(long = "library", conflicts_with_all = ["config", "lib_file"])]
    pub(crate) library_mode: bool,

    /// A UDL file or library file
    pub(crate) source: Utf8PathBuf,
}

impl SourceArgs {
    pub fn library(file: &Utf8PathBuf) -> Self {
        Self {
            library_mode: true,
            source: file.clone(),
            ..Default::default()
        }
    }

    /// Returns the source path (a UDL file or library file).
    pub fn source(&self) -> &Utf8PathBuf {
        &self.source
    }

    pub fn with_config(self, config: Option<Utf8PathBuf>) -> Self {
        Self {
            config,
            library_mode: self.library_mode,
            source: self.source,
            lib_file: self.lib_file,
            crate_name: self.crate_name,
        }
    }
}

impl BindingsArgs {
    pub fn run(&self, manifest_path: Option<&Utf8PathBuf>) -> Result<Vec<ModuleMetadata>> {
        let out = &self.output;

        mk_dir(&out.ts_dir)?;
        mk_dir(&out.cpp_dir)?;
        let ts_dir = out.ts_dir.canonicalize_utf8_or_shim()?;
        let abi_dir = out.cpp_dir.canonicalize_utf8_or_shim()?;
        let switches = self.switches();

        let source_path = path_or_shim(&self.source.source)?;
        let loader = self.create_loader(manifest_path)?;

        // C++/Rust generation via ComponentInterface
        match &switches.flavor {
            AbiFlavor::Jsi => {
                let metadata = load_metadata(&loader, &source_path)?;
                let cis = loader.load_cis(metadata)?;
                let mut components = loader.load_components(cis, parse_cpp_config)?;
                for c in components.iter_mut() {
                    c.ci.derive_ffi_funcs()?;
                }
                generate_cpp(&components, &abi_dir, !out.no_format)?;
            }
            AbiFlavor::Napi => { /* No C++ generation for Napi */ }
            // Jsi2 is a player flavor: no per-fixture native codegen. The player
            // TS routing lives in `generate_ffi_from_pipeline` (host_source).
            AbiFlavor::Jsi2 => { /* No C++ generation for Jsi2 (player) */ }
            #[cfg(feature = "wasm")]
            AbiFlavor::Wasm => {
                let metadata = load_metadata(&loader, &source_path)?;
                let cis = loader.load_cis(metadata)?;
                let mut components = loader.load_components(cis, parse_rust_config)?;
                for c in components.iter_mut() {
                    c.ci.derive_ffi_funcs()?;
                }
                generate_rs(&components, &switches, &abi_dir, !out.no_format)?;
            }
            #[cfg(feature = "wasm")]
            AbiFlavor::Wasm2 => { /* No native shim for Wasm2 */ }
        }

        // TypeScript generation via pipeline
        // The pipeline needs per-crate configs (not the --config override) so that
        // each namespace gets its own crate's uniffi.toml (e.g. custom type mappings).
        // TODO check this is the desired behavior in uniffi-rs 0.31.x.
        let pipeline_loader = self.create_pipeline_loader(manifest_path)?;
        let metadata = load_metadata(&pipeline_loader, &source_path)?;
        let initial_root = pipeline_loader.load_pipeline_initial_root(&source_path, metadata)?;
        let general_root = general::pipeline("react-native").execute(initial_root)?;

        // Before the first file is written: a refusal must not leave a new set
        // of tables beside the previous `index.ts`.
        let crate_delivery = general_root
            .namespaces
            .values()
            .map(|namespace| {
                // By crate, since `uniffi.toml` is per crate.
                Ok((
                    namespace.crate_name.as_str(),
                    ts_config_for(namespace, &switches)?.async_delivery,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let async_delivery = fold_async_delivery(&switches.flavor, crate_delivery)?;

        generate_ffi_from_pipeline(
            &general_root,
            &switches,
            &ts_dir,
            self.lib_resolution.clone(),
        )?;
        let modules = generate_api_from_pipeline(&general_root, &switches, &ts_dir)?;
        if switches.flavor.supports_index_ts_at_generation() {
            generate_index_from_modules(
                &modules,
                &general_root,
                &switches,
                async_delivery,
                &ts_dir,
                &source_path,
            )?;
        }
        if !out.no_format {
            gen_typescript::format_directory(&ts_dir)?;
        }
        Ok(modules)
    }

    fn create_loader(&self, manifest_path: Option<&Utf8PathBuf>) -> Result<BindgenLoader> {
        let mut bindgen_paths = BindgenPaths::default();
        if let Some(config_path) = &self.source.config {
            bindgen_paths.add_config_override_layer(config_path.clone());
        }
        let cwd = Utf8PathBuf::from("Cargo.toml");
        let manifest_path = manifest_path.unwrap_or(&cwd);
        let cargo_metadata = CrateMetadata::cargo_metadata(manifest_path)?;
        let config_supplier = CrateConfigSupplier::from(cargo_metadata);
        bindgen_paths.add_layer(config_supplier);
        Ok(BindgenLoader::new(bindgen_paths))
    }

    /// Create a loader for the pipeline that uses only per-crate configs.
    ///
    /// The `--config` override applies a single TOML to ALL crates, which breaks
    /// multi-crate scenarios where each dependency has its own `uniffi.toml`
    /// (e.g. custom type mappings). The pipeline needs each namespace to get its
    /// own crate's config.
    fn create_pipeline_loader(&self, manifest_path: Option<&Utf8PathBuf>) -> Result<BindgenLoader> {
        let mut bindgen_paths = BindgenPaths::default();
        let cwd = Utf8PathBuf::from("Cargo.toml");
        let manifest_path = manifest_path.unwrap_or(&cwd);
        let cargo_metadata = CrateMetadata::cargo_metadata(manifest_path)?;
        let config_supplier = CrateConfigSupplier::from(cargo_metadata);
        bindgen_paths.add_layer(config_supplier);
        Ok(BindgenLoader::new(bindgen_paths))
    }
}

fn generate_api_from_pipeline(
    general_root: &general::Root,
    switches: &SwitchArgs,
    ts_dir: &Utf8Path,
) -> Result<Vec<ModuleMetadata>> {
    let mut modules = Vec::new();
    for (name, namespace) in &general_root.namespaces {
        let config = ts_config_for(namespace, switches)?;
        let module = ModuleMetadata::new(name);
        let ffi_module = gen_typescript::ffi_module::TsFfiModule::from_general(
            namespace,
            &switches.flavor,
            &config,
        );
        let ffi_exports = ffi_module.exported_names();
        let api_module = gen_typescript::api_module::TsApiModule::from_general(
            &config,
            namespace,
            switches.flavor.clone(),
            ffi_exports,
        )?;
        let code = gen_typescript::generate_api_code_from_ir(api_module)?;
        let path = ts_dir.join(module.ts_filename());
        ubrn_common::write_file(path, code)?;
        modules.push(module);
    }
    Ok(modules)
}

/// Whether a library under `asyncDelivery` in every namespace gets wasm2's
/// port entry. jsi2's player is in-process, and the entry would import
/// `@ubjs/worker` and exports jsi2's tables do not have.
fn writes_port_entry(flavor: &AbiFlavor, all_async_delivery: bool) -> bool {
    all_async_delivery && flavor.is_wasm2()
}

/// Folds each namespace's `asyncDelivery` into `(any, all)`.
///
/// `any` decides whether the index awaits `initialize()`; awaiting a
/// synchronous namespace's void `initialize()` is harmless. `all` decides
/// only whether wasm2 writes its port entry ([`writes_port_entry`]). jsi2
/// refuses `any` without `all`: a synchronous namespace's call could use
/// another namespace's object whose posted clone has not landed.
fn fold_async_delivery<'a>(
    flavor: &AbiFlavor,
    crates: impl IntoIterator<Item = (&'a str, bool)>,
) -> Result<(bool, bool)> {
    let mut any = false;
    let mut without = Vec::new();
    for (name, async_delivery) in crates {
        any |= async_delivery;
        if !async_delivery {
            without.push(format!("`{name}`"));
        }
    }
    let all = any && without.is_empty();
    if matches!(flavor, AbiFlavor::Jsi2) && any && !all {
        anyhow::bail!(
            "jsi2 needs asyncDelivery in every crate of the library or in none, \
            because a synchronous call could use an object whose posted clone has not landed; \
            it is missing from {}. Set it in each crate's uniffi.toml, or pass --async",
            without.join(", ")
        );
    }
    Ok((any, all))
}

fn generate_index_from_modules(
    modules: &[ModuleMetadata],
    general_root: &general::Root,
    switches: &SwitchArgs,
    (async_delivery, all_async_delivery): (bool, bool),
    ts_dir: &Utf8Path,
    source_path: &Utf8Path,
) -> Result<()> {
    // For wasm2 the source *is* the module, and staging copies it beside the
    // generated TypeScript under the same name.
    let wasm_stem = source_path.file_stem().unwrap_or_default().to_string();
    // Staging will run wasm-bindgen over a module that imports its placeholder
    // namespace, leaving a `<stem>_bg.js` beside the wasm. Ask the same
    // question here so the index imports exactly what staging produces.
    #[cfg(feature = "wasm")]
    let has_wasm_bindgen_glue = switches.flavor.is_wasm2()
        && ubrn_common::has_wasm_bindgen_imports(source_path).unwrap_or(false);
    // Without the feature only Napi reaches here, and it stages no wasm.
    #[cfg(not(feature = "wasm"))]
    let has_wasm_bindgen_glue = false;
    // Only when every namespace opts in; the index re-exports all of them.
    let mut strict_type_checking = !general_root.namespaces.is_empty();
    for namespace in general_root.namespaces.values() {
        let config = ts_config_for(namespace, switches)?;
        strict_type_checking &= config.strict_type_checking;
    }
    let code = gen_typescript::generate_index_code(
        modules.to_vec(),
        switches.flavor.clone(),
        wasm_stem,
        has_wasm_bindgen_glue,
        strict_type_checking,
        async_delivery,
    )?;
    let path = ts_dir.join("index.ts");
    ubrn_common::write_file(path, code)?;
    if writes_port_entry(&switches.flavor, all_async_delivery) {
        for (name, code) in
            gen_typescript::generate_async_index_code(modules.to_vec(), strict_type_checking)?
        {
            ubrn_common::write_file(ts_dir.join(name), code)?;
        }
    } else {
        // A port entry left by an earlier `--async` run would put a sender behind sync call sites.
        gen_typescript::remove_stale_async_index_files(ts_dir)?;
    }
    Ok(())
}

/// The per-namespace TypeScript config with the command line folded in.
fn ts_config_for(
    namespace: &general::Namespace,
    switches: &SwitchArgs,
) -> Result<gen_typescript::Config> {
    let mut config = extract_ts_config(namespace)?;
    config.apply_switches(switches)?;
    Ok(config)
}

fn extract_ts_config(namespace: &general::Namespace) -> Result<gen_typescript::Config> {
    #[derive(Default, Deserialize)]
    struct BindingsSection {
        #[serde(default, alias = "javascript", alias = "js", alias = "ts")]
        typescript: gen_typescript::Config,
    }
    #[derive(Default, Deserialize)]
    struct ConfigRoot {
        #[serde(default)]
        bindings: BindingsSection,
    }
    let Some(ref config_toml) = namespace.config_toml else {
        return Ok(Default::default());
    };
    let root: ConfigRoot = toml::from_str(config_toml)?;
    Ok(root.bindings.typescript)
}

fn generate_ffi_from_pipeline(
    root: &general::Root,
    switches: &SwitchArgs,
    ts_dir: &Utf8Path,
    lib_resolution: Option<gen_typescript::ffi_module_player::LibResolution>,
) -> Result<()> {
    for (name, namespace) in &root.namespaces {
        let module = ModuleMetadata::new(name);
        let path = ts_dir.join(module.ts_ffi_filename());

        let config = ts_config_for(namespace, switches)?;
        let code = match &switches.flavor {
            AbiFlavor::Napi | AbiFlavor::Jsi2 => {
                let lib_resolution = lib_resolution.clone().ok_or_else(|| {
                    anyhow::anyhow!(
                        "player codegen requires a LibResolution; pass --lib-colocated, --lib-absolute, --lib-package-base, or --lib-name"
                    )
                })?;
                let crate_name = namespace.crate_name.clone();
                let player_module =
                    gen_typescript::ffi_module_player::PlayerFfiModule::from_general(
                        namespace,
                        &config,
                        &switches.flavor,
                        crate_name,
                        Some(lib_resolution),
                    );
                gen_typescript::generate_player_lowlevel_code(player_module)?
            }
            #[cfg(feature = "wasm")]
            AbiFlavor::Wasm2 => {
                let crate_name = namespace.crate_name.clone();
                let player_module =
                    gen_typescript::ffi_module_player::PlayerFfiModule::from_general(
                        namespace,
                        &config,
                        &switches.flavor,
                        crate_name,
                        None,
                    );
                gen_typescript::generate_player_lowlevel_code(player_module)?
            }
            _ => {
                let ffi_module = gen_typescript::ffi_module::TsFfiModule::from_general(
                    namespace,
                    &switches.flavor,
                    &config,
                );
                gen_typescript::generate_lowlevel_code(ffi_module)?
            }
        };

        ubrn_common::write_file(path, code)?;
    }
    Ok(())
}

/// Load metadata, transparently handling `wasm32-unknown-unknown` cdylibs.
///
/// When the `wasm` feature is enabled, this peeks at the source file and, if
/// it looks like a WebAssembly module, extracts UNIFFI_META_* blobs directly
/// from its globals + data segments instead of falling through to the native
/// dylib symbol-table reader. Non-wasm sources (UDL, native libraries) take
/// the unchanged default path.
fn load_metadata(
    loader: &uniffi_bindgen::BindgenLoader,
    source_path: &Utf8Path,
) -> Result<uniffi_meta::MetadataGroupMap> {
    #[cfg(feature = "wasm")]
    {
        loader.load_metadata_specialized(source_path, |_path, bytes| {
            if wasm_metadata::looks_like_wasm(bytes) {
                Ok(Some(wasm_metadata::extract_from_wasm_bytes(bytes)?))
            } else {
                Ok(None)
            }
        })
    }
    #[cfg(not(feature = "wasm"))]
    {
        loader.load_metadata(source_path)
    }
}

fn parse_cpp_config(_ci: &ComponentInterface, toml: toml::Value) -> Result<gen_cpp::Config> {
    match toml.get("bindings").and_then(|b| b.get("cpp")) {
        Some(v) => Ok(v.clone().try_into()?),
        None => Ok(Default::default()),
    }
}

#[cfg(feature = "wasm")]
fn parse_rust_config(_ci: &ComponentInterface, toml: toml::Value) -> Result<gen_rust::Config> {
    let value = toml
        .get("bindings")
        .and_then(|b| b.get("rust").or_else(|| b.get("rs")));
    match value {
        Some(v) => Ok(v.clone().try_into()?),
        None => Ok(Default::default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_entry_is_wasm2_only() {
        assert!(!writes_port_entry(&AbiFlavor::Jsi2, true));
        assert!(!writes_port_entry(&AbiFlavor::Napi, true));
        #[cfg(feature = "wasm")]
        {
            assert!(writes_port_entry(&AbiFlavor::Wasm2, true));
            assert!(!writes_port_entry(&AbiFlavor::Wasm2, false));
        }
    }

    #[test]
    fn jsi2_refuses_mixed_async_delivery() {
        let err = fold_async_delivery(&AbiFlavor::Jsi2, [("a", true), ("b", false)])
            .unwrap_err()
            .to_string();
        assert!(err.contains("asyncDelivery"), "{err}");
        assert!(err.contains("`b`"), "{err}");
        assert!(!err.contains("`a`"), "{err}");

        assert_eq!(
            fold_async_delivery(&AbiFlavor::Jsi2, [("a", true), ("b", true)]).unwrap(),
            (true, true)
        );
        assert_eq!(
            fold_async_delivery(&AbiFlavor::Jsi2, [("a", false)]).unwrap(),
            (false, false)
        );
        assert_eq!(
            fold_async_delivery(&AbiFlavor::Jsi2, []).unwrap(),
            (false, false)
        );
        // Only jsi2 refuses: napi rejects asyncDelivery itself, and wasm2's
        // mixed case is still allowed.
        assert_eq!(
            fold_async_delivery(&AbiFlavor::Napi, [("a", true), ("b", false)]).unwrap(),
            (true, false)
        );
    }
}
