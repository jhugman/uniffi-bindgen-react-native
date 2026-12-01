/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
// A body on the player thread parked in a JS callback when its runtime dies off
// the JS thread, as React Native on Android destroys it. The case itself, and
// what it does not cover, is in parked_player_thread_case.ts.
//
// To run:
//   cargo test -p uniffi-fixture-reload-safety -- jsi2::test_reload_parked_player_thread_off_thread
import { parkedPlayerThreadCase } from "./parked_player_thread_case";

parkedPlayerThreadCase({ tearDownOffThread: true });
