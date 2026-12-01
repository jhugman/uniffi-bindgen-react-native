/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
import type { RegisteredPlayer } from "../src/player";
import { type Asserts, asyncTest } from "../testing/asserts";
import {
  AsyncMethods,
  type FutureResult,
  type ThreadJob,
  futureOk,
  holdParked,
  spinUntilFinished,
} from "../testing/conformance-support";
import {
  type Case,
  type CaseResult,
  type ConformanceHost,
  type RungReport,
  runCases,
} from "../testing/conformance";

const PREFIX = "uniffi_uniffi_conformance_fn_func_";
const OPTIONS = { leakCounter: "harness_live_allocations" };

// The crate's state, as the fake player's functions see it.
type Fake = { allocations: number; trampolines: number };

function fakePlayer(
  fake: Fake,
  extra: Record<string, (...args: any[]) => any> = {},
): RegisteredPlayer {
  const player: Record<string, (...args: any[]) => any> = {
    rustbuffer_alloc: (n: number) => new Uint8Array(n),
    rustbuffer_free: (_view: Uint8Array) => {},
    // Like the real export, it writes a RustCallStatus.
    harness_live_allocations: (status: { code: number }) => {
      status.code = 0;
      return fake.allocations;
    },
  };
  player[PREFIX + "r01_ok"] = (status: { code: number }) => 1;
  Object.keys(extra).forEach((k) => (player[k] = extra[k]));
  return player as RegisteredPlayer;
}

function fakeHost(
  player: RegisteredPlayer,
  more: Partial<ConformanceHost> = {},
): ConformanceHost & { lines: string[] } {
  const lines: string[] = [];
  return {
    flavour: "fake",
    profile: "sync",
    capabilities: [],
    open: () => Promise.resolve(player),
    log: (line: string) => lines.push(line),
    lines,
    ...more,
  };
}

function aCase(id: string, run: Case["run"], more: Partial<Case> = {}): Case {
  return {
    id,
    rule: `rule of ${id}`,
    profiles: ["sync", "async"],
    needs: [],
    run,
    ...more,
  };
}

function resultOf(report: RungReport, id: string): CaseResult {
  const found = report.results.filter((r) => r.id === id);
  if (found.length !== 1) {
    throw new Error(`expected one result for ${id}, found ${found.length}`);
  }
  return found[0];
}

asyncTest("a non-zero status fails call but not callStatus", async (t) => {
  const boom = [98, 111, 111, 109]; // "boom"
  const player = fakePlayer(
    { allocations: 0, trampolines: 0 },
    {
      [PREFIX + "r01_panics"]: (status: any) => {
        status.code = 2;
        status.errorBuf = new Uint8Array(boom);
      },
    },
  );
  const report = await runCases(
    1,
    fakeHost(player),
    [
      aCase("r01.call", async (c) => {
        await c.call(PREFIX + "r01_panics");
      }),
      aCase("r01.status", async (c) => {
        const { status } = await c.callStatus(PREFIX + "r01_panics");
        c.assert.assertEqual(status.code, 2);
        await c.call(PREFIX + "r01_ok");
      }),
      aCase("r01.missing", async (c) => {
        await c.call(PREFIX + "r01_absent");
      }),
    ],
    {},
    OPTIONS,
  );
  t.assertEqual(
    resultOf(report, "r01.call").detail,
    `${PREFIX}r01_panics: status 2: boom`,
  );
  t.assertEqual(resultOf(report, "r01.status").outcome, "pass");
  t.assertEqual(
    resultOf(report, "r01.missing").detail,
    `player has no function ${PREFIX}r01_absent`,
  );
  t.end();
});

