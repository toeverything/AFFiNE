import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync, chmodSync, closeSync, mkdirSync, openSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

import { maxParentCommits } from './paired-lineage.mjs';

export { maxParentCommits };

const schema = JSON.parse(readFileSync(new URL('./schema.json', import.meta.url), 'utf8'));
const timingKeys = Object.keys(schema.properties.benchmarks.properties)
  .filter(key => /_(ms|ns)$/.test(key));
export const orders = ['ABBA', 'BAAB'];
const measurementBudgetMs = 150_000;
const jobStartBudgetMs = 17 * 60 * 1000;
const githubRequestTimeoutMs = 20_000;
const binaryArtifact = 'harness-linux-x64-bs';
const slowdownThresholdPct = 10;
const roundingTolerancePct = 1e-9;
const shaRe = /^[0-9a-f]{40}$/;

function median(values) {
  const sorted = [...values].sort((a, b) => a - b);
  if (!sorted.length) return null;
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
}

export function signTest(slower, faster) {
  const count = slower + faster;
  if (count === 0) return null;
  const tail = Math.min(slower, faster);
  let term = 2 ** -count;
  let probability = term;
  for (let k = 1; k <= tail; k++) {
    term *= (count - k + 1) / k;
    probability += term;
  }
  return Math.min(1, 2 * probability);
}

export function comparisonMode(parentHash, candidateHash) {
  if (parentHash === null || candidateHash === null) return null;
  return parentHash === candidateHash ? 'parent_self' : 'parent_candidate';
}

export function measureBlocks(mode, run, blocks = []) {
  for (const [block, order] of orders.entries()) {
    const slots = [];
    blocks.push({ order, slots });
    for (const [index, arm] of [...order].entries()) {
      const useCandidate = arm === 'B' && mode === 'parent_candidate';
      slots.push(run({ block, index, useCandidate }));
    }
  }
  return blocks;
}

export function compareBlocks(blocks, mode = 'parent_candidate') {
  const expectedPairs = 2 * orders.length;
  return timingKeys.map(key => {
    const pairs = [];
    const blockDifferences = [];
    for (const { order, slots } of blocks) {
      const values = Array.from(order, (_, index) => slots[index]?.medians[key] ?? null);
      const parentValues = values.filter((_, index) => order[index] === 'A');
      const parentMean = parentValues.every(value => value != null)
        ? (parentValues[0] + parentValues[1]) / 2
        : null;
      const adjacent = [0, 2].map(start => {
        const [first, second] = values.slice(start, start + 2);
        const [parent, candidate] = order[start] === 'A' ? [first, second] : [second, first];
        const delta = parent == null || candidate == null ? null : candidate - parent;
        return {
          delta,
          relative_pct: delta !== null && parentMean > 0 ? (100 * delta) / parentMean : null,
        };
      });
      pairs.push(...adjacent);
      if (adjacent.every(pair => pair.delta !== null)) {
        blockDifferences.push({
          delta: (adjacent[0].delta + adjacent[1].delta) / 2,
          relative_pct: parentMean > 0
            ? (adjacent[0].relative_pct + adjacent[1].relative_pct) / 2
            : null,
        });
      }
    }
    const relative = pairs.flatMap(pair => pair.relative_pct === null ? [] : [pair.relative_pct]);
    const slower = pairs.filter(pair => pair.delta > 0).length;
    const tied = pairs.filter(pair => pair.delta === 0).length;
    const faster = pairs.filter(pair => pair.delta < 0).length;
    const blockSlower = blockDifferences.filter(block => block.delta > 0).length;
    const blockTied = blockDifferences.filter(block => block.delta === 0).length;
    const blockFaster = blockDifferences.filter(block => block.delta < 0).length;
    const pairMedian = median(relative);
    let conclusion = null;
    if (relative.length === expectedPairs) {
      if (mode === 'parent_self') conclusion = 'A/A noise';
      else if (slower === expectedPairs && pairMedian - slowdownThresholdPct > roundingTolerancePct) {
        conclusion = 'paired slowdown';
      } else {
        conclusion = 'not flagged';
      }
    }
    return {
      key,
      unit: key.endsWith('_ns') ? 'ns' : 'ms',
      pairs,
      pair_median_relative_pct: pairMedian,
      pair_relative_range_pct: relative.length ? [Math.min(...relative), Math.max(...relative)] : null,
      pair_signs: { slower, tied, faster, missing: expectedPairs - slower - tied - faster },
      pair_sign_p_value: signTest(slower, faster),
      block_median_delta: median(blockDifferences.map(block => block.delta)),
      block_median_relative_pct: median(
        blockDifferences.flatMap(block => block.relative_pct === null ? [] : [block.relative_pct])
      ),
      block_signs: {
        slower: blockSlower,
        tied: blockTied,
        faster: blockFaster,
        missing: orders.length - blockDifferences.length,
      },
      block_sign_p_value: signTest(blockSlower, blockFaster),
      conclusion,
    };
  });
}

