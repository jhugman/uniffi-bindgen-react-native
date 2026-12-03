/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
const native = require("./index.js");
const {
  resolveLibPath,
  ResolveLibPathError,
} = require("./typescript/dist/resolve-lib.js");

module.exports = {
  ...native,
  resolveLibPath,
  ResolveLibPathError,
  FfiType: {
    UInt8: { tag: "UInt8" },
    Int8: { tag: "Int8" },
    UInt16: { tag: "UInt16" },
    Int16: { tag: "Int16" },
    UInt32: { tag: "UInt32" },
    Int32: { tag: "Int32" },
    UInt64: { tag: "UInt64" },
    Int64: { tag: "Int64" },
    Float32: { tag: "Float32" },
    Float64: { tag: "Float64" },
    Handle: { tag: "Handle" },
    RustBuffer: { tag: "RustBuffer" },
    ForeignBytes: { tag: "ForeignBytes" },
    RustCallStatus: { tag: "RustCallStatus" },
    VoidPointer: { tag: "VoidPointer" },
    Void: { tag: "Void" },
    Callback: (name) => ({ tag: "Callback", name }),
    Struct: (name) => ({ tag: "Struct", name }),
    Reference: (inner) => ({ tag: "Reference", inner }),
    MutReference: (inner) => ({ tag: "MutReference", inner }),
  },
};

// Node's ESM loader finds named exports by assignment, not through a spread.
module.exports.UniffiNativeModule = native.UniffiNativeModule;
module.exports.FfiType = module.exports.FfiType;
module.exports.resolveLibPath = resolveLibPath;
module.exports.ResolveLibPathError = ResolveLibPathError;