asyncTest(
  "a todo is todo only for the failure it names; one that passes, or names no case, fails the rung",
  async (t) => {
    const host = fakeHost(fakePlayer({ allocations: 0, trampolines: 0 }));
    const cases = [
      aCase("r01.broken", async (c) => {
        await c.call(PREFIX + "r01_ok");
        c.assert.fail("still broken");
      }),
      aCase("r01.ok", async (c) => {
        await c.call(PREFIX + "r01_ok");
      }),
    ];
    const broken = (failsWith: string) => ({
      fake: { "r01.broken": { reason: "issue #1", failsWith } },
    });
    const stillTodo = await runCases(
      1,
      host,
      cases,
      broken("still broken"),
      OPTIONS,
    );
    t.assertEqual(resultOf(stillTodo, "r01.broken").outcome, "todo");
    t.assertFalse(stillTodo.failed, `problems: ${stillTodo.problems}`);

    const otherwise = await runCases(
      1,
      host,
      cases,
      broken("no thenable"),
      OPTIONS,
    );
    t.assertEqual(resultOf(otherwise, "r01.broken").outcome, "fail");
    t.assertTrue(otherwise.failed);

    const todoOk = {
      fake: { "r01.ok": { reason: "issue #2", failsWith: "anything" } },
    };
    const fixed = await runCases(1, host, [cases[1]], todoOk, OPTIONS);
    const result = resultOf(fixed, "r01.ok");
    t.assertEqual(result.outcome, "todo-passed");
    t.assertEqual(result.detail, "remove r01.ok from todo.fake");
    t.assertTrue(fixed.failed);

    // Each rung checks only its own namespace.
    const gone = { other: { "r01.gone": { reason: "", failsWith: "" } } };
    const elsewhere = { other: { "r02.gone": { reason: "", failsWith: "" } } };
    const stale = await runCases(1, host, [cases[1]], gone, OPTIONS);
    t.assertEqual(stale.problems, [
      "todo.other names r01.gone, which is no case of rung 1",
    ]);
    const fine = await runCases(1, host, [cases[1]], elsewhere, OPTIONS);
    t.assertEqual(fine.problems, []);
    t.end();
  },
);

asyncTest(
  "a missing capability or profile is not applicable and says so",
  async (t) => {
    const host = fakeHost(fakePlayer({ allocations: 0, trampolines: 0 }));
    let ran = 0;
    const report = await runCases(
      1,
      host,
      [
        aCase("r01.ok", async (c) => {
          await c.call(PREFIX + "r01_ok");
        }),
        aCase("r01.threads", async () => void ran++, { needs: ["threads"] }),
        aCase("r01.async", async () => void ran++, { profiles: ["async"] }),
      ],
      {},
      OPTIONS,
    );
    t.assertEqual(ran, 0);
    const threads = resultOf(report, "r01.threads");
    t.assertEqual(threads.outcome, "not-applicable");
    t.assertEqual(threads.detail, "needs threads");
    const async = resultOf(report, "r01.async");
    t.assertEqual(async.outcome, "not-applicable");
    t.assertEqual(async.detail, "profile async");
    t.assertFalse(report.failed, `problems: ${report.problems}`);
    t.end();
  },
);

asyncTest(
  "a sync function that returns a thenable fails the case",
  async (t) => {
    const player = fakePlayer(
      { allocations: 0, trampolines: 0 },
      { [PREFIX + "r01_promises"]: () => Promise.resolve(1) },
    );
    const report = await runCases(
      1,
      fakeHost(player),
      [
        aCase("r01.thenable", async (c) => {
          await c.call(PREFIX + "r01_promises");
        }),
      ],
      {},
      OPTIONS,
    );
    t.assertEqual(
      resultOf(report, "r01.thenable").detail,
      `sync function ${PREFIX}r01_promises returned a thenable ` +
        "(an async entry needs callAsync)",
    );
    t.end();
  },
);