function tryRead(read) {
  try {
    return read();
  } catch {
    return null;
  }
}

function runnerInfo() {
  const cpu = tryRead(() => JSON.parse(execFileSync('lscpu', ['--json'], {
    encoding: 'utf8',
    env: { ...process.env, LC_ALL: 'C' },
    timeout: 5000,
    killSignal: 'SIGKILL',
  })).lscpu);
  const cpuField = name => cpu?.find(row => row.field === name)?.data?.trim() || null;
  const cpuCount = name => {
    const value = Number(cpuField(name));
    return Number.isSafeInteger(value) && value > 0 ? value : null;
  };
  const cgroup = tryRead(() => readFileSync('/proc/self/cgroup', 'utf8').match(/^0::(\/.*)$/m)?.[1]);
  return {
    cpu_model: cpuField('Model name:'),
    logical_cpus: cpuCount('CPU(s):'),
    cores_per_socket: cpuCount('Core(s) per socket:'),
    sockets: cpuCount('Socket(s):'),
    cpu_max: cgroup ? tryRead(() => readFileSync(join('/sys/fs/cgroup', cgroup, 'cpu.max'), 'utf8').trim()) : null,
    affinity: tryRead(() => readFileSync('/proc/self/status', 'utf8')
      .match(/^Cpus_allowed_list:\s*([0-9,-]+)$/m)?.[1] ?? null),
  };
}

function binaryHash(binary) {
  return createHash('sha256').update(readFileSync(binary)).digest('hex');
}

function artifactImage(env) {
  return { os: env.ImageOS || null, version: env.ImageVersion || null };
}

function integrationBranch(ref) {
  return /^darksky\/np\/(?:nc|mobile)(?:-|$)/.test(ref) ? 'darksky/np/nc' : 'darksky/native-playground';
}

function stripCandidate(input, output) {
  execFileSync('strip', ['--strip-unneeded', '-o', output, input], {
    timeout: 15_000,
    killSignal: 'SIGKILL',
  });
  chmodSync(output, 0o755);
  return binaryHash(output);
}

function classifySkippedDirectParent(matchingRuns, sawExpired) {
  if (matchingRuns.length === 0) return 'no_integration_run';
  if (sawExpired) return 'artifact_expired';
  const latest = matchingRuns[0];
  if (latest.status && latest.status !== 'completed') return 'run_in_progress';
  if (latest.conclusion === 'cancelled') return 'run_cancelled';
  if (['failure', 'timed_out', 'startup_failure', 'action_required'].includes(latest.conclusion)) {
    return 'run_failed';
  }
  return 'no_artifact';
}

