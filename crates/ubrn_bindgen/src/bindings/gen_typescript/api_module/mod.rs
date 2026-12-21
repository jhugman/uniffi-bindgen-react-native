/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

//! Pre-computed IR for the `wrapper.ts` template.
//!
//! Built from `uniffi_bindgen::pipeline::general::Namespace`.
//! Templates branch on pre-computed booleans and strings but still
//! assemble output structure (method bodies, class shapes).

mod builders;
mod docstring;
mod nodes;
mod type_helpers;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heck::ToUpperCamelCase;
use uniffi_bindgen::pipeline::general;

use crate::{
    bindings::gen_typescript::{ffi_module, Config},
    switches::AbiFlavor,
};

use self::builders::*;
use self::docstring::format_docstring;
use self::nodes::*;

pub(crate) use self::nodes::{
    InitializationIR, TsCallable, TsCallbackInterface, TsCustomType, TsEnum, TsExternalType,
    TsFunction, TsObject, TsRecord, TsSimpleWrapper, TsTypeDefinition, TsUniffiTrait,
};

pub(crate) struct TsApiModule {
    pub module_name: String,
    pub namespace_docstring: Option<String>,
    pub strict_type_checking: bool,
    pub flavor: AbiFlavor,
    pub is_debug: bool,
    pub is_verbose: bool,
    pub supports_rust_backtrace: bool,
    /// Every call goes to a player that answers with promises, so the generated
    /// bodies await it.
    pub async_delivery: bool,
    pub console_import: Option<String>,
    pub file_imports: Vec<TsFileImport>,
    pub converter_imports: Vec<TsConverterImport>,
    pub exported_converters: BTreeSet<String>,
    pub type_definitions: Vec<TsTypeDefinition>,
    pub functions: Vec<TsFunction>,
    pub initialization: InitializationIR,
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
enum ImportedItem {
    Type(String),
    Value(String),
}

pub(crate) struct ImportAccumulator {
    imports: BTreeMap<String, BTreeSet<ImportedItem>>,
    exported_converters: BTreeSet<String>,
    imported_converters: BTreeMap<(String, String), BTreeSet<String>>,
}

impl ImportAccumulator {
    pub fn new() -> Self {
        Self {
            imports: BTreeMap::new(),
            exported_converters: BTreeSet::new(),
            imported_converters: BTreeMap::new(),
        }
    }

    pub fn add_infra_value(&mut self, name: &str) {
        self.imports
            .entry("@ubjs/core".into())
            .or_default()
            .insert(ImportedItem::Value(name.into()));
    }

    pub fn add_infra_type(&mut self, name: &str) {
        self.imports
            .entry("@ubjs/core".into())
            .or_default()
            .insert(ImportedItem::Type(name.into()));
    }

    /// Imports the runtime's `Cursor` class as the type `UniffiCursor`. The converters name it
    /// only in type position, so a type-only import is enough. The alias keeps it apart from
    /// any other `Cursor` in the module: a crate type, an external type, or a custom type's
    /// import. Under the same name, `strictTypeChecking` fails with TS2440; without it, every
    /// `Cursor` in the module, the user's included, resolves to the runtime class. The
    /// templates write `UniffiCursor` to match.
    pub fn add_runtime_cursor(&mut self) {
        self.add_infra_type("Cursor as UniffiCursor");
    }

    pub fn add_ext_value(&mut self, name: &str, namespace: &str) {
        self.imports
            .entry(format!("./{namespace}"))
            .or_default()
            .insert(ImportedItem::Value(name.into()));
    }

    pub fn add_ext_type(&mut self, name: &str, namespace: &str) {
        self.imports
            .entry(format!("./{namespace}"))
            .or_default()
            .insert(ImportedItem::Type(name.into()));
    }

    pub fn add_custom_value(&mut self, name: &str, from: &str) {
        self.imports
            .entry(from.into())
            .or_default()
            .insert(ImportedItem::Value(name.into()));
    }

    pub fn add_exported_converter(&mut self, name: &str) {
        self.exported_converters.insert(name.into());
    }

