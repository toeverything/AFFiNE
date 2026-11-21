import assert from 'node:assert/strict';
import childProcess, { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { syncBuiltinESMExports } from 'node:module';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { compare, compareBlocks, comparisonMode, findParentArtifact, maxParentCommits, measureBlocks, parseRunnerImage, signTest } from './compare-paired.mjs';
import { firstParentCommits } from './paired-lineage.mjs';

const key = 'doc_1k_edits_ms';

function block(order, medians) {
  return { order, slots: medians.map(value => ({ medians: { [key]: value } })) };
}

test('ABBA and BAAB form adjacent pairs and normalize by the block parent mean', () => {
  const row = compareBlocks([
    block('ABBA', [10, 14, 21, 20]),
    block('BAAB', [39, 30, 50, 54]),
  ])[0];

  assert.equal(row.key, key);
  assert.deepEqual(row.pairs.map(pair => pair.delta), [4, 1, 9, 4]);
  assert.deepEqual(row.pairs.map(pair => pair.relative_pct), [400 / 15, 100 / 15, 900 / 40, 400 / 40]);
  assert.deepEqual(row.pair_relative_range_pct, [100 / 15, 400 / 15]);
  assert.equal(row.pair_median_relative_pct, 16.25);
  assert.equal(row.block_median_delta, 4.5);
  assert.equal(row.block_median_relative_pct, (250 / 15 + 650 / 40) / 2);
  assert.deepEqual(row.pair_signs, { slower: 4, tied: 0, faster: 0, missing: 0 });
  assert.deepEqual(row.block_signs, { slower: 2, tied: 0, faster: 0, missing: 0 });
  assert.equal(row.pair_sign_p_value, 0.125);
  assert.equal(row.block_sign_p_value, 0.5);
  assert.equal(row.conclusion, 'paired slowdown');
});

test('ties and missing samples stay distinct and leave the sign test', () => {
  const [row, missing] = compareBlocks([
    block('ABBA', [10, 10, 11, 10]),
    block('BAAB', [8, 10, 10, null]),
  ]);

  assert.deepEqual(row.pairs.map(pair => pair.relative_pct), [0, 10, -20, null]);
  assert.deepEqual(row.pair_signs, { slower: 1, tied: 1, faster: 1, missing: 1 });
  assert.deepEqual(row.block_signs, { slower: 1, tied: 0, faster: 0, missing: 1 });
  assert.equal(row.pair_sign_p_value, 1);
  assert.equal(row.block_sign_p_value, 1);
  assert.equal(row.conclusion, null);
  assert.deepEqual(missing.pair_signs, { slower: 0, tied: 0, faster: 0, missing: 4 });
  assert.equal(missing.pair_median_relative_pct, null);
  assert.equal(missing.pair_relative_range_pct, null);
  assert.equal(missing.pair_sign_p_value, null);
  assert.equal(missing.block_median_delta, null);
});

test('reports a slowdown only when all four positive pairs exceed 10% at the median', () => {
  const cases = [
    [[10, 11, 11, 10], [11, 10, 10, 11], 'not flagged'],
    [[1, 1.1, 1.1, 1], [1.1, 1, 1, 1.1], 'not flagged'],
    [[10, 5, 5, 10], [5, 10, 10, 5], 'not flagged'],
    [[10, 12, 12, 10], [12, 10, 10, 10], 'not flagged'],
    [[10, 12, 12, 10], [12, 10, 10, 9.9], 'not flagged'],
    [[10, 12, 12, 10], [12, 10, 10, 10.5], 'paired slowdown'],
    [[0, 1, 1, 0], [1, 0, 0, 1], null],
  ];
  for (const [abba, baab, expected] of cases) {
    const [row] = compareBlocks([block('ABBA', abba), block('BAAB', baab)]);
    assert.equal(row.conclusion, expected, JSON.stringify([abba, baab]));
  }
});

test('calculates two-sided exact sign test probabilities', () => {
  for (const [slower, faster, expected] of [
    [0, 0, null],
    [0, 1, 1],
    [1, 0, 1],
    [1, 3, 0.625],
    [4, 0, 0.125],
    [4, 2, 0.6875],
  ]) {
    assert.equal(signTest(slower, faster), expected, `${slower}/${faster}`);
  }
});

test('equal stripped hashes replace all candidate slots with parent slots', () => {
  for (const [hash, expectedMode, expectedOrder] of [
    ['a', 'parent_self', 'AAAAAAAA'],
    ['b', 'parent_candidate', 'ABBABAAB'],
  ]) {
    const mode = comparisonMode('a', hash);
    const blocks = measureBlocks(mode, ({ useCandidate }) => useCandidate ? 'B' : 'A');
    assert.equal(mode, expectedMode);
    assert.equal(blocks.flatMap(({ slots }) => slots).join(''), expectedOrder);
  }
  assert.equal(comparisonMode(null, null), null);
  assert.equal(comparisonMode(null, 'b'), null);
  const [row] = compareBlocks([
    block('ABBA', [10, 12, 12, 10]),
    block('BAAB', [12, 10, 10, 12]),
  ], 'parent_self');
  assert.equal(row.conclusion, 'A/A noise');
});

test('a stopped measurement keeps completed slots and marks the remaining pairs missing', () => {
  const blocks = [];
  const stop = new Error('Stopped');
  assert.throws(() => measureBlocks('parent_candidate', ({ block, index }) => {
    if (block === 1 && index === 1) throw stop;
    const value = index === 1 || index === 2 ? 12 : 10;
    return { medians: { [key]: value } };
  }, blocks), error => error === stop);

  const [row] = compareBlocks(blocks);
  assert.deepEqual(blocks.map(({ slots }) => slots.length), [4, 1]);
  assert.deepEqual(row.pair_signs, { slower: 2, tied: 0, faster: 0, missing: 2 });
  assert.deepEqual(row.block_signs, { slower: 1, tied: 0, faster: 0, missing: 1 });
  assert.equal(row.conclusion, null);
});

test('uses a live integration-branch artifact when the parent has none or a topic run comes first', () => {
  const parent = '1'.repeat(40);
  const ancestor = '2'.repeat(40);
  const lookedUp = [];
  const artifact = { id: 4, name: 'harness-linux-x64-bs', expired: false };
  const found = findParentArtifact([parent, ancestor], 'example/repo', 'darksky/np/nc', endpoint => {
    if (endpoint.includes(`head_sha=${parent}`)) {
      assert.match(endpoint, /branch=darksky%2Fnp%2Fnc/);
      assert.doesNotMatch(endpoint, /status=success/);
      return { workflow_runs: [
        { id: 1, head_sha: parent, event: 'push', head_branch: 'darksky/np/nc-topic' },
        { id: 2, head_sha: parent, event: 'push', head_branch: 'darksky/np/nc' },
      ] };
    }
    if (endpoint.includes(`head_sha=${ancestor}`)) {
      return { workflow_runs: [{
        id: 3, head_sha: ancestor, head_branch: 'darksky/np/nc', event: 'push',
        status: 'in_progress', run_attempt: 1,
      }] };
    }
    const run = Number(/\/runs\/(\d+)\//.exec(endpoint)[1]);
    lookedUp.push(run);
    return { artifacts: run === 2 ? [{ ...artifact, expired: true }] : [artifact] };
  });
  assert.deepEqual(lookedUp, [2, 3]);
  assert.deepEqual(found, {
    commit: ancestor,
    distance: 2,
    runId: 3,
    attempt: 1,
    artifact,
    directParentSkipReason: 'artifact_expired',
  });
});

test('falls back along the first-parent window, enforces the 10-commit cap, and classifies direct parent skips', () => {
  const shas = Array.from({ length: 12 }, (_, index) => index.toString(16).repeat(40));
  const artifact = { id: 99, name: 'harness-linux-x64-bs', expired: false };
  const branch = 'darksky/np/nc';

  const makeRuns = entries =>
    entries.map((entry, idx) => ({
      id: 100 + idx,
      head_sha: entry.sha,
      head_branch: entry.branch ?? branch,
      event: 'push',
      status: entry.status ?? 'completed',
      conclusion: entry.conclusion ?? null,
      run_attempt: 1,
      artifacts: entry.artifacts ?? [],
    }));

  const cases = [
    {
      name: 'direct parent artifact returns distance 1 and null skip reason',
      commits: shas.slice(0, 3),
      runsBySha: {
        [shas[0]]: makeRuns([{ sha: shas[0], conclusion: 'success', artifacts: [artifact] }]),
      },
      expected: {
        commit: shas[0],
        distance: 1,
        runId: 100,
        attempt: 1,
        artifact,
        directParentSkipReason: null,
      },
      expectedLookups: 1,
    },
    {
      name: 'direct parent with no integration run falls back to distance 2',
      commits: shas.slice(0, 3),
      runsBySha: {
        [shas[0]]: makeRuns([{ sha: shas[0], branch: 'darksky/np/nc-topic', artifacts: [artifact] }]),
        [shas[1]]: makeRuns([{ sha: shas[1], conclusion: 'success', artifacts: [artifact] }]),
      },
      expected: {
        commit: shas[1],
        distance: 2,
        runId: 100,
        attempt: 1,
        artifact,
        directParentSkipReason: 'no_integration_run',
      },
      expectedLookups: 2,
    },
    {
      name: 'cancelled direct parent falls back to distance 2',
      commits: shas.slice(0, 3),
      runsBySha: {
        [shas[0]]: makeRuns([{ sha: shas[0], conclusion: 'cancelled' }]),
        [shas[1]]: makeRuns([{ sha: shas[1], conclusion: 'success', artifacts: [artifact] }]),
      },
      expected: {
        commit: shas[1],
        distance: 2,
        runId: 100,
        attempt: 1,
        artifact,
        directParentSkipReason: 'run_cancelled',
      },
      expectedLookups: 2,
    },
    {
      name: 'failed direct parent falls back to distance 2',
      commits: shas.slice(0, 3),
      runsBySha: {
        [shas[0]]: makeRuns([{ sha: shas[0], conclusion: 'failure' }]),
        [shas[1]]: makeRuns([{ sha: shas[1], conclusion: 'success', artifacts: [artifact] }]),
      },
      expected: {
        commit: shas[1],
        distance: 2,
        runId: 100,
        attempt: 1,
        artifact,
        directParentSkipReason: 'run_failed',
      },
      expectedLookups: 2,
    },
    {
      name: 'in-progress direct parent without artifact falls back to distance 2',
      commits: shas.slice(0, 3),
      runsBySha: {
        [shas[0]]: makeRuns([{ sha: shas[0], status: 'in_progress' }]),
        [shas[1]]: makeRuns([{ sha: shas[1], conclusion: 'success', artifacts: [artifact] }]),
      },
      expected: {
        commit: shas[1],
        distance: 2,
        runId: 100,
        attempt: 1,
        artifact,
        directParentSkipReason: 'run_in_progress',
      },
      expectedLookups: 2,
    },
    {
      name: 'completed direct parent without native-ui artifact falls back to distance 3',
      commits: shas.slice(0, 4),
      runsBySha: {
        [shas[0]]: makeRuns([{ sha: shas[0], conclusion: 'success' }]),
        [shas[1]]: makeRuns([{ sha: shas[1], conclusion: 'cancelled' }]),
        [shas[2]]: makeRuns([{ sha: shas[2], conclusion: 'success', artifacts: [artifact] }]),
      },
      expected: {
        commit: shas[2],
        distance: 3,
        runId: 100,
        attempt: 1,
        artifact,
        directParentSkipReason: 'no_artifact',
      },
      expectedLookups: 3,
    },
    {
      name: 'ignores commits beyond the 10-step window',
      commits: shas,
      runsBySha: {
        [shas[0]]: makeRuns([{ sha: shas[0], conclusion: 'cancelled' }]),
        [shas[10]]: makeRuns([{ sha: shas[10], conclusion: 'success', artifacts: [artifact] }]),
      },
      expected: {
        commit: null,
        distance: null,
        runId: null,
        attempt: null,
        artifact: null,
        directParentSkipReason: 'run_cancelled',
      },
      expectedLookups: maxParentCommits,
    },
  ];

  for (const tc of cases) {
    const queriedCommits = [];
    const runMap = new Map();
    const found = findParentArtifact(tc.commits, 'example/repo', branch, endpoint => {
      const shaMatch = /head_sha=([0-9a-f]{40})/.exec(endpoint);
      if (shaMatch) {
        const sha = shaMatch[1];
        queriedCommits.push(sha);
        const runs = tc.runsBySha[sha] ?? [];
        for (const run of runs) runMap.set(run.id, run);
        return { workflow_runs: runs };
      }
      const runId = Number(/\/runs\/(\d+)\/artifacts/.exec(endpoint)[1]);
      return { artifacts: runMap.get(runId)?.artifacts ?? [] };
    });
    assert.equal(queriedCommits.length, tc.expectedLookups, tc.name);
    assert.deepEqual(found, tc.expected, tc.name);
  }

  let called = 0;
  assert.throws(
    () =>
      findParentArtifact(shas.slice(0, 2), 'example/repo', branch, () => {
        called++;
        return { workflow_runs: [] };
      }, { deadline: performance.now() - 1 }),
    /Same-job benchmark time limit reached\./
  );
  assert.equal(called, 0);
});

test('reads the runner image after the provisioner group', () => {
  const log = [
    'timestamp ##[group]Runner Image Provisioner',
    'timestamp Version: 20261111.635',
    'timestamp ##[endgroup]',
    'timestamp ##[group]Runner Image',
    'timestamp Image: ubuntu-24.04',
    'timestamp Version: 20261129.29.1',
    'timestamp ##[endgroup]',
  ].join('\n');
  assert.deepEqual(parseRunnerImage(log), { os: 'ubuntu-24.04', version: '20261129.29.1' });
  assert.equal(parseRunnerImage(log.split('\n').slice(0, 3).join('\n')), null);
});

test('collects up to 10 first-parent commits regardless of native UI edits and follows merges', t => {
  const directory = mkdtempSync(join(tmpdir(), 'paired-lineage-test-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const git = args => execFileSync('git', args, { cwd: directory, encoding: 'utf8' }).trim();
  const commit = (file, content) => {
    mkdirSync(join(directory, file, '..'), { recursive: true });
    writeFileSync(join(directory, file), content);
    git(['add', file]);
    git(['-c', 'user.name=Perf Test', '-c', 'user.email=perf@example.com', 'commit', '--no-gpg-sign', '-qm', content]);
    return git(['rev-parse', 'HEAD']);
  };
  git(['init', '-q']);
  git(['config', 'user.name', 'Perf Test']);
  git(['config', 'user.email', 'perf@example.com']);
  const root = commit('readme.md', 'root');
  assert.deepEqual(firstParentCommits(directory), []);

  const branchPoint = commit('packages/ui/ui/src/lib.rs', 'ui 0');
  git(['checkout', '-qb', 'side']);
  commit('blocksuite/crates/editor/src/side.rs', 'side commit');
  git(['checkout', '-q', '-']);
  const mainline = [];
  for (let i = 1; i <= 11; i++) {
    const file = i % 2 === 0 ? 'blocksuite/crates/editor/src/lib.rs' : 'packages/ui/ui/src/lib.rs';
    mainline.push(commit(file, `main ${i}`));
  }
  git(['merge', '--no-ff', '-m', 'merge side', '--no-gpg-sign', 'side']);
  const expected = [mainline[10], mainline[9], mainline[8], mainline[7], mainline[6], mainline[5], mainline[4], mainline[3], mainline[2], mainline[1]];
  assert.deepEqual(firstParentCommits(directory), expected);
  assert.ok(!firstParentCommits(directory).includes(root));
  assert.ok(!firstParentCommits(directory).includes(branchPoint));
});

test('a job past the start limit writes a skip summary without starting subprocesses', t => {
  const directory = mkdtempSync(join(tmpdir(), 'paired-budget-test-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const summary = join(directory, 'summary.md');
  const jobStarted = 1_000_000;
  t.mock.method(Date, 'now', () => jobStarted + 18 * 60_000);
  const exec = t.mock.method(childProcess, 'execFileSync', () => {
    throw new Error('Unexpected subprocess.');
  });
  syncBuiltinESMExports();
  try {
    compare(join(directory, 'staging'), 'bs-harness', {
      PAIRED_JOB_STARTED_AT_MS: String(jobStarted),
      GITHUB_STEP_SUMMARY: summary,
    });
    assert.equal(exec.mock.callCount(), 0);
    assert.equal(readFileSync(summary, 'utf8'), 'Same-job performance comparison skipped (paired_budget_exceeded).\n');
  } finally {
    exec.mock.restore();
    syncBuiltinESMExports();
  }
});

test('missing parent artifacts and unavailable lineage report distinct skips', t => {
  const directory = mkdtempSync(join(tmpdir(), 'paired-perf-test-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const cli = fileURLToPath(new URL('./compare-paired.mjs', import.meta.url));
  const bin = join(directory, 'bin');
  mkdirSync(bin);
  const commit = '2'.repeat(40);
  const candidate = join(directory, 'input');
  writeFileSync(candidate, 'test binary');
  writeFileSync(join(bin, 'strip'), `#!/usr/bin/env node
const { copyFileSync } = require('node:fs');
copyFileSync(process.argv[5], process.argv[4]);
`, { mode: 0o755 });
  for (const [parents, reason] of [['[]', 'no_parent_binary'], ['', 'lineage_unavailable']]) {
    const result = spawnSync(process.execPath, [cli, directory, candidate], {
      encoding: 'utf8',
      env: {
        ...process.env,
        PATH: `${bin}:${process.env.PATH}`,
        GITHUB_SHA: commit,
        GITHUB_STEP_SUMMARY: join(directory, 'summary.md'),
        PAIRED_PARENT_COMMITS: parents,
        PAIRED_JOB_STARTED_AT_MS: String(Date.now()),
      },
    });
    assert.equal(result.status, 0, result.stderr);
    const json = /^::group::perf-paired\.json\nPERF_PAIRED_JSON_BEGIN\n(\{[^\n]+\})\nPERF_PAIRED_JSON_END\n::endgroup::$/m.exec(result.stdout);
    assert.ok(json, result.stdout);
    const report = JSON.parse(json[1]);
    assert.equal(report.parent_source, null);
    assert.equal(report.baseline_sha, null);
    assert.equal(report.baseline_distance, null);
    assert.equal(report.direct_parent_skip_reason, null);
    assert.equal(report.status, 'skipped');
    assert.equal(report.reason, reason);
    assert.deepEqual(report.blocks, []);
  }
});

test('compare falls back to an ancestor binary, runs paired slots, detects A/A noise, and annotates summary', t => {
  const cli = fileURLToPath(new URL('./compare-paired.mjs', import.meta.url));
  const candidate = 'c'.repeat(40);
  const directParent = '1'.repeat(40);
  const ancestor = '2'.repeat(40);
  const sha256 = text => createHash('sha256').update(text).digest('hex');

  const harnessScript = (label, value) => `#!/usr/bin/env node
const { writeFileSync } = require('node:fs');
const outIdx = process.argv.indexOf('--json');
const commitIdx = process.argv.indexOf('--commit');
// ${label}
writeFileSync(process.argv[outIdx + 1], JSON.stringify({
  schema_version: 1,
  commit: process.argv[commitIdx + 1],
  benchmarks: { doc_1k_edits_ms: { median: ${value}, p95: ${value} } },
}));
`;

  const cases = [
    {
      name: 'ancestor fallback runs parent_candidate and records baseline_distance 2',
      candidateBody: harnessScript('candidate', 15),
      ancestorBody: harnessScript('ancestor', 10),
      directRun: { id: 10, head_sha: directParent, head_branch: 'darksky/np/nc', event: 'push', status: 'completed', conclusion: 'cancelled', run_attempt: 1 },
      ancestorHasArtifact: true,
      expectedStatus: 'complete',
      expectedReason: null,
      expectedMode: 'parent_candidate',
      expectedBaselineSha: ancestor,
      expectedDistance: 2,
      expectedSkipReason: 'run_cancelled',
      expectedConclusion: 'paired slowdown',
    },
    {
      name: 'identical ancestor binary runs parent_self A/A mode at distance 2',
      candidateBody: harnessScript('shared', 10),
      ancestorBody: harnessScript('shared', 10),
      directRun: { id: 11, head_sha: directParent, head_branch: 'darksky/np/nc', event: 'push', status: 'completed', conclusion: 'success', run_attempt: 1 },
      ancestorHasArtifact: true,
      expectedStatus: 'complete',
      expectedReason: null,
      expectedMode: 'parent_self',
      expectedBaselineSha: ancestor,
      expectedDistance: 2,
      expectedSkipReason: 'no_artifact',
      expectedConclusion: 'A/A noise',
    },
    {
      name: 'distance 3 ancestor notes plural intermediate commits in summary',
      parents: [directParent, '3'.repeat(40), ancestor],
      candidateBody: harnessScript('candidate', 15),
      ancestorBody: harnessScript('ancestor', 10),
      directRun: { id: 13, head_sha: directParent, head_branch: 'darksky/np/nc', event: 'push', status: 'completed', conclusion: 'cancelled', run_attempt: 1 },
      ancestorHasArtifact: true,
      expectedStatus: 'complete',
      expectedReason: null,
      expectedMode: 'parent_candidate',
      expectedBaselineSha: ancestor,
      expectedDistance: 3,
      expectedSkipReason: 'run_cancelled',
      expectedConclusion: 'paired slowdown',
    },
    {
      name: 'exhausted ancestor window skips with no_parent_binary and records direct parent skip',
      candidateBody: harnessScript('candidate', 15),
      ancestorBody: '',
      directRun: { id: 12, head_sha: directParent, head_branch: 'darksky/np/nc', event: 'push', status: 'completed', conclusion: 'cancelled', run_attempt: 1 },
      ancestorHasArtifact: false,
      expectedStatus: 'skipped',
      expectedReason: 'no_parent_binary',
      expectedMode: null,
      expectedBaselineSha: null,
      expectedDistance: null,
      expectedSkipReason: 'run_cancelled',
      expectedConclusion: null,
    },
  ];

  for (const tc of cases) {
    const directory = mkdtempSync(join(tmpdir(), 'paired-e2e-'));
    try {
      const bin = join(directory, 'bin');
      mkdirSync(bin);
      const candidatePath = join(directory, 'input-bs-harness');
      writeFileSync(candidatePath, tc.candidateBody, { mode: 0o755 });
      const ancestorZipPayload = join(directory, 'ancestor-bin');
      writeFileSync(ancestorZipPayload, tc.ancestorBody, { mode: 0o755 });
      const stateFile = join(directory, 'mock-state.json');
      writeFileSync(stateFile, JSON.stringify({
        directParent,
        ancestor,
        directRun: tc.directRun,
        ancestorHasArtifact: tc.ancestorHasArtifact,
        ancestorSha256: sha256(tc.ancestorBody),
        ancestorBinaryPath: ancestorZipPayload,
      }));

      writeFileSync(join(bin, 'strip'), `#!/usr/bin/env node
const { copyFileSync } = require('node:fs');
copyFileSync(process.argv[5], process.argv[4]);
`, { mode: 0o755 });

      writeFileSync(join(bin, 'unzip'), `#!/usr/bin/env node
const { readFileSync } = require('node:fs');
const state = JSON.parse(readFileSync(${JSON.stringify(stateFile)}, 'utf8'));
const entry = process.argv[4];
if (entry === 'sha.txt') process.stdout.write(state.ancestor + '\\n');
else if (entry === 'sha256sums.txt') process.stdout.write(state.ancestorSha256 + '  bs-harness\\n');
else if (entry === 'bs-harness') process.stdout.write(readFileSync(state.ancestorBinaryPath));
else process.exit(1);
`, { mode: 0o755 });

      writeFileSync(join(bin, 'gh'), `#!/usr/bin/env node
const { readFileSync } = require('node:fs');
const state = JSON.parse(readFileSync(${JSON.stringify(stateFile)}, 'utf8'));
const endpoint = process.argv[process.argv.length - 1];
if (endpoint.includes('head_sha=' + state.directParent)) {
  process.stdout.write(JSON.stringify({ workflow_runs: [state.directRun] }));
} else if (endpoint.includes('head_sha=' + state.ancestor)) {
  process.stdout.write(JSON.stringify({
    workflow_runs: [{ id: 20, head_sha: state.ancestor, head_branch: 'darksky/np/nc', event: 'push', status: 'completed', conclusion: 'success', run_attempt: 1 }],
  }));
} else if (endpoint.includes('/runs/' + state.directRun.id + '/artifacts')) {
  process.stdout.write(JSON.stringify({ artifacts: [] }));
} else if (endpoint.includes('/runs/20/artifacts')) {
  process.stdout.write(JSON.stringify({
    artifacts: state.ancestorHasArtifact ? [{ id: 200, name: 'harness-linux-x64-bs', expired: false, created_at: '2026-12-13T00:00:00Z' }] : [],
  }));
} else if (endpoint.includes('/artifacts/200/zip')) {
  process.stdout.write('fake-zip');
} else if (endpoint.includes('/jobs')) {
  process.stdout.write(JSON.stringify({ jobs: [] }));
} else if (endpoint.includes('head_sha=')) {
  process.stdout.write(JSON.stringify({ workflow_runs: [] }));
} else {
  process.exit(1);
}
`, { mode: 0o755 });

      const summaryPath = join(directory, 'summary.md');
      const result = spawnSync(process.execPath, [cli, join(directory, 'staging'), candidatePath], {
        encoding: 'utf8',
        env: {
          ...process.env,
          PATH: `${bin}:${process.env.PATH}`,
          GITHUB_REPOSITORY: 'example/repo',
          GITHUB_REF_NAME: 'darksky/np/nc',
          GITHUB_SHA: candidate,
          GITHUB_STEP_SUMMARY: summaryPath,
          PAIRED_PARENT_COMMITS: JSON.stringify(tc.parents ?? [directParent, ancestor]),
          PAIRED_JOB_STARTED_AT_MS: String(Date.now()),
        },
      });
      assert.equal(result.status, 0, `${tc.name}: ${result.stderr}`);
      const json = /^::group::perf-paired\.json\nPERF_PAIRED_JSON_BEGIN\n(\{[^\n]+\})\nPERF_PAIRED_JSON_END\n::endgroup::$/m.exec(result.stdout);
      assert.ok(json, result.stdout);
      const report = JSON.parse(json[1]);
      assert.equal(report.status, tc.expectedStatus, tc.name);
      assert.equal(report.reason, tc.expectedReason, tc.name);
      assert.equal(report.mode, tc.expectedMode, tc.name);
      assert.equal(report.parent_commit, directParent, tc.name);
      assert.equal(report.baseline_sha, tc.expectedBaselineSha, tc.name);
      assert.equal(report.baseline_distance, tc.expectedDistance, tc.name);
      assert.equal(report.direct_parent_skip_reason, tc.expectedSkipReason, tc.name);

      const summary = readFileSync(summaryPath, 'utf8');
      assert.match(summary, new RegExp(`Skipped direct parent \\(${tc.expectedSkipReason}\\)\\.`), tc.name);
      if (tc.expectedBaselineSha) {
        assert.match(summary, new RegExp(`baseline_sha=${tc.expectedBaselineSha}`), tc.name);
        assert.match(summary, new RegExp(`baseline_distance=${tc.expectedDistance}`), tc.name);
        const intermediate = tc.expectedDistance - 1;
        const unit = intermediate === 1 ? 'commit' : 'commits';
        assert.match(
          summary,
          new RegExp(`The difference also includes the ${intermediate} ${unit} between the baseline and the direct parent\\.`),
          tc.name
        );
        const metric = report.metrics.find(row => row.key === key);
        assert.equal(metric.conclusion, tc.expectedConclusion, tc.name);
      } else {
        assert.match(summary, /Skipped \(no_parent_binary\)\./, tc.name);
      }
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  }
});
