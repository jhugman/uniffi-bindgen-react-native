/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// The engine behind every conformance rung script. It runs under node and
// under Hermes (compiled to es5), so it avoids bigint literals, TextDecoder,
// `node:` imports and `instanceof` on Error subclasses.
import type { RegisteredPlayer } from "../src/player";
import { Asserts } from "./asserts";

export type Profile = "sync" | "async";
export type Capability = "threads" | "unwind";

/** The shape generated code's `UniffiFinalizationRegistry` has. */
export interface FinalizationRegistryLike<T> {
  register(target: object, heldValue: T, unregisterToken?: object): void;
  unregister(unregisterToken: object): boolean;
}

export interface ConformanceHost {
  flavour: string;
  profile: Profile;
  capabilities: readonly Capability[];
  /** Comma-separated case-id prefixes. */
  filter?: string;
  /** Never runs the generated initialize(). */
  open(): Promise<RegisteredPlayer>;
  /** A new instance, where the flavour can make one (wasm2, async-wasm). */
  fresh?(): Promise<RegisteredPlayer>;
  /**
   * Channel hosts only. A second channel, which one case may close. It must
   * register no vtable.
   */
  openChannel?(): Promise<RegisteredPlayer>;
  /** Ends every player this host opened, including fresh and opened ones. */
  close?(): void | Promise<void>;
  /**
   * Optional. A host whose engine has no `FinalizationRegistry` hands out what
   * its generated code would use.
   */
  finalizationRegistry?<T>(
    cleanup: (heldValue: T) => void,
  ): FinalizationRegistryLike<T>;
  /** Synchronous and flushed: the last `start:` line names a hang. */
  log(line: string): void;
}

/** A case a flavour is known to fail: why, and text its failure contains. */
export interface Todo {
  reason: string;
  failsWith: string;
}

/** flavour → case id → its known failure. */
export type TodoList = Readonly<Record<string, Readonly<Record<string, Todo>>>>;

export interface CallStatus {
  code: number;
  errorBuf?: Uint8Array;
}

export interface CaseContext {
  readonly profile: Profile;
  readonly assert: Asserts;
  has(c: Capability): boolean;
  names(): readonly string[];
  call<T = unknown>(name: string, ...args: unknown[]): Promise<T>;
  callStatus<T = unknown>(
    name: string,
    ...args: unknown[]
  ): Promise<{ value: T; status: CallStatus }>;
  callNoStatus<T = unknown>(name: string, ...args: unknown[]): Promise<T>;
  /**
   * Synchronous `callStatus`, for a callback that calls back into Rust and
   * must return before any promise could settle. Sync profile only.
   */
  callSync<T = unknown>(
    name: string,
    ...args: unknown[]
  ): { value: T; status: CallStatus };
  /**
   * Calls an async entry as `(...args, status, signal)` and returns at once,
   * so a case can hold calls in flight. The status is written by the time
   * `result` settles. On either profile.
   */
  startAsync<T = unknown>(
    name: string,
    args: unknown[],
    signal?: AbortSignal,
  ): { result: Promise<T>; status: CallStatus };
  callAsync<T = unknown>(
    name: string,
    args: unknown[],
    signal?: AbortSignal,
  ): Promise<{ value: T; status: CallStatus }>;
  /** Calls `initFn(vtable)` the first time per player and init function. */
  registerOnce(initFn: string, vtable: object): Promise<void>;
  alloc: (n: number) => Uint8Array;
  free: (view: Uint8Array) => void;
  /** One forced collection, then one macrotask. */
  collect(): Promise<void>;
  /** The host's registry if it has one, else the engine's. */
  finalizationRegistry<T>(
    cleanup: (heldValue: T) => void,
  ): FinalizationRegistryLike<T>;
  /**
   * Calls the player at once and returns without awaiting, for a cleanup,
   * which must issue a free as generated code does: at once on the sync
   * profile, unawaited on the async profile. A synchronous throw propagates.
   */
  fire<T = unknown>(
    name: string,
    ...args: unknown[]
  ): Promise<{ value: T; status: CallStatus }>;
  rejects(
    guard: (e: any) => boolean,
    fn: () => Promise<unknown>,
  ): Promise<void>;
  /**
   * A channel of the case's own, opened under the case's timeout. Its calls
   * count for coverage.
   */
  openChannel(): Promise<ChannelContext>;
}