    pub fn add_imported_converter(&mut self, converter: &str, namespace: &str) {
        let src = format!("./{namespace}");
        let converters = format!("uniffi{}Module", namespace.to_upper_camel_case());
        self.imported_converters
            .entry((src, converters))
            .or_default()
            .insert(converter.into());
    }

    pub fn merge(&mut self, other: Self) {
        for (k, v) in other.imports {
            self.imports.entry(k).or_default().extend(v);
        }
        self.exported_converters.extend(other.exported_converters);
        self.imported_converters.extend(other.imported_converters);
    }

    pub fn collect_base_imports(&mut self) {
        self.add_infra_value("RustBuffer");
        self.add_infra_value("UniffiInternalError");
        self.add_infra_value("UniffiRustCaller");
    }

    pub fn collect_primitive(&mut self, config: &Config, ty: &general::Type) {
        if matches!(ty, general::Type::String) {
            return;
        }
        if let Some(name) = type_helpers::ffi_converter_name_for_type(config, ty) {
            self.add_infra_value(&name);
        }
        match ty {
            general::Type::Timestamp => self.add_infra_type("UniffiTimestamp"),
            general::Type::Duration => self.add_infra_type("UniffiDuration"),
            _ => {}
        }
    }

    pub fn collect_type_definition(&mut self, td: &TsTypeDefinition) {
        match td {
            TsTypeDefinition::SimpleWrapper(w) => self.collect_simple_wrapper(w),
            TsTypeDefinition::StringHelper(_) => self.collect_string_helper(),
            TsTypeDefinition::Custom(c) => self.collect_custom(c),
            TsTypeDefinition::External(e) => self.collect_external(e),
            TsTypeDefinition::FlatEnum(e)
            | TsTypeDefinition::FlatError(e)
            | TsTypeDefinition::TaggedEnum(e) => self.collect_enum(e),
            TsTypeDefinition::Record(r) => self.collect_record(r),
            TsTypeDefinition::Object(o) => self.collect_object(o),
            TsTypeDefinition::CallbackInterface(cbi) => self.collect_callback_interface(cbi),
        }
    }

    fn collect_simple_wrapper(&mut self, w: &TsSimpleWrapper) {
        self.add_infra_value(&w.infra_class);
    }

    fn collect_string_helper(&mut self) {
        self.add_infra_type("UniffiByteArray");
        self.add_infra_value("uniffiCreateFfiConverterString");
    }

    fn collect_custom(&mut self, c: &TsCustomType) {
        self.add_infra_type("FfiConverter");
        self.add_infra_type("RustBufferAllocator");
        self.add_runtime_cursor();
        self.add_infra_value("uniffiTypeNameSymbol");
        if let Some(cfg) = &c.custom_config {
            for (name, from) in &cfg.imports {
                self.add_custom_value(name, from);
            }
        }
        self.add_exported_converter(&c.ffi_converter_name);
    }

    fn collect_external(&mut self, e: &TsExternalType) {
        if e.is_enum_type {
            self.add_ext_value(&e.type_name, &e.module_path);
        } else {
            self.add_ext_type(&e.type_name, &e.module_path);
        }
        self.add_imported_converter(&e.converter_name, &e.module_path);
    }

    fn collect_enum(&mut self, e: &TsEnum) {
        self.add_infra_value("AbstractFfiConverterByteArray");
        self.add_runtime_cursor();
        self.add_infra_value("UniffiInternalError");
        if !e.is_flat {
            self.add_infra_value("uniffiTypeNameSymbol");
        }
        if e.is_error {
            self.add_infra_value("UniffiError");
            self.add_infra_value("uniffiTypeNameSymbol");
            self.add_infra_value("variantOrdinalSymbol");
        } else {
            self.add_infra_value("UniffiEnum");
        }

        self.add_exported_converter(&e.ffi_converter_name);

        if e.has_callables() {
            self.add_infra_value("uniffiTypeNameSymbol");
        }
        if e.variants
            .iter()
            .any(|v| v.has_field_defaults && !v.has_nameless_fields)
        {
            self.add_infra_value("uniffiCreateRecord");
        }
        self.collect_uniffi_traits(&e.uniffi_traits);
        self.collect_callables(&e.constructors);
        self.collect_callables(&e.methods);
    }

