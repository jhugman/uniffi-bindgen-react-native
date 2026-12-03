/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// Raw callback registration on napi, against hand-written definitions: the bare
// callback path, and a vtable whose methods report through a status argument
// rather than an out-return. Generated code emits neither.
//
// What a generated sync callback method does (every scalar width, RustBuffer
// arguments and returns, errors) is the conformance suite's rung 6, in
// fixtures/conformance-sync, which runs on every sync player. The same methods
// called from another thread, and a clone's direct return from one, are rung
// 11's.
import { test } from "node:test";
import assert from "node:assert";
import lib from "../lib.js";
const { UniffiNativeModule, FfiType } = lib;

import { libPath } from "./helpers/lib-path.mjs";
const LIB_PATH = libPath("uniffi_napi_test_lib");

const SYMBOLS = {
  rustbuffer_alloc: "uniffi_test_rustbuffer_alloc",
  rustbuffer_free: "uniffi_test_rustbuffer_free",
  rustbuffer_from_bytes: "uniffi_test_rustbuffer_from_bytes",
};

function openLib() {
  return UniffiNativeModule.open(LIB_PATH);
}

test("callback: same-thread invocation", () => {
  const lib = openLib();
  const nm = lib.register({
    symbols: SYMBOLS,
    structs: {},
    callbacks: {
      simple_callback: {
        args: [FfiType.UInt64, FfiType.Int8],
        ret: FfiType.Void,
        hasRustCallStatus: false,
      },
    },
    functions: {
      uniffi_test_fn_call_callback: {
        args: [
          FfiType.Callback("simple_callback"),
          FfiType.UInt64,
          FfiType.Int8,
        ],
        ret: FfiType.Void,
        hasRustCallStatus: true,
      },
    },
  });

  let receivedHandle = null;
  let receivedValue = null;
  const callback = (handle, value) => {
    receivedHandle = handle;
    receivedValue = value;
  };

  const status = { code: 0 };
  nm.uniffi_test_fn_call_callback(callback, 42n, 7, status);

  assert.strictEqual(status.code, 0);
  assert.strictEqual(receivedHandle, 42n);
  assert.strictEqual(receivedValue, 7);
});

test("callback: receives RustBuffer arg as Uint8Array (same-thread)", () => {
  const lib = openLib();
  const nm = lib.register({
    symbols: SYMBOLS,
    structs: {},
    callbacks: {
      buffer_callback: {
        args: [FfiType.UInt64, FfiType.RustBuffer],
        ret: FfiType.Void,
        hasRustCallStatus: false,
      },
    },
    functions: {
      uniffi_test_fn_call_callback_with_buffer: {
        args: [FfiType.Callback("buffer_callback"), FfiType.UInt64],
        ret: FfiType.Void,
        hasRustCallStatus: true,
      },
    },
  });

  let receivedHandle = null;
  let receivedData = null;
  const callback = (handle, data) => {
    receivedHandle = handle;
    receivedData = data;
  };

  const status = { code: 0 };
  nm.uniffi_test_fn_call_callback_with_buffer(callback, 42n, status);

  assert.strictEqual(status.code, 0);
  assert.strictEqual(receivedHandle, 42n);
  assert.ok(receivedData instanceof Uint8Array);
  assert.deepStrictEqual(
    receivedData,
    new Uint8Array([0xde, 0xad, 0xbe, 0xef]),
  );
});

test("VTable: register struct with callbacks, call through", () => {
  const lib = openLib();
  const nm = lib.register({
    symbols: SYMBOLS,
    structs: {
      TestVTable: [
        { name: "get_value", type: FfiType.Callback("vtable_get_value") },
        { name: "free", type: FfiType.Callback("vtable_free") },
      ],
    },
    callbacks: {
      vtable_get_value: {
        args: [FfiType.UInt64],
        ret: FfiType.Int32,
        hasRustCallStatus: true,
      },
      vtable_free: {
        args: [FfiType.UInt64],
        ret: FfiType.Void,
        hasRustCallStatus: true,
      },
    },
    functions: {
      uniffi_test_fn_init_vtable: {
        args: [FfiType.Reference(FfiType.Struct("TestVTable"))],
        ret: FfiType.Void,
        hasRustCallStatus: true,
      },
      uniffi_test_fn_use_vtable: {
        args: [FfiType.UInt64],
        ret: FfiType.Int32,
        hasRustCallStatus: true,
      },
    },
  });

  // Register VTable with JS callbacks
  const status1 = { code: 0 };
  nm.uniffi_test_fn_init_vtable(
    {
      get_value: (handle, callStatus) => {
        callStatus.code = 0;
        return Number(handle) * 10;
      },
      free: (handle, callStatus) => {
        callStatus.code = 0;
      },
    },
    status1,
  );
  assert.strictEqual(status1.code, 0);

  // Call through the VTable
  const status2 = { code: 0 };
  const result = nm.uniffi_test_fn_use_vtable(7n, status2);
  assert.strictEqual(result, 70);
});
