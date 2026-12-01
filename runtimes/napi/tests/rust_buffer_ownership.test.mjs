/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// Ownership accounting for RustBuffers a hand-written caller misuses, and the alias-or-copy
// mode those cases depend on. The ordinary paths, where codegen lowers arguments and frees
// returns, are rung 2 of the conformance suite in `fixtures/conformance`, which runs napi
// under Node only. Under Electron the player copies views rather than aliasing them, so the
// last few tests repeat rung 2 and 3's ordinary paths there, and only there.
//
// These read the fixture's exact live-allocation counters rather than sampling RSS: V8 moves
// its own heap reservation by megabytes, which would swamp a few hundred leaked bytes per call
// and make the test both slow and flaky.
import { test } from "node:test";
import assert from "node:assert";
import lib from "../lib.js";
const { UniffiNativeModule, FfiType } = lib;
import { libPath } from "./helpers/lib-path.mjs";
import { adoptsAllocViews } from "./helpers/external-buffers.mjs";

const LIB_PATH = libPath("uniffi_napi_test_lib");

const SYMBOLS = {
  rustbuffer_alloc: "uniffi_test_rustbuffer_alloc",
  rustbuffer_free: "uniffi_test_rustbuffer_free",
  rustbuffer_from_bytes: "uniffi_test_rustbuffer_from_bytes",
};

const FUNCTIONS = {
  uniffi_test_fn_echo_buffer: {
    args: [FfiType.RustBuffer],
    ret: FfiType.RustBuffer,
    hasRustCallStatus: true,
  },
  uniffi_test_fn_error: {
    args: [],
    ret: FfiType.Int32,
    hasRustCallStatus: true,
  },
  uniffi_test_live_buffer_count: {
    args: [],
    ret: FfiType.Int32,
    hasRustCallStatus: true,
  },
  uniffi_test_live_buffer_bytes: {
    args: [],
    ret: FfiType.Int64,
    hasRustCallStatus: true,
  },
};

function openModule() {
  const nm = UniffiNativeModule.open(LIB_PATH).register({
    symbols: SYMBOLS,
    structs: {},
    callbacks: {},
    functions: FUNCTIONS,
  });
  const live = () => ({
    count: nm.uniffi_test_live_buffer_count({ code: 0 }),
    bytes: Number(nm.uniffi_test_live_buffer_bytes({ code: 0 })),
  });
  return { nm, live };
}

// Sized so a leak is unmistakable: 64 iterations x 1024 bytes is 64 KB, and the assertion is
// an exact equality rather than a threshold.
const ITERATIONS = 64;
const PAYLOAD_SIZE = 1024;

test("freeing an already-adopted argument view does not double free", () => {
  // Defensive: codegen does not free lowered arguments today, but a caller that does must not
  // corrupt the heap. Once the library has adopted the view, the second release is a no-op.
  const { nm, live } = openModule();
  const before = live();

  for (let i = 0; i < ITERATIONS; i++) {
    const view = nm.rustbuffer_alloc(PAYLOAD_SIZE);
    const status = { code: 0 };
    const result = nm.uniffi_test_fn_echo_buffer(view, status);
    assert.strictEqual(status.code, 0);
    nm.rustbuffer_free(view);
    nm.rustbuffer_free(result);
  }

  const after = live();
  assert.strictEqual(after.count, before.count);
  assert.strictEqual(after.bytes, before.bytes);
});

test("a returned buffer passed back as an argument is released once", () => {
  // Hand-written callers can do this. Where views alias Rust memory the second call adopts
  // the returned allocation; under Electron the returned view is a copy, and is copied
  // again. Either way every allocation is released exactly once.
  const { nm, live } = openModule();
  const before = live();

  for (let i = 0; i < ITERATIONS; i++) {
    const view = nm.rustbuffer_alloc(PAYLOAD_SIZE);
    view.fill(i & 0xff);
    const first = nm.uniffi_test_fn_echo_buffer(view, { code: 0 });
    const second = nm.uniffi_test_fn_echo_buffer(first, { code: 0 });
    assert.strictEqual(second.byteLength, PAYLOAD_SIZE);
    assert.strictEqual(second[PAYLOAD_SIZE - 1], i & 0xff);
    nm.rustbuffer_free(first);
    nm.rustbuffer_free(second);
  }

  const after = live();
  assert.strictEqual(after.count, before.count);
  assert.strictEqual(after.bytes, before.bytes);
});

