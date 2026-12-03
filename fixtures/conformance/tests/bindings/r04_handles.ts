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

defineCase({
  id: "r04.calls-take-effect-in-order",
  rule: "Calls sent without awaiting take effect in the order they were sent: a clone lands before the free sent after it.",
  profiles: ALL,
  needs: [],
  leakCheck: true,
  // Pins that the clone lands before the free. The in-flight count shows it,
  // given that the count is read after the free (the port keeps them in
  // order): it reads `before + 1` only if the clone landed first. The final
  // `live_counters()` reading `before` is what shows `get` consumed the
  // clone's reference.
  // It cannot pin a `get` overtaking the clone or the free; that would be a
  // use-after-free, which no counter observes reliably. uniffi's clone returns
  // the handle it was given, so every message carries the same `h`; the live
  // count, not the handle, shows the order. This mirrors generated `--async`
  // code, whose `clonePointer` fires the clone without awaiting it and relies
  // on the port's order. On the sync profile the order holds trivially. `get`
  // consumes the clone's reference and drops the object, so nothing is freed
  // afterwards: a free here would free a dropped object.
  async run(t) {
    const live = () => t.call<number>(fn("r04_live_counters"));
    const before = await live();
    const h = await t.call<bigint>(ctor(OBJ, "new"), 5);
    const [cloned, , inFlight, got] = await Promise.all([
      t.call<bigint>(cloneFn(OBJ), h),
      t.call(freeFn(OBJ), h),
      live(),
      t.call<number>(method(OBJ, "get"), h),
    ]);
    t.assert.assertEqual(cloned, h, "the clone's handle");
    t.assert.assertEqual(inFlight, before + 1, "in flight, after the clone");
    t.assert.assertEqual(got, 5);
    t.assert.assertEqual(await live(), before, "after get drops the object");
  },
});

runRung(4, host, TODO, { leakCounter: LEAK_COUNTER });
