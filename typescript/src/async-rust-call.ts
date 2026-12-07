/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
import { UniffiInternalError } from "./errors.ts";
import { type UniffiByteArray } from "./ffi-types.ts";
import { UniffiHandleMap, type UniffiHandle } from "./handle-map.ts";
import {
  type UniffiErrorHandler,
  type UniffiRustCallStatus,
  UniffiRustCaller,
  uniffiIgnoreVoidResult,
} from "./rust-call.ts";

const UNIFFI_RUST_FUTURE_POLL_READY = 0;
const UNIFFI_RUST_FUTURE_POLL_MAYBE_READY = 1;

// The UniffiRustFutureContinuationCallback is generated in the {{ namespace }}-ffi.ts file,
// when iterating over `ci.ffi_definitions()`.
//
// In binding generators for other languages, we would use that; however, in this binding, we've
// separated out the runtime from the generated files.
//
// We check if this is the same as the generated type in the {{ namespace }}-ffi.ts file.
// If a compile time error happens in that file, then uniffi-core has changed the way
// it is calling callbacks and this file will need to be changed.
export type UniffiRustFutureContinuationCallback = (
  handle: UniffiHandle,
  pollResult: number,
) => void;

type PollFunc = (
  rustFuture: bigint,
  cb: UniffiRustFutureContinuationCallback,
  handle: UniffiHandle,
) => void | Promise<void>;

export interface UniffiRustFutureFns<F, S extends UniffiRustCallStatus> {
  poll: PollFunc;
  cancel: (rustFuture: bigint) => void | Promise<void>;
  complete: (rustFuture: bigint, status: S) => F | Promise<F>;
  free: (rustFuture: bigint) => void | Promise<void>;
}

/**
 * This method calls an asynchronous method on the Rust side.
 *
 * It manages the impedence mismatch between JS promises and Rust futures.
 *
 * @param rustFutureFunc calls the Rust client side code. Uniffi machinery gives back
 *  a handle to the Rust future.
 * @param pollFunc is then called periodically. This sends a JS callback, and the RustFuture handle
 *  to Rust. In practice, this poll is implemented as a Promise, which the callback resolves.
 * @param cancelFunc is currently unexposed to client code.
 * @param completeFunc once the Rust future polls as complete, the completeFunc is called to get
 *  the result and any errors that were encountered.
 * @param freeFunc is finally called with the Rust future handle to drop the now complete Rust
 *  future.
 *
 * The poll loop runs here, behind the same call site as a player that runs it
 * itself.
 */
export function uniffiRustCallAsync<F, S extends UniffiRustCallStatus, T>(
  rustCaller: UniffiRustCaller<S>,
  rustFutureFunc: () => bigint | Promise<bigint>,
  pollFunc: PollFunc,
  cancelFunc: (rustFuture: bigint) => void | Promise<void>,
  completeFunc: (rustFuture: bigint, status: S) => F | Promise<F>,
  freeFunc: (rustFuture: bigint) => void | Promise<void>,
  liftFunc: (lower: F) => T,
  liftString: (bytes: UniffiByteArray) => string,
  asyncOpts?: { signal: AbortSignal },
  errorHandler?: UniffiErrorHandler,
): Promise<T> {
  return uniffiRustCallAsyncEntry(
    rustCaller,
    // A player over a port answers with a promise; a local one with the handle.
    async (status, signal) =>
      uniffiDriveRustFuture(
        await rustFutureFunc(),
        {
          poll: pollFunc,
          cancel: cancelFunc,
          complete: completeFunc,
          free: freeFunc,
        },
        status,
        signal,
      ),
    liftFunc,
    liftString,
    asyncOpts,
    errorHandler,
  );
}

/**
 * The call site for a player that runs the poll loop itself: one awaited
 * entry, then lift. The pre-abort check and the status-to-throw stay here.
 */
export async function uniffiRustCallAsyncEntry<
  F,
  S extends UniffiRustCallStatus,
  T,
