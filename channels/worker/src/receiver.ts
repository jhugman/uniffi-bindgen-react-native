/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
import {
  CALL_UNEXPECTED_ERROR,
  UniffiInternalError,
  type ModuleDefinitions,
  type UniffiRustCallStatus,
} from "@ubjs/core";
import {
  onPortClosed,
  type ChannelListener,
  type ChannelPort,
} from "./port.js";
import {
  isChannelMessage,
  toWireError,
  type ChannelMessage,
  type CallbackReturnMessage,
} from "./messages.js";
import {
  compilePlan,
  type CallbackLifetime,
  type CallbackPlan,
  type FunctionPlan,
  type ModulePlan,
  type ValuePlan,
} from "./plan.js";
import { CallbackRegistry, ForwarderCache } from "./registry.js";
import {
  marshalIn,
  marshalOut,
  wholeBuffer,
  type MarshalContext,
} from "./marshal.js";
import type { Receiver, RegisteredPlayer } from "./types.js";

type Settle = (msg: CallbackReturnMessage) => void;

interface DroppedClient {
  handle: bigint;
  free: (h: bigint) => void;
}

const NOTHING_TO_FREE: DroppedClient = { handle: 0n, free: () => {} };

export class ReceiverCore {
  private registry = new CallbackRegistry();
  private forwarders = new ForwarderCache();
  private pendingCallbacks = new Map<number, Settle>();
  // The signal handed to each async entry still running, by call id.
  private inflight = new Map<number, AbortController>();
  private nextId = 1;
  private nextLocalHandle = 1n;
  private dropped = new Map<bigint, DroppedClient>();
  private freeRequested = new Set<bigint>();
  readonly refcounts = new Map<string, Map<bigint, number>>();
  private returnCtx: MarshalContext;
  private callbackCtx: MarshalContext;
  private listener: ChannelListener;
  private closed = false;

  // One function object for every async method's dropped-struct: wasm2
  // installs a permanent table slot per distinct closure.
  private localFree = (h: bigint): void => {
    const client = this.dropped.get(h);
    if (client) {
      this.dropped.delete(h);
      client.free(client.handle);
    } else {
      this.freeRequested.add(h);
    }
  };

  constructor(
    private plan: ModulePlan,
    private player: RegisteredPlayer,
    private port: ChannelPort,
  ) {
    const shared = {
      registry: this.registry,
      forwarders: this.forwarders,
      callbacks: plan.callbacks,
      makeForwarder: (id: number, p: CallbackPlan, l: CallbackLifetime) =>
        this.makeForwarder(id, p, l),
    };
    // Views the player returns from a synchronous call may alias the player's
    // memory (wasm's, or Rust's under napi) and are ours to free; an async
    // entry's result and the views the player passes into a callback are
    // JS-owned copies already.
    this.returnCtx = {
      ...shared,
      bufferOut: (v) => {
        const copy = new Uint8Array(v.byteLength);
        copy.set(v);
        player.rustbuffer_free(v);
        return copy;
      },
    };
    this.callbackCtx = { ...shared, bufferOut: wholeBuffer };
    this.listener = (ev) => this.onMessage(ev.data);
    port.addEventListener("message", this.listener);
    port.start?.();
    onPortClosed(port, () => this.close());
  }

  get registrySize(): number {
    return this.registry.size;
  }
  get forwarderCount(): number {
    return this.forwarders.size;
  }
  get droppedCount(): number {
    return this.dropped.size + this.freeRequested.size;
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.port.removeEventListener("message", this.listener);
    this.pendingCallbacks.clear();
    // No reply can be read once closed, so cancel each entry still running:
    // its driver then completes, frees the future and settles unposted.
    for (const controller of this.inflight.values()) controller.abort();
    this.inflight.clear();
    this.port.close?.();
  }

  private onMessage(data: unknown): void {
    if (!isChannelMessage(data)) {
      console.warn("worker: receiver dropped a malformed message", data);
      return;
    }
    switch (data.kind) {
      case "call":
        return this.onCall(data);
      case "callback":
        return void this.onCallback(data);
      case "callback-return": {
        const settle = this.pendingCallbacks.get(data.id);
        if (!settle) return;
        this.pendingCallbacks.delete(data.id);
        return settle(data);
      }
      case "release":
        return this.registry.release(data.cb);
      case "cancel":
        // A call that already settled has nothing left to abort.
        return this.inflight.get(data.id)?.abort();
      default:
        return;
    }
  }

