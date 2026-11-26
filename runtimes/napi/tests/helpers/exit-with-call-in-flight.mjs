/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// A worker starts an async call that a Rust thread wakes after the worker has exited, then the
// main thread waits past the wake and prints SURVIVED. Run as a script by async_unload.test.mjs.
import { Worker, isMainThread } from "node:worker_threads";

import lib from "../../lib.js";
import { libPath } from "./lib-path.mjs";
import { asyncDefinitions } from "./test-lib-futures.mjs";

const { UniffiNativeModule } = lib;

if (!isMainThread) {
  const nm = UniffiNativeModule.open(libPath("uniffi_napi_test_lib")).register(
    asyncDefinitions(),
  );
  const status = { code: 0 };
  nm.uniffi_test_fn_future_from_thread(1, 200, status, undefined);
  process.exit(0);
} else {
  const worker = new Worker(new URL(import.meta.url));
  await new Promise((resolve) => worker.on("exit", resolve));
  await new Promise((resolve) => setTimeout(resolve, 400));
  console.log("SURVIVED");
}