asyncTest(
  "a case that leaks one allocation per run fails the leak check",
  async (t) => {
    const fake = { allocations: 0, trampolines: 0 };
    const host = fakeHost(fakePlayer(fake));
    const leaks = aCase(
      "r01.leaks",
      async (c) => {
        await c.call(PREFIX + "r01_ok");
        fake.allocations++;
      },
      { leakCheck: true },
    );

    const caught = await runCases(1, host, [leaks], {}, OPTIONS);
    t.assertEqual(resultOf(caught, "r01.leaks").outcome, "fail");
    t.assertEqual(resultOf(caught, "r01.leaks").detail, "leaked 1 allocations");
    t.end();
  },
);

asyncTest("a grown trampoline count fails the leak check", async (t) => {
  const fake = { allocations: 0, trampolines: 0 };
  const player = fakePlayer(fake, {
    $uniffiTrampolineCount: () => fake.trampolines,
  });
  const report = await runCases(
    1,
    fakeHost(player),
    [
      aCase(
        "r01.trampolines",
        async (c) => {
          await c.call(PREFIX + "r01_ok");
          fake.trampolines += 2;
        },
        { leakCheck: true },
      ),
    ],
    {},
    OPTIONS,
  );
  t.assertEqual(
    resultOf(report, "r01.trampolines").detail,
    "trampolines grew by 2",
  );
  t.end();
});

asyncTest(
  "an owned export no passing case called fails coverage",
  async (t) => {
    const player = fakePlayer(
      { allocations: 0, trampolines: 0 },
      {
        [PREFIX + "r01_never"]: () => 0,
        [PREFIX + "r01_only_failing"]: () => 0,
        [PREFIX + "r02_next_rung"]: () => 0,
        $uniffiTrampolineCount: () => 0,
      },
    );
    const report = await runCases(
      1,
      fakeHost(player),
      [
        aCase("r01.ok", async (c) => {
          await c.call(PREFIX + "r01_ok");
        }),
        aCase("r01.fails", async (c) => {
          await c.call(PREFIX + "r01_only_failing");
          c.assert.fail("on purpose");
        }),
      ],
      {},
      OPTIONS,
    );
    t.assertEqual(report.problems, [
      `no passing case called ${PREFIX}r01_never`,
      `no passing case called ${PREFIX}r01_only_failing`,
    ]);
    t.assertTrue(report.coverageChecked);
    t.assertTrue(report.failed);
    t.end();
  },
);

asyncTest("a rung that owns no exports fails coverage", async (t) => {
  const report = await runCases(
    2,
    fakeHost(fakePlayer({ allocations: 0, trampolines: 0 })),
    [
      aCase("r02.misnamed", async (c) => {
        await c.call(PREFIX + "r01_ok");
      }),
    ],
    {},
    OPTIONS,
  );
  t.assertEqual(report.problems, ["rung 2 owns no exports"]);
  t.assertTrue(report.coverageChecked);
  t.assertTrue(report.failed);

  // Rung 0 is the selftest's, and owns nothing by design.
  const selftest = await runCases(
    0,
    fakeHost(fakePlayer({ allocations: 0, trampolines: 0 })),
    [aCase("r00.ok", async () => {})],
    {},
    OPTIONS,
  );
  t.assertEqual(selftest.problems, []);
  t.end();
});

asyncTest("rung 1 fails an export no rung owns", async (t) => {
  const player = fakePlayer(
    { allocations: 0, trampolines: 0 },
    {
      [PREFIX + "unnumbered"]: () => 0,
      [PREFIX + "harness_live_big"]: () => 0,
      // jsi2's shim adds its string helpers to every player.
      ubrn_uniffi_internal_fn_func_ffi__string_to_buffer: () => 0,
      uniffi_uniffi_conformance_fn_method_counter_get: () => 0,
    },
  );
  const cases = [
    aCase("r01.ok", async (c) => {
      await c.call(PREFIX + "r01_ok");
    }),
  ];
  const first = await runCases(1, fakeHost(player), cases, {}, OPTIONS);
  t.assertEqual(first.problems, [
    `no rung owns ${PREFIX}unnumbered`,
    "no rung owns uniffi_uniffi_conformance_fn_method_counter_get",
  ]);
  t.assertTrue(first.failed);

  // Only rung 1 says so, or every rung would repeat it.
  const withR02 = fakePlayer(
    { allocations: 0, trampolines: 0 },
    {
      [PREFIX + "unnumbered"]: () => 0,
      [PREFIX + "r02_echo"]: () => 0,
    },
  );
  const second = await runCases(
    2,
    fakeHost(withR02),
    [
      aCase("r02.echo", async (c) => {
        await c.call(PREFIX + "r02_echo");
      }),
    ],
    {},
    OPTIONS,
  );
  t.assertEqual(second.problems, []);
  t.end();
});

