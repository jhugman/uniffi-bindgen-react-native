/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
use anyhow::Result;
use camino::Utf8Path;
use uniffi_bindgen::pipeline::general;

use ubrn_common::{fmt, run_cmd_quietly};

pub(crate) fn format_directory(out_dir: &Utf8Path) -> Result<()> {
    if let Some(mut prettier) = fmt::prettier(out_dir, false)? {
        run_cmd_quietly(&mut prettier)?
    } else {
        eprintln!("No prettier found. Install with `yarn add --dev prettier`");
    }
    Ok(())
}

/// The object part of the synthetic `…_ffi__bless_pointer` FFI function's name.
///
/// The C++ (`ObjectHelper.cpp`) registers that function under the object's name in the
/// `ComponentInterface`, which `[bindings.react-native.rename]` in `uniffi.toml` doesn't
/// change. The pipeline's rename pass does change `interface.name`, so that can't be used:
/// FFI names stay the same when an object is renamed. Take the name from `ffi_func_free`
/// instead (`uniffi_{namespace}_fn_free_{object}`), which the rename pass leaves alone.
pub(crate) fn bless_pointer_object_name(interface: &general::Interface) -> String {
    interface
        .ffi_func_free
        .0
        .rsplit_once("_fn_free_")
        .map(|(_, object_name)| object_name.to_owned())
        .unwrap_or_else(|| interface.name.to_ascii_lowercase())
}
