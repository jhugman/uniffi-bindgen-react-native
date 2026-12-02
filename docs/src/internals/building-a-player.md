# Building a player

This page is for someone writing a new player: a runtime for another JavaScript host, say, or another engine behind JSI. It covers how to reach the conformance suite, climb it rung by rung, and finish on the fixtures. For the table a player consumes and the rungs it climbs, see [The player `DEFINITIONS` table](player-definitions.md).

## What a player is

A player takes the generated `DEFINITIONS` table, registers it against a UniFFI `cdylib`, and returns a native-module object. That object has one function per entry in `functions`, plus `rustbuffer_alloc` and `rustbuffer_free`. Its type is `RegisteredPlayer`, in `typescript/src/player.ts`.

Generated code calls that object in two ways worth knowing:

- **One table per namespace.** Sync bindings register one table per namespace, all against the same library.
- **A detached allocator.** Generated code passes `nativeModule().rustbuffer_alloc` around as a bare function, with no `this`.

The conformance suite tells you what to build next: the first failing rule names it. The fixtures decide when you are done.

## Reaching the suite

Each flavour has a runner module in `crates/ubrn_fixture_testing/src/`, named after the flavour. Two macros call it. `build_foreign_language_testcases!` calls its `run_test` for each fixture script, and `build_conformance_testcases!` calls its `run_conformance` for each rung script. Both take the crate name, the script's path and `CARGO_TARGET_TMPDIR`, and the macro finds the module by turning the flavour's name into snake case: `Napi` becomes `::ubrn_fixture_testing::napi`.

napi's runner, in `crates/ubrn_fixture_testing/src/napi.rs`, is the worked example.

`run_test` builds and generates, then runs the script:

1. It builds `@ubjs/node` once per test process.
2. It builds the fixture crate.
3. It deletes `generated/napi` and runs `generate napi bindings` into `generated/napi/ts`.
4. It writes the fixture's `tsconfig.json`, which maps `@/generated` to those bindings and `@/*` to `typescript/testing`.
5. It runs the script with `tsx`.

`run_conformance` does the same, with three changes:

```rust
fn run_rung(
    crate_name: &str,
    test_script: &str,
    _target_tmpdir: &str,
    filter: Option<&str>,
) -> Result<(), String> {
    let _lock = crate::lock_fixture();
    let (fixture_dir, ts_dir) = build_and_generate(crate_name);
    conformance::write_host_module(&ts_dir, &napi_host(filter));
    let _tsconfig_guard = crate::CleanupFile::new(crate::write_fixture_tsconfig(
        &fixture_dir,
        crate::Flavor::Napi,
    ));
    conformance::run_rung_script(&["--expose-gc"], test_script)
}
```