/** A case's own channel, which the case may close. */
export interface ChannelContext extends CaseContext {
  close(): Promise<void>;
}

export interface Case {
  id: string;
  rule: string;
  profiles: readonly Profile[];
  needs: readonly Capability[];
  leakCheck?: boolean;
  expectLeak?: boolean;
  isolate?: boolean;
  run(t: CaseContext): Promise<void>;
}

export interface RungOptions {
  leakCounter: string;
  /** Default 10000. */
  caseTimeoutMs?: number;
}

export type Outcome =
  | "pass"
  | "fail"
  | "todo"
  | "todo-passed"
  | "not-applicable";

export interface CaseResult {
  id: string;
  rule: string;
  outcome: Outcome;
  detail?: string;
}

export interface RungReport {
  flavour: string;
  rung: number;
  results: CaseResult[];
  problems: string[];
  failed: boolean;
  /**
   * False for a filtered run, one with a todo or not-applicable case, or one
   * that selected no cases.
   */
  coverageChecked: boolean;
}

const registered: Case[] = [];

export function defineCase(c: Case): void {
  registered.push(c);
}

export function ownerRung(fnName: string): number | undefined {
  if (
    fnName.indexOf("_checksum_") >= 0 ||
    /_uniffi_contract_version$/.test(fnName)
  ) {
    return 1;
  }
  const m =
    /_fn_(?:func|method|constructor|clone|free|init_callback_vtable)_r(\d\d)/i.exec(
      fnName,
    );
  return m ? parseInt(m[1], 10) : undefined;
}

// Hand-rolled because Hermes has no TextDecoder.
function utf8(bytes: Uint8Array): string {
  let out = "";
  let i = 0;
  while (i < bytes.length) {
    const b = bytes[i++];
    let cp: number;
    if (b < 0x80) {
      cp = b;
    } else if (b < 0xe0) {
      cp = ((b & 0x1f) << 6) | (bytes[i++] & 0x3f);
    } else if (b < 0xf0) {
      cp = ((b & 0x0f) << 12) | ((bytes[i++] & 0x3f) << 6);
      cp |= bytes[i++] & 0x3f;
    } else {
      cp = ((b & 0x07) << 18) | ((bytes[i++] & 0x3f) << 12);
      cp |= ((bytes[i++] & 0x3f) << 6) | (bytes[i++] & 0x3f);
    }
    if (cp > 0xffff) {
      cp -= 0x10000;
      out += String.fromCharCode(0xd800 + (cp >> 10), 0xdc00 + (cp & 0x3ff));
    } else {
      out += String.fromCharCode(cp);
    }
  }
  return out;
}

// By name and message only: under es5, Error subclasses lose their prototype.
function describe(e: any): string {
  if (e && typeof e.message === "string") {
    const name = typeof e.name === "string" ? e.name : "Error";
    return name === "Error" ? e.message : `${name}: ${e.message}`;
  }
  return String(e);
}

function isThenable(v: any): v is PromiseLike<unknown> {
  return (
    v !== null &&
    (typeof v === "object" || typeof v === "function") &&
    typeof v.then === "function"
  );
}

// One collection, then one macrotask so anything it queued gets to run. Never
// a wait-and-hope: a leak check that cannot collect would see nothing.
function collect(): Promise<void> {
  const g = globalThis as any;
  const gc =
    typeof g.__hermesGc === "function"
      ? g.__hermesGc
      : typeof g.gc === "function"
        ? g.gc
        : undefined;
  if (gc === undefined) {
    return Promise.reject(
      new Error("no way to force a collection (node needs --expose-gc)"),
    );
  }
  gc();
  return new Promise<void>((resolve) => setTimeout(resolve, 0));
}