export function findParentArtifact(
  commits,
  repo,
  branch,
  getJson,
  { maxCommits = maxParentCommits, deadline, onDirectParentSkipped } = {}
) {
  const actions = `repos/${repo}/actions`;
  const windowCommits = commits.slice(0, maxCommits);
  let directParentSkipReason = null;
  for (const [index, commit] of windowCommits.entries()) {
    if (deadline !== undefined && performance.now() >= deadline) {
      throw new Error('Same-job benchmark time limit reached.');
    }
    const query = new URLSearchParams({ head_sha: commit, branch, event: 'push', per_page: 10 });
    const result = getJson(
      `${actions}/workflows/native-playground.yml/runs?${query}`
    );
    const matchingRuns = result.workflow_runs.filter(
      run => run.head_sha === commit && run.head_branch === branch && run.event === 'push'
    );
    let sawExpired = false;
    for (const run of matchingRuns) {
      const { artifacts } = getJson(`${actions}/runs/${run.id}/artifacts?name=${binaryArtifact}&per_page=10`);
      const artifact = artifacts.find(candidate => candidate.name === binaryArtifact && !candidate.expired);
      if (artifact) {
        return {
          commit,
          distance: index + 1,
          runId: run.id,
          attempt: run.run_attempt,
          artifact,
          directParentSkipReason: index === 0 ? null : directParentSkipReason,
        };
      }
      if (artifacts.some(candidate => candidate.name === binaryArtifact && candidate.expired)) {
        sawExpired = true;
      }
    }
    if (index === 0) {
      directParentSkipReason = classifySkippedDirectParent(matchingRuns, sawExpired);
      onDirectParentSkipped?.(directParentSkipReason);
    }
  }
  return {
    commit: null,
    distance: null,
    runId: null,
    attempt: null,
    artifact: null,
    directParentSkipReason,
  };
}

function withinDeadline(deadline, maxMs) {
  const remainingMs = Math.ceil(deadline - performance.now());
  if (remainingMs <= 0) throw new Error('Same-job benchmark time limit reached.');
  return { timeout: Math.min(maxMs, remainingMs), killSignal: 'SIGKILL' };
}

function writeCommandOutput(file, command, args, options) {
  const output = openSync(file, 'w');
  try {
    execFileSync(command, args, { ...options, stdio: ['ignore', output, 2] });
  } finally {
    closeSync(output);
  }
}

function downloadParent(source, directory, binary, repo, deadline) {
  const zip = join(directory, 'parent.zip');
  writeCommandOutput(zip, 'gh', [
    'api', '--allow-escape-sequences', `repos/${repo}/actions/artifacts/${source.artifact.id}/zip`,
  ], withinDeadline(deadline, githubRequestTimeoutMs));
  const readEntry = name => execFileSync('unzip', ['-p', zip, name], {
    encoding: 'utf8',
    ...withinDeadline(deadline, 5000),
  }).trim();
  const expectedSha = /^([0-9a-f]{64}) [ *]bs-harness$/.exec(readEntry('sha256sums.txt'))?.[1];
  if (readEntry('sha.txt') !== source.commit || !expectedSha) {
    throw new Error('The parent benchmark manifest is invalid.');
  }
  writeCommandOutput(binary, 'unzip', ['-p', zip, 'bs-harness'], withinDeadline(deadline, 15_000));
  if (binaryHash(binary) !== expectedSha) throw new Error('The parent benchmark checksum differs.');
  chmodSync(binary, 0o755);
  return expectedSha;
}

function parentImage(source, repo, getJson, deadline) {
  const jobs = getJson(`repos/${repo}/actions/runs/${source.runId}/attempts/${source.attempt}/jobs?per_page=100`).jobs;
  const job = jobs.find(candidate => candidate.name === 'Headless Linux, Web Smoke & Perf');
  const upload = job?.steps?.find(step => step.name === 'Upload Linux bs-harness binary');
  const created = Date.parse(source.artifact.created_at);
  // The artifact may come from an earlier attempt of this run.
  if (!upload || !(created >= Date.parse(upload.started_at) && created <= Date.parse(upload.completed_at))) {
    return null;
  }
  const log = execFileSync('gh', [
    'api', '--allow-escape-sequences', '-H', 'Range: bytes=0-8191', `repos/${repo}/actions/jobs/${job.id}/logs`,
  ], { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024, ...withinDeadline(deadline, 5000) });
  return parseRunnerImage(log);
}

export function parseRunnerImage(log) {
  const imageSection = /##\[group\]Runner Image[ \t]*\r?\n([\s\S]*?)##\[endgroup\]/.exec(log)?.[1];
  if (!imageSection) return null;
  return {
    os: / Image: ([^\r\n]+)/.exec(imageSection)?.[1].trim() ?? null,
    version: / Version: ([^\r\n]+)/.exec(imageSection)?.[1].trim() ?? null,
  };
}