asyncTest("a filter that matches nothing fails the rung", async (t) => {
  const host = fakeHost(fakePlayer({ allocations: 0, trampolines: 0 }), {
    filter: "r09,r10.x",
  });
  const report = await runCases(
    1,
    host,
    [aCase("r01.ok", async () => {})],
    {},
    OPTIONS,
  );
  t.assertEqual(report.problems, ['filter "r09,r10.x" matched no cases']);
  t.assertTrue(report.failed);
  t.end();
});

asyncTest("a run that selects no cases fails", async (t) => {
  const host = fakeHost(fakePlayer({ allocations: 0, trampolines: 0 }));
  const report = await runCases(1, host, [], {}, OPTIONS);
  t.assertEqual(report.problems, ["no cases ran"]);
  t.assertTrue(report.failed);
  t.end();
});

asyncTest(
  "an isolated case gets a fresh player when the host has one",
  async (t) => {
    const which = (name: string) =>
      fakePlayer(
        { allocations: 0, trampolines: 0 },
        { [PREFIX + "r01_which"]: () => name },
      );
    let freshCount = 0;
    const host = fakeHost(which("shared"), {
      fresh: () => {
        freshCount++;
        return Promise.resolve(which("fresh"));
      },
    });
    const seen: Record<string, unknown> = {};
    const report = await runCases(
      1,
      host,
      [
        aCase("r01.shared", async (c) => {
          await c.call(PREFIX + "r01_ok");
          seen.shared = await c.call(PREFIX + "r01_which");
        }),
        aCase(
          "r01.isolated",
          async (c) => {
            seen.isolated = await c.call(PREFIX + "r01_which");
          },
          { isolate: true },
        ),
      ],
      {},
      OPTIONS,
    );
    t.assertEqual(seen, { shared: "shared", isolated: "fresh" });
    t.assertEqual(freshCount, 1);
    t.assertFalse(report.failed, `problems: ${report.problems}`);

    const noFresh = fakeHost(which("shared"));
    await runCases(
      1,
      noFresh,
      [
        aCase(
          "r01.isolated",
          async (c) => {
            seen.isolated = await c.call(PREFIX + "r01_which");
          },
          { isolate: true },
        ),
      ],
      {},
      OPTIONS,
    );
    t.assertEqual(seen.isolated, "shared");
    t.end();
  },
);

asyncTest("start lines precede each case", async (t) => {
  const order: string[] = [];
  const host = fakeHost(fakePlayer({ allocations: 0, trampolines: 0 }), {
    log: (line: string) => order.push(line),
  });
  await runCases(
    1,
    host,
    [
      aCase("a", async (c) => {
        order.push("run a");
        await c.call(PREFIX + "r01_ok");
      }),
      aCase("b", async () => void order.push("run b")),
    ],
    {},
    OPTIONS,
  );
  t.assertEqual(order, ["start: a", "run a", "start: b", "run b"]);
  t.end();
});