// The timer is always cleared: a live 10 s timer would keep node running past
// the summary.
async function race<T>(
  run: () => T | PromiseLike<T>,
  ms: number,
  what: string,
): Promise<T> {
  let timer: any;
  try {
    return await Promise.race([
      new Promise<T>((resolve) => resolve(run())),
      new Promise<never>((_, reject) => {
        timer = setTimeout(
          () => reject(new Error(`timed out after ${ms} ms${what}`)),
          ms,
        );
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

// Every call to the player goes through here. `called` records the names a
// case reached, which count for coverage only if the case passes. It is
// synchronous because `callSync` needs a result before any promise settles.
function apply(
  player: RegisteredPlayer,
  name: string,
  args: unknown[],
  called?: Record<string, true>,
): any {
  const fn = player[name];
  if (typeof fn !== "function") {
    throw new Error(`player has no function ${name}`);
  }
  if (called) {
    called[name] = true;
  }
  return fn.apply(player, args);
}

function invokeSync(
  player: RegisteredPlayer,
  profile: Profile,
  name: string,
  args: unknown[],
  status: CallStatus | undefined,
  called?: Record<string, true>,
): any {
  const result = apply(
    player,
    name,
    status ? args.concat([status]) : args,
    called,
  );
  // By now the future is running with nobody to await it.
  if (profile === "sync" && isThenable(result)) {
    result.then(undefined, () => {});
    throw new Error(
      `sync function ${name} returned a thenable (an async entry needs callAsync)`,
    );
  }
  return result;
}

// An async entry is a thenable on both profiles. On jsi2 today this is where
// an async case fails, because its table lists the start export as a plain
// function.
function startAsync(
  player: RegisteredPlayer,
  name: string,
  args: unknown[],
  signal: AbortSignal | undefined,
  called: Record<string, true>,
): { result: Promise<any>; status: CallStatus } {
  const status: CallStatus = { code: 0 };
  const raw = apply(player, name, args.concat([status, signal]), called);
  if (!isThenable(raw)) {
    throw new Error(`async entry ${name} returned no thenable`);
  }
  const result = Promise.resolve(raw);
  // A case that fails before awaiting would otherwise leave a rejection that
  // node treats as fatal. The caller still sees it through `result`.
  result.then(undefined, () => {});
  return { result, status };
}

async function invoke(
  player: RegisteredPlayer,
  profile: Profile,
  name: string,
  args: unknown[],
  status: CallStatus | undefined,
  called?: Record<string, true>,
): Promise<any> {
  const result = invokeSync(player, profile, name, args, status, called);
  return profile === "async" ? await result : result;
}

// Hermes has no FinalizationRegistry, so a host there hands out generated
// code's stand-in.
function finalizationRegistry<T>(
  host: ConformanceHost,
  cleanup: (heldValue: T) => void,
): FinalizationRegistryLike<T> {
  return host.finalizationRegistry
    ? host.finalizationRegistry(cleanup)
    : new (globalThis as any).FinalizationRegistry(cleanup);
}

// A native library holds one vtable per trait, which a second registration
// would re-point. A host on a native library therefore hands out one player
// object and no `fresh`. Keyed by player so that a fresh player registers
// again.
const registrations = new WeakMap<object, Record<string, true>>();

function context(
  player: RegisteredPlayer,
  host: ConformanceHost,
  called: Record<string, true>,
  ms: number,
): CaseContext {
  const assert = new Asserts();
  const profile = host.profile;
  return {
    profile,
    assert,
    has: (c) => host.capabilities.indexOf(c) >= 0,
    names: () => Object.keys(player),
    async call(name: string, ...args: unknown[]) {
      const status: CallStatus = { code: 0 };
      const value = await invoke(player, profile, name, args, status, called);
      if (status.code !== 0) {
        const why =
          status.code === 2 && status.errorBuf
            ? `: ${utf8(status.errorBuf)}`
            : "";
        assert.fail(`${name}: status ${status.code}${why}`);
      }
      return value;
    },
    async callStatus(name: string, ...args: unknown[]) {
      const status: CallStatus = { code: 0 };
      const value = await invoke(player, profile, name, args, status, called);
      return { value, status };
    },
    callNoStatus: (name: string, ...args: unknown[]) =>
      invoke(player, profile, name, args, undefined, called),
    callSync(name: string, ...args: unknown[]) {
      if (profile !== "sync") {
        throw new Error("callSync needs the sync profile");
      }
      const status: CallStatus = { code: 0 };
      const value = invokeSync(player, profile, name, args, status, called);
      return { value, status };
    },
    startAsync: (name: string, args: unknown[], signal?: AbortSignal) =>
      startAsync(player, name, args, signal, called),
    async callAsync(name: string, args: unknown[], signal?: AbortSignal) {
      const started = startAsync(player, name, args, signal, called);
      return { value: await started.result, status: started.status };
    },
    async registerOnce(initFn: string, vtable: object) {
      let done = registrations.get(player);
      if (done === undefined) {
        done = {};
        registrations.set(player, done);
      }
      if (done[initFn]) {
        return;
      }
      await invoke(player, profile, initFn, [vtable], undefined, called);
      done[initFn] = true;
    },
    alloc: (n) => player.rustbuffer_alloc(n),
    free: (view) => player.rustbuffer_free(view),
    collect,
    finalizationRegistry: (cleanup) => finalizationRegistry(host, cleanup),
    fire(name: string, ...args: unknown[]) {
      const status: CallStatus = { code: 0 };
      const result = invokeSync(player, profile, name, args, status, called);
      const p = Promise.resolve(result).then((value) => ({ value, status }));
      // A case that fails before it handles `p` would otherwise leave a
      // rejection that node treats as fatal, losing the run's summary. The
      // caller still sees it through `p`.
      p.then(undefined, () => {});
      return p;
    },
    async rejects(guard, fn) {
      let error: any = undefined;
      let threw = false;
      try {
        await fn();
      } catch (e) {
        threw = true;
        error = e;
      }
      if (!threw) {
        assert.fail("expected a rejection, but none came");
      }
      assert.assertTrue(
        guard(error),
        () => `wrong rejection: ${describe(error)}`,
      );
    },
    async openChannel() {
      const open = host.openChannel;
      if (open === undefined) {
        throw new Error(`the ${host.flavour} host opens no channels`);
      }
      const channel = await race(
        () => open.call(host),
        ms,
        " opening a channel",
      );
      return channelContext(channel, host, called, ms);
    },
  };
}

function channelContext(
  player: RegisteredPlayer,
  host: ConformanceHost,
  called: Record<string, true>,
  ms: number,
): ChannelContext {
  return {
    ...context(player, host, called, ms),
    // On a native library it would re-point the trait's one vtable for every
    // channel.
    registerOnce: () =>
      Promise.reject(new Error("a case's own channel registers no vtable")),
    async close() {
      await player.close();
    },
  };
}

type Counts = { allocations: number; trampolines?: number };

async function counts(
  player: RegisteredPlayer,
  profile: Profile,
  leakCounter: string,
  ms: number,
): Promise<Counts> {
  await collect();
  // A counter read crosses to another thread on a channel host, and a dead
  // one never answers.
  return race(
    async () => {
      // The counter is an ordinary export, so it takes a RustCallStatus.
      const status: CallStatus = { code: 0 };
      const allocations = await invoke(
        player,
        profile,
        leakCounter,
        [],
        status,
      );
      if (status.code !== 0) {
        throw new Error(`${leakCounter}: status ${status.code}`);
      }
      const tc = player.$uniffiTrampolineCount;
      const trampolines =
        typeof tc === "function" ? await tc.call(player) : undefined;
      return {
        allocations: Number(allocations),
        trampolines:
          trampolines === undefined ? undefined : Number(trampolines),
      };
    },
    ms,
    ` reading ${leakCounter}`,
  );
}

// Throws with the reason the case failed; returns if it passed.
async function runOne(
  c: Case,
  player: RegisteredPlayer,
  host: ConformanceHost,
  options: RungOptions,
  called: Record<string, true>,
): Promise<void> {
  const ms = options.caseTimeoutMs ?? 10000;
  const run = () =>
    race(() => c.run(context(player, host, called, ms)), ms, "");
  await run();
  if (!c.leakCheck) {
    return;
  }
  const before = await counts(player, host.profile, options.leakCounter, ms);
  await run();
  const after = await counts(player, host.profile, options.leakCounter, ms);
  const leaks: string[] = [];
  const allocations = after.allocations - before.allocations;
  if (allocations !== 0) {
    leaks.push(`leaked ${allocations} allocations`);
  }
  if (before.trampolines !== undefined && after.trampolines !== undefined) {
    const grew = after.trampolines - before.trampolines;
    if (grew !== 0) {
      leaks.push(`trampolines grew by ${grew}`);
    }
  }
  if (c.expectLeak && leaks.length === 0) {
    throw new Error("the leak check did not see the deliberate leak");
  }
  if (!c.expectLeak && leaks.length > 0) {
    throw new Error(leaks.join("; "));
  }
}

function notApplicable(c: Case, host: ConformanceHost): string | undefined {
  if (c.profiles.indexOf(host.profile) < 0) {
    return `profile ${c.profiles.join(", ")}`;
  }
  const missing = c.needs.filter((n) => host.capabilities.indexOf(n) < 0);
  return missing.length > 0 ? `needs ${missing.join(", ")}` : undefined;
}

// A todo hides only the failure it names, so a todo case that breaks some
// other way still fails the rung.
function judge(
  c: Case,
  failure: string | undefined,
  todos: Readonly<Record<string, Todo>>,
  flavour: string,
): CaseResult {
  const todo = Object.prototype.hasOwnProperty.call(todos, c.id)
    ? todos[c.id]
    : undefined;
  const result: CaseResult = { id: c.id, rule: c.rule, outcome: "pass" };
  if (failure === undefined) {
    if (todo) {
      result.outcome = "todo-passed";
      result.detail = `remove ${c.id} from todo.${flavour}`;
    }
  } else if (todo && failure.indexOf(todo.failsWith) >= 0) {
    result.outcome = "todo";
    result.detail = `${failure} (todo: ${todo.reason})`;
  } else {
    result.outcome = "fail";
    result.detail = todo
      ? `${failure} (todo expects: ${todo.failsWith})`
      : failure;
  }
  return result;
}

// An entry whose case was renamed or removed would otherwise stay listed for
// ever. A rung checks every flavour's entries in its own `rNN.` namespace.
function staleTodos(
  rung: number,
  cases: readonly Case[],
  todo: TodoList,
): string[] {
  const prefix = `r${rung < 10 ? "0" : ""}${rung}.`;
  const stale: string[] = [];
  Object.keys(todo).forEach((flavour) =>
    Object.keys(todo[flavour])
      .filter(
        (id) => id.indexOf(prefix) === 0 && !cases.some((c) => c.id === id),
      )
      .forEach((id) =>
        stale.push(
          `todo.${flavour} names ${id}, which is no case of rung ${rung}`,
        ),
      ),
  );
  return stale;
}

function filterPrefixes(host: ConformanceHost): string[] {
  return (host.filter ?? "")
    .split(",")
    .map((p) => p.trim())
    .filter((p) => p.length > 0);
}

// A close that throws, rejects or hangs is a problem rather than an error: a
// Worker left alive fails the rung without hiding the cases' results.
async function closeHost(
  host: ConformanceHost,
  ms: number,
): Promise<string | undefined> {
  const close = host.close;
  if (close === undefined) {
    return undefined;
  }
  try {
    await race(() => close.call(host), ms, "");
  } catch (e) {
    const detail = describe(e);
    return detail.indexOf("timed out after ") === 0
      ? `close ${detail}`
      : `close failed: ${detail}`;
  }
  return undefined;
}

export async function runCases(
  rung: number,
  host: ConformanceHost,
  cases: readonly Case[],
  todo: TodoList,
  options: RungOptions,
): Promise<RungReport> {
  const prefixes = filterPrefixes(host);
  const selected = cases.filter(
    (c) => prefixes.length === 0 || prefixes.some((p) => c.id.indexOf(p) === 0),
  );
  const todos = todo[host.flavour] ?? {};
  const ms = options.caseTimeoutMs ?? 10000;
  const covered: Record<string, true> = {};
  const results: CaseResult[] = [];
  const problems: string[] = [];
  let shared!: RegisteredPlayer;

  try {
    shared = await race(() => host.open(), ms, " opening the player");
    for (const c of selected) {
      const na = notApplicable(c, host);
      if (na !== undefined) {
        results.push({
          id: c.id,
          rule: c.rule,
          outcome: "not-applicable",
          detail: na,
        });
        continue;
      }
      host.log(`start: ${c.id}`);
      const called: Record<string, true> = {};
      let failure: string | undefined;
      try {
        const fresh = c.isolate ? host.fresh : undefined;
        const player = fresh
          ? await race(() => fresh.call(host), ms, " opening the player")
          : shared;
        await runOne(c, player, host, options, called);
      } catch (e) {
        failure = describe(e);
      }
      if (failure === undefined) {
        Object.keys(called).forEach((n) => (covered[n] = true));
      }
      results.push(judge(c, failure, todos, host.flavour));
    }
  } finally {
    // A close problem after a failed open has no report to land in; that is
    // fine, as the open error already fails the run.
    const problem = await closeHost(host, ms);
    if (problem !== undefined) {
      problems.push(problem);
    }
  }

  if (prefixes.length > 0 && selected.length === 0) {
    problems.push(`filter "${host.filter}" matched no cases`);
  } else if (selected.length === 0) {
    problems.push("no cases ran");
  }
  staleTodos(rung, cases, todo).forEach((p) => problems.push(p));
  // A todo or not-applicable case may be an export's only caller, and every
  // rung script runs on every flavour, so such a rung cannot cover its exports.
  const coverageChecked =
    prefixes.length === 0 &&
    selected.length > 0 &&
    count(results, "pass", "fail") === results.length;
  if (coverageChecked) {
    const names = Object.keys(shared);
    const owned = names.filter((n) => ownerRung(n) === rung);
    // A rung whose exports are misnamed would otherwise check nothing. Rung 0
    // is the selftest's, which owns none.
    if (rung >= 1 && owned.length === 0) {
      problems.push(`rung ${rung} owns no exports`);
    }
    owned
      .filter((n) => !covered[n])
      .forEach((n) => problems.push(`no passing case called ${n}`));
    // An export no rung owns escapes every coverage check, so one rung (the
    // first, since every flavour runs it) names them all. Harness exports
    // serve the runner, and `_internal_fn_` names are the player's own
    // helpers (jsi2's string conversions), not the crate's.
    if (rung === 1) {
      names
        .filter(
          (n) =>
            n.indexOf("_fn_") >= 0 &&
            n.indexOf("_fn_func_harness_") < 0 &&
            n.indexOf("_internal_fn_") < 0 &&
            ownerRung(n) === undefined,
        )
        .forEach((n) => problems.push(`no rung owns ${n}`));
    }
  }
  const failed =
    problems.length > 0 ||
    results.some((r) => r.outcome === "fail" || r.outcome === "todo-passed");
  return {
    flavour: host.flavour,
    rung,
    results,
    problems,
    failed,
    coverageChecked,
  };
}

function count(results: CaseResult[], ...outcomes: Outcome[]): number {
  return results.filter((r) => outcomes.indexOf(r.outcome) >= 0).length;
}

// The caller fails a run whose output does not hold exactly one line starting
// `conformance: `, so only the summary may start that way.
function print(host: ConformanceHost, report: RungReport): void {
  report.results
    .filter((r) => r.outcome !== "pass")
    .forEach((r) =>
      host.log(
        `${r.outcome.replace("-", " ")}: ${r.id} (${r.rule}): ${r.detail ?? ""}`,
      ),
    );
  report.problems.forEach((p) => host.log(`problem: ${p}`));
  const r = report.results;
  const na = count(r, "not-applicable");
  if (!report.coverageChecked && filterPrefixes(host).length === 0) {
    const todos = count(r, "todo", "todo-passed");
    host.log(`coverage: not checked (${todos} todo, ${na} not applicable)`);
  }
  host.log(
    `conformance: ${report.flavour} rung ${report.rung}: ` +
      `${count(r, "pass")} passed, ` +
      `${count(r, "fail", "todo-passed")} failed, ` +
      `${count(r, "todo")} todo, ` +
      `${na} not applicable`,
  );
}

// A thrown timer callback fails both node and the Hermes test-runner; a
// rejected promise can be dropped without a trace.
export function runRung(
  rung: number,
  host: ConformanceHost,
  todo: TodoList,
  options: RungOptions,
): void {
  const fail = () =>
    setTimeout(() => {
      throw new Error(`conformance: ${host.flavour} rung ${rung} failed`);
    }, 0);
  const body = async () => {
    const report = await runCases(rung, host, registered, todo, options);
    print(host, report);
    if (report.failed) {
      fail();
    }
  };
  body().then(undefined, (e) => {
    host.log(`problem: unexpected error: ${describe(e)}`);
    fail();
  });
}
