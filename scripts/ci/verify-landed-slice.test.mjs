import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync, unlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
  computeReplayTree,
  computeStablePatchId,
  verifyCommitMetadata,
  verifyDualCiChecks,
  verifyLandedSlice,
} from './verify-landed-slice.mjs';

const DARKSKY_ENV = {
  GIT_AUTHOR_NAME: 'DarkSky',
  GIT_AUTHOR_EMAIL: 'darksky2048@gmail.com',
  GIT_COMMITTER_NAME: 'DarkSky',
  GIT_COMMITTER_EMAIL: 'darksky2048@gmail.com',
};

function git(repo, args, extraEnv = {}) {
  return execFileSync('git', ['-C', repo, ...args], {
    env: { ...process.env, ...DARKSKY_ENV, ...extraEnv },
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim();
}

function makeTempRepo(t) {
  const dir = mkdtempSync(join(tmpdir(), 'verify-landed-slice-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  git(dir, ['init', '-b', 'main']);
  writeFileSync(join(dir, 'sample.txt'), 'hello\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'chore: initial commit']);
  const baseSha = git(dir, ['rev-parse', 'HEAD']);
  return { dir, baseSha };
}

function greenCiPayload(headSha = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa') {
  return {
    workflow_runs: [
      {
        id: 101,
        name: 'Native Playground CI',
        path: '.github/workflows/native-playground.yml',
        head_sha: headSha,
        run_attempt: 1,
        status: 'completed',
        conclusion: 'success',
        jobs: [
          {
            name: 'Changed Paths',
            run_id: 101,
            head_sha: headSha,
            run_attempt: 1,
            status: 'completed',
            conclusion: 'success',
          },
          {
            name: 'Rust Lint & Invariants',
            run_id: 101,
            head_sha: headSha,
            run_attempt: 1,
            status: 'completed',
            conclusion: 'success',
          },
          {
            name: 'Skipped Optional Job',
            run_id: 101,
            head_sha: headSha,
            run_attempt: 1,
            status: 'completed',
            conclusion: 'skipped',
          },
        ],
      },
      {
        id: 102,
        name: 'Native Playground Mobile CI',
        path: '.github/workflows/np-mobile.yml',
        head_sha: headSha,
        run_attempt: 1,
        status: 'completed',
        conclusion: 'success',
        jobs: [
          {
            name: 'Changed Paths',
            run_id: 102,
            head_sha: headSha,
            run_attempt: 1,
            status: 'completed',
            conclusion: 'success',
          },
          {
            name: 'iOS Smoke',
            run_id: 102,
            head_sha: headSha,
            run_attempt: 1,
            status: 'completed',
            conclusion: 'success',
          },
        ],
      },
    ],
  };
}

void test('passes on clean linear replay with matching Tree SHA, identity, and dual green CI', t => {
  const { dir, baseSha } = makeTempRepo(t);
  writeFileSync(join(dir, 'sample.txt'), 'A B\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'fix(ci): update sample content']);

  const commitSha = git(dir, ['rev-parse', 'HEAD']);
  const treeSha = git(dir, ['rev-parse', 'HEAD^{tree}']);
  const patchPath = join(dir, 'slice.patch');
  const patch = git(dir, ['format-patch', '-1', commitSha, '--stdout']);
  writeFileSync(patchPath, `${patch}\n`, 'utf8');

  const checksPath = join(dir, 'checks.json');
  writeFileSync(checksPath, JSON.stringify(greenCiPayload(commitSha)), 'utf8');

  const result = verifyLandedSlice({
    repo: dir,
    commit: commitSha,
    parent: baseSha,
    patchPath,
    expectedTree: treeSha,
    checksJsonPath: checksPath,
  });

  assert.equal(result.ok, true, JSON.stringify(result, null, 2));
  assert.equal(result.errors.length, 0);
  assert.equal(result.replay.replayedTreeSha, treeSha);
  assert.equal(result.commit.treeSha, treeSha);
  assert.ok(result.replay.stablePatchId);
  assert.equal(result.ci.ok, true);
  assert.equal(result.ci.headSha, commitSha);
});

void test('rejects whitespace tampering ("A B" vs "AB") even when Stable Patch-ID is identical', t => {
  const { dir, baseSha } = makeTempRepo(t);

  // Commit A: writes "A B\n"
  writeFileSync(join(dir, 'sample.txt'), 'A B\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'fix(ci): write spaced content']);
  const commitA = git(dir, ['rev-parse', 'HEAD']);
  const treeA = git(dir, ['rev-parse', 'HEAD^{tree}']);
  const patchA = `${git(dir, ['diff', baseSha, commitA])}\n`;

  // Commit B (from same base): writes "AB\n" (same stable patch-id, different Tree SHA!)
  git(dir, ['checkout', '--detach', baseSha]);
  writeFileSync(join(dir, 'sample.txt'), 'AB\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'fix(ci): write unspaced content']);
  const commitB = git(dir, ['rev-parse', 'HEAD']);
  const treeB = git(dir, ['rev-parse', 'HEAD^{tree}']);
  const patchB = `${git(dir, ['diff', baseSha, commitB])}\n`;

  // Confirm the whitespace-only collision premise: Stable Patch-ID collides, Tree SHA differs.
  assert.equal(computeStablePatchId(patchA), computeStablePatchId(patchB));
  assert.notEqual(treeA, treeB);

  const replayA = computeReplayTree({
    repo: dir,
    parent: baseSha,
    patchContent: patchA,
  });
  assert.equal(replayA.ok, true);
  assert.equal(replayA.replayedTreeSha, treeA);

  const result = verifyLandedSlice({
    repo: dir,
    commit: commitB,
    parent: baseSha,
    patchContent: patchA,
    checksPayload: greenCiPayload(commitB),
  });
  assert.equal(result.ok, false);
  assert.match(result.errors.join('\n'), /replayed Tree SHA mismatch/);
});

void test('rejects stale --parent that would hide an unrelated file deletion on trunk', t => {
  const { dir, baseSha: commitA } = makeTempRepo(t);

  // Trunk advances to B adding `other.txt`.
  writeFileSync(join(dir, 'other.txt'), 'keep me\n', 'utf8');
  git(dir, ['add', 'other.txt']);
  git(dir, ['commit', '-m', 'feat(ci): add other file']);
  const commitB = git(dir, ['rev-parse', 'HEAD']);

  // Patch intended for A -> A' only modifies `sample.txt`.
  git(dir, ['checkout', '--detach', commitA]);
  writeFileSync(join(dir, 'sample.txt'), 'updated\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'fix(ci): update sample']);
  const commitAPrime = git(dir, ['rev-parse', 'HEAD']);
  const patchA = `${git(dir, ['diff', commitA, commitAPrime])}\n`;

  // Bad landed commit C has parent B, modifies `sample.txt`, AND deletes `other.txt`
  // so its tree happens to match replaying patchA onto stale parent A!
  git(dir, ['checkout', '--detach', commitB]);
  writeFileSync(join(dir, 'sample.txt'), 'updated\n', 'utf8');
  unlinkSync(join(dir, 'other.txt'));
  git(dir, ['add', '-A']);
  git(dir, ['commit', '-m', 'fix(ci): bad land dropping other.txt']);
  const commitC = git(dir, ['rev-parse', 'HEAD']);

  const res = verifyLandedSlice({
    repo: dir,
    commit: commitC,
    parent: commitA,
    patchContent: patchA,
    checksPayload: greenCiPayload(commitC),
  });
  assert.equal(res.ok, false);
  assert.match(res.errors.join('\n'), /does not match commit .* real parent/);
  assert.match(res.errors.join('\n'), /replayed Tree SHA mismatch/);
});

void test('validates topic-branch --ci-commit replay and rejects unrelated green CI commit', t => {
  const { dir, baseSha } = makeTempRepo(t);

  // Topic branch commit R1 (tested by CI) modifies `sample.txt`.
  writeFileSync(join(dir, 'sample.txt'), 'from-slice\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'fix(ci): topic slice']);
  const topicSha = git(dir, ['rev-parse', 'HEAD']);
  const slicePatch = `${git(dir, ['diff', baseSha, topicSha])}\n`;

  // Trunk advances with unrelated file, then same slice lands cleanly.
  git(dir, ['checkout', '--detach', baseSha]);
  writeFileSync(join(dir, 'trunk.txt'), 'trunk\n', 'utf8');
  git(dir, ['add', 'trunk.txt']);
  git(dir, ['commit', '-m', 'chore: trunk move']);
  const trunkSha = git(dir, ['rev-parse', 'HEAD']);

  writeFileSync(join(dir, 'sample.txt'), 'from-slice\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'fix(ci): landed slice']);
  const landedSha = git(dir, ['rev-parse', 'HEAD']);

  // Valid reuse of topicSha CI green run passes.
  const okRes = verifyLandedSlice({
    repo: dir,
    commit: landedSha,
    patchContent: slicePatch,
    ciCommit: topicSha,
    checksPayload: greenCiPayload(topicSha),
  });
  assert.equal(okRes.ok, true, JSON.stringify(okRes, null, 2));

  // Unrelated green commit (trunkSha) MUST be rejected because patch replay does not match its tree.
  const badRes = verifyLandedSlice({
    repo: dir,
    commit: landedSha,
    patchContent: slicePatch,
    ciCommit: trunkSha,
    checksPayload: greenCiPayload(trunkSha),
  });
  assert.equal(badRes.ok, false);
  assert.match(badRes.errors.join('\n'), /--ci-commit .* Tree SHA mismatch/);
});

void test('rejects merge commits, wrong author/committer identity, and AI trailers without false positives', t => {
  const { dir, baseSha } = makeTempRepo(t);

  // Clean commit subject mentioning "generated with the toolchain" MUST pass!
  writeFileSync(join(dir, 'sample.txt'), 'ok-msg\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, [
    'commit',
    '-m',
    'fix(ci): update files generated with the toolchain',
  ]);
  const cleanSha = git(dir, ['rev-parse', 'HEAD']);
  assert.equal(verifyCommitMetadata({ repo: dir, commit: cleanSha }).ok, true);

  // Merge commit (2 parents)
  git(dir, ['checkout', '-b', 'side', baseSha]);
  writeFileSync(join(dir, 'side.txt'), 'side\n', 'utf8');
  git(dir, ['add', 'side.txt']);
  git(dir, ['commit', '-m', 'feat(ci): side branch']);

  git(dir, ['checkout', 'main']);
  writeFileSync(join(dir, 'main.txt'), 'main\n', 'utf8');
  git(dir, ['add', 'main.txt']);
  git(dir, ['commit', '-m', 'feat(ci): main branch']);
  git(dir, ['merge', '--no-ff', 'side', '-m', 'merge side']);
  const mergeSha = git(dir, ['rev-parse', 'HEAD']);

  const mergeRes = verifyCommitMetadata({ repo: dir, commit: mergeSha });
  assert.equal(mergeRes.ok, false);
  assert.match(mergeRes.errors.join('\n'), /exactly 1 parent, found 2/);

  // Wrong author
  git(dir, ['checkout', '--detach', baseSha]);
  writeFileSync(join(dir, 'sample.txt'), 'wrong-author\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'fix(ci): wrong author'], {
    GIT_AUTHOR_NAME: 'Someone Else',
    GIT_AUTHOR_EMAIL: 'someone@example.com',
  });
  const wrongAuthorSha = git(dir, ['rev-parse', 'HEAD']);
  const authorRes = verifyCommitMetadata({ repo: dir, commit: wrongAuthorSha });
  assert.equal(authorRes.ok, false);
  assert.match(authorRes.errors.join('\n'), /author mismatch/);

  // Co-Authored-By trailer
  git(dir, ['checkout', '--detach', baseSha]);
  writeFileSync(join(dir, 'sample.txt'), 'trailer1\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, [
    'commit',
    '-m',
    'fix(ci): with trailer\n\nCo-Authored-By: Bot <bot@example.com>',
  ]);
  const coAuthSha = git(dir, ['rev-parse', 'HEAD']);
  const coAuthRes = verifyCommitMetadata({ repo: dir, commit: coAuthSha });
  assert.equal(coAuthRes.ok, false);
  assert.match(coAuthRes.errors.join('\n'), /Co-Authored-By/);

  // Generated-by trailer
  git(dir, ['checkout', '--detach', baseSha]);
  writeFileSync(join(dir, 'sample.txt'), 'trailer2a\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'fix(ci): gen\n\nGenerated-by: helper']);
  const genBySha = git(dir, ['rev-parse', 'HEAD']);
  const genByRes = verifyCommitMetadata({ repo: dir, commit: genBySha });
  assert.equal(genByRes.ok, false);
  assert.match(genByRes.errors.join('\n'), /Generated-by/);

  // Generated with attribution line
  git(dir, ['checkout', '--detach', baseSha]);
  writeFileSync(join(dir, 'sample.txt'), 'trailer2\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'fix(ci): gen\n\nGenerated with helper']);
  const genSha = git(dir, ['rev-parse', 'HEAD']);
  const genRes = verifyCommitMetadata({ repo: dir, commit: genSha });
  assert.equal(genRes.ok, false);
  assert.match(genRes.errors.join('\n'), /Generated-with/);

  // Bot Signed-off-by trailer
  git(dir, ['checkout', '--detach', baseSha]);
  writeFileSync(join(dir, 'sample.txt'), 'trailer3\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, [
    'commit',
    '-m',
    'fix(ci): bot sob\n\nSigned-off-by: helper[bot] <bot@example.com>',
  ]);
  const sobSha = git(dir, ['rev-parse', 'HEAD']);
  const sobRes = verifyCommitMetadata({ repo: dir, commit: sobSha });
  assert.equal(sobRes.ok, false);
  assert.match(sobRes.errors.join('\n'), /Signed-off-by/);
});

void test('rejects missing workflow, mismatched head_sha/path, neutral/routing-only jobs, and partial inputs', t => {
  const sha1 = '1111111111111111111111111111111111111111';
  const sha2 = '2222222222222222222222222222222222222222';

  // Missing Mobile CI
  const missingMobile = verifyDualCiChecks({
    workflow_runs: [greenCiPayload(sha1).workflow_runs[0]],
  });
  assert.equal(missingMobile.ok, false);
  assert.match(missingMobile.errors.join('\n'), /Native Playground Mobile CI/);

  // Different head_sha between the two workflows
  const diffSha = greenCiPayload(sha1);
  diffSha.workflow_runs[1].head_sha = sha2;
  const diffShaRes = verifyDualCiChecks(diffSha);
  assert.equal(diffShaRes.ok, false);
  assert.match(diffShaRes.errors.join('\n'), /do not share the same head_sha/);

  // Missing head_sha
  const missingSha = greenCiPayload(sha1);
  delete missingSha.workflow_runs[0].head_sha;
  const missingShaRes = verifyDualCiChecks(missingSha);
  assert.equal(missingShaRes.ok, false);
  assert.match(missingShaRes.errors.join('\n'), /missing head_sha/);

  // Same workflow name but wrong path
  const wrongPath = greenCiPayload(sha1);
  wrongPath.workflow_runs[0].path = '.github/workflows/fake.yml';
  const wrongPathRes = verifyDualCiChecks(wrongPath);
  assert.equal(wrongPathRes.ok, false);
  assert.match(wrongPathRes.errors.join('\n'), /path mismatch/);

  // Neutral job conclusion is rejected (only skipped is allowed)
  const neutralJob = greenCiPayload(sha1);
  neutralJob.workflow_runs[0].jobs.push({
    name: 'Neutral Check',
    run_id: 101,
    head_sha: sha1,
    run_attempt: 1,
    status: 'completed',
    conclusion: 'neutral',
  });
  const neutralRes = verifyDualCiChecks(neutralJob);
  assert.equal(neutralRes.ok, false);
  assert.match(
    neutralRes.errors.join('\n'),
    /Neutral Check \(conclusion=neutral\)/
  );

  // Only routing gate `Changed Paths` succeeded (0 real build/test jobs) -> rejected
  const routingOnly = greenCiPayload(sha1);
  routingOnly.workflow_runs[1].jobs = [
    {
      name: 'Changed Paths',
      run_id: 102,
      head_sha: sha1,
      run_attempt: 1,
      status: 'completed',
      conclusion: 'success',
    },
    {
      name: 'iOS Smoke',
      run_id: 102,
      head_sha: sha1,
      run_attempt: 1,
      status: 'completed',
      conclusion: 'skipped',
    },
  ];
  const routingOnlyRes = verifyDualCiChecks(routingOnly);
  assert.equal(routingOnlyRes.ok, false);
  assert.match(
    routingOnlyRes.errors.join('\n'),
    /0 successful non-routing jobs/
  );

  // Failed job inside workflow
  const withFailedJob = greenCiPayload(sha1);
  withFailedJob.workflow_runs[0].jobs.push({
    name: 'Wasm Budget',
    run_id: 101,
    head_sha: sha1,
    run_attempt: 1,
    status: 'completed',
    conclusion: 'failure',
  });
  const failedJobRes = verifyDualCiChecks(withFailedJob);
  assert.equal(failedJobRes.ok, false);
  assert.match(
    failedJobRes.errors.join('\n'),
    /Wasm Budget \(conclusion=failure\)/
  );

  // Cancelled workflow conclusion
  const cancelledRun = greenCiPayload(sha1);
  cancelledRun.workflow_runs[1].conclusion = 'cancelled';
  const cancelledRes = verifyDualCiChecks(cancelledRun);
  assert.equal(cancelledRes.ok, false);
  assert.match(cancelledRes.errors.join('\n'), /conclusion is "cancelled"/);

  // Default verifyLandedSlice rejects incomplete (commit-only) verification
  const { dir, baseSha } = makeTempRepo(t);
  const partialRes = verifyLandedSlice({ repo: dir, commit: baseSha });
  assert.equal(partialRes.ok, false);
  assert.match(
    partialRes.errors.join('\n'),
    /incomplete landed-slice verification/
  );

  // Half-pair --gh-repo without --ci-commit/--commit rejected even with allowPartial
  const halfPairRes = verifyLandedSlice({
    repo: dir,
    ghRepo: 'toeverything/AFFiNE',
    allowPartial: true,
  });
  assert.equal(halfPairRes.ok, false);
  assert.match(halfPairRes.errors.join('\n'), /--gh-repo requires/);
});

void test('rejects cross-run spliced jobs, stale job head_sha, unnamed jobs, duplicate run ids, and mismatched run_attempt', () => {
  const sha1 = '1111111111111111111111111111111111111111';
  const sha2 = '2222222222222222222222222222222222222222';

  // 1. Mainline job (run_id 101) spliced into Mobile CI run (id 102) -> rejected
  const spliced = greenCiPayload(sha1);
  spliced.workflow_runs[1].jobs = [{ ...spliced.workflow_runs[0].jobs[1] }];
  const splicedRes = verifyDualCiChecks(spliced);
  assert.equal(splicedRes.ok, false);
  assert.match(splicedRes.errors.join('\n'), /run_id=101 != 102/);

  // 2. Stale job head_sha -> rejected
  const staleJobSha = greenCiPayload(sha1);
  staleJobSha.workflow_runs[0].jobs[1].head_sha = sha2;
  const staleRes = verifyDualCiChecks(staleJobSha);
  assert.equal(staleRes.ok, false);
  assert.match(staleRes.errors.join('\n'), /head_sha=2222/);

  // 3. Unnamed job -> rejected
  const unnamed = greenCiPayload(sha1);
  unnamed.workflow_runs[0].jobs[1].name = '   ';
  const unnamedRes = verifyDualCiChecks(unnamed);
  assert.equal(unnamedRes.ok, false);
  assert.match(unnamedRes.errors.join('\n'), /missing name/);

  // 4. Run attempt 2 mixed with job attempt 3 -> rejected
  const attemptMismatch = greenCiPayload(sha1);
  attemptMismatch.workflow_runs[0].run_attempt = 2;
  attemptMismatch.workflow_runs[0].jobs[0].run_attempt = 2;
  attemptMismatch.workflow_runs[0].jobs[1].run_attempt = 3;
  attemptMismatch.workflow_runs[0].jobs[2].run_attempt = 2;
  const attemptRes = verifyDualCiChecks(attemptMismatch);
  assert.equal(attemptRes.ok, false);
  assert.match(attemptRes.errors.join('\n'), /run_attempt=3 != 2/);

  // 4b. Asymmetric or non-positive run_attempt (2/missing, missing/2, 0/0) -> rejected
  const missingJobAttempt = greenCiPayload(sha1);
  missingJobAttempt.workflow_runs[0].run_attempt = 2;
  delete missingJobAttempt.workflow_runs[0].jobs[1].run_attempt;
  assert.equal(verifyDualCiChecks(missingJobAttempt).ok, false);

  const missingRunAttempt = greenCiPayload(sha1);
  delete missingRunAttempt.workflow_runs[0].run_attempt;
  missingRunAttempt.workflow_runs[0].jobs[1].run_attempt = 2;
  assert.equal(verifyDualCiChecks(missingRunAttempt).ok, false);

  const zeroAttempt = greenCiPayload(sha1);
  zeroAttempt.workflow_runs[0].run_attempt = 0;
  zeroAttempt.workflow_runs[0].jobs.forEach(j => {
    j.run_attempt = 0;
  });
  assert.equal(verifyDualCiChecks(zeroAttempt).ok, false);

  // 5. Duplicate run.id shared by both workflows -> rejected
  const dupRunId = greenCiPayload(sha1);
  dupRunId.workflow_runs[1].id = 101;
  dupRunId.workflow_runs[1].jobs.forEach(j => {
    j.run_id = 101;
  });
  const dupRes = verifyDualCiChecks(dupRunId);
  assert.equal(dupRes.ok, false);
  assert.match(dupRes.errors.join('\n'), /reuses run id 101/);
});

void test('rejects different-SHA --ci-commit when it is a merge commit, wrong author, or carries Generated-by trailer', t => {
  const { dir, baseSha } = makeTempRepo(t);

  // Clean landed commit on trunk
  writeFileSync(join(dir, 'sample.txt'), 'clean-slice\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'fix(ci): landed clean slice']);
  const landedSha = git(dir, ['rev-parse', 'HEAD']);
  const slicePatch = `${git(dir, ['diff', baseSha, landedSha])}\n`;

  // 1. Merge commit as --ci-commit
  git(dir, ['checkout', '-b', 'side-ci', baseSha]);
  writeFileSync(join(dir, 'sample.txt'), 'clean-slice\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'feat(ci): side ci']);
  git(dir, ['checkout', '--detach', baseSha]);
  writeFileSync(join(dir, 'other.txt'), 'other\n', 'utf8');
  git(dir, ['add', 'other.txt']);
  git(dir, ['commit', '-m', 'feat(ci): main move']);
  git(dir, ['merge', '--no-ff', 'side-ci', '-m', 'merge side-ci']);
  const mergeCiSha = git(dir, ['rev-parse', 'HEAD']);
  const mergeRes = verifyLandedSlice({
    repo: dir,
    commit: landedSha,
    patchContent: slicePatch,
    ciCommit: mergeCiSha,
    checksPayload: greenCiPayload(mergeCiSha),
  });
  assert.equal(mergeRes.ok, false);
  assert.match(
    mergeRes.errors.join('\n'),
    /--ci-commit .*: .*exactly 1 parent, found 2/
  );

  // 2. Wrong author on --ci-commit (same tree/patch!)
  git(dir, ['checkout', '--detach', baseSha]);
  writeFileSync(join(dir, 'sample.txt'), 'clean-slice\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, ['commit', '-m', 'fix(ci): bad author ci commit'], {
    GIT_AUTHOR_NAME: 'Wrong Person',
    GIT_AUTHOR_EMAIL: 'wrong@example.com',
  });
  const badAuthorCiSha = git(dir, ['rev-parse', 'HEAD']);
  const badAuthorRes = verifyLandedSlice({
    repo: dir,
    commit: landedSha,
    patchContent: slicePatch,
    ciCommit: badAuthorCiSha,
    checksPayload: greenCiPayload(badAuthorCiSha),
  });
  assert.equal(badAuthorRes.ok, false);
  assert.match(
    badAuthorRes.errors.join('\n'),
    /--ci-commit .*: .*author mismatch/
  );

  // 3. Generated-by trailer on --ci-commit (same tree/patch!)
  git(dir, ['checkout', '--detach', baseSha]);
  writeFileSync(join(dir, 'sample.txt'), 'clean-slice\n', 'utf8');
  git(dir, ['add', 'sample.txt']);
  git(dir, [
    'commit',
    '-m',
    'fix(ci): trailer ci commit\n\nGenerated-by: helper',
  ]);
  const trailerCiSha = git(dir, ['rev-parse', 'HEAD']);
  const trailerRes = verifyLandedSlice({
    repo: dir,
    commit: landedSha,
    patchContent: slicePatch,
    ciCommit: trailerCiSha,
    checksPayload: greenCiPayload(trailerCiSha),
  });
  assert.equal(trailerRes.ok, false);
  assert.match(trailerRes.errors.join('\n'), /--ci-commit .*: .*Generated-by/);
});