  private onCall(msg: Extract<ChannelMessage, { kind: "call" }>): void {
    const id = msg.id;
    const plan = this.plan.functions.get(msg.fn);
    const isAsync = plan?.isAsync === true;
    try {
      if (!plan) throw new Error(`worker: unknown function "${msg.fn}"`);
      const args = plan.args.map((p, i) => this.inboundArg(p, msg.args[i]));
      let status: UniffiRustCallStatus | undefined;
      if (plan.hasRustCallStatus) {
        status = { code: 0 };
        args.push(status);
      }
      if (isAsync) {
        const controller = new AbortController();
        this.inflight.set(id, controller);
        args.push(controller.signal);
      }
      const raw: any = this.player[msg.fn](...args);
      // Wait only on a thenable, so a non-thenable result is posted without an extra tick.
      if (raw && typeof raw.then === "function") {
        raw.then(
          (v: unknown) =>
            this.settle(id, isAsync, () =>
              this.postReturn(id, plan, v, status),
            ),
          (e: unknown) => this.settle(id, isAsync, () => this.postError(id, e)),
        );
        return;
      }
      // A player that predates async entries starts the future and returns
      // its handle, which must not be posted as the value.
      if (isAsync) throw new UniffiInternalError.IncompatiblePlayer();
      this.settle(id, isAsync, () => this.postReturn(id, plan, raw, status));
    } catch (e) {
      this.settle(id, isAsync, () => this.postError(id, e));
    }
  }

  // Where a call's reply is posted: an async call leaves `inflight`, nothing
  // is posted after close, and a reply that cannot be marshalled or posted
  // goes back as an error instead.
  private settle(id: number, isAsync: boolean, post: () => void): void {
    if (isAsync) this.inflight.delete(id);
    if (this.closed) return;
    try {
      post();
    } catch (e) {
      this.postError(id, e);
    }
  }

  // An async entry writes the status as it settles, so it is read only here.
  private postReturn(
    id: number,
    plan: FunctionPlan,
    raw: unknown,
    status: UniffiRustCallStatus | undefined,
  ): void {
    const transfer: Transferable[] = [];
    // An async entry's RustBuffer result is already a JS-owned copy of exact
    // length, so it is transferred as it is.
    const ctx = plan.isAsync ? this.callbackCtx : this.returnCtx;
    const value =
      status && status.code !== 0
        ? undefined
        : marshalOut(plan.ret, raw, ctx, transfer);
    this.port.postMessage(
      { kind: "return", id, ok: true, value, status },
      transfer,
    );
  }

  private postError(id: number, e: unknown): void {
    this.port.postMessage({
      kind: "return",
      id,
      ok: false,
      error: toWireError(e),
    });
  }

  // Functions this receiver registered in its own CallbackRegistry (e.g. an
  // async vtable method's completion callback) are invoked by the client
  // posting one of these back to us; mirrors SenderCore.onCallback.
  private async onCallback(
    msg: Extract<ChannelMessage, { kind: "callback" }>,
  ): Promise<void> {
    const entry = this.registry.get(msg.cb);
    if (!entry) {
      this.port.postMessage({
        kind: "callback-return",
        id: msg.id,
        ok: false,
        error: { name: "Error", message: `unknown callback id ${msg.cb}` },
      });
      return;
    }
    const transfer: Transferable[] = [];
    try {
      const args = entry.plan.args.map((p, i) =>
        marshalIn(p, msg.args[i], this.callbackCtx),
      );
      // Await only a thenable, so a non-thenable result is posted without an extra tick.
      let result: any = entry.fn(...args);
      if (result && typeof result.then === "function") result = await result;
      // The port may have closed while the callback ran, and a closed port may throw.
      if (this.closed) return;
      const value = marshalOut(
        entry.plan.ret,
        result,
        this.callbackCtx,
        transfer,
      );
      this.port.postMessage(
        { kind: "callback-return", id: msg.id, ok: true, value },
        transfer,
      );
    } catch (e) {
      if (this.closed) return;
      this.port.postMessage({
        kind: "callback-return",
        id: msg.id,
        ok: false,
        error: toWireError(e),
      });
    }
  }

  private inboundArg(plan: ValuePlan, wire: unknown): unknown {
    const value = marshalIn(plan, wire, this.callbackCtx);
    if (plan.kind === "struct")
      this.refcountVtable(plan.name, value as Record<string, unknown>);
    return value;
  }

