/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// To run:
//   cargo test -p uniffi-fixture-rename -- jsi::
//   cargo test -p uniffi-fixture-rename -- napi::
//   cargo test -p uniffi-fixture-rename -- jsi2::

import { test } from "@/asserts";
import {
  CounterFnFreeHandle,
  RenamedCounter,
  makeCounter,
  makeCounterFnFreeHandle,
} from "@/generated/uniffi_fixture_rename";

test("A renamed object can be constructed", (t) => {
  const counter = new RenamedCounter(1);
  t.assertEqual(counter.increment(), 2);
  t.assertEqual(counter.count(), 2);
});

test("A function can return a renamed object", (t) => {
  const counter = makeCounter(5);
  t.assertEqual(counter.increment(), 6);
});

test("A method can return a renamed object", (t) => {
  const counter = new RenamedCounter(7);
  const copy = counter.copy();
  copy.increment();
  t.assertEqual(copy.count(), 8);
  t.assertEqual(counter.count(), 7);
});

test("An object whose name contains _fn_free_ can be constructed and returned", (t) => {
  t.assertEqual(new CounterFnFreeHandle(3).count(), 3);
  t.assertEqual(makeCounterFnFreeHandle(4).count(), 4);
});