    fn collect_record(&mut self, r: &TsRecord) {
        self.add_infra_value("uniffiCreateRecord");
        self.add_infra_value("AbstractFfiConverterByteArray");
        self.add_runtime_cursor();
        self.add_exported_converter(&r.ffi_converter_name);

        if r.has_callables() {
            self.add_infra_value("uniffiTypeNameSymbol");
        }
        self.collect_uniffi_traits(&r.uniffi_traits);
        self.collect_callables(&r.constructors);
        self.collect_callables(&r.methods);
    }

    fn collect_uniffi_traits(&mut self, traits: &Vec<TsUniffiTrait>) {
        for ut in traits {
            match ut {
                TsUniffiTrait::Display { method }
                | TsUniffiTrait::Debug { method }
                | TsUniffiTrait::Hash { method }
                | TsUniffiTrait::Ord { cmp: method } => self.collect_callable(method),
                TsUniffiTrait::Eq { eq, ne } => {
                    self.collect_callable(eq);
                    self.collect_callable(ne);
                }
            }
        }
    }

    fn collect_callables(&mut self, callables: &Vec<TsCallable>) {
        for callable in callables {
            self.collect_callable(callable);
        }
    }

    fn collect_object(&mut self, o: &TsObject) {
        self.add_infra_value("UniffiAbstractObject");
        self.add_infra_type("UniffiHandle");
        self.add_infra_value("FfiConverterObject");
        self.add_infra_type("UniffiObjectFactory");
        self.add_infra_type("FfiConverter");
        self.add_infra_type("UniffiGcObject");
        self.add_infra_value("destructorGuardSymbol");
        self.add_infra_value("pointerLiteralSymbol");
        self.add_infra_value("uniffiTypeNameSymbol");

        if o.is_error {
            self.add_infra_value("UniffiThrownObject");
        }

        if o.has_callback_interface {
            self.add_infra_value("FfiConverterObjectWithCallbacks");
        }

        if o.is_error {
            self.add_infra_value("FfiConverterObjectAsError");
            self.add_exported_converter(&o.ffi_error_converter_name);
        }

        self.add_exported_converter(&o.ffi_converter_name);

        if let Some(ref ctor) = o.primary_constructor {
            self.collect_callable(ctor);
        }
        for ctor in &o.alternate_constructors {
            self.collect_callable(ctor);
        }
        for method in &o.methods {
            self.collect_callable(method);
        }
        self.collect_uniffi_traits(&o.uniffi_traits);

        if let Some(ref vtable) = o.vtable {
            self.collect_vtable_imports(vtable);
        }
    }

    fn collect_callback_interface(&mut self, cbi: &TsCallbackInterface) {
        self.add_infra_value("FfiConverterCallback");
        self.collect_vtable_imports(&cbi.vtable);
        for method in &cbi.methods {
            self.collect_callable(method);
        }
    }

    fn collect_vtable_imports(&mut self, vtable: &TsVtable) {
        self.add_infra_type("UniffiHandle");
        self.add_infra_type("UniffiReferenceHolder");
        self.add_infra_type("UniffiByteArray");
        self.add_infra_value("UniffiResult");
        self.add_infra_type("UniffiRustCallStatus");

        for field in &vtable.fields {
            if let Some(ref method) = field.method {
                if method.is_ffi_async() {
                    if method.is_throwing() {
                        self.add_infra_value("uniffiTraitInterfaceCallAsyncWithError");
                    } else {
                        self.add_infra_value("uniffiTraitInterfaceCallAsync");
                    }
                } else if method.is_throwing() {
                    self.add_infra_value("uniffiTraitInterfaceCallWithError");
                } else {
                    self.add_infra_value("uniffiTraitInterfaceCall");
                }
            }
        }
    }

