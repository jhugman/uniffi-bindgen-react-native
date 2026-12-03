/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
mod bindings;
mod cli;
mod react_native;
mod switches;
#[cfg(feature = "wasm")]
mod wasm;
#[cfg(feature = "wasm")]
mod wasm_metadata;

pub use self::{
    bindings::{generate_entrypoint, metadata::ModuleMetadata},
    cli::{BindingsArgs, OutputArgs, SourceArgs},
    switches::{AbiFlavor, SwitchArgs},
};

pub mod ffi_module_player_lib_resolution {
    pub use crate::bindings::gen_typescript::ffi_module_player::{LibResolution, TripleStyle};
}

#[doc(hidden)]
pub mod __player_template_test {
    pub use crate::bindings::gen_typescript::ffi_module_player::{
        render_minimal_for_test, LibResolution, PlayerHostSource, TripleStyle,
    };
}

#[doc(hidden)]
pub use self::bindings::{
    render_async_index_for_test, render_index_for_test, render_player_lowlevel_for_test,
};
