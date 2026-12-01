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
fn run_rung(crate_name: &str, test_script: &str, filter: Option<&str>) -> Result<(), String> {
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

`run_conformance` reads the filter with `conformance::run_filtered`. A second entry, `try_run_conformance`, runs unfiltered and returns the failure rather than panicking, for the selftest.

A runner that does not use `tsx` calls `conformance::run_captured` and `conformance::check_conformance_run` itself, as jsi2's does. The wall clock is `UBRN_CONFORMANCE_TIMEOUT_SECS`, 300 seconds by default; when it runs out, the harness kills the process group and names the last case that started.

The rest of the wiring for a new flavour:

- a `Flavor` variant in `crates/ubrn_fixture_testing/src/lib.rs`, with its entries in `tsconfig_runtimes`;
- the flavour on each line of `build_conformance_testcases!` in `fixtures/conformance/tests/test_bindings.rs`;
- a module under `selftest` in the same file, which runs [`r00_selftest.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/r00_selftest.ts) and expects it to fail;
- a key in [`todo.ts`](https://github.com/jhugman/uniffi-bindgen-react-native/blob/main/fixtures/conformance/tests/bindings/todo.ts);
- a CI job, or a step in one.

Bindings generated for `wasm2` take any player through the `setNativeModule` that each `-ffi.ts` exports, so a player for another JavaScript host can start from those. A JSI player can start from `jsi2`'s bindings, with its own shim in place of `runtimes/jsi/cpp/shim.cpp`.

## The host module

Every rung script imports `host` from `@/generated/conformance-host`. It is a `ConformanceHost`, declared in `typescript/testing/conformance.ts`:

| Field | What it is |
| ----- | ---------- |
| `flavour` | The flavour's name, as in `todo.ts` and the summary |
| `profile` | `"sync"` for a player called directly |
| `capabilities` | What the player can do; see [Capabilities](#capabilities) |
| `filter` | The case-id prefixes to run, or `undefined` for all |
| `open()` | The registered player |
| `fresh()` | Optional: a new instance, for cases marked `isolate` |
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

A player declares two capabilities, or neither:

| Capability | Meaning | napi | wasm2 | jsi2 |
| ---------- | ------- | ---- | ----- | ---- |
| `threads` | Rust can call back into JavaScript from another thread | yes | no | yes |
| `unwind` | A Rust panic unwinds, so the call reports status 2 and the player stays usable | yes | no | yes |

A case lists what it `needs`. When the host lacks one, the case does not run and the output says it is not applicable. Some cases branch instead: `r03.panic` expects status 2 with `unwind` and a thrown `RuntimeError` without it.

Declare only what the player does. Declaring a capability it lacks turns a not-applicable case into a failure, and leaving out one it has hides cases from it.

A player without `unwind` should offer `fresh()`. A trap can leave an instance in a bad state, so a case marked `isolate` runs on a new instance where the host can make one.

## Climbing the ladder

Start by adding the flavour to `todo.ts` with an empty list:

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

Climb until the list is empty. Then run every rung unfiltered, so coverage is checked:

```sh
cargo test -p uniffi-fixture-conformance -- myplayer::
```

That pattern also selects `selftest::myplayer::a_failing_case_fails_the_run`.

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
| `problem:` | The run itself is wrong: a filter that matched nothing, no case ran, `no passing case called <export>`, `rung <n> owns no exports`, a todo entry that names no case, or, in rung 1, `no rung owns <export>`. |
| `coverage: not checked (<t> todo, <a> not applicable)` | An unfiltered run with a todo or not-applicable case, so coverage was skipped. |

The summary counts each case once: `passed`, `failed` (including `todo passed`), `todo` and `not applicable`. The rung fails if `failed` is non-zero or there is a problem.

The harness adds its own failures:

- `timed out after <n> s; last started: <id>`: the wall clock ran out. The case named is where it hung.
- `expected one summary line, found <n>`: the script never reported, or reported twice. Under the Hermes test-runner, two usually means `UBRN_TEST_RUNNER_ITERATIONS=1` was not set.
- `exited with <status>; <summary>`: the rung failed, and this is its summary.
- `exited with <status>, but <summary>`: the script exited cleanly although its summary counts a failure, so the host lost the runner's failure.

A single case also has its own timeout, 10 seconds, after which it fails with `timed out after 10000 ms`.

## Finishing on the fixtures

The ladder is the guide; the fixtures are the gate. Add the flavour to each fixture's `build_foreign_language_testcases!` in `fixtures/*/tests/test_bindings.rs`, and the player is done when they pass.

The ladder cannot promise that every fixture then passes. Fixtures also reach surface outside the table, and these gate it:

- **Several namespaces on one library.** The conformance crate has one namespace. `fixtures/ext-types` has four, and runs on every flavour.
- **jsi2's string helpers.** `runtimes/jsi/cpp/shim.cpp` installs `ubrn_uniffi_internal_fn_func_ffi__string_*`, which jsi2's generated code calls to convert strings. Every fixture with a string in its API gates them on Jsi2.
- **jsi2's finalization registry.** `globalThis.uniffi.createFinalizationRegistry` is gated by `fixtures/coverall/tests/bindings/test_jsi2_finalization_registry.ts`.

When a ladder-passing player fails a fixture on a bug that a rule over the table could state, that rule belongs in the suite as a case.
