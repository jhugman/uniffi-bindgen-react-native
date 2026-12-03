/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
import { test } from "node:test";
import assert from "node:assert";
import { UniffiNativeModule } from "../src/module.js";
import { FfiType } from "../src/ffi-type.js";
import {
  buildJitDispatcher,
  canUseFunctionConstructor,
  specializeFunction,
  type DispatchContext,
  type FunctionDef,
} from "../src/call.js";
import { RCS_ERROR_BUF_OFF, writeRustBuffer } from "../src/marshal.js";
import { Memory } from "../src/memory.js";
import { Scratch } from "../src/scratch.js";

/**
 * Pre-assembled bytes for a synthetic wasm module with one user function and
 * the required helper exports. Generated via:
 *
 *   wat2wasm /tmp/host-call.wat -o /tmp/host-call.wasm
 *
 * from the following .wat:
 *
 *   (module
 *     (memory (export "memory") 1)
 *     (func (export "uniffi_test_add") (param i32 i32 i32) (result i32)
 *       local.get 0 local.get 1 i32.add)
 *     (func (export "__ubrn_alloc") (param i32 i32) (result i32) i32.const 1024)
 *     (func (export "__ubrn_free") (param i32 i32 i32))
 *     (func (export "__ubrn_emit_trampoline") (param i32 i32 i32 i32) (result i32) i32.const 0)
 *   )
 *
 * `uniffi_test_add` declares three i32 params because the UniFFI Rust call
 * convention passes the `out_status` pointer as the LAST i32. The wasm body
 * only adds the first two; the third (status pointer) is unused but must be
 * present in the type.
 */
const HOST_BYTES = new Uint8Array([
  0, 97, 115, 109, 1, 0, 0, 0, 1, 28, 4, 96, 3, 127, 127, 127, 1, 127, 96, 2,
  127, 127, 1, 127, 96, 3, 127, 127, 127, 0, 96, 4, 127, 127, 127, 127, 1, 127,
  3, 5, 4, 0, 1, 2, 3, 5, 3, 1, 0, 1, 7, 82, 5, 6, 109, 101, 109, 111, 114, 121,
  2, 0, 15, 117, 110, 105, 102, 102, 105, 95, 116, 101, 115, 116, 95, 97, 100,
  100, 0, 0, 12, 95, 95, 117, 98, 114, 110, 95, 97, 108, 108, 111, 99, 0, 1, 11,
  95, 95, 117, 98, 114, 110, 95, 102, 114, 101, 101, 0, 2, 22, 95, 95, 117, 98,
  114, 110, 95, 101, 109, 105, 116, 95, 116, 114, 97, 109, 112, 111, 108, 105,
  110, 101, 0, 3, 10, 23, 4, 7, 0, 32, 0, 32, 1, 106, 11, 5, 0, 65, 128, 8, 11,
  2, 0, 11, 4, 0, 65, 0, 11,
]);

test("canUseFunctionConstructor returns true in Node without CSP", () => {
  assert.strictEqual(canUseFunctionConstructor(), true);
});

/**
 * Hand `buildJitDispatcher` a stub exportFn and a synthetic memory/scratch
 * backed by a plain WebAssembly.Memory, and check that the JIT body
 *   - zeros the status region before the call,
 *   - forwards the user arg through to exportFn unchanged (modulo |0),
 *   - appends the status pointer to the wasm-side arg list,
 *   - reads the u8 status byte after the call,
 *   - returns the scalar value the exportFn produced.
 */
test("buildJitDispatcher emits a body that calls fn + reads status (u32 → u32)", () => {
  const wasmMem = new WebAssembly.Memory({ initial: 1 });
  const memory = new Memory(wasmMem);
  // Pretend bump-allocator: hand out monotonically increasing offsets,
  // starting well past the scratch region.
  let allocCursor = 8192;
  const scratch = new Scratch(
    256,
    1024,
    (size) => {
      const p = allocCursor;
      allocCursor += size;
      return p;
    },
    (_ptr, _size) => {},
  );

  const calls: any[][] = [];
  const exportFn = (...args: any[]) => {
    calls.push(args);
    // Caller passed (a0, statusPtr). Echo a0 back as the scalar return.
    return args[0];
  };

  const ctx: DispatchContext = {
    memory,
    scratch,
    structs: new Map(),
    callbackDefs: new Map(),
    alloc: (size, _align) => {
      const p = allocCursor;
      allocCursor += size;
      return p;
    },
    free: () => {},
    installCallback: () => {
      throw new Error("not used");
    },
    useJit: true,
    specialized: new Map(),
  };

  const def: FunctionDef = {
    args: [FfiType.UInt32],
    ret: FfiType.UInt32,
    hasRustCallStatus: true,
  };

  // Pre-poison the status byte so we can verify the JIT body zeros it.
  // The reserved layout starts at the arena base (256) with status at
  // offset 0 and is 32 bytes wide.
  memory.writeU8(256, 0x7f);

  const dispatch = buildJitDispatcher(ctx, exportFn, def, "test_fn");
  assert.ok(dispatch, "buildJitDispatcher returned a function");

  const status = { code: 0xff, errorBuf: undefined as any };
  const result = (dispatch as (...a: any[]) => unknown)(42, status);

  assert.strictEqual(result, 42, "scalar return value forwarded");
  assert.strictEqual(calls.length, 1, "exportFn called exactly once");
  // Wasm-side args: (a0, statusPtr). a0 coerced via `| 0` is still 42.
  assert.strictEqual(calls[0][0], 42);
  assert.strictEqual(typeof calls[0][1], "number");
  // Status code must be re-read from memory (we zeroed it before the call,
  // and exportFn didn't touch it, so it reads back as 0).
  assert.strictEqual(status.code, 0, "status.code reflects the zeroed byte");
});

