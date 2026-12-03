/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
import type {
  AsyncPlayer,
  JsValueOf,
  ModuleDefinitions,
  PlayerBuffers,
  RegisteredPlayer,
} from "@ubjs/core";

export type { AsyncPlayer, JsValueOf, RegisteredPlayer };

// A type alias, not an interface: only an alias gets an implicit index
// signature, which a Sender needs to satisfy setNativeModule's Record.
export type SenderControl = PlayerBuffers & {
  close(): void;
};

export type Sender<D extends ModuleDefinitions> = AsyncPlayer<D> &
  SenderControl;

export interface Receiver {
  close(): void;
}

export class ChannelClosedError extends Error {
  constructor(message = "worker: the channel is closed") {
    super(message);
    this.name = "ChannelClosedError";
  }
}