function runSlot({ binary, commit, output, affinity, deadline }) {
  const started = performance.now();
  const args = ['bench', '--json', output, '--commit', commit];
  const env = { ...process.env };
  delete env.GH_TOKEN;
  execFileSync(affinity ? 'taskset' : binary, affinity ? ['-c', affinity, binary, ...args] : args, {
    env,
    stdio: ['ignore', 2, 2],
    ...withinDeadline(deadline, 45_000),
  });
  const payload = JSON.parse(readFileSync(output, 'utf8'));
  if (payload.commit !== commit || payload.schema_version !== 1) {
    throw new Error('Unexpected commit or schema version in slot metrics.');
  }
  const medians = Object.fromEntries(timingKeys.map(key => {
    const value = payload.benchmarks?.[key]?.median;
    return [key, Number.isFinite(value) && value >= 0 ? value : null];
  }));
  return { elapsed_ms: Math.round(performance.now() - started), medians };
}

function renderSummary(report) {
  const lines = ['### Same-job performance comparison', ''];
  lines.push(
    `Parent ${report.parent_commit ?? 'NA'}, candidate ${report.candidate_commit ?? 'NA'}.`,
    '',
    `Added time ${seconds(report.elapsed_ms)}. Parent lookup and download ${seconds(report.parent_download_ms)}.`,
    '',
  );
  if (report.parent_source) {
    const source = report.parent_source;
    const origin = report.baseline_distance === 1 ? 'direct parent' : 'ancestor fallback';
    lines.push(
      `Baseline \`baseline_sha=${report.baseline_sha}\`, \`baseline_distance=${report.baseline_distance}\` (${origin}, run ${source.run_id}).`,
      '',
    );
    if (report.baseline_distance > 1) {
      const intermediate = report.baseline_distance - 1;
      lines.push(
        `The difference also includes the ${intermediate} ${intermediate === 1 ? 'commit' : 'commits'} between the baseline and the direct parent.`,
        '',
      );
    }
  }
  if (report.direct_parent_skip_reason) {
    lines.push(`Skipped direct parent (${report.direct_parent_skip_reason}).`, '');
  }
  if (report.image_version_changed) {
    lines.push(`Runner image versions differ. Parent ${report.parent_source.image.version}, candidate ${report.candidate_image.version}.`, '');
  }
  if (report.status === 'skipped') {
    lines.push(`Skipped (${report.reason}).`, '');
    if (report.metrics.length === 0) return lines.join('\n') + '\n';
  }
  if (report.mode === 'parent_self') {
    lines.push('Stripped binaries match. The parent ran in both arms to measure noise.', '');
  }
  lines.push(
    'The report flags a slowdown only when all four pairs are slower and the relative median exceeds 10%. Smaller slowdowns can pass this rule.',
    'With four pairs, the smallest two-sided sign-test p is 0.125. Use p values for analysis across runs.',
    '',
    '| Benchmark | Block median Δ | Pair median Δ | Pair range | Slower / tied / faster / NA | Pair p | Result |',
    '|---|---:|---:|---:|---:|---:|---|'
  );
  for (const row of report.metrics) {
    const { slower, tied, faster, missing } = row.pair_signs;
    const delta = row.block_median_delta === null ? 'NA' : `${row.block_median_delta.toFixed(3)} ${row.unit}`;
    const range = row.pair_relative_range_pct?.map(percent).join(' to ') ?? 'NA';
    const p = row.pair_sign_p_value?.toFixed(3) ?? 'NA';
    const result = row.conclusion ?? 'NA';
    lines.push(`| ${row.key} | ${delta} | ${percent(row.pair_median_relative_pct)} | ${range} | ${slower} / ${tied} / ${faster} / ${missing} | ${p} | ${result} |`);
  }
  return lines.join('\n') + '\n';
}

function percent(value) {
  return value === null ? 'NA' : `${value.toFixed(2)}%`;
}

function seconds(value) {
  return value === null ? 'NA' : `${(value / 1000).toFixed(2)} s`;
}

