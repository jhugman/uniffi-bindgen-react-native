/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

use clap::{Args, ValueEnum};

#[derive(Args, Clone, Debug)]
pub struct SwitchArgs {
    /// The flavor of bindings to produce.
    #[clap(long, default_value = "jsi")]
    pub flavor: AbiFlavor,

    /// Generate call bodies that `await` the player, for a player that
    /// answers with promises. Same as `asyncDelivery = true` in
    /// `uniffi.toml`; it cannot turn that off.
    #[clap(long = "async")]
    pub async_delivery: bool,
}

impl Default for SwitchArgs {
    fn default() -> Self {
        Self {
            flavor: AbiFlavor::Jsi,
            async_delivery: false,
        }
    }
}

impl SwitchArgs {
    pub fn flavor(&self) -> AbiFlavor {
        self.flavor.clone()
    }
}

#[derive(Clone, Debug, ValueEnum, PartialEq)]
pub enum AbiFlavor {
    Jsi,
    Jsi2,
    Napi,
    #[cfg(feature = "wasm")]
    Wasm,
    #[cfg(feature = "wasm")]
    Wasm2,
}

impl AbiFlavor {
    pub fn entrypoint(&self) -> &str {
        match self {
            Self::Jsi => "Entrypoint.cpp",
            Self::Jsi2 => "", // No native entrypoint; the player shim is generic
            Self::Napi => "", // No native entrypoint needed
            #[cfg(feature = "wasm")]
            Self::Wasm => "src/lib.rs",
            #[cfg(feature = "wasm")]
            Self::Wasm2 => "",
        }
    }

    pub fn is_jsi(&self) -> bool {
        matches!(self, Self::Jsi)
    }

    /// Whether the native module is found on globalThis (JSI installs it there).
    pub fn supports_globalthis_native_module(&self) -> bool {
        matches!(self, Self::Jsi | Self::Jsi2)
    }

    /// Whether the runtime uses a player (dlopen + register) rather than
    /// compiled-in bindings.
    pub fn supports_player(&self) -> bool {
        #[cfg(feature = "wasm")]
        {
            matches!(self, Self::Napi | Self::Jsi2 | Self::Wasm2)
        }
        #[cfg(not(feature = "wasm"))]
        {
            matches!(self, Self::Napi | Self::Jsi2)
        }
    }

    /// Whether FFI function names on the native module use the `ubrn_` prefix.
    /// JSI and WASM both use this prefix; the player flavors (Napi, Jsi2) use
    /// raw symbol names.
    pub fn supports_ubrn_prefix(&self) -> bool {
        #[cfg(feature = "wasm")]
        {
            !matches!(self, Self::Napi | Self::Jsi2 | Self::Wasm2)
        }
        #[cfg(not(feature = "wasm"))]
        {
            !matches!(self, Self::Napi | Self::Jsi2)
        }
    }

    /// Whether the runtime uses a plain `{ code: 0 }` object for RustCallStatus.
    pub fn supports_plain_call_status(&self) -> bool {
        #[cfg(feature = "wasm")]
        {
            matches!(self, Self::Jsi | Self::Jsi2 | Self::Napi | Self::Wasm2)
        }
        #[cfg(not(feature = "wasm"))]
        {
            matches!(self, Self::Jsi | Self::Jsi2 | Self::Napi)
        }
    }

    pub fn supports_text_encoder(&self) -> bool {
        !matches!(self, Self::Jsi | Self::Jsi2)
    }

    pub fn supports_rust_backtrace(&self) -> bool {
        #[cfg(feature = "wasm")]
        {
            matches!(self, Self::Wasm | Self::Wasm2)
        }
        #[cfg(not(feature = "wasm"))]
        {
            false
        }
    }

    /// Whether objects are freed through a `FinalizationRegistry` when JS drops
    /// them. Jsi instead blesses each object with a C++ destructor of its own.
    pub fn supports_finalization_registry(&self) -> bool {
        !matches!(self, Self::Jsi)
    }

