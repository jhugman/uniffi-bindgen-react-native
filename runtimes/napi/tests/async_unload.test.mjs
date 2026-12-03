/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// Unload settles async calls that are still in flight. An env torn down with one in flight
// drops it unsettled, and the process survives.
import { test } from "node:test";
import assert from "node:assert";
import { spawn } from "node:child_process";
import { join } from "node:path";
import lib from "../lib.js";
const { UniffiNativeModule } = lib;
import { libPath } from "./helpers/lib-path.mjs";
import { asyncDefinitions } from "./helpers/test-lib-futures.mjs";

const LIB = libPath("uniffi_napi_test_lib");

// Each test opens its own instance: unload ends it.
const open = () => {
  const instance = UniffiNativeModule.open(LIB);
  return { instance, nm: instance.register(asyncDefinitions()) };
};

// A child process, because a regression parks a thread inside native code where
// `worker.terminate()` and `process.exit()` never return, which would wedge the suite.
async function runScript(name) {
  const script = join(import.meta.dirname, "helpers", name);
  const child = spawn(process.execPath, [script], {
    stdio: ["ignore", "pipe", "inherit"],
  });
  let out = "";
  child.stdout.on("data", (chunk) => {
    out += String(chunk);
  });
  const exitCode = await new Promise((resolve) => {
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      resolve(null);
    }, 30_000);
    child.on("close", (code) => {
      clearTimeout(timer);
      resolve(code);
    });
  });
  return { out, exitCode };
}

test("unload rejects a call in flight", async () => {
  const { instance, nm } = open();
  const p = nm.uniffi_test_fn_future_parked({ code: 0 }, undefined);
  instance.unload();
  await assert.rejects(p, /unloaded/);
});

test("unload straight after a ready call rejects it once", async () => {
  const { instance, nm } = open();
  // The call's task is queued, not yet run, when unload abandons it.
  const p = nm.uniffi_test_fn_future_u32(7, { code: 0 }, undefined);
  instance.unload();
  await assert.rejects(p, /unloaded/);
});

test("unload with force rejects a call in flight without calling into the closed library", async () => {
  const { instance, nm } = open();
  const p = nm.uniffi_test_fn_future_parked({ code: 0 }, undefined);
  instance.unload({ force: true });
  await assert.rejects(p, /unloaded/);
});

test("a worker torn down with a call in flight leaves the process running", async () => {
  const { out, exitCode } = await runScript("exit-with-call-in-flight.mjs");
  assert.strictEqual(exitCode, 0, "the child did not exit on its own");
  assert.match(out, /^SURVIVED$/m);
});
