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
/// instead (`uniffi_{crate_name}_fn_free_{object}`), which the rename pass leaves alone.
pub(crate) fn bless_pointer_object_name(
    crate_name: &str,
    interface: &general::Interface,
) -> String {
    object_name_from_free_fn(crate_name, &interface.ffi_func_free.0)
        .map(str::to_owned)
        .unwrap_or_else(|| interface.name.to_ascii_lowercase())
}

/// Strips the exact `uniffi_{crate_name}_fn_free_` prefix that UniFFI put on `free_fn`.
///
/// Splitting on `_fn_free_` instead would cut an object name that contains it, such as
/// `Counter_Fn_Free_Handle`.
fn object_name_from_free_fn<'a>(crate_name: &str, free_fn: &'a str) -> Option<&'a str> {
    // With an empty object name, UniFFI's own builder returns just the prefix.
    let prefix = uniffi_meta::free_fn_symbol_name(crate_name, "");
    free_fn.strip_prefix(prefix.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_object_name_from_free_fn() {
        for (crate_name, object_name) in [
            ("my_crate", "Counter"),
            ("my_crate", "Counter_Fn_Free_Handle"),
            ("my_fn_free_crate", "Counter"),
        ] {
            let free_fn = uniffi_meta::free_fn_symbol_name(crate_name, object_name);
            assert_eq!(
                object_name_from_free_fn(crate_name, &free_fn),
                Some(object_name.to_ascii_lowercase().as_str()),
                "{free_fn}"
            );
        }
    }

    #[test]
    fn test_object_name_from_free_fn_with_another_crate() {
        let free_fn = uniffi_meta::free_fn_symbol_name("other_crate", "Counter");
        assert_eq!(object_name_from_free_fn("my_crate", &free_fn), None);
    }
}