test("a lowered view passed twice is refused only where it was adopted", () => {
  // An adopted view's memory goes with the callee, so a second pass would hand it a
  // dangling pointer. Where nothing is adopted the view is still live V8 memory.
  const { nm, live } = openModule();
  const before = live();

  const view = nm.rustbuffer_alloc(PAYLOAD_SIZE);
  nm.rustbuffer_free(nm.uniffi_test_fn_echo_buffer(view, { code: 0 }));
  if (adoptsAllocViews(nm)) {
    assert.throws(
      () => nm.uniffi_test_fn_echo_buffer(view, { code: 0 }),
      /already consumed/,
    );
  } else {
    const again = nm.uniffi_test_fn_echo_buffer(view, { code: 0 });
    assert.strictEqual(again.byteLength, PAYLOAD_SIZE);
    nm.rustbuffer_free(again);
  }

  const after = live();
  assert.strictEqual(after.count, before.count);
  assert.strictEqual(after.bytes, before.bytes);
});

test(
  "under Node, views alias Rust memory",
  { skip: process.versions.electron ? "only under Node" : false },
  () => {
    // The mode-dependent tests above take the mode from the runtime, so a probe that
    // wrongly answered Copy on Node would pass them as one more skip. This pins it.
    const { nm } = openModule();
    assert.strictEqual(adoptsAllocViews(nm), true);
  },
);

test(
  "under Electron, views are copied rather than aliased",
  { skip: process.versions.electron ? false : "only under Electron" },
  () => {
    // Keeps `npm run test:electron` honest: if Electron ever allowed external buffers, this
    // suite would quietly repeat the Node run and stop exercising the copy path.
    const { nm } = openModule();
    assert.strictEqual(adoptsAllocViews(nm), false);
  },
);

// No conformance flavour runs napi's copy mode, so these pin rungs 2 and 3's ordinary paths
// there. Under Node, the rungs already cover them.
const COPY_MODE_ONLY = {
  skip: process.versions.electron ? false : "copy mode only, under Electron",
};

test("a lowered rustbuffer_alloc view is released", COPY_MODE_ONLY, () => {
  const { nm, live } = openModule();
  const before = live();

  for (let i = 0; i < ITERATIONS; i++) {
    // Exactly what codegen does: allocate through the library, fill in place, pass the view.
    const view = nm.rustbuffer_alloc(PAYLOAD_SIZE);
    view.fill(i & 0xff);
    const status = { code: 0 };
    const result = nm.uniffi_test_fn_echo_buffer(view, status);
    assert.strictEqual(status.code, 0);
    assert.strictEqual(result.byteLength, PAYLOAD_SIZE);
    // Codegen's `finally` frees the returned buffer. It never frees the argument.
    nm.rustbuffer_free(result);
  }

  const after = live();
  assert.strictEqual(after.count, before.count);
  assert.strictEqual(after.bytes, before.bytes);
});

test("an empty rustbuffer_alloc view is accounted for", COPY_MODE_ONLY, () => {
  const { nm, live } = openModule();
  const before = live();

  const view = nm.rustbuffer_alloc(0);
  assert.strictEqual(view.byteLength, 0);
  nm.rustbuffer_free(view);

  const after = live();
  assert.strictEqual(after.count, before.count);
  assert.strictEqual(after.bytes, before.bytes);
});

test("a 1 MiB buffer round-trips", COPY_MODE_ONLY, () => {
  const { nm, live } = openModule();
  const before = live();

  const input = new Uint8Array(1024 * 1024);
  for (let i = 0; i < input.length; i++) input[i] = i & 0xff;
  const status = { code: 0 };
  const result = nm.uniffi_test_fn_echo_buffer(input, status);
  assert.strictEqual(status.code, 0);
  assert.deepStrictEqual(result, input);
  nm.rustbuffer_free(result);

  const after = live();
  assert.strictEqual(after.count, before.count);
  assert.strictEqual(after.bytes, before.bytes);
});

test(
  "a status 2 writes its errorBuf back, and releases Rust's buffer",
  COPY_MODE_ONLY,
  () => {
    const { nm, live } = openModule();
    const before = live();

    const status = { code: 0 };
    nm.uniffi_test_fn_error(status);
    assert.strictEqual(status.code, 2); // CALL_UNEXPECTED_ERROR
    assert.ok(status.errorBuf instanceof Uint8Array);
    assert.strictEqual(
      new TextDecoder().decode(status.errorBuf),
      "something went wrong",
    );
    // The errorBuf is the player's copy, so there is nothing for the caller to free.

    const after = live();
    assert.strictEqual(after.count, before.count);
    assert.strictEqual(after.bytes, before.bytes);
  },
);
