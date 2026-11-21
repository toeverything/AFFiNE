import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const gitTimeoutMs = 10_000;
export const maxParentCommits = 10;

export function firstParentCommits(cwd, maxCount = maxParentCommits) {
  const gitOptions = { cwd, encoding: 'utf8', timeout: gitTimeoutMs, killSignal: 'SIGKILL' };
  const git = args => execFileSync('git', args, gitOptions).trim();
  // Read the raw parent list so a shallow boundary cannot look like a root.
  const commit = git(['cat-file', 'commit', 'HEAD']).split('\n\n', 1)[0];
  const parent = /^parent ([0-9a-f]{40})$/m.exec(commit)?.[1];
  if (!parent) return [];
  return git(['rev-list', '--first-parent', `--max-count=${maxCount}`, parent])
    .split('\n')
    .filter(Boolean);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    const parents = firstParentCommits(process.cwd());
    appendFileSync(process.env.GITHUB_OUTPUT, `parent_commits=${JSON.stringify(parents)}\n`);
  } catch (error) {
    console.error(`::warning::Cannot resolve first-parent perf commits. ${error.message}`);
    process.exitCode = 1;
  }
}
