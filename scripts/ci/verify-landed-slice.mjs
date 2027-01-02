#!/usr/bin/env node
// Shadow verifier for landed Native Playground slices:
// 1. Exact replay Tree SHA check via an isolated temporary GIT_INDEX_FILE (never trusts
//    `git patch-id --stable` alone, which ignores whitespace differences).
// 2. Linear single-parent commit, expected Author/Committer identity, and zero AI trailers.
// 3. Dual-workflow CI check verification (`Native Playground CI` + `Native Playground Mobile CI`)
//    strictly bound to workflow path and head_sha.

import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

export const DEFAULT_EXPECTED_AUTHOR = 'DarkSky <darksky2048@gmail.com>';
export const DEFAULT_EXPECTED_COMMITTER = 'DarkSky <darksky2048@gmail.com>';
export const REQUIRED_WORKFLOWS = [
  {
    name: 'Native Playground CI',
    path: '.github/workflows/native-playground.yml',
  },
  {
    name: 'Native Playground Mobile CI',
    path: '.github/workflows/np-mobile.yml',
  },
];
export const REQUIRED_WORKFLOW_NAMES = REQUIRED_WORKFLOWS.map(wf => wf.name);

const ALLOWED_NON_SUCCESS_JOB_CONCLUSIONS = new Set(['skipped']);
const ROUTING_GATE_JOB_NAMES = new Set(['Changed Paths']);
const AI_TRAILER_PATTERNS = [
  { name: 'Co-Authored-By trailer', re: /^\s*co-authored-by\s*:/im },
  {
    name: 'Generated-by/Generated-with trailer',
    re: /^\s*generated-(?:by|with)\s*:/im,
  },
  {
    name: 'Generated-with attribution line',
    re: /^\s*(?:🤖\s*)?generated\s+with\b/im,
  },
  {
    name: 'Bot/AI Signed-off-by trailer',
    re: /^\s*signed-off-by\s*:.*(?:\[bot\]|\b(?:bot|ai|claude|codex|copilot|gemini|gpt|anthropic|openai|cursor|devin)\b)/im,
  },
];

function runGit(repo, args, { env = process.env, input } = {}) {
  return execFileSync('git', ['-C', repo, ...args], {
    env,
    input,
    encoding: 'utf8',
    stdio: ['pipe', 'pipe', 'pipe'],
    maxBuffer: 64 * 1024 * 1024,
  });
}

function normalizeWorkflowSpecs(requiredWorkflows) {
  const byName = new Map(REQUIRED_WORKFLOWS.map(wf => [wf.name, wf]));
  return requiredWorkflows.map(entry => {
    if (typeof entry === 'string') {
      return byName.get(entry) || { name: entry, path: null };
    }
    return { name: entry.name, path: entry.path || null };
  });
}

export function computeStablePatchId(patchBytes) {
  const out = execFileSync('git', ['patch-id', '--stable'], {
    input: patchBytes,
    encoding: 'utf8',
    stdio: ['pipe', 'pipe', 'pipe'],
    maxBuffer: 64 * 1024 * 1024,
  }).trim();
  if (!out) {
    return null;
  }
  return out.split(/\s+/)[0] || null;
}