export function compare(directory, inputBinary, env) {
  const jobStarted = Number(env.PAIRED_JOB_STARTED_AT_MS);
  if (!jobStarted || Date.now() - jobStarted >= jobStartBudgetMs) {
    appendFileSync(env.GITHUB_STEP_SUMMARY, 'Same-job performance comparison skipped (paired_budget_exceeded).\n');
    return;
  }
  const started = performance.now();
  directory = resolve(directory);
  mkdirSync(directory, { recursive: true });
  const candidateBinary = join(directory, 'candidate-bs-harness');
  const parentBinary = join(directory, 'parent-bs-harness');
  const parents = tryRead(() => JSON.parse(env.PAIRED_PARENT_COMMITS));
  const validParents = Array.isArray(parents)
    && parents.every(commit => typeof commit === 'string' && shaRe.test(commit));
  const candidateHash = tryRead(() => stripCandidate(inputBinary, candidateBinary));
  const deadline = performance.now() + measurementBudgetMs;
  const report = {
    schema_version: 1,
    candidate_commit: env.GITHUB_SHA ?? null,
    parent_commit: validParents ? parents[0] ?? null : null,
    baseline_sha: null,
    baseline_distance: null,
    direct_parent_skip_reason: null,
    status: 'skipped',
    reason: null,
    mode: null,
    stripped_sha256: { parent: null, candidate: candidateHash },
    parent_source: null,
    candidate_image: artifactImage(env),
    image_version_changed: null,
    runner: runnerInfo(),
    parent_download_ms: null,
    elapsed_ms: null,
    blocks: [],
    metrics: [],
  };
  if (!candidateHash) report.reason = 'candidate_binary_unavailable';
  else if (!validParents) report.reason = 'lineage_unavailable';
  else {
    const lookupStarted = performance.now();
    try {
      const repo = env.GITHUB_REPOSITORY;
      const getJson = endpoint => JSON.parse(execFileSync('gh', [
        'api', endpoint,
      ], { encoding: 'utf8', ...withinDeadline(deadline, githubRequestTimeoutMs) }));
      const source = findParentArtifact(parents, repo, integrationBranch(env.GITHUB_REF_NAME), getJson, {
        deadline,
        onDirectParentSkipped: reason => {
          report.direct_parent_skip_reason = reason;
        },
      });
      if (source.artifact) {
        report.stripped_sha256.parent = downloadParent(source, directory, parentBinary, repo, deadline);
        const image = tryRead(() => parentImage(source, repo, getJson, deadline)) ?? { os: null, version: null };
        report.baseline_sha = source.commit;
        report.baseline_distance = source.distance;
        report.parent_source = { commit: source.commit, run_id: source.runId, artifact_id: source.artifact.id, image };
        if (image.version && report.candidate_image.version) {
          report.image_version_changed = image.version !== report.candidate_image.version;
        }
      }
      const { parent, candidate: hash } = report.stripped_sha256;
      report.mode = comparisonMode(parent, hash);
      if (!report.mode) report.reason = 'no_parent_binary';
    } catch (error) {
      console.error(error.message);
      report.reason = performance.now() >= deadline ? 'paired_budget_exceeded' : 'parent_artifact_failed';
    }
    report.parent_download_ms = Math.round(performance.now() - lookupStarted);
  }

  if (!report.reason) {
    try {
      const parentCommit = report.parent_source.commit;
      measureBlocks(report.mode, ({ block, index, useCandidate }) => runSlot({
        binary: useCandidate ? candidateBinary : parentBinary,
        commit: useCandidate ? report.candidate_commit : parentCommit,
        output: join(directory, `block-${block}-slot-${index}.json`),
        affinity: report.runner.affinity,
        deadline,
      }), report.blocks);
      report.status = 'complete';
    } catch (error) {
      console.error(error.message);
      report.reason = performance.now() >= deadline ? 'paired_budget_exceeded' : 'benchmark_failed';
    }
    report.metrics = compareBlocks(report.blocks, report.mode);
  }

  report.elapsed_ms = Math.round(performance.now() - started);
  appendFileSync(env.GITHUB_STEP_SUMMARY, renderSummary(report));
  process.stdout.write([
    '::group::perf-paired.json',
    'PERF_PAIRED_JSON_BEGIN',
    JSON.stringify(report),
    'PERF_PAIRED_JSON_END',
    '::endgroup::',
    '',
  ].join('\n'));
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  compare(process.argv[2], process.argv[3], process.env);
}