    fn collect_callable(&mut self, callable: &TsCallable) {
        if callable.is_ffi_async() {
            if callable.low_level_async_polling {
                self.add_infra_value("uniffiRustCallAsyncEntry");
            } else {
                self.add_infra_value("uniffiRustCallAsync");
            }
        }
    }

    pub fn collect_verbose_imports(&mut self, has_async: bool) {
        self.add_infra_type("UniffiHandle");
        self.add_infra_type("UniffiRustCallStatus");
        if has_async {
            self.add_infra_type(ffi_module::TS_RUST_FUTURE_CONTINUATION);
        }
    }
}

impl TsApiModule {
    fn build_type_definitions(
        config: &Config,
        namespace: &general::Namespace,
        flavor: &AbiFlavor,
    ) -> Vec<TsTypeDefinition> {
        let mut defs = Vec::new();

        let ffi_fn_types: HashMap<String, &general::FfiFunctionType> = namespace
            .ffi_definitions
            .iter()
            .filter_map(|def| match def {
                general::FfiDefinition::FunctionType(ft) => Some((ft.name.0.clone(), ft)),
                _ => None,
            })
            .collect();

        let mut string_helper_emitted = false;

        // Defer wrapper FfiConverters (Optional/Sequence/Map) until after base types
        // to avoid temporal-dead-zone errors where a wrapper references a converter
        // that hasn't been initialised yet.
        let mut deferred_wrappers: Vec<TsTypeDefinition> = Vec::new();

        for td in &namespace.type_definitions {
            match td {
                general::TypeDefinition::Simple(node) => {
                    if matches!(node.ty, general::Type::String) && !string_helper_emitted {
                        string_helper_emitted = true;
                        defs.push(TsTypeDefinition::StringHelper(build_string_helper(flavor)));
                    }
                }
                general::TypeDefinition::Optional(opt) => {
                    deferred_wrappers
                        .push(TsTypeDefinition::SimpleWrapper(build_optional(config, opt)));
                }
                general::TypeDefinition::Sequence(seq) => {
                    deferred_wrappers
                        .push(TsTypeDefinition::SimpleWrapper(build_sequence(config, seq)));
                }
                general::TypeDefinition::Map(map) => {
                    deferred_wrappers.push(TsTypeDefinition::SimpleWrapper(build_map(config, map)));
                }
                general::TypeDefinition::Custom(custom) => {
                    let td = TsTypeDefinition::Custom(build_custom_type(config, custom));
                    if matches!(
                        custom.builtin.ty,
                        general::Type::Map { .. }
                            | general::Type::Sequence { .. }
                            | general::Type::Optional { .. }
                    ) {
                        deferred_wrappers.push(td);
                    } else {
                        defs.push(td);
                    }
                }
                general::TypeDefinition::External(ext) => {
                    defs.push(TsTypeDefinition::External(build_external_type(config, ext)));
                }
                general::TypeDefinition::Enum(e) => {
                    let ts_enum = build_enum(config, e, flavor);
                    if ts_enum.is_flat && ts_enum.is_error {
                        defs.push(TsTypeDefinition::FlatError(ts_enum));
                    } else if ts_enum.is_flat {
                        defs.push(TsTypeDefinition::FlatEnum(ts_enum));
                    } else {
                        defs.push(TsTypeDefinition::TaggedEnum(ts_enum));
                    }
                }
                general::TypeDefinition::Record(r) => {
                    defs.push(TsTypeDefinition::Record(build_record(config, r, flavor)));
                }
                general::TypeDefinition::Interface(i) => {
                    defs.push(TsTypeDefinition::Object(Box::new(build_object(
                        config,
                        &namespace.crate_name,
                        i,
                        flavor,
                        &ffi_fn_types,
                        config.strict_object_types,
                    ))));
                }
                general::TypeDefinition::CallbackInterface(cbi) => {
                    defs.push(TsTypeDefinition::CallbackInterface(
                        build_callback_interface(config, cbi, &ffi_fn_types, flavor),
                    ));
                }
            }
        }

        defs.append(&mut deferred_wrappers);

        defs
    }

