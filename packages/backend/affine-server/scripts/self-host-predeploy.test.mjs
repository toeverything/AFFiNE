import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { runSelfHostPredeploy } from './self-host-predeploy.js';

const scriptsDir = path.dirname(fileURLToPath(import.meta.url));
const shimPath = path.join(scriptsDir, 'self-host-predeploy.js');

function createFakeServerBinary(dir, body) {
  const binPath = path.join(dir, 'fake-affine-server');
  fs.writeFileSync(binPath, `#!/usr/bin/env node\n${body}\n`, { mode: 0o755 });
  return binPath;
}

test('self-host-predeploy forwards migrate, args, env, stdio, and zero exit code', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'affine-predeploy-'));
  try {
    const fakeBin = createFakeServerBinary(
      tmpDir,
      `
process.stdout.write(JSON.stringify({
  argv: process.argv.slice(2),
  databaseUrl: process.env.DATABASE_URL,
  configPath: process.env.AFFINE_CONFIG_PATH,
  deploymentMode: process.env.AFFINE_DEPLOYMENT_MODE,
}));
process.stderr.write('migration-progress\\n');
process.exit(0);
`
    );

    const result = spawnSync(process.execPath, [shimPath, '--dry-run'], {
      encoding: 'utf-8',
      env: {
        ...process.env,
        AFFINE_SERVER_BIN: fakeBin,
        DATABASE_URL: 'postgresql://affine@postgres:5432/affine',
        AFFINE_CONFIG_PATH: '/root/.affine/config',
        AFFINE_DEPLOYMENT_MODE: 'selfhosted',
      },
    });

    assert.equal(result.status, 0);
    assert.equal(result.stderr, 'migration-progress\n');
    const payload = JSON.parse(result.stdout);
    assert.deepEqual(payload, {
      argv: ['migrate', '--dry-run'],
      databaseUrl: 'postgresql://affine@postgres:5432/affine',
      configPath: '/root/.affine/config',
      deploymentMode: 'selfhosted',
    });
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('self-host-predeploy preserves non-zero exit code and stderr output', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'affine-predeploy-'));
  try {
    const fakeBin = createFakeServerBinary(
      tmpDir,
      `
process.stdout.write('partial-out\\n');
process.stderr.write('migration-failed\\n');
process.exit(42);
`
    );

    const result = spawnSync(process.execPath, [shimPath], {
      encoding: 'utf-8',
      env: {
        ...process.env,
        AFFINE_SERVER_BIN: fakeBin,
      },
    });

    assert.equal(result.status, 42);
    assert.equal(result.stdout, 'partial-out\n');
    assert.equal(result.stderr, 'migration-failed\n');
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('self-host-predeploy returns 127 and logs error when binary is missing', () => {
  const chunks = [];
  const exitCode = runSelfHostPredeploy({
    binary: '/nonexistent/path/to/affine-server',
    args: [],
    stderr: {
      write(chunk) {
        chunks.push(String(chunk));
      },
    },
  });

  assert.equal(exitCode, 127);
  assert.match(chunks.join(''), /self-host-predeploy: failed to run/);
});
