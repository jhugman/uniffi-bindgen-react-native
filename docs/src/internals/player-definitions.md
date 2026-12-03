# The player `DEFINITIONS` table

This page is the reference for the table the bindgen hands to a player runtime. Read it before changing the type vocabulary, adding a flavor, or writing a runtime that consumes the table. For how one runtime uses it, see [The `wasm2` player](wasm2-player.md).

## What it is

A player is a runtime that calls any UniFFI `cdylib` without code generated for that crate. It can do so because the signatures it needs are data: for each FFI export, the bindgen emits one entry naming the argument types and the return type, and the player builds a callable from it at load time.

Three flavors are players and they share one table:

| Flavor | Runtime | What builds the call |
| ------ | ------- | -------------------- |
| `napi` | `@ubjs/node`, Rust over libffi | `runtimes/core` |
| `wasm2` | `@ubjs/wasm`, pure TypeScript | `runtimes/wasm/core` |
| `jsi2` | a C++ shim over `runtimes/core`, installed as `globalThis.uniffi` | `runtimes/core` |

The bindgen emits the table into `<namespace>-ffi.ts` as a constant named `DEFINITIONS`. The table body is identical across the three flavors except for async functions, since `napi` and `wasm2` run the poll loop and `jsi2` does not (yet). Otherwise only the import that supplies the `FfiType` factory and the call that registers the table differ. See [Per-flavor differences](#per-flavor-differences).

## The root object

```typescript
interface ModuleDefinitions {
  symbols: {
    rustbuffer_alloc: string;
    rustbuffer_free: string;
    rustbuffer_from_bytes: string;
  };
  functions: Record<string, FunctionDef>;
  callbacks: Record<string, CallbackDef>;
  structs: Record<string, FieldDesc[]>;
}
```

`symbols` names the three `RustBuffer` lifecycle exports of the crate, `uniffi_<crate>_rustbuffer_alloc` and friends. `napi` and `jsi2` resolve them from the library and use them to allocate and free buffers. `wasm2` validates that the first two are non-empty and then ignores them: it allocates through the helper crate's `__ubrn_alloc` and `__ubrn_free`, which reach the same Rust global allocator without a per-crate symbol lookup.

The raw export symbol name keys `functions`; the UniFFI name of the function type or struct keys `callbacks` and `structs`. Entries in `functions`, `callbacks` and `structs` refer to one another only by those names, so a table is self-contained.

## The type vocabulary

Every argument, return and field is an `FfiTypeDesc`: a tagged object built with the `FfiType` factory.

```typescript
type FfiTypeDesc =
  | { tag: "UInt8" } | { tag: "Int8" }
  | { tag: "UInt16" } | { tag: "Int16" }
  | { tag: "UInt32" } | { tag: "Int32" }
  | { tag: "UInt64" } | { tag: "Int64" }
  | { tag: "Float32" } | { tag: "Float64" }
  | { tag: "Handle" }
  | { tag: "RustBuffer" }
  | { tag: "ForeignBytes" }
  | { tag: "RustCallStatus" }
  | { tag: "VoidPointer" }
  | { tag: "Void" }
  | { tag: "Callback"; name: string }
  | { tag: "Struct"; name: string }
  | { tag: "Reference"; inner: FfiTypeDesc }
  | { tag: "MutReference"; inner: FfiTypeDesc };
```

The tags are UniFFI's own `FfiType` variants, and the bindgen maps them one to one in [`type_mapping.rs`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/crates/ubrn_bindgen/src/bindings/gen_typescript/ffi_module_player/type_mapping.rs). A runtime that meets an unknown tag throws at registration, not at the first call.

Each tag fixes both the C type and the JavaScript value that crosses the boundary.

| Tag | C type | JavaScript value |
| --- | ------ | ---------------- |
| `UInt8` … `Int32` | the matching integer | `number` |
| `UInt64`, `Int64` | 64-bit integer | `bigint` |
| `Float32`, `Float64` | `float`, `double` | `number` |
| `Handle` | `u64` index into a Rust-side object registry | `bigint` |
| `RustBuffer` | the `(capacity, len, dataPtr)` struct, by value | `Uint8Array` |
| `Void` | no value | `undefined`; return position only |
| `Callback(name)` | function pointer whose signature is `callbacks[name]` | a JavaScript function |
| `Struct(name)` | the struct `structs[name]`, by value | a plain object keyed by field name |
| `Reference(inner)`, `MutReference(inner)` | pointer to `inner` | as for `inner` |
| `VoidPointer` | `void*` | pointer-sized integer |
| `RustCallStatus` | the status struct | see [Call status](#call-status) |
| `ForeignBytes` | a `(len, dataPtr)` pair | never emitted |

Three of those need more than a row.

**`Reference` only ever wraps a vtable struct.** The bindgen emits `Reference(Struct("VTable…"))` for the vtable argument of each `init_callback_vtable_*` function, and nothing else. All three runtimes marshal only that shape: `wasm2` and `jsi2` reject any other inner type at registration, and `napi` builds the vtable outside its generic scalar path. Each allocates the struct once and never frees it, because Rust keeps the pointer for the life of the library.

**`RustCallStatus` never appears in `args`.** A function that takes a trailing status pointer says so with `hasRustCallStatus: true`, and the runtime adds the parameter. The tag appears only as a struct field, `call_status` in the `ForeignFutureResult*` structs.

**`ForeignBytes` is in the vocabulary but not in any table.** The only export that takes one is `rustbuffer_from_bytes`, which the bindgen lists under `symbols` rather than `functions`. Both `napi` and `wasm2` reject it if asked.

## `functions`

```typescript
interface FunctionDef {
  args: FfiTypeDesc[];
  ret: FfiTypeDesc;          // FfiType.Void when the export returns nothing
  hasRustCallStatus: boolean;
  async?: AsyncFunctionDef;  // when the player runs this future's poll loop
}

interface AsyncFunctionDef {
  poll: string;              // the rust_future_* exports for this future
  cancel: string;
  complete: string;
  free: string;
  ret: FfiTypeDesc;          // the completed value's FFI type
}
```

Registration turns each entry into a JavaScript function on the returned module object, under the same key. The function takes one JavaScript value per element of `args` and, when `hasRustCallStatus` is true, one more: a status object the caller supplies. It returns the lifted `ret`, or `undefined` when the status reports an error.

An entry with `async` starts a future, and the player runs that future's poll loop. Its function takes `(...args, status, signal)` and returns a Promise of the completed value, lifted as `async.ret`.

A `jsi2` table lists a future-starting export as an ordinary function, beside the family the generated code polls it with:

```typescript
uniffi_uniffi_futures_fn_method_megaphone_say_after: {
  args: [FfiType.Handle, FfiType.UInt16, FfiType.RustBuffer],
  ret: FfiType.Handle,
  hasRustCallStatus: false,
},
ffi_uniffi_futures_rust_future_complete_rust_buffer: {
  args: [FfiType.Handle],
  ret: FfiType.RustBuffer,
  hasRustCallStatus: true,
},
```

A `napi` or `wasm2` table names the family in the same start function's `async` field instead:

```typescript
uniffi_uniffi_futures_fn_method_megaphone_say_after: {
  args: [FfiType.Handle, FfiType.UInt16, FfiType.RustBuffer],
  ret: FfiType.Handle,
  hasRustCallStatus: false,
  async: {
    poll: "ffi_uniffi_futures_rust_future_poll_rust_buffer",
    cancel: "ffi_uniffi_futures_rust_future_cancel_rust_buffer",
    complete: "ffi_uniffi_futures_rust_future_complete_rust_buffer",
    free: "ffi_uniffi_futures_rust_future_free_rust_buffer",
    ret: FfiType.RustBuffer,
  },
},
```

The player resolves those four exports by name and gives them UniFFI's fixed shapes, and it supplies the `RustFutureContinuationCallback` itself, so the table has no entry for it.

The bindgen lists every scaffolding function, object clone and free, vtable init, the contract-version export and every checksum. It never lists the `rustbuffer_*` exports; those live in `symbols`. For async functions, `napi` and `wasm2` name each future-starting export's `rust_future_poll`, `complete`, `cancel` and `free` family in `async`. `jsi2` lists that family as ordinary functions, and only when the crate has an async function, because its generated code drives the loop. The filter is `should_include_function` in [`ffi_module/builder.rs`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/crates/ubrn_bindgen/src/bindings/gen_typescript/ffi_module/builder.rs).

### Call status

The status object is the one `@ubjs/core` defines:

```typescript
type UniffiRustCallStatus = { code: number; errorBuf?: Uint8Array };
```

The caller passes `{ code: 0 }`. The runtime zeroes a real `RustCallStatus` for the call and, afterwards, copies `code` back and, when Rust set an error buffer, copies its bytes into a fresh `Uint8Array` at `errorBuf` and frees the Rust allocation. The generated code then throws from that buffer.

## `callbacks`

```typescript
interface CallbackDef {
  args: FfiTypeDesc[];
  ret: FfiTypeDesc;
  hasRustCallStatus: boolean;
  outReturn?: boolean;       // absent means false
}
```

A callback entry describes a function Rust calls into JavaScript: the shape a JavaScript function must have before the generated code can pass it as a `Callback(name)`, whether as an argument or as a vtable field. The names come from UniFFI: `RustFutureContinuationCallback`, `CallbackInterface<Interface>Method<N>`, `CallbackInterfaceFree<Interface>`, `CallbackInterfaceClone<Interface>`, `ForeignFutureComplete<Type>`, and `ForeignFutureDroppedCallback`. Only `jsi2` tables list `RustFutureContinuationCallback`: the `napi` and `wasm2` players supply it themselves.

The JavaScript function receives one lifted value per element of `args`, using the same table as above. What it returns depends on the two flags.

**Neither flag set.** The function returns the `ret` value directly, or nothing for `Void`. Free, clone and, in a `jsi2` table, the continuation callback look like this.

**`outReturn`.** UniFFI's vtable methods return through an out-pointer rather than a C return value: the C signature has a trailing `uniffi_out_return` (or `uniffi_out_dropped_callback`) pointer argument and returns `void`. The bindgen strips that argument from `args`, puts its pointee type in `ret`, and sets the flag. The runtime adds the pointer parameter back and writes the function's return value through it. The JavaScript side sees an ordinary return.

**`hasRustCallStatus`.** The runtime adds a status pointer parameter. The JavaScript function then returns a `UniffiResult`: on success `{ pointee: value }`, on failure `{ code, errorBuf }`, where a nonzero `code` makes the runtime skip the return write and copy the status back to Rust. This is the shape `@ubjs/core` already builds for synchronous callback-interface methods, so the generated code needs no adapter.

```typescript
CallbackInterfaceFuturesAsyncParserMethod1: {
  args: [
    FfiType.Handle,
    FfiType.Int32,
    FfiType.RustBuffer,
    FfiType.Callback("ForeignFutureCompletei32"),
    FfiType.Handle,
  ],
  ret: FfiType.Struct("ForeignFutureDroppedCallbackStruct"),
  hasRustCallStatus: false,
  outReturn: true,
},
ForeignFutureCompletei32: {
  args: [FfiType.Handle, FfiType.Struct("ForeignFutureResultI32")],
  ret: FfiType.Void,
  hasRustCallStatus: false,
},
```

The first entry is an async callback-interface method: it takes a completion callback and returns, through the out-pointer, the struct Rust will call to drop the future. The second is that completion callback, which takes the result struct by value.

```admonish note
A `Callback` argument inside a callback, such as the completion callback above, arrives as a JavaScript function too. The runtime wraps the function pointer Rust passed in a closure that lowers its arguments and calls back through the same table. Nesting is therefore free to the generated code, at the cost of a table lookup per level.
```

## `structs`

```typescript
interface FieldDesc { name: string; type: FfiTypeDesc }
// structs: Record<string, FieldDesc[]>
```

A struct is an ordered list of named fields. The runtime lays it out by the platform's C rules, so the order must match the Rust `#[repr(C)]` definition, which it does because both come from UniFFI's metadata. In JavaScript a struct is a plain object with one property per field.

Three families appear.

```typescript
VTableCallbackInterfaceFuturesAsyncParser: [
  { name: "uniffi_free",  type: FfiType.Callback("CallbackInterfaceFreeFutures_AsyncParser") },
  { name: "uniffi_clone", type: FfiType.Callback("CallbackInterfaceCloneFutures_AsyncParser") },
  { name: "as_string",    type: FfiType.Callback("CallbackInterfaceFuturesAsyncParserMethod0") },
  // one field per method …
],
ForeignFutureResultI32: [
  { name: "return_value", type: FfiType.Int32 },
  { name: "call_status",  type: FfiType.RustCallStatus },
],
ForeignFutureDroppedCallbackStruct: [
  { name: "handle", type: FfiType.Handle },
  { name: "free",   type: FfiType.Callback("ForeignFutureDroppedCallback") },
],
```

**Vtables** hold only callbacks. The generated code builds one object per callback interface at module scope, with a function per field, and passes it by `Reference` to the vtable init export. Instance identity travels as the `Handle` first argument of each method, which is why one vtable serves every object of the interface.

**Foreign future results** carry a value and a status by value into a `ForeignFutureComplete*` callback. `ForeignFutureResultVoid` has the status field alone.

**The dropped-callback struct** is what an async callback method hands back to Rust through its out-pointer: a handle and the function Rust calls to release it.

## Per-flavor differences

The table body is the same text in all three flavors, except that `napi` and `wasm2` run the poll loop: `napi` in `runtimes/core`, in Rust, and `wasm2` in `@ubjs/core`. Their tables name each async function's future family in `async`, and `jsi2` tables list it as ordinary functions (see [`functions`](#functions)). Beyond that, the template, [`wrapper-ffi-player.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/crates/ubrn_bindgen/src/bindings/gen_typescript/templates/wrapper-ffi-player.ts), switches only the framing.

| | `napi` | `wasm2` | `jsi2` |
| - | ------ | ------- | ------ |
| Runs the poll loop | yes, in `runtimes/core` (Rust) | yes, in `@ubjs/core` (TypeScript) | no: the generated code does |
| `FfiType` comes from | `@ubjs/node` default export | `@ubjs/core` | `@ubjs/core` |
| Type check on the literal | none | `satisfies ModuleDefinitions` | none |
| Registered by | `UniffiNativeModule.open(path).register(DEFINITIONS)` in the getter | `registerSync(PLAYER_DEFINITIONS)` from the generated `index.ts` | `globalThis.uniffi.open(path).register(DEFINITIONS)` in the getter |
| Parsed by | `runtimes/napi/src/register/spec_from_js.rs` | `registerSync` in `runtimes/wasm/core/src/module.ts` | `runtimes/jsi/cpp/shim.cpp`, into a `#[repr(C)]` spec for `runtimes/core` |
| Missing `callbacks` or `structs` | tolerated | error | tolerated |

Two of those rows matter when you edit the vocabulary.

`@ubjs/node` declares its `FfiType` factory in `runtimes/napi/lib.d.ts` as `@ubjs/core`'s, but a `napi` table, like a `jsi2` one, has no `satisfies ModuleDefinitions`. Type-checking catches a misspelled factory member there, not a malformed entry, which surfaces when `spec_from_js.rs` rejects it at load time. Only `wasm2` checks the table's shape at compile time. In all three, the generated file is checked only when `strictTypeChecking` is on; otherwise it carries `@ts-nocheck`.

The `wasm2` runtime treats a `Callback` argument with `outReturn` or `hasRustCallStatus` as unsupported when it appears *inside* a callback. Vtable methods come from the table's `callbacks` map and support both flags; the restriction covers only function pointers Rust passes in, none of which UniFFI generates with either flag today.

## Where the schema is declared

The schema has no single source. Each consumer declares it in its own language, and the bindgen renders it as strings.

| Path | Language | Role |
| ---- | -------- | ---- |
| `typescript/src/ffi-definitions.ts` | TypeScript | `FfiTypeDesc`, the `FfiType` factory, `ModuleDefinitions`, `FunctionDef`, `AsyncFunctionDef`, `CallbackDef`, `FieldDesc`; `@ubjs/wasm/core` re-exports them |
| `runtimes/napi/lib.js` | JavaScript | the `FfiType` factory, no types |
| `runtimes/core/src/ffi_type.rs`, `spec.rs` | Rust | `FfiTypeDesc`, `ModuleSpec` and the three `*Def` structs |
| `runtimes/core/src/future.rs` | Rust | `AsyncFunctionDef`, and `add_async_entries`, which adds UniFFI's fixed future shapes to a `ModuleSpec` |
| `runtimes/napi/src/register/spec_from_js.rs` | Rust | the parser from the JavaScript object to `ModuleSpec` |
| `crates/ubrn_bindgen/src/bindings/gen_typescript/ffi_module_player/` | Rust | the IR the template renders; `args` and `ret` are already strings such as `"FfiType.UInt32"` |
| `crates/ubrn_bindgen/tests/player_template_snapshots.rs`, `wasm2_codegen.rs`, `napi_codegen.rs` | Rust | snapshots that pin the emitted shape |

```admonish warning
Adding a tag means changing all of them: the two factories, the TypeScript union in `@ubjs/core`, the Rust enum, the `napi` parser, the `wasm2` `planArg` and lift switches, the bindgen mapping, and the snapshots. Nothing checks that the set is the same in every place except the fixture tests, which only exercise tags UniFFI emits.
```

## The contract

The table says what each export looks like. The conformance suite says what a player must do when generated code calls it. The suite is two UniFFI crates, `fixtures/conformance` and `fixtures/conformance-sync`, whose exports carry their rung in their name, such as `r02_echo_string`, and one script per rung that calls the player directly, below the generated bindings. Each case states its own rule and prints it when it fails, so this page lists the rungs and points at the scripts rather than restating the rules.

| Rung | Title | What it covers | Script |
| ---- | ----- | -------------- | ------ |
| 1 | Scalars | The contract version and the checksums; every integer and float tag as argument and return, with 64-bit values as `bigint`; `bool` as `Int8`; `Void`; argument order | [`r01_scalars.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r01_scalars.ts) |
| 2 | Buffers | `RustBuffer` arguments and returns, and who frees each; views from `rustbuffer_alloc`, including one that outlives a later allocation growing memory; the leak canary | [`r02_buffers.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r02_buffers.ts) |
| 3 | Errors | An `Err` as status 1 with its error buffer; an internal error as status 2; a panic | [`r03_errors.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r03_errors.ts) |
| 4 | Handles | A constructor's `bigint` handle; methods and arguments that consume the handle they get; clone and free; calls sent without awaiting take effect in the order sent | [`r04_handles.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r04_handles.ts) |
| 5 | Vtables | A vtable registered by reference and used after the init call returns; an object Rust implements, and its clone and free; Rust's clone and free of a foreign handle through the vtable; a handle above 2<sup>53</sup> crossing exact both ways; two interfaces' handles counted apart | [`r05_vtables.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r05_vtables.ts) |
| 6 | Sync callbacks | Sync only. Every numeric width through a method, as argument and out-return; `RustBuffer` arguments and out-returns, and who frees each; a method returning nothing; a method's error as status 1; status 2 becoming the method's error, or a panic when it does not convert; this crate's leak canary | [`r06_callbacks.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance-sync/tests/bindings/r06_callbacks.ts) |
| 7 | Re-entry | Sync only. A callback calls the export that is waiting on it, and the inner call's failure stays the inner call's | [`r07_reentry.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance-sync/tests/bindings/r07_reentry.ts) |
| 8 | Async calls | An async entry called as `(...args, status, signal)`, returning a Promise; its value, its `RustBuffer` result and its error status; entries in flight together; an async constructor and method; a panic. Async callback methods Rust awaits: every numeric width through the by-value result struct, `RustBuffer` arguments and results, a failure beside the default value, and one `free` shared by every foreign future | [`r08_async_calls.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r08_async_calls.ts) |
| 9 | Cancel and abort | An abort while a future is parked resolves with status 3 and drops the future; an abort reaches only its own call, and does nothing after the call has resolved; an abort while Rust awaits an async callback, and Rust dropping a foreign future it no longer needs, each free that future once | [`r09_cancel.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r09_cancel.ts) |
| 10 | Threads, async | Futures woken from another thread, out of order; an async method Rust awaits from another thread, its failure, and several at once; frees from another thread | [`r10_threads.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r10_threads.ts) |
| 11 | Threads, sync | Sync only. Every width, `RustBuffer` arguments and returns, and errors, a void method's included, through a sync method that another thread calls; several threads at once; a foreign object's clone on that thread, and a Rust object lowered there | [`r11_threads.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance-sync/tests/bindings/r11_threads.ts) |
| 12 | Finalizer frees | Objects freed once by their finalizer, through their free export; an object freed and unregistered is not freed again; a trait object Rust implements, and an object holding a clone of it; a free whose `Drop` calls a foreign object's vtable free, and what that object held; a free while an async call holds a clone | [`r12_finalizers.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r12_finalizers.ts) |
| 13 | Close | Async only. After `close()` every call rejects with `ChannelClosedError` and none throws; every call in flight is rejected, frees included, and an async one is cancelled in the far end | [`r13_close.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r13_close.ts) |

Each case names the profiles it applies to. The `sync` profile is a player called directly, whose functions without `async` must return their value rather than a thenable; the `async` profile is a channel, whose every function returns a Promise. Both run, except on rungs 6, 7 and 11, which are sync only, and rung 13, which is async only. `async-wasm` runs the `async` profile on rungs 1 to 5, 8, 9, 12 and 13, and reports rung 10 not applicable; `async-napi` runs it on rungs 1 to 5, 8 to 10, 12 and 13. napi runs `sync` on every rung but reports rung 13 not applicable. wasm2 does too, and also reports rungs 10 and 11 not applicable, because it has no `threads`. jsi2 runs `sync` on rungs 1 to 7 and 10 to 12, and reports rung 13 not applicable; its rung 8 and 9 cases, rung 10's wake case and rung 12's `r12.free-while-call-in-flight` are `todo`. A channel may transfer an argument buffer, so a caller never reads an argument after the call.

Rungs 6, 7 and 11 need traits with sync methods, and the `--async` bindgen that the channels use rejects a sync callback method, so they live in `fixtures/conformance-sync`, which only the sync players build. That crate has no rung 1, so nothing calls its checksums or contract version, and nothing checks it for exports no rung owns.

jsi2's rung 8 and 9 cases, rung 10's wake case, `r10.woken-out-of-order`, and rung 12's `r12.free-while-call-in-flight`, which holds an object across an async call, are `todo`: its table lists each future-starting export as an ordinary function, for its generated code to poll, so it has no async entries until the native async poll loop lands. Rung 10's async-callback cases pass on jsi2, because a sync export starts each one: it spawns a thread that awaits the method itself, so no async entry is involved.

A case marked `leakCheck` runs twice, and its second run must leave both the crate's live allocation count and the player's `$uniffiTrampolineCount()`, where it has one, unchanged. Each crate is its own library with its own count, so each has a canary that leaks on purpose, to prove the check can see: `r02.leak-canary` and `r06.leak-canary`. On the `sync` profile `r02.leak-canary` keeps a returned buffer alive; on a channel the caller only ever holds a copy, so it calls an export that leaks in Rust, as `r06.leak-canary` always does. Rungs 8 and 9 also check the crate's live-futures and live-gates counts, `harness_live_futures` and `harness_live_gates`, inside each case: every async body a case started must have ended, and every gate it made been removed, by the time it ends. The futures count shows a body ran to its end, not that the player freed its future; the leak check sees a missing `rust_future_free`. Rungs 8 to 11 also check `harness_live_threads` inside each case, so every Rust thread a case started has been joined by the time it ends. Rung 12's cases wait for their own finalizers to run before they end, so the leak check's collection finds no free still pending. After an unfiltered run in which no case was todo or not applicable, every export a rung owns must have been called by a passing case.

These thirteen rungs are the whole ladder. What a player reaches outside the table, the fixtures gate; see [Finishing on the fixtures](building-a-player.md#finishing-on-the-fixtures).

To build a player against the suite, see [Building a player](building-a-player.md).