    fn collect_all_imports(&self) -> ImportAccumulator {
        let mut acc = ImportAccumulator::new();
        acc.collect_base_imports();

        for td in &self.type_definitions {
            acc.collect_type_definition(td);
        }

        // Only an object's async clone/free branches drop a player's promise.
        if self.async_delivery
            && self
                .type_definitions
                .iter()
                .any(|td| matches!(td, TsTypeDefinition::Object(_)))
        {
            acc.add_infra_value("uniffiIgnoreVoidResult");
        }

        for func in &self.functions {
            acc.collect_callable(func);
        }

        if self.is_verbose {
            // Only the verbose poll wrappers name the continuation callback,
            // and a player that runs the poll loop renders none.
            let has_async = !self.flavor.low_level_async_polling()
                && (self.functions.iter().any(|f| f.is_ffi_async())
                    || self.type_definitions.iter().any(|td| match td {
                        TsTypeDefinition::Object(o) => {
                            o.methods.iter().any(|m| m.is_ffi_async())
                                || o.primary_constructor
                                    .as_ref()
                                    .is_some_and(|c| c.is_ffi_async())
                                || o.alternate_constructors.iter().any(|c| c.is_ffi_async())
                        }
                        TsTypeDefinition::CallbackInterface(cbi) => cbi.has_async_methods,
                        _ => false,
                    }));
            if has_async {
                acc.collect_verbose_imports(true);
            } else {
                let has_any_callables = !self.functions.is_empty()
                    || self.type_definitions.iter().any(|td| {
                        matches!(
                            td,
                            TsTypeDefinition::Object(_) | TsTypeDefinition::CallbackInterface(_)
                        )
                    });
                if has_any_callables {
                    acc.collect_verbose_imports(false);
                }
            }
        }

        acc
    }