    /// Whether the player supplies that registry when the engine has none.
    /// Hermes has none, so the Jsi2 player makes one from native destructors.
    pub fn finalization_registry_from_player(&self) -> bool {
        matches!(self, Self::Jsi2)
    }

    /// Whether this flavor initializes synchronously at module load, without
    /// `asyncDelivery`.
    ///
    /// Sync flavors (JSI, Jsi2, Napi) call `initialize()` from the index.ts
    /// top level and treat `uniffiInitAsync` as a no-op for parity. Wasm2, and
    /// Jsi2 under `asyncDelivery`, defer all initialization into
    /// `uniffiInitAsync`.
    pub fn supports_sync_initialization(&self) -> bool {
        matches!(self, Self::Jsi | Self::Jsi2 | Self::Napi)
    }

    /// Whether this flavor can defer initialization into a `uniffiInitAsync`
    /// the app awaits before its first call.
    pub fn supports_async_initialization(&self) -> bool {
        #[cfg(feature = "wasm")]
        {
            matches!(self, Self::Jsi2 | Self::Wasm2)
        }
        #[cfg(not(feature = "wasm"))]
        {
            matches!(self, Self::Jsi2)
        }
    }

    /// Whether the bindgen emits an `index.ts` beside the per-module wrappers.
    ///
    /// It is the single import surface for a crate with several namespaces.
    /// jsi and wasm get an entrypoint from `ubrn_cli` instead — a turbo module
    /// and `index.web.ts` respectively — so a second index here would be
    /// redundant for them. jsi2's entrypoint only adds the player import and
    /// its guard in front of this index.
    pub fn supports_index_ts_at_generation(&self) -> bool {
        #[cfg(feature = "wasm")]
        {
            matches!(self, Self::Napi | Self::Jsi2 | Self::Wasm2)
        }
        #[cfg(not(feature = "wasm"))]
        {
            matches!(self, Self::Napi | Self::Jsi2)
        }
    }

    /// Whether every call the generated code makes can return a Promise: only
    /// a player can answer with one; initialization has to wait for
    /// `uniffiInitAsync`, because the checksums are calls too; and objects are
    /// freed from a `FinalizationRegistry`'s JS cleanup, which can call a
    /// `free` that returns a Promise. Jsi2's `TextEncoder`-less string
    /// converter calls native helpers, which stay synchronous.
    pub fn supports_async_delivery(&self) -> bool {
        self.supports_player()
            && self.supports_async_initialization()
            && self.supports_finalization_registry()
    }

    /// Whether the player runs UniFFI's future poll loop itself: an async
    /// function's registered entry returns a Promise of the completed value,
    /// and the `rust_future_*` family never reaches the generated code.
    pub fn low_level_async_polling(&self) -> bool {
        #[cfg(feature = "wasm")]
        {
            matches!(self, Self::Napi | Self::Jsi2 | Self::Wasm2)
        }
        #[cfg(not(feature = "wasm"))]
        {
            matches!(self, Self::Napi | Self::Jsi2)
        }
    }

    /// The `--flavor` spelling, for error messages.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Jsi => "jsi",
            Self::Jsi2 => "jsi2",
            Self::Napi => "napi",
            #[cfg(feature = "wasm")]
            Self::Wasm => "wasm",
            #[cfg(feature = "wasm")]
            Self::Wasm2 => "wasm2",
        }
    }

    /// Wasm2 specifically — the per-module wrapper stays environment-neutral,
    /// exporting `PLAYER_DEFINITIONS` / `setNativeModule` and leaving the
    /// opening of the `.wasm` to a generated entrypoint, so it bundles for
    /// node, browsers and React Native alike.
    pub fn is_wasm2(&self) -> bool {
        #[cfg(feature = "wasm")]
        {
            matches!(self, Self::Wasm2)
        }
        #[cfg(not(feature = "wasm"))]
        {
            false
        }
    }
}