>(
  rustCaller: UniffiRustCaller<S>,
  entry: (status: S, signal: AbortSignal | undefined) => F | Promise<F>,
  liftFunc: (lower: F) => T,
  liftString: (bytes: UniffiByteArray) => string,
  asyncOpts?: { signal: AbortSignal },
  errorHandler?: UniffiErrorHandler,
): Promise<T> {
  // The entry cannot see a signal that was aborted before the call. Not
  // `signal.throwIfAborted()`: the polyfill used in testing lacks it.
  if (asyncOpts?.signal.aborted === true) {
    return Promise.reject(new UniffiInternalError.AbortError());
  }
  return liftFunc(
    await rustCaller.makeRustCallAsync(
      (status) => {
        const result: any = entry(status, asyncOpts?.signal);
        // A player that predates async entries starts the future and
        // returns its handle, which must not be lifted as the value.
        if (!(result && typeof result.then === "function")) {
          throw new UniffiInternalError.IncompatiblePlayer();
        }
        return result as Promise<F>;
      },
      liftString,
      errorHandler,
    ),
  );
}

/**
 * A player's async function as one entry, `(...args, status, signal) =>
 * Promise`: `start` takes the first `argCount` arguments and returns the
 * future, which is then driven by `uniffiDriveRustFuture`.
 *
 * `start` runs before any await, because a player's lowered arguments may
 * alias its memory until the call returns. So a throwing `start` throws out
 * of the entry rather than rejecting.
 */
export function uniffiAsyncEntry<F, S extends UniffiRustCallStatus>(
  argCount: number,
  start: (...args: any[]) => bigint,
  fns: UniffiRustFutureFns<F, S>,
): (...args: any[]) => Promise<F> {
  return function asyncEntry(...args: any[]): Promise<F> {
    const status = args[argCount] as S;
    const signal = args[argCount + 1] as AbortSignal | undefined;
    const rustFuture = start(...args.slice(0, argCount));
    return uniffiDriveRustFuture(rustFuture, fns, status, signal);
  };
}

/**
 * Polls an already-started future to READY, completes it into `status` and
 * frees it. Never throws on a non-zero status: the caller reads it.
 */
export async function uniffiDriveRustFuture<F, S extends UniffiRustCallStatus>(
  rustFuture: bigint,
  fns: UniffiRustFutureFns<F, S>,
  status: S,
  signal?: AbortSignal,
): Promise<F> {
  // Without a signal nothing can abort the call, so it needs no closure.
  const abortFunc = signal && createAbortFunction(rustFuture, fns.cancel);
  // Only a listener that was added is removed, so a signal that refuses one
  // still reaches the free.
  let listening = false;

  // Keep the Node.js event loop alive while polling the Rust future.
  // The napi runtime's callback TSFNs are deliberately unref'd (so leaked TSFNs
  // don't prevent process exit). Without a ref'd handle here, the event loop may
  // exit before the callback fires — especially on Linux where event loop
  // draining is more aggressive than on macOS.
  // Only the Node.js / napi runtime needs this keep-alive. Browser and worker
  // runtimes also provide setTimeout, but WASM has its own event loop, and
  // Hermes/JSI may only have a timer polyfill.
  const nodeVersion = (
    globalThis as {
      process?: { versions?: { node?: string } };
    }
  ).process?.versions?.node;
  const keepAlive =
    nodeVersion !== undefined && typeof setTimeout === "function"
      ? setTimeout(() => {}, 2_147_483_647)
      : undefined;

  // We now poll the Rust future until it's ready.
  // The poll, complete and free methods are specialized by the FFIType of the return value.
  try {
    if (abortFunc) {
      signal?.addEventListener("abort", abortFunc);
      listening = true;
    }
    // Events don't replay, so no listener catches an abort that landed before
    // the listener existed; the flag does. A throwing cancel is logged, and the
    // loop goes on to poll and free.
    if (signal?.aborted) {
      abortFunc?.();
    }

    let pollResult: number | undefined;
    do {
      // Calling poll with a callback that resolves the promise that pollRust
      // returns: pollRust makes the promise, uniffiFutureContinuationCallback resolves it.
      pollResult = await pollRust((handle) =>
        fns.poll(rustFuture, uniffiFutureContinuationCallback, handle),
      );
    } while (pollResult !== UNIFFI_RUST_FUTURE_POLL_READY);

    // Now it's ready, all we need to do is pick up the result (and error).
    return await fns.complete(rustFuture, status);
  } finally {
    if (keepAlive !== undefined) clearTimeout(keepAlive);
    // We remove the abortFunc now so we don't trigger a use-after-free
    // panic.
    if (listening && abortFunc) signal?.removeEventListener("abort", abortFunc);
    uniffiIgnoreFailure(() => fns.free(rustFuture), "rust future free");
  }
}

