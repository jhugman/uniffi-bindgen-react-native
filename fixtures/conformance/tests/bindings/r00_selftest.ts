/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// The selftest's script: its only case fails, so its run must fail. If this
// script's run ever passes, a failing rung would pass too.
import { defineCase, runRung } from "@/conformance";
import { host } from "@/generated/conformance-host";
import { LEAK_COUNTER } from "./support";
import { TODO } from "./todo";

defineCase({
  id: "r00.always-fails",
  rule: "Fails on purpose, to prove a failure fails the run",
  profiles: ["sync", "async"],
  needs: [],
  async run(t) {
    t.assert.fail("this case always fails");
  },
});

runRung(0, host, TODO, { leakCounter: LEAK_COUNTER });