// An async-profile player: every table function returns a Promise, while
// rustbuffer_alloc and rustbuffer_free stay synchronous, as a sender's do.
function asyncPlayer(
  fake: Fake,
  extra: Record<string, (...args: any[]) => any> = {},
): RegisteredPlayer {
  const player: Record<string, (...args: any[]) => any> = {
    rustbuffer_alloc: (n: number) => new Uint8Array(n),
    rustbuffer_free: (_view: Uint8Array) => {},
    harness_live_allocations: (status: { code: number }) => {
      status.code = 0;
      return Promise.resolve(fake.allocations);
    },
  };
  player[PREFIX + "r01_ok"] = (_status: { code: number }) => Promise.resolve(7);
  Object.keys(extra).forEach((k) => (player[k] = extra[k]));
  return player as RegisteredPlayer;
}

function asyncHost(
  player: RegisteredPlayer,
  more: Partial<ConformanceHost> = {},
): ConformanceHost & { lines: string[] } {
  return fakeHost(player, { profile: "async", ...more });
}

const okCase = () =>
  aCase("r01.ok", async (c) => {
    await c.call(PREFIX + "r01_ok");
  });

asyncTest(
  "an async host's thenable results are awaited and their status checked",
  async (t) => {
    const player = asyncPlayer(
      { allocations: 0, trampolines: 0 },
      {
        [PREFIX + "r01_bad"]: (status: { code: number }) => {
          status.code = 1;
          return Promise.resolve(undefined);
        },
      },
    );
    const report = await runCases(
      1,
      asyncHost(player),
      [
        aCase("r01.seven", async (c) => {
          c.assert.assertEqual(await c.call(PREFIX + "r01_ok"), 7);
        }),
        aCase("r01.bad", async (c) => {
          await c.call(PREFIX + "r01_bad");
        }),
      ],
      {},
      OPTIONS,
    );
    t.assertEqual(resultOf(report, "r01.seven").outcome, "pass");
    t.assertEqual(resultOf(report, "r01.bad").outcome, "fail");
    t.assertEqual(
      resultOf(report, "r01.bad").detail,
      `${PREFIX}r01_bad: status 1`,
    );
    t.end();
  },
);

asyncTest("a close that throws or rejects is a problem", async (t) => {
  const closes: Array<() => void | Promise<void>> = [
    () => {
      throw new Error("boom");
    },
    () => Promise.reject(new Error("boom")),
  ];
  for (const close of closes) {
    const host = asyncHost(asyncPlayer({ allocations: 0, trampolines: 0 }), {
      close,
    });
    const report = await runCases(1, host, [okCase()], {}, OPTIONS);
    t.assertEqual(report.problems, ["close failed: boom"]);
    t.assertTrue(report.failed);
  }
  t.end();
});

const FIRED = PREFIX + "r01_fired";

asyncTest(
  "fire passes a player's synchronous throw straight through",
  async (t) => {
    const player = fakePlayer(
      { allocations: 0, trampolines: 0 },
      {
        [FIRED]: () => {
          throw new RangeError("boom");
        },
      },
    );
    const report = await runCases(
      1,
      fakeHost(player),
      [
        aCase("r01.fire", async (c) => {
          await c.call(PREFIX + "r01_ok");
          let name = "nothing";
          try {
            c.fire(FIRED);
          } catch (e: any) {
            name = e.name;
          }
          c.assert.assertEqual(name, "RangeError");
        }),
      ],
      {},
      OPTIONS,
    );
    const result = resultOf(report, "r01.fire");
    t.assertEqual(result.outcome, "pass", result.detail);
    t.end();
  },
);

const JOB: ThreadJob = {
  finished: PREFIX + "harness_finished",
  join: PREFIX + "harness_join",
};

// A thread job's fake. `finished` answers from `answers`, then repeats the
// last.
function jobPlayer(answers: number[]): {
  player: RegisteredPlayer;
  finishedCalls: () => number;
} {
  let calls = 0;
  const fakes = {
    [JOB.finished]: (job: number, status: { code: number }) => {
      status.code = job === 42 ? 0 : 1;
      return answers[Math.min(calls++, answers.length - 1)];
    },
  };
  return {
    player: fakePlayer({ allocations: 0, trampolines: 0 }, fakes),
    finishedCalls: () => calls,
  };
}

