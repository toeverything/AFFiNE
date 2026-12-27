import assert from 'node:assert/strict';
import test from 'node:test';

import { selectTrunkBase, ZERO_SHA } from './resolve-trunk-base.mjs';

const SHA_1 = '1111111111111111111111111111111111111111';
const SHA_2 = '2222222222222222222222222222222222222222';
const SHA_3 = '3333333333333333333333333333333333333333';
const SHA_4 = '4444444444444444444444444444444444444444';
const SHA_OTHER = '9999999999999999999999999999999999999999';

const CHAIN = [SHA_1, SHA_2, SHA_3, SHA_4];
const linearAncestor = (a, b) => {
  const ia = CHAIN.indexOf(a);
  const ib = CHAIN.indexOf(b);
  return ia !== -1 && ib !== -1 && ia <= ib;
};

await test('selectTrunkBase resolves trunk base across normal, cancelled, and edge cases', async () => {
  const cases = [
    {
      name: 'normal push uses BEFORE when previous run succeeded',
      input: {
        beforeSha: SHA_2,
        headSha: SHA_3,
        currentRunId: 300,
        runs: [
          { id: 300, status: 'in_progress', conclusion: null, head_sha: SHA_3 },
          {
            id: 200,
            status: 'completed',
            conclusion: 'success',
            head_sha: SHA_2,
          },
          {
            id: 100,
            status: 'completed',
            conclusion: 'success',
            head_sha: SHA_1,
          },
        ],
      },
      expected: {
        sha: SHA_2,
        forceAll: false,
        reason: 'previous_run_covered',
        bridgedFrom: null,
      },
    },
    {
      name: 'bridges single cancelled queued run back to last executed run',
      input: {
        beforeSha: SHA_2,
        headSha: SHA_3,
        currentRunId: 300,
        runs: [
          { id: 300, status: 'in_progress', conclusion: null, head_sha: SHA_3 },
          {
            id: 200,
            status: 'completed',
            conclusion: 'cancelled',
            head_sha: SHA_2,
          },
          {
            id: 100,
            status: 'completed',
            conclusion: 'success',
            head_sha: SHA_1,
          },
        ],
      },
      expected: {
        sha: SHA_1,
        forceAll: false,
        reason: 'bridged_cancelled_runs',
        bridgedFrom: SHA_2,
      },
    },
    {
      name: 'bridges multiple cancelled/skipped/timed_out/startup_failure/in_progress runs to covered failure',
      input: {
        beforeSha: SHA_3,
        headSha: SHA_4,
        currentRunId: 400,
        runs: [
          { id: 390, status: 'in_progress', conclusion: null, head_sha: SHA_3 },
          {
            id: 350,
            status: 'completed',
            conclusion: 'timed_out',
            head_sha: SHA_3,
          },
          {
            id: 320,
            status: 'completed',
            conclusion: 'startup_failure',
            head_sha: SHA_2,
          },
          {
            id: 250,
            status: 'completed',
            conclusion: 'skipped',
            head_sha: SHA_2,
          },
          {
            id: 100,
            status: 'completed',
            conclusion: 'failure',
            head_sha: SHA_1,
          },
        ],
      },
      expected: {
        sha: SHA_1,
        forceAll: false,
        reason: 'bridged_cancelled_runs',
        bridgedFrom: SHA_3,
      },
    },
    {
      name: 'skips failed run whose Changed Paths did not succeed and bridges further back',
      input: {
        beforeSha: SHA_3,
        headSha: SHA_4,
        currentRunId: 400,
        runs: [
          {
            id: 300,
            status: 'completed',
            conclusion: 'failure',
            head_sha: SHA_3,
          },
          {
            id: 200,
            status: 'completed',
            conclusion: 'failure',
            head_sha: SHA_2,
          },
          {
            id: 100,
            status: 'completed',
            conclusion: 'success',
            head_sha: SHA_1,
          },
        ],
        isFailureRunCovered: async run => run.id === 200,
      },
      expected: {
        sha: SHA_2,
        forceAll: false,
        reason: 'bridged_cancelled_runs',
        bridgedFrom: SHA_3,
      },
    },
    {
      name: 'skips executed non-ancestor candidate and runs newer than currentRunId or matching headSha',
      input: {
        beforeSha: SHA_2,
        headSha: SHA_3,
        currentRunId: 300,
        runs: [
          {
            id: 400,
            status: 'completed',
            conclusion: 'success',
            head_sha: SHA_4,
          },
          {
            id: 299,
            status: 'completed',
            conclusion: 'success',
            head_sha: SHA_3,
          },
          {
            id: 250,
            status: 'completed',
            conclusion: 'success',
            head_sha: SHA_OTHER,
          },
          {
            id: 200,
            status: 'completed',
            conclusion: 'cancelled',
            head_sha: SHA_2,
          },
          {
            id: 100,
            status: 'completed',
            conclusion: 'success',
            head_sha: SHA_1,
          },
        ],
      },
      expected: {
        sha: SHA_1,
        forceAll: false,
        reason: 'bridged_cancelled_runs',
        bridgedFrom: SHA_2,
      },
    },
    {
      name: 'zero BEFORE forces all lanes with fallbackSha',
      input: {
        beforeSha: ZERO_SHA,
        headSha: SHA_3,
        currentRunId: 300,
        runs: [],
        fallbackSha: SHA_2,
      },
      expected: {
        sha: SHA_2,
        forceAll: true,
        reason: 'before_not_ancestor',
        bridgedFrom: null,
      },
    },
    {
      name: 'force push (non-ancestor BEFORE) forces all lanes',
      input: {
        beforeSha: SHA_OTHER,
        headSha: SHA_3,
        currentRunId: 300,
        runs: [
          {
            id: 100,
            status: 'completed',
            conclusion: 'success',
            head_sha: SHA_1,
          },
        ],
        fallbackSha: SHA_2,
      },
      expected: {
        sha: SHA_2,
        forceAll: true,
        reason: 'before_not_ancestor',
        bridgedFrom: null,
      },
    },
    {
      name: 'API unavailable fails safe to force_all=true',
      input: {
        beforeSha: SHA_2,
        headSha: SHA_3,
        currentRunId: 300,
        runs: null,
      },
      expected: {
        sha: SHA_2,
        forceAll: true,
        reason: 'runs_unavailable',
        bridgedFrom: null,
      },
    },
    {
      name: 'only cancelled runs fails safe to force_all=true',
      input: {
        beforeSha: SHA_2,
        headSha: SHA_3,
        currentRunId: 300,
        runs: [
          {
            id: 200,
            status: 'completed',
            conclusion: 'cancelled',
            head_sha: SHA_2,
          },
          {
            id: 100,
            status: 'completed',
            conclusion: 'cancelled',
            head_sha: SHA_1,
          },
        ],
      },
      expected: {
        sha: SHA_2,
        forceAll: true,
        reason: 'no_executed_ancestor_found',
        bridgedFrom: null,
      },
    },
  ];

  for (const tc of cases) {
    const res = await selectTrunkBase({
      fallbackSha: SHA_2,
      isAncestor: linearAncestor,
      ...tc.input,
    });
    assert.deepEqual(res, tc.expected, tc.name);
  }
});