test("buildJitDispatcher returns undefined for unsupported (callback) arg", () => {
  const wasmMem = new WebAssembly.Memory({ initial: 1 });
  const memory = new Memory(wasmMem);
  const scratch = new Scratch(
    256,
    1024,
    () => 0,
    () => {},
  );
  const ctx: DispatchContext = {
    memory,
    scratch,
    structs: new Map(),
    callbackDefs: new Map(),
    alloc: () => 0,
    free: () => {},
    installCallback: () => 0,
    useJit: true,
    specialized: new Map(),
  };
  const def: FunctionDef = {
    args: [FfiType.Callback("cb")],
    ret: FfiType.Void,
    hasRustCallStatus: false,
  };
  const jit = buildJitDispatcher(ctx, () => 0, def, "f");
  assert.strictEqual(jit, undefined);
});

// Scalars only: a RustBuffer round-trip needs a working allocator inside the
// test wasm. Every fixture with a record or string covers it end to end,
// with a real wasm-side allocator.
test("registerSync({disableJit:true}) still produces a working dispatcher", async () => {
  const mod = await UniffiNativeModule.open(HOST_BYTES);
  const nm = mod.registerSync(
    {
      symbols: {
        rustbuffer_alloc: "_",
        rustbuffer_free: "_",
        rustbuffer_from_bytes: "_",
      },
      functions: {
        uniffi_test_add: {
          args: [FfiType.Int32, FfiType.Int32],
          ret: FfiType.Int32,
          hasRustCallStatus: true,
        },
      },
      callbacks: {},
      structs: {},
    },
    { disableJit: true },
  );
  const status = { code: 0 };
  const result = nm.uniffi_test_add(5, 6, status);
  assert.strictEqual(result, 11);
  assert.strictEqual(status.code, 0);
});

// Wasm has only signed integers, so an export returning u32::MAX hands back
// -1, and u64::MAX -1n. Both dispatchers must read them back unsigned.
for (const useJit of [true, false]) {
  test(`unsigned returns read as unsigned (${useJit ? "jit" : "interpreted"})`, () => {
    const memory = new Memory(new WebAssembly.Memory({ initial: 1 }));
    const ctx: DispatchContext = {
      memory,
      scratch: new Scratch(
        256,
        1024,
        () => 0,
        () => {},
      ),
      structs: new Map(),
      callbackDefs: new Map(),
      alloc: () => 0,
      free: () => {},
      installCallback: () => 0,
      useJit,
      specialized: new Map(),
    };
    const ret = (r: FunctionDef["ret"], value: unknown) =>
      specializeFunction(ctx, () => value, {
        args: [],
        ret: r,
        hasRustCallStatus: false,
      })();
    assert.strictEqual(ret(FfiType.UInt32, -1), 4294967295);
    assert.strictEqual(
      ret(FfiType.UInt64, BigInt(-1)),
      BigInt("18446744073709551615"),
    );
    assert.strictEqual(ret(FfiType.Int32, -1), -1);
    assert.strictEqual(ret(FfiType.Int64, BigInt(-1)), BigInt(-1));
  });
}

for (const useJit of [true, false]) {
  test(`a Handle return is unsigned (${useJit ? "jit" : "interpreted"})`, () => {
    const ctx: DispatchContext = {
      memory: new Memory(new WebAssembly.Memory({ initial: 1 })),
      scratch: new Scratch(
        256,
        1024,
        () => 0,
        () => {},
      ),
      structs: new Map(),
      callbackDefs: new Map(),
      alloc: () => 0,
      free: () => {},
      installCallback: () => 0,
      useJit,
      specialized: new Map(),
    };
    const handle = specializeFunction(ctx, () => BigInt(-1), {
      args: [],
      ret: FfiType.Handle,
      hasRustCallStatus: false,
    })();
    assert.strictEqual(handle, BigInt("18446744073709551615"));
  });
}