    pub(crate) fn from_general(
        config: &Config,
        namespace: &general::Namespace,
        flavor: AbiFlavor,
        ffi_exported_definitions: Vec<ffi_module::FfiExportedName>,
    ) -> anyhow::Result<Self> {
        let module_name = namespace.name.clone();
        let namespace_docstring = namespace.docstring.as_deref().map(format_docstring);
        let supports_rust_backtrace = flavor.supports_rust_backtrace();
        let type_definitions = Self::build_type_definitions(config, namespace, &flavor);
        let functions = build_functions(config, namespace, &flavor);
        let initialization = build_initialization(namespace, &flavor);

        let mut primitive_imports = ImportAccumulator::new();
        for td in &namespace.type_definitions {
            if let general::TypeDefinition::Simple(node) = td {
                primitive_imports.collect_primitive(config, &node.ty);
            }
        }

        let mut module = Self {
            module_name,
            namespace_docstring,
            strict_type_checking: config.strict_type_checking,
            flavor,
            is_debug: config.is_debug(),
            is_verbose: config.is_verbose(),
            supports_rust_backtrace,
            async_delivery: config.async_delivery,
            console_import: config.console_import.clone(),
            file_imports: Vec::new(),
            converter_imports: Vec::new(),
            exported_converters: BTreeSet::new(),
            type_definitions,
            functions,
            initialization,
        };

        let mut acc = module.collect_all_imports();
        acc.merge(primitive_imports);

        // Build file imports: FFI types first, then cross-module imports
        let mut file_imports = Vec::new();

        // Only the poll loop generated here names the continuation callback.
        let ffi_types: Vec<String> = ffi_exported_definitions
            .iter()
            .map(|def| def.name())
            .filter(|name| {
                !(module.flavor.low_level_async_polling()
                    && *name == ffi_module::TS_RUST_FUTURE_CONTINUATION)
            })
            .map(str::to_string)
            .collect();
        let ffi_values: Vec<String> = if module.flavor.finalization_registry_from_player()
            && module
                .type_definitions
                .iter()
                .any(|td| matches!(td, TsTypeDefinition::Object(_)))
        {
            vec!["uniffiFinalizationRegistry".to_string()]
        } else {
            Vec::new()
        };
        if !ffi_types.is_empty() || !ffi_values.is_empty() {
            file_imports.push(TsFileImport {
                path: format!("./{}-ffi", module.module_name),
                types: ffi_types,
                values: ffi_values,
            });
        }

        for (file, things) in acc.imports {
            let mut types = Vec::new();
            let mut values = Vec::new();
            for thing in things {
                match thing {
                    ImportedItem::Type(t) => types.push(t),
                    ImportedItem::Value(v) => values.push(v),
                }
            }
            file_imports.push(TsFileImport {
                path: file,
                types,
                values,
            });
        }

        module.file_imports = file_imports;

        // Build converter imports
        module.converter_imports = acc
            .imported_converters
            .into_iter()
            .map(|((path, default_name), converters)| TsConverterImport {
                path,
                default_name,
                converters: converters.into_iter().collect(),
            })
            .collect();

        module.exported_converters = acc.exported_converters;

        validate_force_async(&module.type_definitions, module.async_delivery)?;

        Ok(module)
    }
}

/// Reject `forceAsync` on a callback interface or `WithForeign` trait interface
/// that has any synchronous method.
///
/// Rust calls into these types through a vtable, and each slot's sync/async ABI
/// is fixed by the Rust method. On an ordinary outbound call, `forceAsync` only
/// has to widen the return value into an already-resolved promise. Here it would
/// instead hand a promise to a synchronous vtable slot, which has no way to
/// await it. So every method must be async in Rust already.
///
/// jsi2's `asyncDelivery` leans on this refusal for memory safety too. A sync
/// callback writes its return on the JS thread while the player thread waits
/// for it, and lowering a Rust object there posts its `clone` behind that
/// wait: Rust would use the handle before the clone ran. An async callback's
/// result is posted like the clone, and so lands after it.
///
/// `async_delivery` picks the wording: under it every type is forced, and
/// there is no `forceAsync` list to take a name out of.
pub(super) fn validate_force_async(
    type_definitions: &[TsTypeDefinition],
    async_delivery: bool,
) -> anyhow::Result<()> {
    let mut blocks = Vec::new();
    for td in type_definitions {
        match td {
            TsTypeDefinition::CallbackInterface(cbi) if cbi.force_async => {
                if let Some(block) = force_async_error_block(
                    "callback interface",
                    &cbi.ts_name,
                    &cbi.methods,
                    async_delivery,
                ) {
                    blocks.push(block);
                }
            }
            TsTypeDefinition::Object(o) if o.force_async && o.has_callback_interface => {
                if let Some(block) = force_async_error_block(
                    "trait interface",
                    &o.ts_name,
                    &o.methods,
                    async_delivery,
                ) {
                    blocks.push(block);
                }
            }
            _ => {}
        }
    }
    if blocks.is_empty() {
        Ok(())
    } else {
        anyhow::bail!(blocks.join("\n\n"))
    }
}

/// `Some(error)` when `methods` has any non-async member; `None` when all async.
fn force_async_error_block(
    kind: &str,
    name: &str,
    methods: &[TsCallable],
    async_delivery: bool,
) -> Option<String> {
    let sync: Vec<&str> = methods
        .iter()
        .filter(|m| !m.is_ffi_async())
        .map(|m| m.name.as_str())
        .collect();
    if sync.is_empty() {
        return None;
    }
    let list = sync
        .iter()
        .map(|m| format!("  - {m}"))
        .collect::<Vec<_>>()
        .join("\n");
    Some(if async_delivery {
        format!(
            "asyncDelivery needs every method of {kind} `{name}` to be async in Rust, \
             but these are synchronous:\n\
             {list}\n\
             Mark them `async fn` in the Rust trait."
        )
    } else {
        format!(
            "forceAsync targets {kind} `{name}`, but these methods are synchronous:\n\
             {list}\n\
             A {kind} can only be forced async if every method is already async in Rust.\n\
             Mark them `async fn` in the Rust trait, or remove `{name}` from forceAsync."
        )
    })
}

#[cfg(test)]
mod force_async_validation_tests {
    use super::*;
    use crate::switches::SwitchArgs;

