/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Cases a flavour is known to fail, by case id, each with its reason and text
// its failure contains. A todo case that fails some other way, or passes,
// fails the rung, as does an entry that names no case, so this list cannot go
// stale.
import type { TodoList } from "@/conformance";

export const TODO: TodoList = {
  napi: {},
  wasm2: {},
  jsi2: {},
  "async-wasm": {},
  "async-napi": {},
  "async-jsi2": {},
};