export function computeReplayTree({
  repo,
  parent,
  patchPath = null,
  patchContent = null,
}) {
  if (!repo) {
    return { ok: false, error: 'missing --repo path' };
  }
  if (!parent) {
    return { ok: false, error: 'missing --parent commit' };
  }
  const patchBytes =
    patchContent !== null && patchContent !== undefined
      ? Buffer.isBuffer(patchContent)
        ? patchContent
        : Buffer.from(String(patchContent), 'utf8')
      : patchPath
        ? readFileSync(patchPath)
        : null;
  if (!patchBytes) {
    return { ok: false, error: 'missing --patch file or patchContent' };
  }

  const tmpDir = mkdtempSync(join(tmpdir(), 'verify-landed-slice-'));
  const env = { ...process.env, GIT_INDEX_FILE: join(tmpDir, 'index') };
  try {
    const parentSha = runGit(repo, ['rev-parse', `${parent}^{commit}`], {
      env,
    }).trim();
    runGit(repo, ['read-tree', parentSha], { env });
    runGit(repo, ['apply', '--cached', '--whitespace=error', '-'], {
      env,
      input: patchBytes,
    });
    const replayedTreeSha = runGit(repo, ['write-tree'], { env }).trim();
    const stablePatchId = computeStablePatchId(patchBytes);
    return {
      ok: true,
      parentSha,
      replayedTreeSha,
      stablePatchId,
      error: null,
    };
  } catch (err) {
    const stderr = err?.stderr ? String(err.stderr).trim() : '';
    const detail = stderr || err?.message || String(err);
    return {
      ok: false,
      parentSha: null,
      replayedTreeSha: null,
      stablePatchId: null,
      error: `patch replay failed: ${detail}`,
    };
  } finally {
    rmSync(tmpDir, { recursive: true, force: true });
  }
}

export function verifyCommitMetadata({
  repo,
  commit,
  expectedAuthor = DEFAULT_EXPECTED_AUTHOR,
  expectedCommitter = DEFAULT_EXPECTED_COMMITTER,
}) {
  const errors = [];
  if (!repo || !commit) {
    return {
      ok: false,
      errors: ['verifyCommitMetadata requires repo and commit'],
    };
  }

  let raw;
  try {
    raw = runGit(repo, [
      'show',
      '-s',
      '--format=%H%x00%P%x00%T%x00%an <%ae>%x00%cn <%ce>%x00%B',
      commit,
    ]);
  } catch (err) {
    return {
      ok: false,
      errors: [`unable to inspect commit ${commit}: ${err.message}`],
    };
  }

  const [commitSha, parentsRaw, treeSha, author, committer, ...rest] =
    raw.split('\0');
  const message = rest.join('\0');
  const parents = parentsRaw.trim().split(/\s+/).filter(Boolean);

  if (parents.length !== 1) {
    errors.push(
      `commit ${commitSha} must be linear with exactly 1 parent, found ${parents.length}`
    );
  }
  if (author !== expectedAuthor) {
    errors.push(
      `commit ${commitSha} author mismatch: expected "${expectedAuthor}", got "${author}"`
    );
  }
  if (committer !== expectedCommitter) {
    errors.push(
      `commit ${commitSha} committer mismatch: expected "${expectedCommitter}", got "${committer}"`
    );
  }
  for (const { name, re } of AI_TRAILER_PATTERNS) {
    if (re.test(message)) {
      errors.push(`commit ${commitSha} contains forbidden ${name}`);
    }
  }

  let stablePatchId = null;
  try {
    const diff = runGit(repo, ['show', '--format=', commitSha]);
    stablePatchId = computeStablePatchId(diff);
  } catch {
    stablePatchId = null;
  }

  return {
    ok: errors.length === 0,
    errors,
    commitSha,
    parentSha: parents[0] || null,
    parents,
    treeSha,
    author,
    committer,
    stablePatchId,
  };
}

