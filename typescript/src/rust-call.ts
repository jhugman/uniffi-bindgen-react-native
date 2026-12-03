/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
import { UniffiInternalError } from "./errors.ts";
import { type UniffiByteArray } from "./ffi-types.ts";

export const CALL_SUCCESS = 0;
export const CALL_ERROR = 1;
export const CALL_UNEXPECTED_ERROR = 2;
export const CALL_CANCELLED = 3;

type StringLifter = (bytes: UniffiByteArray) => string;
const emptyStringLifter = (bytes: UniffiByteArray) =>
  "An error occurred decoding a string";

export type UniffiRustCallStatus = {
  code: number;
  errorBuf?: UniffiByteArray;
};

/**
 * Drop the result of a call nothing is waiting on.
 *
 * A player that answers with promises answers even a void call with one; a
 * rejection (a closed channel, a failed call) has no other listener.
 */
export function uniffiIgnoreVoidResult(
  result: unknown,
  what: string,
  onFulfilled?: (value: any) => void,
): void {
  if (result && typeof (result as PromiseLike<unknown>).then === "function") {
    (result as Promise<any>).then(onFulfilled, (e: unknown) => {
      // A closed channel rejects every queued free; the page already knows it is gone.
      if ((e as { name?: unknown } | null)?.name === "ChannelClosedError") {
        return;
      }
      console.error(`${what} failed`, e);
    });
  }
}
export class UniffiRustCaller<Status extends UniffiRustCallStatus> {
  constructor(private statusConstructor: () => Status) {}

  rustCall<T>(
    caller: RustCallFn<Status, T>,
    liftString: StringLifter = emptyStringLifter,
  ): T {
    return this.makeRustCall(caller, liftString);
  }

  rustCallWithError<T>(
    errorHandler: UniffiErrorHandler,
    caller: RustCallFn<Status, T>,
    liftString: StringLifter = emptyStringLifter,
  ): T {
    return this.makeRustCall(caller, liftString, errorHandler);
  }

  createCallStatus(): Status {
    return this.statusConstructor();
  }

  createErrorStatus(code: number, errorBuf: UniffiByteArray): Status {
    const status = this.statusConstructor();
    status.code = code;
    status.errorBuf = errorBuf;
    return status;
  }

  makeRustCall<T>(
    caller: RustCallFn<Status, T>,
    liftString: StringLifter,
    errorHandler?: UniffiErrorHandler,
  ): T {
    const callStatus = this.statusConstructor();
    let returnedVal = caller(callStatus);
    uniffiCheckCallStatus(callStatus, liftString, errorHandler);
    return returnedVal;
  }

  // The async twins exist for players that answer with promises: the status
  // object is filled in when the reply lands, so it is checked after the
  // caller's promise resolves rather than after it returns.
  rustCallAsync<T>(
    caller: AsyncRustCallFn<Status, T>,
    liftString: StringLifter = emptyStringLifter,
  ): Promise<T> {
    return this.makeRustCallAsync(caller, liftString);
  }

  rustCallWithErrorAsync<T>(
    errorHandler: UniffiErrorHandler,
    caller: AsyncRustCallFn<Status, T>,
    liftString: StringLifter = emptyStringLifter,
  ): Promise<T> {
    return this.makeRustCallAsync(caller, liftString, errorHandler);
  }

  async makeRustCallAsync<T>(
    caller: AsyncRustCallFn<Status, T>,
    liftString: StringLifter,
    errorHandler?: UniffiErrorHandler,
  ): Promise<T> {
    const callStatus = this.statusConstructor();
    const returnedVal = await caller(callStatus);
    uniffiCheckCallStatus(callStatus, liftString, errorHandler);
    return returnedVal;
  }
}

function uniffiCreateCallStatus(): UniffiRustCallStatus {
  return { code: CALL_SUCCESS };
}

export type UniffiErrorHandler = (buffer: UniffiByteArray) => Error;
type RustCallFn<S, T> = (status: S) => T;
type AsyncRustCallFn<S, T> = (status: S) => T | Promise<T>;

function uniffiCheckCallStatus(
  callStatus: UniffiRustCallStatus,
  liftString: StringLifter,
  errorHandler?: UniffiErrorHandler,
) {
  switch (callStatus.code) {
    case CALL_SUCCESS:
      return;

    case CALL_ERROR: {
      const errorBuf = callStatus.errorBuf;
      if (errorBuf) {
        if (errorHandler) {
          throw errorHandler(errorBuf);
        }
      }
      throw new UniffiInternalError.UnexpectedRustCallError();
    }

    case CALL_UNEXPECTED_ERROR: {
      // When the rust code sees a panic, it tries to construct a RustBuffer
      // with the message.  But if that code panics, then it just sends back
      // an empty buffer.
      const errorBuf = callStatus.errorBuf;
      if (errorBuf) {
        if (errorBuf.byteLength > 0) {
          throw new UniffiInternalError.RustPanic(liftString(errorBuf));
        }
      }
      throw new UniffiInternalError.RustPanic("Rust panic");
    }

    case CALL_CANCELLED:
      // #RUST_TASK_CANCELLATION:
      //
      // This error code is expected when a Rust Future is cancelled or aborted, either
      // from the foreign side, or from within Rust itself.
      //
      // As of uniffi-rs v0.28.0, call cancellation is only checked for in the Swift bindings,
      // and uses an Unimplemeneted error.
      throw new UniffiInternalError.AbortError();

    default:
      throw new UniffiInternalError.UnexpectedRustCallStatusCode();
  }
}

/**
 * A member of any object, acting as a GC guard / destructor guard.
 *
 * The object has a destructor lambda, called when the GC collects the object.
 */
export type UniffiGcObject = {
  /**
   * Called by the `object.uniffiDestroy()` to disable the
   * action of the destructor guard.
   */
  markDestroyed(): void;
};
