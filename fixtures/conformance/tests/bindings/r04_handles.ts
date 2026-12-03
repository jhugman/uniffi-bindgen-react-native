/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

// Rung 4: object handles. A method or argument consumes the handle it is
// given, so each case clones first, as generated code does.
import { defineCase, runRung } from "@/conformance";
import { host } from "@/generated/conformance-host";
import { cloneFn, ctor, fn, freeFn, LEAK_COUNTER, method } from "./support";
import { TODO } from "./todo";

const ALL = ["sync", "async"] as const;
const OBJ = "r04counter";

defineCase({
  id: "r04.method-consumes-handle",
  rule: "A constructor returns its object's handle as a bigint. A method consumes the handle it is passed, so the caller passes a clone and keeps its own. From `new(5)`, three `increment`s through clones return 6, 7, 8; then `free(h)`.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  async run(t) {
    const h = await t.call<bigint>(ctor(OBJ, "new"), 5);
    try {
      t.assert.assertEqual(typeof h, "bigint", "the handle's type");
      for (let want = 6; want <= 8; want++) {
        const h2 = await t.call<bigint>(cloneFn(OBJ), h);
        t.assert.assertEqual(await t.call(method(OBJ, "increment"), h2), want);
      }
    } finally {
      await t.call(freeFn(OBJ), h);
    }
  },
});

defineCase({
  id: "r04.handle-as-argument",
  rule: "An object passed to a function travels as a handle, consumed as a method's is. `counter_value(clone(h)) === 5`.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const h = await t.call<bigint>(ctor(OBJ, "new"), 5);
    try {
      const h2 = await t.call<bigint>(cloneFn(OBJ), h);
      t.assert.assertEqual(await t.call(fn("r04_counter_value"), h2), 5);
    } finally {
      await t.call(freeFn(OBJ), h);
    }
  },
});

defineCase({
  id: "r04.free-drops-object",
  rule: "Freeing the last handle drops the object, and freeing one handle leaves its clones usable. `live_counters()` is +1 after `new`, still +1 after a clone (the same object), and back only after both handles are freed.",
  profiles: ALL,
  needs: [],
  async run(t) {
    const live = () => t.call<number>(fn("r04_live_counters"));
    const before = await live();
    const h = await t.call<bigint>(ctor(OBJ, "new"), 5);
    const c = await t.call<bigint>(cloneFn(OBJ), h);
    try {
      t.assert.assertEqual((await live()) - before, 1, "after new and clone");
      await t.call(freeFn(OBJ), h);
      t.assert.assertEqual((await live()) - before, 1, "after the first free");
      const c2 = await t.call<bigint>(cloneFn(OBJ), c);
      t.assert.assertEqual(await t.call(method(OBJ, "get"), c2), 5, "get");
    } finally {
      await t.call(freeFn(OBJ), c);
    }
    t.assert.assertEqual(await live(), before, "after the last free");
  },
});

runRung(4, host, TODO, { leakCounter: LEAK_COUNTER });