export function verifyDualCiChecks(
  payload,
  { requiredWorkflows = REQUIRED_WORKFLOWS, expectedHeadSha = null } = {}
) {
  const errors = [];
  const workflows = {};
  const runs = Array.isArray(payload?.workflow_runs)
    ? payload.workflow_runs
    : Array.isArray(payload)
      ? payload
      : null;

  if (!runs) {
    return {
      ok: false,
      errors: ['CI checks payload must contain a workflow_runs array'],
      workflows,
    };
  }

  const specs = normalizeWorkflowSpecs(requiredWorkflows);
  const observedHeadShas = new Set();
  const seenRunIds = new Map();

  for (const spec of specs) {
    const requiredName = spec.name;
    const requiredPath = spec.path;
    const byName = runs
      .filter(run => run && run.name === requiredName)
      .sort((a, b) => Number(b.id || 0) - Number(a.id || 0));
    const matching = requiredPath
      ? byName.filter(run => run.path === requiredPath)
      : byName;

    if (matching.length === 0) {
      if (requiredPath && byName.length > 0) {
        const seenPaths = byName.map(r => r.path || '<missing>').join(', ');
        errors.push(
          `workflow "${requiredName}" path mismatch: expected "${requiredPath}", found [${seenPaths}]`
        );
        workflows[requiredName] = { ok: false, reason: 'path_mismatch' };
      } else {
        errors.push(`missing required CI workflow "${requiredName}"`);
        workflows[requiredName] = { ok: false, reason: 'missing' };
      }
      continue;
    }

    const run = matching[0];
    const wfErrors = [];
    const runId = Number.isInteger(run.id) && run.id > 0 ? run.id : null;
    if (runId === null) {
      wfErrors.push(
        `workflow "${requiredName}" is missing a valid positive integer run id`
      );
    } else if (seenRunIds.has(runId)) {
      wfErrors.push(
        `workflow "${requiredName}" reuses run id ${runId} already claimed by "${seenRunIds.get(runId)}"`
      );
    } else {
      seenRunIds.set(runId, requiredName);
    }
    const runHeadSha =
      typeof run.head_sha === 'string' && run.head_sha.trim()
        ? run.head_sha.trim()
        : null;
    if (!runHeadSha) {
      wfErrors.push(`workflow "${requiredName}" is missing head_sha`);
    } else {
      observedHeadShas.add(runHeadSha);
      if (expectedHeadSha && runHeadSha !== expectedHeadSha) {
        wfErrors.push(
          `workflow "${requiredName}" head_sha mismatch: expected "${expectedHeadSha}", got "${runHeadSha}"`
        );
      }
    }

    if (run.status !== 'completed') {
      wfErrors.push(
        `workflow "${requiredName}" status is "${run.status}", expected "completed"`
      );
    }
    if (run.conclusion !== 'success') {
      wfErrors.push(
        `workflow "${requiredName}" conclusion is "${run.conclusion}", expected "success"`
      );
    }

    const jobs = Array.isArray(run.jobs) ? run.jobs : null;
    if (!jobs) {
      wfErrors.push(
        `workflow "${requiredName}" is missing a jobs array to verify active passing jobs`
      );
    } else {
      let successCount = 0;
      const badJobs = [];
      for (const job of jobs) {
        if (!job) {
          badJobs.push('<invalid job entry>');
          continue;
        }
        const jobName =
          typeof job.name === 'string' && job.name.trim()
            ? job.name.trim()
            : null;
        if (!jobName) {
          badJobs.push('<unnamed> (missing name)');
          continue;
        }
        if (
          runId !== null &&
          (!Number.isInteger(job.run_id) || job.run_id !== runId)
        ) {
          badJobs.push(
            `${jobName} (run_id=${job.run_id ?? '<missing>'} != ${runId})`
          );
          continue;
        }
        const jobHeadSha =
          typeof job.head_sha === 'string' && job.head_sha.trim()
            ? job.head_sha.trim()
            : null;
        if (runHeadSha && jobHeadSha !== runHeadSha) {
          badJobs.push(
            `${jobName} (head_sha=${jobHeadSha ?? '<missing>'} != ${runHeadSha})`
          );
          continue;
        }
        const hasRunAttempt =
          run.run_attempt !== undefined && run.run_attempt !== null;
        const hasJobAttempt =
          job.run_attempt !== undefined && job.run_attempt !== null;
        if (
          (hasRunAttempt || hasJobAttempt) &&
          (!Number.isInteger(run.run_attempt) ||
            run.run_attempt <= 0 ||
            !Number.isInteger(job.run_attempt) ||
            job.run_attempt <= 0 ||
            job.run_attempt !== run.run_attempt)
        ) {
          badJobs.push(
            `${jobName} (run_attempt=${job.run_attempt ?? '<missing>'} != ${run.run_attempt ?? '<missing>'})`
          );
          continue;
        }
        if (job.status !== 'completed') {
          badJobs.push(`${jobName} (status=${job.status})`);
        } else if (job.conclusion === 'success') {
          if (!ROUTING_GATE_JOB_NAMES.has(jobName)) {
            successCount += 1;
          }
        } else if (!ALLOWED_NON_SUCCESS_JOB_CONCLUSIONS.has(job.conclusion)) {
          badJobs.push(`${jobName} (conclusion=${job.conclusion})`);
        }
      }
      if (successCount <= 0) {
        wfErrors.push(
          `workflow "${requiredName}" has 0 successful non-routing jobs (requires > 0)`
        );
      }
      if (badJobs.length > 0) {
        wfErrors.push(
          `workflow "${requiredName}" has failed/cancelled/incomplete jobs: ${badJobs.join(', ')}`
        );
      }
      workflows[requiredName] = {
        ok: wfErrors.length === 0,
        path: run.path || null,
        headSha: runHeadSha,
        status: run.status,
        conclusion: run.conclusion,
        successJobs: successCount,
        totalJobs: jobs.length,
        badJobs,
      };
    }

    if (!workflows[requiredName]) {
      workflows[requiredName] = {
        ok: false,
        path: run.path || null,
        headSha: runHeadSha,
        status: run.status,
        conclusion: run.conclusion,
      };
    }
    errors.push(...wfErrors);
  }

  if (observedHeadShas.size > 1) {
    errors.push(
      `CI workflows do not share the same head_sha: [${[...observedHeadShas].join(', ')}]`
    );
  }

  return {
    ok: errors.length === 0,
    errors,
    headSha: observedHeadShas.size === 1 ? [...observedHeadShas][0] : null,
    workflows,
  };
}