    pub(super) fn callable(name: &str, ffi_async: bool) -> TsCallable {
        TsCallable {
            name: name.into(),
            docstring: None,
            arguments: vec![],
            return_type: None,
            throws: None,
            ffi_name: format!("ffi_{name}"),
            ffi_async: ffi_async.then(|| TsAsyncFfi {
                poll: "poll".into(),
                complete: "complete".into(),
                free: "free".into(),
                cancel: "cancel".into(),
            }),
            receiver: None,
            force_async: false,
            async_delivery: false,
            low_level_async_polling: false,
        }
    }

    fn callback_interface(
        name: &str,
        force_async: bool,
        methods: Vec<TsCallable>,
    ) -> TsTypeDefinition {
        TsTypeDefinition::CallbackInterface(TsCallbackInterface {
            protocol_name: name.into(),
            ts_name: name.into(),
            ffi_converter_name: format!("FfiConverterType{name}"),
            trait_impl: format!("uniffiCallbackInterface{name}"),
            docstring: None,
            has_async_methods: methods.iter().any(|m| m.is_ffi_async()),
            methods,
            vtable: TsVtable {
                ffi_init_fn: String::new(),
                fields: vec![],
            },
            force_async,
        })
    }

    #[test]
    fn targeted_sync_callback_interface_is_an_error() {
        let defs = vec![callback_interface(
            "Logger",
            true,
            vec![callable("log", false), callable("flush", false)],
        )];
        let err = validate_force_async(&defs, false).unwrap_err().to_string();
        assert!(
            err.contains("callback interface `Logger`"),
            "message: {err}"
        );
        assert!(err.contains("- log"), "message: {err}");
        assert!(err.contains("- flush"), "message: {err}");
    }

    #[test]
    fn untargeted_sync_callback_interface_is_ok() {
        let defs = vec![callback_interface(
            "Logger",
            false,
            vec![callable("log", false)],
        )];
        assert!(validate_force_async(&defs, false).is_ok());
    }

    #[test]
    fn targeted_all_async_callback_interface_is_ok() {
        let defs = vec![callback_interface(
            "Logger",
            true,
            vec![callable("log", true), callable("flush", true)],
        )];
        assert!(validate_force_async(&defs, false).is_ok());
    }

    #[test]
    fn async_delivery_rejects_a_sync_callback_method_on_jsi2() {
        // Both halves together: `--async` forces every type, and a forced
        // callback interface with a sync method is refused.
        let mut config: Config = toml::from_str("").unwrap();
        config
            .apply_switches(&SwitchArgs {
                flavor: AbiFlavor::Jsi2,
                async_delivery: true,
            })
            .unwrap();
        let defs = vec![callback_interface(
            "Logger",
            config.force_async.is_forced("Logger"),
            vec![callable("log", false), callable("flush", true)],
        )];
        let err = validate_force_async(&defs, config.async_delivery)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("asyncDelivery needs every method of callback interface `Logger`"),
            "message: {err}"
        );
        assert!(err.contains("- log"), "message: {err}");
        assert!(!err.contains("- flush"), "message: {err}");
        // Nothing to remove a name from when only `--async` was passed.
        assert!(!err.contains("forceAsync"), "message: {err}");
    }
}

#[cfg(test)]
mod import_tests {
    use super::force_async_validation_tests::callable;
    use super::*;

    #[test]
    fn low_level_polling_imports_the_entry_helper_not_the_loop() {
        let mut c = callable("sleep", true);
        c.low_level_async_polling = true;
        let mut acc = ImportAccumulator::new();
        acc.collect_callable(&c);
        let core = &acc.imports["@ubjs/core"];
        assert!(core.contains(&ImportedItem::Value("uniffiRustCallAsyncEntry".into())));
        assert!(!core.contains(&ImportedItem::Value("uniffiRustCallAsync".into())));
    }

    #[test]
    fn the_high_level_loop_still_imports_uniffi_rust_call_async() {
        let mut acc = ImportAccumulator::new();
        acc.collect_callable(&callable("sleep", true));
        assert!(
            acc.imports["@ubjs/core"].contains(&ImportedItem::Value("uniffiRustCallAsync".into()))
        );
    }
}
