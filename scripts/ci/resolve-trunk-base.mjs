#!/usr/bin/env node
// Resolve the diff base commit for serialized trunk runs so commits whose
// queued runs were cancelled by GitHub concurrency are never silently skipped.

import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

export const ZERO_SHA = '0000000000000000000000000000000000000000';
const SHA_RE = /^[0-9a-f]{40}$/i;
const EXECUTED_CONCLUSIONS = new Set(['success', 'failure']);

export function isValidSha(sha) {
  return typeof sha === 'string' && SHA_RE.test(sha) && sha !== ZERO_SHA;
}

export async function selectTrunkBase({
  beforeSha = '',
  headSha = '',
  currentRunId = 0,
  runs = null,
  fallbackSha = '',
  isAncestor = () => false,
  isFailureRunCovered = async () => true,
} = {}) {
  const safeFallback = isValidSha(fallbackSha) ? fallbackSha : headSha;

  if (
    !isValidSha(beforeSha) ||
    !isValidSha(headSha) ||
    beforeSha === headSha ||
    !isAncestor(beforeSha, headSha)
  ) {
    return {
      sha: safeFallback,
      forceAll: true,
      reason: 'before_not_ancestor',
      bridgedFrom: null,
    };
  }

  if (!Array.isArray(runs)) {
    return {
      sha: beforeSha,
      forceAll: true,
      reason: 'runs_unavailable',
      bridgedFrom: null,
    };
  }

  const ordered = [...runs]
    .filter(
      run =>
        run &&
        Number.isFinite(Number(run.id)) &&
        (currentRunId <= 0 || Number(run.id) < currentRunId)
    )
    .sort((a, b) => Number(b.id) - Number(a.id));

  for (const run of ordered) {
    if (run.status !== 'completed') {
      continue;
    }
    if (!EXECUTED_CONCLUSIONS.has(run.conclusion)) {
      continue;
    }
    const candidate = run.head_sha;
    if (!isValidSha(candidate) || candidate === headSha) {
      continue;
    }
    const matchesBefore = candidate === beforeSha;
    if (!matchesBefore && !isAncestor(candidate, beforeSha)) {
      continue;
    }
    if (run.conclusion === 'failure' && !(await isFailureRunCovered(run))) {
      continue;
    }
    if (matchesBefore) {
      return {
        sha: beforeSha,
        forceAll: false,
        reason: 'previous_run_covered',
        bridgedFrom: null,
      };
    }
    return {
      sha: candidate,
      forceAll: false,
      reason: 'bridged_cancelled_runs',
      bridgedFrom: beforeSha,
    };
  }

  return {
    sha: beforeSha,
    forceAll: true,
    reason: 'no_executed_ancestor_found',
    bridgedFrom: null,
  };
}

function gitOk(args) {
  try {
    execFileSync('git', args, { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

function gitRevParse(ref) {
  try {
    return execFileSync('git', ['rev-parse', ref], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    }).trim();
  } catch {
    return '';
  }
}

function isGitAncestor(ancestor, descendant) {
  if (!isValidSha(ancestor) || !isValidSha(descendant)) {
    return false;
  }
  return gitOk(['merge-base', '--is-ancestor', ancestor, descendant]);
}

async function fetchWorkflowRuns({ repo, workflow, branch, token }) {
  if (!repo || !workflow || !branch || !token) {
    return null;
  }
  const url =
    `https://api.github.com/repos/${repo}/actions/workflows/` +
    `${encodeURIComponent(workflow)}/runs?branch=${encodeURIComponent(branch)}` +
    '&event=push&per_page=20';
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 15_000);
  try {
    const res = await fetch(url, {
      headers: {
        Accept: 'application/vnd.github+json',
        Authorization: `Bearer ${token}`,
        'User-Agent': 'affine-ci-resolve-trunk-base',
        'X-GitHub-Api-Version': '2022-11-28',
      },
      signal: controller.signal,
    });
    if (!res.ok) {
      console.error(
        `::warning::resolve-trunk-base GitHub API returned HTTP ${res.status}; falling back to force_all=true`
      );
      return null;
    }
    const body = await res.json();
    return Array.isArray(body?.workflow_runs) ? body.workflow_runs : null;
  } catch (err) {
    console.error(
      `::warning::resolve-trunk-base GitHub API request failed (${err?.message || err}); falling back to force_all=true`
    );
    return null;
  } finally {
    clearTimeout(timer);
  }
}

async function fetchChangedPathsSucceeded({ repo, runId, token }) {
  if (!repo || !runId || !token) {
    return false;
  }
  const url = `https://api.github.com/repos/${repo}/actions/runs/${runId}/jobs?per_page=100`;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 15_000);
  try {
    const res = await fetch(url, {
      headers: {
        Accept: 'application/vnd.github+json',
        Authorization: `Bearer ${token}`,
        'User-Agent': 'affine-ci-resolve-trunk-base',
        'X-GitHub-Api-Version': '2022-11-28',
      },
      signal: controller.signal,
    });
    if (!res.ok) {
      console.error(
        `::warning::resolve-trunk-base jobs lookup for run ${runId} returned HTTP ${res.status}; treating run as uncovered`
      );
      return false;
    }
    const body = await res.json();
    if (!Array.isArray(body?.jobs)) {
      return false;
    }
    return body.jobs.some(
      job =>
        job?.name === 'Changed Paths' &&
        job?.status === 'completed' &&
        job?.conclusion === 'success'
    );
  } catch (err) {
    console.error(
      `::warning::resolve-trunk-base jobs lookup for run ${runId} failed (${err?.message || err}); treating run as uncovered`
    );
    return false;
  } finally {
    clearTimeout(timer);
  }
}

function parseArgs(argv) {
  const args = {};
  for (let i = 0; i < argv.length; i += 1) {
    const key = argv[i];
    if (!key.startsWith('--')) {
      continue;
    }
    args[key.slice(2)] = argv[i + 1] ?? '';
    i += 1;
  }
  return args;
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const headSha = isValidSha(args.head) ? args.head : gitRevParse('HEAD');
  const fallbackSha = gitRevParse('HEAD~1') || headSha;
  const currentRunId = Number(args['run-id'] || 0);
  const token = process.env.GITHUB_TOKEN || process.env.GH_TOKEN || '';

  let runs = null;
  if (
    isValidSha(args.before) &&
    isValidSha(headSha) &&
    args.before !== headSha &&
    isGitAncestor(args.before, headSha)
  ) {
    runs = await fetchWorkflowRuns({
      repo: args.repo || '',
      workflow: args.workflow || 'native-playground.yml',
      branch: args.branch || '',
      token,
    });
  }

  const result = await selectTrunkBase({
    beforeSha: args.before || '',
    headSha,
    currentRunId,
    runs,
    fallbackSha,
    isAncestor: isGitAncestor,
    isFailureRunCovered: run =>
      fetchChangedPathsSucceeded({
        repo: args.repo || '',
        runId: run.id,
        token,
      }),
  });

  if (result.reason === 'bridged_cancelled_runs') {
    console.log(
      `::notice::Bridged cancelled trunk run(s): diff base ${result.sha.slice(0, 10)} (before was ${result.bridgedFrom.slice(0, 10)})`
    );
  } else {
    console.log(
      `Resolved trunk base ${result.sha.slice(0, 10)} (force_all=${result.forceAll}, reason=${result.reason})`
    );
  }

  if (args['github-output']) {
    appendFileSync(
      args['github-output'],
      `sha=${result.sha}\nforce_all=${result.forceAll}\n`
    );
  }
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  main().catch(err => {
    console.error(err);
    process.exit(1);
  });
}