export function fetchDualCiChecksFromGh({
  ghRepo,
  ciCommit,
  requiredWorkflows = REQUIRED_WORKFLOWS,
}) {
  const runsJson = execFileSync(
    'gh',
    ['api', `repos/${ghRepo}/actions/runs?head_sha=${ciCommit}&per_page=100`],
    { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }
  );
  const parsed = JSON.parse(runsJson);
  const allRuns = Array.isArray(parsed.workflow_runs)
    ? parsed.workflow_runs
    : [];
  const specs = normalizeWorkflowSpecs(requiredWorkflows);
  const selectedRuns = [];

  for (const spec of specs) {
    const latest = allRuns
      .filter(
        run =>
          run &&
          run.name === spec.name &&
          (!spec.path || run.path === spec.path) &&
          run.head_sha === ciCommit
      )
      .sort((a, b) => Number(b.id || 0) - Number(a.id || 0))[0];
    if (!latest) {
      continue;
    }
    const jobsJson = execFileSync(
      'gh',
      [
        'api',
        '--paginate',
        '--slurp',
        `repos/${ghRepo}/actions/runs/${latest.id}/jobs?per_page=100`,
      ],
      {
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'pipe'],
        maxBuffer: 64 * 1024 * 1024,
      }
    );
    const pages = JSON.parse(jobsJson);
    const pageList = Array.isArray(pages) ? pages : [pages];
    const jobs = pageList.flatMap(page =>
      Array.isArray(page?.jobs) ? page.jobs : []
    );
    const totalCount =
      typeof pageList[0]?.total_count === 'number'
        ? pageList[0].total_count
        : null;
    if (totalCount !== null && jobs.length < totalCount) {
      throw new Error(
        `truncated jobs response for workflow "${latest.name}" run ${latest.id}: got ${jobs.length} of ${totalCount}`
      );
    }
    selectedRuns.push({
      id: latest.id,
      name: latest.name,
      path: latest.path,
      head_sha: latest.head_sha,
      run_attempt: latest.run_attempt,
      status: latest.status,
      conclusion: latest.conclusion,
      jobs,
    });
  }

  return { workflow_runs: selectedRuns };
}