// Cancel and free must not throw out of the loop: a throw from an abort
// listener is uncaught, and one from a `finally` replaces the call's outcome.
function uniffiIgnoreFailure(
  func: () => void | Promise<void>,
  what: string,
): void {
  try {
    uniffiIgnoreVoidResult(func(), what);
  } catch (e) {
    console.error(`${what} failed`, e);
  }
}

// The resolver handle map contains the resolvers from each of the pollRust promises.
type PromiseResolver<T> = (value: T) => void;
// One map per JS global, shared by every copy of this module loaded into it,
// so the CJS and ESM builds resolve and count the same futures. A copy from
// another release may have made it: bump the key's version if the map's
// `insert`, `remove` or `size` contract changes.
const UNIFFI_RUST_FUTURE_RESOLVER_MAP: UniffiHandleMap<
  PromiseResolver<number>
> = ((globalThis as any)[Symbol.for("@ubjs/core/rust-future-resolvers/v1")] ??=
  new UniffiHandleMap<PromiseResolver<number>>());

// pollRust makes a new promise, stores the resolver in the resolver map,
// then calls the pollFunc with the handle. A poll that throws or rejects (a
// player over a port that trapped) never fires the continuation, so it rejects.
async function pollRust(
  pollFunc: (handle: UniffiHandle) => void | Promise<void>,
): Promise<number> {
  return new Promise<number>((resolve, reject) => {
    const handle = UNIFFI_RUST_FUTURE_RESOLVER_MAP.insert(resolve);
    const fail = (e: unknown) => {
      UNIFFI_RUST_FUTURE_RESOLVER_MAP.remove(handle);
      reject(e);
    };
    try {
      const result = pollFunc(handle);
      if (result && typeof result.then === "function") {
        result.then(undefined, fail);
      }
    } catch (e) {
      fail(e);
    }
  });
}

function createAbortFunction(
  rustFuture: bigint,
  cancelFunc: (rustFuture: bigint) => void | Promise<void>,
): () => void {
  // We don't do anything other than call cancel.
  // This will cause pollFunc to come back with a POLL_READY,
  // then the makeRustCall will throw an AbortError.
  return () => {
    uniffiIgnoreFailure(() => cancelFunc(rustFuture), "rust future cancel");
  };
}

// Rust calls this callback, which resolves the promise returned by pollRust.
const uniffiFutureContinuationCallback: UniffiRustFutureContinuationCallback = (
  handle: UniffiHandle,
  pollResult: number,
) => {
  const resolve = UNIFFI_RUST_FUTURE_RESOLVER_MAP.remove(handle);
  // From https://github.com/mozilla/uniffi-rs/pull/1837/files#diff-8a28c9cf1245b4f714d406ea4044d68e1000099928eaca1afb504ccbc008fe9fR35-R37
  //
  // > WARNING: the call to [rust_future_poll] must be scheduled to happen soon after the callback is
  // > called, but not inside the callback itself.  If [rust_future_poll] is called inside the
  // > callback, some futures will deadlock and our scheduler code might as well.
  //
  // We avoid this by using UniffiCallInvoker::invokeNonBlocking for this callback.
  if (resolve) {
    resolve(pollResult);
  }
};

// For testing only.
export function uniffiRustFutureHandleCount(): number {
  return UNIFFI_RUST_FUTURE_RESOLVER_MAP.size;
}
