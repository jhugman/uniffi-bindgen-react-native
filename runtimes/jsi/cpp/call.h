/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// call.h — the pieces of a JS -> Rust call that the sync and async entries
// share: argument marshalling, writing the status object, and converting the
// return value. Defined in shim.cpp, where the RustBuffer view helpers live.
#pragma once
#include <jsi/jsi.h>

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

#include "callbacks.h"
#include "ubrn_jsi.h"
#include "value_conv.h"

namespace jsi = facebook::jsi;

namespace ubrn_call {

// One registered function: its symbol name, the arg/ret type descs, and whether
// it carries a RustCallStatus. Captured by the JSI host function closure. The
// arg descs carry the struct name for Reference(Struct) (vtable-pointer) args.
struct FnInfo {
  std::string name;
  std::vector<ArgDesc> args;
  uint8_t retTag;
  // Core's slot width for retTag, resolved at registration (0 for void).
  size_t retSize;
  bool hasRcs;
  // An async function starts a future instead of returning a value; its
  // result arrives later and is converted using asyncRetTag.
  bool isAsync = false;
  uint8_t asyncRetTag = UBRN_TY_VOID;
};

// Argument bytes in the shape ubrn_jsi_call takes: `ptrs[i]` and `sizes[i]`
// describe `backing[i]`.
struct MarshalledArgs {
  std::vector<std::vector<uint8_t>> backing;
  std::vector<const void *> ptrs;
  std::vector<size_t> sizes;

  // Move-only: `ptrs` points into `backing`, so a copy's pointers would read
  // the original's storage, which a posted call outlives.
  MarshalledArgs() = default;
  MarshalledArgs(MarshalledArgs &&) = default;
  MarshalledArgs &operator=(MarshalledArgs &&) = default;
  MarshalledArgs(const MarshalledArgs &) = delete;
  MarshalledArgs &operator=(const MarshalledArgs &) = delete;
};

// Marshal the first `info.args.size()` JS values. The caller has already
// checked that many are present.
MarshalledArgs marshalArgs(jsi::Runtime &rt, UbrnJsiModule *module,
                           const FnInfo &info,
                           const ubrn_cb::ModuleCallbackInfo &cbInfo,
                           const jsi::Value *args);

// Write the status code into the JS status object, and on error copy the error
// buffer into `errorBuf` and free the Rust-owned buffer.
void writeStatus(jsi::Runtime &rt, UbrnJsiModule *module,
                 jsi::Object &statusObj, const ubrn_cb::RustCallStatus &status);

// Convert the bytes a call wrote into `out` to a JS value. A RustBuffer return
// becomes a Uint8Array that frees the Rust allocation when collected.
jsi::Value returnToJs(jsi::Runtime &rt, UbrnJsiModule *module, uint8_t retTag,
                      const uint8_t *out);

} // namespace ubrn_call