async function runJobCase(
  player: RegisteredPlayer,
  run: Case["run"],
): Promise<CaseResult> {
  const report = await runCases(
    1,
    fakeHost(player),
    [
      aCase("r01.job", async (c) => {
        await c.call(PREFIX + "r01_ok");
        await run(c);
      }),
    ],
    {},
    OPTIONS,
  );
  return resultOf(report, "r01.job");
}

function detailHas(t: Asserts, result: CaseResult, text: string) {
  t.assertEqual(result.outcome, "fail");
  t.assertTrue(
    (result.detail ?? "").indexOf(text) >= 0,
    `detail: ${result.detail}`,
  );
}

asyncTest("spinUntilFinished gives up after ms without yielding", async (t) => {
  const done = jobPlayer([0, 0, 1]);
  const passed = await runJobCase(done.player, async (c) => {
    spinUntilFinished(c, JOB, 42, "the job", 2000);
  });
  t.assertEqual(passed.outcome, "pass");
  t.assertEqual(done.finishedCalls(), 3);

  const { player, finishedCalls } = jobPlayer([0]);
  const result = await runJobCase(player, async (c) => {
    spinUntilFinished(c, JOB, 42, "the job", 20);
  });
  detailHas(t, result, "the thread did not finish without the JS thread");
  t.assertTrue(finishedCalls() > 1, `calls: ${finishedCalls()}`);
  t.end();
});

asyncTest(
  "holdParked fails if the thread finishes while it holds",
  async (t) => {
    const { player } = jobPlayer([0, 1]);
    const result = await runJobCase(player, async (c) => {
      holdParked(c, JOB, 42, () => 0, "the job", 20);
    });
    detailHas(t, result, "the thread ran without the JS thread");
    t.end();
  },
);

asyncTest(
  "holdParked fails if what it observes changes while it holds",
  async (t) => {
    const still = jobPlayer([0]);
    const held = await runJobCase(still.player, async (c) => {
      holdParked(c, JOB, 42, () => 0, "the job", 20);
    });
    t.assertEqual(held.outcome, "pass");
    t.assertTrue(still.finishedCalls() > 1, "it held");

    let reads = 0;
    const { player } = jobPlayer([0]);
    const result = await runJobCase(player, async (c) => {
      holdParked(c, JOB, 42, () => (reads++ === 0 ? 0 : 1), "the job", 20);
    });
    detailHas(t, result, "the thread ran without the JS thread");
    t.end();
  },
);

type Completed = { data: unknown; result: FutureResult };

function asyncMethods(): { m: AsyncMethods; completed: Completed[] } {
  const m = new AsyncMethods(() => ({
    alloc: (n: number) => new Uint8Array(n),
  }));
  return { m, completed: [] };
}

// These are rungs 8–10's own checks, made inside AsyncMethods: a player that
// broke one would pass if AsyncMethods stopped recording it.
asyncTest(
  "AsyncMethods records a second settle, a non-bigint callbackData and a free of a dead future",
  async (t) => {
    const { m, completed } = asyncMethods();
    const complete = (data: unknown, result: FutureResult) =>
      completed.push({ data, result });
    const call = m.method("m", 0);
    const first = call(BigInt(1), 7, complete, BigInt(9));
    t.assertEqual(m.thrown.length, 0);

    const one = await m.calls.next();
    one.settle(futureOk(7));
    one.settle(futureOk(7));
    t.assertEqual(completed.length, 1, "a second settle completes");
    t.assertEqual(m.thrown.length, 1);

    // callbackData is a Rust pointer, and must arrive as a bigint.
    call(BigInt(1), 1, complete, 9);
    t.assertEqual(m.thrown.length, 2);
    (await m.calls.next()).settle(futureOk(1));

    m.free(first.handle);
    t.assertEqual(m.thrown.length, 2);
    m.free(first.handle);
    t.assertEqual(m.thrown.length, 3, "a free of a dead future");
    t.end();
  },
);