  // Rust calls clone/free synchronously and expects the same handle back;
  // only the last free needs to reach the client. Keyed by interface name
  // because every callback interface has its own UniffiHandleMap, so two
  // interfaces routinely reuse the same numeric handle.
  private refcountVtable(name: string, obj: Record<string, unknown>): void {
    const forwardFree = obj.uniffi_free;
    if (
      typeof forwardFree !== "function" ||
      typeof obj.uniffi_clone !== "function"
    )
      return;
    const refcounts = this.refcounts;
    obj.uniffi_clone = (h: bigint) => {
      let counts = refcounts.get(name);
      if (!counts) refcounts.set(name, (counts = new Map()));
      counts.set(h, (counts.get(h) ?? 1) + 1);
      return h;
    };
    obj.uniffi_free = (h: bigint) => {
      const counts = refcounts.get(name);
      const n = (counts?.get(h) ?? 1) - 1;
      if (counts && n > 0) {
        counts.set(h, n);
        return;
      }
      if (counts) {
        counts.delete(h);
        if (counts.size === 0) refcounts.delete(name);
      }
      (forwardFree as (h: bigint) => void)(h);
    };
  }

  private postCallback(
    id: number,
    plan: CallbackPlan,
    args: unknown[],
    settle: Settle,
  ): void {
    // Rust may still fire a forwarded callback once the port has closed, and
    // no reply could settle it.
    if (this.closed) return;
    const transfer: Transferable[] = [];
    const wire = plan.args.map((p, i) =>
      marshalOut(p, args[i], this.callbackCtx, transfer),
    );
    const reqId = this.nextId++;
    this.pendingCallbacks.set(reqId, settle);
    this.port.postMessage(
      { kind: "callback", id: reqId, cb: id, args: wire },
      transfer,
    );
  }

  private releaseIfInvocation(id: number, lifetime: CallbackLifetime): void {
    if (lifetime !== "invocation" || this.closed) return;
    this.forwarders.release(id);
    this.port.postMessage({ kind: "release", cb: id });
  }

  private makeForwarder(
    id: number,
    plan: CallbackPlan,
    lifetime: CallbackLifetime,
  ): Function {
    const logFailure: Settle = (m) => {
      if (!m.ok)
        console.error(
          `worker: callback "${plan.name}" failed on the client: ${m.error.name}: ${m.error.message}`,
        );
    };

    if (plan.retTag === "Void" && !plan.hasRustCallStatus) {
      return (...args: unknown[]) => {
        this.postCallback(id, plan, args, logFailure);
        this.releaseIfInvocation(id, lifetime);
      };
    }

    if (plan.outReturn && plan.retTag === "Struct" && !plan.hasRustCallStatus) {
      return (...args: unknown[]) => {
        const local = this.nextLocalHandle++;
        this.postCallback(id, plan, args, (m) => {
          logFailure(m);
          // Rust frees what it was handed whether or not the client replied.
          const client = m.ok
            ? (marshalIn(plan.ret, m.value, this.callbackCtx) as DroppedClient)
            : NOTHING_TO_FREE;
          this.dropped.set(local, client);
          if (this.freeRequested.delete(local)) this.localFree(local);
        });
        this.releaseIfInvocation(id, lifetime);
        return { handle: local, free: this.localFree };
      };
    }

    // Rust wants a value now, and a port can only answer later.
    const message =
      `worker: callback "${plan.name}" needs a synchronous reply, which a channel cannot give; ` +
      "make the method `async fn` in Rust";

    if (plan.hasRustCallStatus) {
      // Generated `--async` code never registers a sync method, so only a
      // hand-written definition lands here. Failing the call keeps the error
      // on Rust's side; a throw would unwind through the player instead.
      // wasm2 reads the failure from what this returns. napi passes a method
      // without an out-return its status as the last argument, and reads that.
      return (...args: unknown[]) => {
        this.releaseIfInvocation(id, lifetime);
        const failure = {
          code: CALL_UNEXPECTED_ERROR,
          errorBuf: new TextEncoder().encode(message),
        };
        const status = plan.outReturn ? undefined : args[plan.args.length];
        if (status !== null && typeof status === "object") {
          Object.assign(status, failure);
        }
        return failure;
      };
    }

    // No uniffi callback shape is both sync and status-less, so this is
    // unreachable from generated code; a throw is the only way to refuse.
    return () => {
      this.releaseIfInvocation(id, lifetime);
      throw new Error(message);
    };
  }
}

export function createReceiver(
  defs: ModuleDefinitions,
  player: RegisteredPlayer,
  port: ChannelPort,
): Receiver {
  const core = new ReceiverCore(compilePlan(defs), player, port);
  return { close: () => core.close() };
}