// A sync callback can call back into the export that is waiting on it. Every
// call to one export shares that export's scratch, so these tests hand the
// stand-in export the dispatcher it is called through.
function reentrantContext(useJit: boolean) {
  const memory = new Memory(new WebAssembly.Memory({ initial: 1 }));
  const freed: number[] = [];
  const ctx: DispatchContext = {
    memory,
    scratch: new Scratch(
      256,
      1024,
      () => 0,
      () => {},
    ),
    structs: new Map(),
    callbackDefs: new Map(),
    alloc: () => 0,
    free: (ptr) => {
      freed.push(ptr);
    },
    installCallback: () => 0,
    useJit,
    specialized: new Map(),
  };
  const def: FunctionDef = {
    args: [FfiType.UInt32],
    ret: FfiType.UInt32,
    hasRustCallStatus: true,
  };
  // Fails the call as Rust does: status 1, and an errorBuf the dispatcher
  // must copy out and free.
  const ERROR_BUF = 4096;
  const failInto = (statusPtr: number) => {
    memory.writeBytes(ERROR_BUF, new Uint8Array([0, 0, 0, 1]));
    memory.writeU8(statusPtr, 1);
    writeRustBuffer(memory, statusPtr + RCS_ERROR_BUF_OFF, {
      capacity: BigInt(4),
      len: BigInt(4),
      dataPtr: ERROR_BUF,
    });
  };
  return { ctx, def, memory, freed, failInto, ERROR_BUF };
}

for (const useJit of [true, false]) {
  const flavour = useJit ? "jit" : "interpreted";

  test(`re-entering an export keeps the outer call's status (${flavour})`, () => {
    const { ctx, def, freed, failInto, ERROR_BUF } = reentrantContext(useJit);
    const innerStatus: { code: number; errorBuf?: Uint8Array } = { code: 0 };
    let dispatch: (...a: any[]) => any = () => undefined;
    // Depth 0 fails; depth 1 calls depth 0, then succeeds without touching
    // its status, as a successful uniffi call does.
    dispatch = specializeFunction(
      ctx,
      (depth: number, statusPtr: number) => {
        if (depth === 0) {
          failInto(statusPtr);
          return 0;
        }
        dispatch(0, innerStatus);
        return 42;
      },
      def,
    );

    const status: { code: number; errorBuf?: Uint8Array } = { code: 0xff };
    assert.strictEqual(dispatch(1, status), 42);
    assert.strictEqual(status.code, 0, "outer status");
    assert.strictEqual(innerStatus.code, 1, "inner status");
    assert.deepStrictEqual(
      Array.from(innerStatus.errorBuf ?? []),
      [0, 0, 0, 1],
      "inner errorBuf",
    );
    assert.deepStrictEqual(freed, [ERROR_BUF], "errorBuf freed once");
  });

  test(`a nested call that throws leaves the next call unnested (${flavour})`, () => {
    const { ctx, def, memory } = reentrantContext(useJit);
    let dispatch: (...a: any[]) => any = () => undefined;
    dispatch = specializeFunction(
      ctx,
      (depth: number) => {
        if (depth === 0) {
          throw new Error("inner");
        }
        if (depth === 1) {
          try {
            dispatch(0, { code: 0 });
          } catch {
            // The outer call carries on, as a callback that catches would.
          }
        }
        return 42;
      },
      def,
    );
    assert.strictEqual(dispatch(1, { code: 0 }), 42);

    // The first reservation's status byte is at the arena base. A top-level
    // call zeroes it and restores nothing; one still counted as nested would
    // put the 0x7f back.
    memory.writeU8(256, 0x7f);
    assert.strictEqual(dispatch(2, { code: 0 }), 42);
    assert.strictEqual(memory.readU8(256), 0);
  });

  test(`an inner call that throws still restores the outer call's scratch (${flavour})`, () => {
    const { ctx, def, freed, failInto } = reentrantContext(useJit);
    let dispatch: (...a: any[]) => any = () => undefined;
    dispatch = specializeFunction(
      ctx,
      (depth: number, statusPtr: number) => {
        if (depth === 0) {
          failInto(statusPtr);
          throw new Error("inner");
        }
        try {
          dispatch(0, { code: 0 });
        } catch {
          // Caught, and the outer call succeeds without touching its status.
        }
        return 42;
      },
      def,
    );

    const status: { code: number; errorBuf?: Uint8Array } = { code: 0xff };
    assert.strictEqual(dispatch(1, status), 42);
    assert.strictEqual(status.code, 0, "outer status");
    assert.deepStrictEqual(freed, [], "errorBuf not freed");
  });
}