export function verifyLandedSlice({
  repo = process.cwd(),
  commit = null,
  parent = null,
  patchPath = null,
  patchContent = null,
  expectedTree = null,
  expectedAuthor = DEFAULT_EXPECTED_AUTHOR,
  expectedCommitter = DEFAULT_EXPECTED_COMMITTER,
  checksJsonPath = null,
  checksPayload = null,
  ghRepo = null,
  ciCommit = null,
  requiredWorkflows = REQUIRED_WORKFLOWS,
  allowPartial = false,
} = {}) {
  const errors = [];
  let commitResult = null;
  let replayResult = null;
  let ciReplayResult = null;
  let ciResult = null;

  const hasCommit = Boolean(commit);
  const hasReplay = Boolean(patchPath || patchContent !== null);
  const effectiveCiCommitArg = ciCommit || commit || null;

  if (ghRepo && !effectiveCiCommitArg) {
    errors.push('--gh-repo requires --ci-commit (or --commit)');
  }
  if (ciCommit && !ghRepo && !checksJsonPath && !checksPayload) {
    errors.push(
      '--ci-commit requires --gh-repo, --checks-json, or checksPayload'
    );
  }

  const hasCi = Boolean(
    checksJsonPath || checksPayload || (ghRepo && effectiveCiCommitArg)
  );

  if (!allowPartial) {
    const missing = [];
    if (!hasCommit) missing.push('commit (--commit)');
    if (!hasReplay) missing.push('patch replay (--patch)');
    if (!hasCi)
      missing.push('dual CI checks (--checks-json or --gh-repo + --ci-commit)');
    if (missing.length > 0) {
      errors.push(
        `incomplete landed-slice verification: missing ${missing.join(', ')}`
      );
    }
  } else if (!hasCommit && !hasReplay && !hasCi) {
    return {
      ok: false,
      errors:
        errors.length > 0
          ? errors
          : [
              'no verification target specified (pass --commit, --patch, and/or --checks-json / --gh-repo + --ci-commit)',
            ],
    };
  }

  if (hasCommit) {
    commitResult = verifyCommitMetadata({
      repo,
      commit,
      expectedAuthor,
      expectedCommitter,
    });
    errors.push(...commitResult.errors);
    if (
      expectedTree &&
      commitResult.treeSha &&
      commitResult.treeSha !== expectedTree
    ) {
      errors.push(
        `commit tree SHA mismatch: expected "${expectedTree}", got "${commitResult.treeSha}"`
      );
    }
  }

  if (hasReplay) {
    let replayParent = parent || null;
    if (hasCommit) {
      if (parent && commitResult?.parentSha) {
        try {
          const resolvedParent = runGit(repo, [
            'rev-parse',
            `${parent}^{commit}`,
          ]).trim();
          if (resolvedParent !== commitResult.parentSha) {
            errors.push(
              `--parent (${resolvedParent}) does not match commit ${commitResult.commitSha} real parent (${commitResult.parentSha})`
            );
          }
        } catch (err) {
          errors.push(`unable to resolve --parent ${parent}: ${err.message}`);
        }
      }
      replayParent = commitResult?.parentSha || null;
    }

    const targetTree = expectedTree || commitResult?.treeSha || null;
    if (!targetTree) {
      errors.push(
        'patch replay verification requires --expected-tree or --commit to supply the target Tree SHA'
      );
    } else if (replayParent) {
      replayResult = computeReplayTree({
        repo,
        parent: replayParent,
        patchPath,
        patchContent,
      });
      if (!replayResult.ok) {
        errors.push(replayResult.error);
      } else if (replayResult.replayedTreeSha !== targetTree) {
        errors.push(
          `replayed Tree SHA mismatch: expected "${targetTree}", got "${replayResult.replayedTreeSha}"`
        );
      }
    } else {
      errors.push('patch replay verification requires a valid parent commit');
    }
  }

  let resolvedCiCommitSha = null;
  if (effectiveCiCommitArg) {
    try {
      resolvedCiCommitSha = runGit(repo, [
        'rev-parse',
        `${effectiveCiCommitArg}^{commit}`,
      ]).trim();
    } catch {
      resolvedCiCommitSha = effectiveCiCommitArg;
    }
  }

  // When reusing a topic-branch R1 CI green SHA different from the landed commit,
  // verify that replaying the exact same patch onto ciCommit^1 matches ciCommit^{tree}.
  if (
    ciCommit &&
    resolvedCiCommitSha &&
    commitResult?.commitSha &&
    resolvedCiCommitSha !== commitResult.commitSha &&
    hasReplay
  ) {
    const ciMeta = verifyCommitMetadata({
      repo,
      commit: resolvedCiCommitSha,
      expectedAuthor,
      expectedCommitter,
    });
    if (!ciMeta.ok) {
      errors.push(
        ...ciMeta.errors.map(
          err => `--ci-commit ${resolvedCiCommitSha}: ${err}`
        )
      );
    } else if (!ciMeta.parentSha || !ciMeta.treeSha) {
      errors.push(
        `unable to verify --ci-commit ${resolvedCiCommitSha} against patch: missing parent/tree`
      );
    } else {
      ciReplayResult = computeReplayTree({
        repo,
        parent: ciMeta.parentSha,
        patchPath,
        patchContent,
      });
      if (!ciReplayResult.ok) {
        errors.push(
          `--ci-commit ${resolvedCiCommitSha} patch replay failed: ${ciReplayResult.error}`
        );
      } else if (ciReplayResult.replayedTreeSha !== ciMeta.treeSha) {
        errors.push(
          `--ci-commit ${resolvedCiCommitSha} Tree SHA mismatch: replayed "${ciReplayResult.replayedTreeSha}", got "${ciMeta.treeSha}"`
        );
      }
    }
  }

  if (hasCi) {
    try {
      const payload =
        checksPayload ||
        (checksJsonPath
          ? JSON.parse(readFileSync(checksJsonPath, 'utf8'))
          : fetchDualCiChecksFromGh({
              ghRepo,
              ciCommit: resolvedCiCommitSha,
              requiredWorkflows,
            }));
      ciResult = verifyDualCiChecks(payload, {
        requiredWorkflows,
        expectedHeadSha: resolvedCiCommitSha,
      });
      errors.push(...ciResult.errors);
    } catch (err) {
      errors.push(`unable to load CI checks: ${err.message}`);
    }
  }

  return {
    ok: errors.length === 0,
    errors,
    commit: commitResult,
    replay: replayResult,
    ciReplay: ciReplayResult,
    ci: ciResult,
  };
}