- **It writes a host module** beside the bindings, as `conformance-host.ts`. See [The host module](#the-host-module).
- **It passes `--expose-gc`**, so the leak check can force a collection. Under the Hermes test-runner the runner uses `__hermesGc` instead.
- **It checks the summary.** `run_rung_script` runs `tsx` under a wall clock, and fails a run that exits non-zero, does not print exactly one summary line, or prints one that counts a failure.

The module does not write `run_conformance` itself. `conformance_entry_points!` defines it, and `try_run_conformance`, from a `run_rung(crate_name, test_script, target_tmpdir, filter)` in scope. `run_conformance` reads the filter with `conformance::run_filtered`; `try_run_conformance` runs unfiltered and returns the failure rather than panicking, for the selftest.

A runner that does not use `tsx` calls `conformance::run_captured` and `conformance::check_conformance_run` itself, as jsi2's does. The wall clock is `UBRN_CONFORMANCE_TIMEOUT_SECS`, 300 seconds by default; when it runs out, the harness kills the process group and names the last case that started.

The rest of the wiring for a new flavour:

- a `Flavor` variant in `crates/ubrn_fixture_testing/src/lib.rs`, with its entries in `tsconfig_runtimes`;
- the flavour on each line of `build_conformance_testcases!` in `fixtures/conformance/tests/test_bindings.rs`;
- for a sync player, the flavour on each line of the same macro in `fixtures/conformance-sync/tests/test_bindings.rs`, which holds rungs 6, 7 and 11;
- a module under `selftest` in `fixtures/conformance/tests/test_bindings.rs`, which runs [`r00_selftest.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r00_selftest.ts) and expects it to fail;
- a key in [`todo.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/todo.ts) and, for a sync player, in the second crate's [`todo.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance-sync/tests/bindings/todo.ts);
- a CI job, or a step in one.

Bindings generated for `wasm2` take any player through the `setNativeModule` that each `-ffi.ts` exports, so a player for another JavaScript host can start from those. A JSI player can start from `jsi2`'s bindings, with its own shim in place of `runtimes/jsi/cpp/shim.cpp`.

## The host module

Every rung script imports `host` from `@/generated/conformance-host`. It is a `ConformanceHost`, declared in `typescript/testing/conformance.ts`:

| Field | What it is |
| ----- | ---------- |
| `flavour` | The flavour's name, as in `todo.ts` and the summary |
| `profile` | `"sync"` for a player whose functions return their values, `"async"` for one whose every function returns a Promise: a channel, or jsi2 with `asyncDelivery` |
| `capabilities` | What the player can do; see [Capabilities](#capabilities) |
| `filter` | The case-id prefixes to run, or `undefined` for all |
| `open()` | The registered player |
| `fresh()` | Optional: a new instance, for cases marked `isolate` |
| `openChannel()` | Channel hosts only: a second channel, over a Worker of its own, which one case may close. Nothing registers a vtable on it |
| `finalizationRegistry(cleanup)` | Optional: the registry generated code would use. Without it, a case gets the engine's `FinalizationRegistry`. jsi2's is generated code's `uniffiFinalizationRegistry` |
| `close()` | Optional: ends what `open()`, `fresh()` and `openChannel()` started. The runner calls it once, after the last case |
| `log(line)` | Writes one line, synchronously |

napi's is short:

```typescript
import { writeSync } from "node:fs";
import type { ConformanceHost } from "@/conformance";
import getter from "./conformance-ffi";
export const host: ConformanceHost = {
  flavour: "napi", profile: "sync", capabilities: ["threads", "unwind"],
  filter: undefined,
  open: async () => getter() as any,
  log: (line) => { writeSync(1, line + "\n"); },
};
```

Three rules hold for every host.

**`open()` never runs the generated `initialize()`.** Rung 1 calls the contract version and the checksums itself, so a player that cannot take a vtable fails a later rung, not the first. napi and jsi2 return the generated getter's object. wasm2 registers `PLAYER_DEFINITIONS` against a fresh instance.

**`log` is synchronous and flushed.** A hang inside a sync FFI call blocks every timer, so the last `start:` line is the only record of which case hung. napi and wasm2 use `writeSync`; under the Hermes test-runner, `console.log` flushes each line.

**The filter is written in, not read.** The flavour runner writes the filter into the host as a string literal. A script under the Hermes test-runner can read neither argv nor the environment, so on jsi2 changing the filter means rebuilding the bundle.

A host for Hermes compiles at ES5, with no `node:` imports, as the runner and the rung scripts do. The test-runner evaluates a bundle twice unless `UBRN_TEST_RUNNER_ITERATIONS=1` is set, and a second evaluation prints a second summary, so jsi2's runner sets it.

## Capabilities

A player declares the capabilities it has, or none:

| Capability | Meaning | napi | wasm2 | jsi2 | jsi2 with `asyncDelivery` | channel to wasm2 | channel to napi |
| ---------- | ------- | ---- | ----- | ---- | ------------------------- | ---------------- | --------------- |
| `threads` | Rust can call back into JavaScript from another thread | yes | no | yes | yes | no | yes |
| `unwind` | A Rust panic unwinds, so the call reports status 2 and the player stays usable | yes | no | yes | yes | no | yes |
| `channel` | The player is behind a channel: a receiver answers a foreign handle's clone, and the caller can close it | no | no | no | no | yes | yes |

jsi2 with `asyncDelivery` has the `async` profile without being a channel. Every function returns a Promise, but nothing stands between Rust and the caller's vtable, and there is nothing to close.

A case lists what it `needs`. When the host lacks one, the case does not run and the output says it is not applicable. Some cases branch instead: `r03.panic` expects status 2 with `unwind` and a thrown `RuntimeError` without it.

Declare only what the player does. Declaring a capability it lacks turns a not-applicable case into a failure, and leaving out one it has hides cases from it.

A player without `unwind` should offer `fresh()`. A trap can leave an instance in a bad state, so a case marked `isolate` runs on a new instance where the host can make one.

## Climbing the ladder

Start by adding the flavour to `todo.ts` with an empty list, in both crates for a sync player:

```typescript
export const TODO: TodoList = { napi: {}, wasm2: {}, jsi2: {}, myplayer: {} };
```

Then run rung 1 alone:

```sh
UBRN_CONFORMANCE_FILTER=r01. cargo test -p uniffi-fixture-conformance -- myplayer::r01_scalars
```

The filter is a comma-separated list of case-id prefixes, so `r01.floats` runs one case and `r01.,r02.` runs two rungs. A filter that matches no case fails the run. A filtered run does not check coverage. The selftests ignore the filter.

When a case fails and the fix has to wait, add it to the flavour's list with the reason and some text its failure contains:

```typescript
myplayer: {
  "r01.64-bit-integers-are-bigint": {
    reason: "Int64 returns come back as number",
    failsWith: "(bigint), got",
  },
},
```

A todo case that fails with that text is reported as todo, and the rung still passes. One that fails some other way fails the rung, so a todo hides only the failure it names. A todo case that passes fails the rung and asks for its entry to be removed, and an entry that names no case of its rung fails that rung, so the list cannot go stale. A rung with a todo case does not check its coverage.

Rungs 6, 7 and 11 are in the second crate, so a sync player climbs them there:

```sh
UBRN_CONFORMANCE_FILTER=r06. cargo test -p uniffi-fixture-conformance-sync -- myplayer::r06_callbacks
```

Climb until the lists are empty. Then run every rung unfiltered, in both crates, so coverage is checked:

```sh
cargo test -p uniffi-fixture-conformance -- myplayer::
cargo test -p uniffi-fixture-conformance-sync -- myplayer::
```

The first pattern also selects `selftest::myplayer::a_failing_case_fails_the_run`. The selftest is the main crate's alone, so the second selects none. A channel skips the second crate: its bindings come from the `--async` bindgen, which cannot build it.

Every rung 10 and 11 case needs `threads`. A flavour without it sees both rungs all not applicable, which passes.

## Reading the summary

A rung prints a `start:` line before each case, a line for each case that did not pass, any problems, and then one summary. This is the selftest on napi, whose only case fails on purpose:

```text
start: r00.always-fails
fail: r00.always-fails (Fails on purpose, to prove a failure fails the run): this case always fails
conformance: napi rung 0: 0 passed, 1 failed, 0 todo, 0 not applicable
```

Lines before the summary start with one of these prefixes. A `start:` line goes on with a case id; the other case lines go on with the case's id, its rule in brackets, and why:

| Prefix | Meaning |
| ------ | ------- |
| `start:` | The case with this id is about to run. After a hang, the last one names the case. |
| `fail:` | The case failed. A todo case that failed some other way says what its entry expects. |
| `todo:` | The case failed with the text its `todo.ts` entry expects. The reason follows the failure. |
| `todo passed:` | The case passed, but has a `todo.ts` entry. Remove the entry. |
| `not applicable:` | The case's profile or capabilities do not match the host. |
| `problem:` | The run itself is wrong: a filter that matched nothing, `no cases ran` (the script selected no cases), `no passing case called <export>`, `rung <n> owns no exports`, a todo entry that names no case, or, in rung 1, `no rung owns <export>`. Also `close failed: <detail>`, `close timed out after <n> ms`, and `unexpected error: timed out after <n> ms opening the player`. |
| `coverage: not checked (<t> todo, <a> not applicable)` | An unfiltered run with a todo or not-applicable case, so coverage was skipped. |

The summary counts each case once: `passed`, `failed` (including `todo passed`), `todo` and `not applicable`. The rung fails if `failed` is non-zero or there is a problem. A rung whose every case is not applicable passes, without checking coverage: the player lacks what the rung needs, which is not a fault.

The harness adds its own failures:

- `timed out after <n> s; last started: <id>`: the wall clock ran out. The case named is where it hung.
- `expected one summary line, found <n>`: the script never reported, or reported twice. Under the Hermes test-runner, two usually means `UBRN_TEST_RUNNER_ITERATIONS=1` was not set.
- `exited with <status>; <summary>`: the rung failed, and this is its summary.
- `exited with <status>, but <summary>`: the script exited cleanly although its summary counts a failure, so the host lost the runner's failure.

A single case also has its own timeout, 10 seconds, after which it fails with `timed out after 10000 ms`. The same limit applies around the steps outside the case body, so a case's details may read `timed out after <n> ms reading <counter>`, the leak check's counter read, or, for an isolated case, `timed out after <n> ms opening the player`. A channel host also writes `worker failed: <why>` to stderr when its Worker errors, or exits before its channel or the host closes; the calls that follow then fail at once, not after the timeout.

## Callbacks

From rung 5 on, Rust calls into JavaScript. The player turns a JavaScript function into a C function pointer of the shape its `callbacks` entry gives; see [`callbacks`](player-definitions.md#callbacks).

A sync method of a callback interface has both `outReturn` and `hasRustCallStatus` set. Its function receives the lifted arguments, the object's handle first, and returns a `UniffiResult`:

- `{ pointee }` on success, or `{ code: 0 }` when the method returns nothing;
- `{ code, errorBuf }` on failure: code 1 for the method's own error, code 2 for an unexpected one.

The player writes the rest. On code 0 it writes `pointee` through the out-return pointer. It always writes the status, and on a failure copies or adopts `errorBuf`. Rust frees both a returned `RustBuffer` and an error buffer, and rung 6's leak checks would see either one left behind.

Free and clone have neither flag. Free returns nothing, and clone returns a handle directly.

Generated method callbacks never throw: `uniffiTraitInterfaceCall` catches a throw and returns it as a failure. A generated free or clone can throw, on a stale handle, and today each player handles that differently: napi and jsi2 swallow the throw, and wasm2 unwinds through it. That is not yet a rule, so the suite does not test it.

## Registering a vtable in a case

A case registers each vtable with `t.registerOnce(initFn, vtable)`, which calls the init export the first time per player object and init function, and does nothing after that. Registration is memoised because a native library holds one vtable per trait, in a static: a second registration would re-point it, and on wasm2 it would also allocate a struct the leak check sees. A leak check's second run, and a later case on the same player, therefore reuse the first registration.

That memo is keyed by the player object, which puts a rule on the host. **A host on a native library returns one player object from `open()`, and has no `fresh`.** A second object over the same library would register again. wasm2's `fresh` is safe, because each fresh instance is a new library.

Each rung script keeps one vtable per trait at module scope, since it outlives every case, and two helpers from `typescript/testing/conformance-support.ts` go with it:

- **`Handles`** is the trait's handle map. It mints odd `bigint` handles, and its clone mints a new handle, as generated code's map does. A case may insert an explicit handle, such as one above 2<sup>53</sup>.
- **`guard(record, fn, onThrow)`** wraps every vtable function. A throw goes into `record`, and the player gets `onThrow()`'s result instead: a failure with code 2 from a method, nothing from a free, and the given handle back from a clone. Each case then checks that `record` is empty. Players differ on a throw, so letting one through would test the player's accident, not the contract.

## Re-entry

A sync callback may call back into Rust before it returns. `t.call` returns a Promise, which cannot settle while Rust waits on the callback, so the callback uses `t.callSync(name, ...args)` instead. It returns `{ value, status }` at once, and needs the `sync` profile.

Rung 7 calls back into the very export that is waiting. A player that keeps per-export state across a call, such as a status slot, then has two calls sharing it. wasm2 did: its dispatchers reserve scratch per export at registration, so the inner call's error overwrote the outer call's status. A nested call there now saves the scratch on entry and restores it on exit.

## Async entries

From rung 8 on, an entry may start a future. Its `functions` entry has an `async` field, and its function takes `(...args, status, signal)` and returns a Promise of the completed value; see [`functions`](player-definitions.md#functions). The player runs the future's poll loop, and has written the status by the time the Promise settles. It must also have consumed its arguments by the time the function returns, but no case can observe that: a view from `rustbuffer_alloc` stays valid until the call that consumes it, so a player that lowers on the first poll reads the same bytes.

A case calls an entry in one of two ways. Both work on either profile:

- **`t.startAsync(name, args, signal?)`** returns `{ result, status }` at once, so a case can hold calls in flight.
- **`t.callAsync(name, args, signal?)`** awaits the same, and returns `{ value, status }`.

`t.call` is not for async entries. On the `sync` profile it would start the future and then throw, because the result is a thenable, so the future would run with nobody awaiting it.

When the status is not 0, the value is unspecified: napi resolves with the FFI default, and wasm2 and the channels with `undefined`. A case pins the code and `errorBuf`, never the value.

An abort resolves the entry with status 3, and its `errorBuf` may be absent or empty. The `AbortError` that generated code throws is `@ubjs/core`'s, raised by the caller, not by the player.

The crate's gates hold a future parked without threads, which wasm2 lacks. `harness_gate_new()` returns a closed gate's id, an export such as `r09_parked(gate)` awaits it, and `harness_gate_open(gate)` opens it. `harness_live_futures()` counts the async export bodies not yet dropped, and `harness_live_gates()` the gates not yet removed. Each rung 8 and 9 case checks that both end where they started.

A case that aborts a parked future first waits, with `waitUntil`, until `harness_live_futures` shows it parked. A future cancelled before its first poll never runs its body, and under the native async poll loop that first poll is a microtask, so an abort straight after the call may land before the body has reached its gate. `harness_gate_open` removes a gate nobody waits on, so a case that aborts straight after, as `r09.abort-one-of-two` does, still leaves no gate behind.

## Async callbacks

An async trait method is a callback entry with `outReturn` set and no status. Its function receives the lifted arguments, the object's handle first, and then two more: `complete`, the completion callback, and `callbackData`, a pointer that arrives as a `bigint`. It returns at once, with the dropped-callback struct `{ handle, free }`, which the player writes through the out-pointer.

Later, the method calls `complete(callbackData, { return_value, call_status })`:

- on success, `call_status` is `{ code: 0 }`, beside the value;
- on failure, it is `{ code, errorBuf }`, beside generated code's default: `0`, `BigInt(0)`, `0.0` or `new Uint8Array(0)`;
- a void method's struct has no `return_value` at all.

A `RustBuffer` value or `errorBuf` comes from `rustbuffer_alloc`, as generated code's lowering does.

Rust calls `free(handle)` once, when it drops the future, whether it was completed or not. Generated code shares one `uniffiForeignFutureFree` across every trait, and a player caches its trampolines or table slots by function identity, so a fresh `free` per future would grow that cache for good. Every future must also be completed, exactly once: until it is, Rust waits, and uniffi's oneshot channel leaks. A completion after Rust freed the future must carry no `RustBuffer`, because uniffi drops it unread and leaks what it holds.

`AsyncMethods`, in `typescript/testing/conformance-support.ts`, is the plumbing one async trait needs. `method(name, defaultValue)` makes a vtable method that mints a future handle, returns it with the shared `free`, and puts the call in an inbox, `calls`. The case takes each call from there and settles it with `futureOk(value)` or `futureFail(code, errorBuf, defaultValue)`. `frees` records the handles Rust freed, and `unsettled()` counts the calls not yet settled, which each case checks is 0 at its end.

## Callbacks from another thread

From rung 10 on, Rust calls back from a thread it spawned, not the JS thread. The player sorts those callbacks into two kinds.

- **It blocks the calling thread for any callback that hands something back:** a return value, as `uniffi_clone`'s handle; an out-return, as a sync method's value or an async method's `{ handle, free }` struct; or a status. It runs the callback on the JS thread, on a later turn and never on the calling thread. It then writes through the parked thread's pointers, or copies the return value, and releases the thread. It waits however long JS takes: a timeout hands Rust zeros.
- **It posts only the void, status-less callbacks, the frees and the continuation, and does not wait.** A void method with a status is not one of them: it blocks like the rest, or its error is lost. uniffi calls the continuation under the future's scheduler lock, which `poll` and `cancel` take on the JS thread, so a player that waited for JS there would deadlock.

A free posted this way arrives on a later macrotask, in no order relative to the call's result. Generated code doesn't depend on one, so no case pins it: each waits for its frees with `waitUntil`.

The host must deliver posted callbacks while a case waits. napi's ThreadsafeFunctions are unref'd, and the test-runner's loop runs only while a timer is pending. The runner's own per-case timer keeps either loop running during a case, so the ladder can't see a host that lets its loop exit with a wake in flight.

A case runs a Rust thread through a job. A `*_on_thread` export spawns the thread and returns a job id at once. `awaitThread`, in `typescript/testing/conformance-support.ts`, waits until `*_finished(job)` says so, then calls `*_join(job)`, and the join refuses a job still running. A join on a thread that still calls back would block the JS thread that the callback needs, and no timer could fire to end the wait. Two helpers hold the JS thread on purpose, for a bounded time, and never join:

- **`spinUntilFinished`**, for up to 2 seconds, where the thread has only posts left. A player that waits for JS to run a post fails.
- **`holdParked`**, for 100 ms, where the thread's next callback blocks. It fails if the thread finishes or a call arrives, so a player that runs a blocking callback without a JS turn fails.

jsi2 parks every cross-thread callback of a module on one condition variable, and wakes them all with each answer. `r10.callbacks-from-threads-at-once` and `r11.threads-at-once` exercise that: each thread must get its own answers.

## Finalizer frees

Generated code gives each object a guard, a plain object registered with a `FinalizationRegistry` under the object's handle, and frees the handle from the registry's cleanup once the guard is collected. Its `uniffiDestroy` frees explicitly and unregisters the guard, so the finalizer never frees that handle again.

A player needs no finalizer machinery of its own: it needs a free export that works when a cleanup task calls it. On napi, wasm2 and both channels, the registry is V8's. There rung 12 pins generated code's shape over paths that other rungs already check, not new player behaviour. A channel's finalizer free reaches the Worker as an ordinary call, so the free itself is rung 4's, a vtable free forwarded to the page is rung 5's, and a free served while an async entry is parked is rung 8's. Rung 12 is a player check on jsi2 alone, whose registry is the player's.

Hermes has no `FinalizationRegistry`, so there the player supplies one: jsi2's shim installs `globalThis.uniffi.createFinalizationRegistry`, and generated code's `uniffiFinalizationRegistry` picks it when the engine has none. jsi2's host hands that selector to the cases through `finalizationRegistry`, so rung 12 runs the registry generated code runs.

A rung 12 case plays generated code's part. It registers a guard with `bless` or `blessDropped`, from `typescript/testing/conformance-support.ts`, and its cleanup frees through `t.fire`, which calls the player at once and does not await: synchronously on the `sync` profile, as `freePointer` does, and posted on the `async` profile, as generated code's unawaited free is. Two things keep the waits honest:

- **A target is made and dropped in a synchronous helper.** Under es5, which the Hermes bundle targets, every local of an `async` function lives until the function returns, so a guard made in a case's body would never be collected. `blessDropped` makes, registers and drops one in a single synchronous call. A case that must hold a guard keeps it from `bless` and clears the variable.
- **A case waits with `collectUntil`, never with a fixed sleep or one collection.** Each try yields a macrotask, forces a collection and checks. The yield comes first because a `WeakRef` made or read in a job keeps its target until the job ends. No engine promises when a cleanup runs, and an object that another object's finalizer releases needs a second collection.

A cleanup runs as a task of its own on V8 and on jsi2, so a finalizer free never lands inside a sync call or a sync callback. It can land between calls, or while an async call holds a clone of the same object. And a free's `Drop` can call a foreign object's vtable free: nested inside the free on the `sync` profile, and forwarded to the page on a channel.

## Reaching the suite from a channel

A channel is a sender, which a caller uses as if it were the player, and a receiver, which runs a real player at the other end of a port. Its host has the `async` profile. `crates/ubrn_fixture_testing/src/async_wasm.rs` writes both channel hosts through `channel_host(flavour, capabilities, fresh, filter)`; `async_napi.rs` is the second caller.

There are two ways to add one.

**A new transport under `@ubjs/worker`.** The sender and receiver stay. Write a host module whose `open()` connects a sender to a receiver over your transport, as `channel_host` does over a `MessageChannel`. It starts a Worker, calls `createSender` with `PLAYER_DEFINITIONS` over the near port, and waits for one contract-version call before it returns, so the Worker's start-up is not charged to the first case.

**A new sender or receiver altogether.** The host's `open()` returns your sender. The receiver end must run a real player, such as napi's or wasm2's, so the rungs test the channel against the contract and not against a stub.

Either way, `open()` never runs the generated `initialize()`.

Three things follow from running a Worker per `open()`:

- **`close()` ends every Worker.** A live Worker keeps node running after the summary, and the run would hang. The runner calls `close()` once, in a `finally`, under the case timeout, and reports `close failed:` or `close timed out after` as a problem.
- **A dead Worker closes its sender.** A node `MessagePort` emits `close` when its far end goes, but `@ubjs/worker` listens only for a `closed` thenable, which node ports lack, so without this every call to a dead Worker waits out its timeout. `channel_host` listens for the Worker's `error` and unexpected `exit`, writes `worker failed:` to stderr and closes the sender. A Worker that crashes at any point, even after its case's last reply, fails the run at `host.close()`, with `close failed: a Worker crashed`.
- **`fresh` is optional.** `async-wasm` gives an isolated case a Worker of its own. `async-napi` does not: it declares `unwind`, so no case needs one. `openChannel` is a second Worker on both, and safe on async-napi's one native library only because nothing registers a vtable over it: registering the table is symbol lookup, but a vtable would re-point the trait's one static for every Worker.

The leak check differs on a channel:

- **The async canary leaks in Rust.** A returned view on a channel is a copy that JavaScript owns, and the receiver has already freed Rust's buffer, so the caller cannot leak one. `r02.leak-canary` calls `harness_leak`, which keeps bytes in Rust for good.
- **There is no trampoline count.** A sender does not expose `$uniffiTrampolineCount()`, so the check reads the crate's live allocation count alone.
- **Some rung 2 cases never cross the port.** On a sender, `rustbuffer_alloc` returns a plain `Uint8Array` and `rustbuffer_free` does nothing, so `r02.alloc-then-free` and `r02.alloc-zero` test only that. Cases that pass a buffer to Rust do cross it.

### Channels and sync callbacks

Rust calls a callback synchronously, and a port can only answer later. The receiver therefore handles each callback by its shape:

- **It forwards a callback that returns nothing and takes no status**, such as a free: it posts the call to the caller and returns at once.
- **It answers clone itself.** It keeps the reference count and forwards only a handle's last free. So on a channel, rung 5 expects clone to return the handle it was given.
- **It answers an async method's out-return struct at once**, with a local handle, and the caller's reply settles it later. Rung 8's async callbacks cover that path, and rung 9 covers a free that reaches the receiver before the reply.
- **It fails any other sync callback that takes a status**, with status 2, rather than throwing through the player.

No uniffi shape reaches what is left. Generated `--async` code has no sync methods, so only a hand-written table reaches the refusal, and the suite has no case for it.

So the receiver answers every blocking callback inside the Worker, and no Rust thread ever waits on the page. That is why rung 10 passes on a channel to napi, whose Rust threads call back into the Worker. A new channel must keep it.

## Closing a channel

Rung 13 closes a channel, so its cases need `channel`, and the direct players report it not applicable. A case closes a channel of its own, from `t.openChannel()`, with the sender's `close()`, and reads what the far end did through the run's shared channel. The rules a channel must keep:

- **After `close()`, every call rejects with `ChannelClosedError`, and none throws synchronously.** That covers constructors, clones, frees and async entries too. Generated code's free inside a finalizer goes through `uniffiIgnoreVoidResult`, which ignores a rejection by that name. A synchronous throw from a cleanup would be uncaught, and any other name logs an error for every finalizer after close.
- **Every call in flight at `close()` is rejected with `ChannelClosedError`**, frees and ordinary calls as well as async entries, and an async entry is cancelled in the far end, which drops its future. On async-napi both Workers share the library's counters, so the case sees the cancel; on async-wasm each Worker has its own instance, and the sender's unit tests pin the posted cancel instead.
- **Rust keeps whatever the page didn't free** until the far end ends. A closed channel answers no calls, so rung 13's cases take no leak check.
- **On node `@ubjs/worker` never hears a port close.** A node `MessagePort` emits `close`, but has no `closed` promise, the only thing `@ubjs/worker` listens for, so the hosts watch the Worker's `exit`, as above. Closing a node sender closes both ends, so a case's own Worker exits by itself soon after its `close()`, with code 0, which is no crash.

A new channel must keep all of this.

## Finishing on the fixtures

The ladder is the guide; the fixtures are the gate. Add the flavour to each fixture's `build_foreign_language_testcases!` in `fixtures/*/tests/test_bindings.rs`, and the player is done when they pass.

The ladder cannot promise that every fixture then passes. Fixtures also reach surface outside the table, and these gate it:

- **Async callbacks beyond rung 10.** Rung 10 covers an async callback method awaited from another thread, `String` only; the fixtures still cover the other result widths, and async callbacks awaited on the JS thread.
- **Several namespaces on one library.** The conformance crate has one namespace. `fixtures/ext-types` has four, and runs on every flavour.
- **jsi2's string helpers.** `runtimes/jsi/cpp/shim.cpp` installs `ubrn_uniffi_internal_fn_func_ffi__string_*`, which jsi2's generated code calls to convert strings. Every fixture with a string in its API gates them on Jsi2.
- **jsi2's finalization registry.** Rung 12 runs `globalThis.uniffi.createFinalizationRegistry` through generated code's selector. Its edge cases, BigInt edges, two registries, a cleanup that throws and the `TypeError`s, are gated by `fixtures/coverall/tests/bindings/test_jsi2_finalization_registry.ts`.

When a ladder-passing player fails a fixture on a bug that a rule over the table could state, that rule belongs in the suite as a case.