export function parseCliArgs(argv) {
  const opts = {};
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) {
        throw new Error(`missing value for ${arg}`);
      }
      i += 1;
      return argv[i];
    };
    switch (arg) {
      case '--repo':
        opts.repo = next();
        break;
      case '--commit':
        opts.commit = next();
        break;
      case '--parent':
        opts.parent = next();
        break;
      case '--patch':
        opts.patchPath = next();
        break;
      case '--expected-tree':
        opts.expectedTree = next();
        break;
      case '--expected-author':
        opts.expectedAuthor = next();
        break;
      case '--expected-committer':
        opts.expectedCommitter = next();
        break;
      case '--checks-json':
        opts.checksJsonPath = next();
        break;
      case '--gh-repo':
        opts.ghRepo = next();
        break;
      case '--ci-commit':
        opts.ciCommit = next();
        break;
      default:
        throw new Error(`unknown argument: ${arg}`);
    }
  }
  return opts;
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(resolve(process.argv[1])).href
) {
  try {
    const opts = parseCliArgs(process.argv.slice(2));
    const result = verifyLandedSlice(opts);
    process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
    if (!result.ok) {
      process.exitCode = 1;
    }
  } catch (err) {
    process.stderr.write(`verify-landed-slice error: ${err.message}\n`);
    process.exitCode = 1;
  }
}
