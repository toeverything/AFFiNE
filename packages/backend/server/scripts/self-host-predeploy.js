import { execSync } from 'node:child_process';
import { generateKeyPairSync } from 'node:crypto';
import fs from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

import { upgradeConfig } from './upgrade-config.js';

const SELF_HOST_CONFIG_DIR = `${homedir()}/.affine/config`;

function generatePrivateKey() {
  const key = generateKeyPairSync('ec', {
    namedCurve: 'prime256v1',
  }).privateKey.export({
    type: 'sec1',
    format: 'pem',
  });

  if (key instanceof Buffer) {
    return key.toString('utf-8');
  }

  return key;
}

/**
 * @type {Array<{ to: string; generator: () => string }>}
 */
const files = [{ to: 'private.key', generator: generatePrivateKey }];

function prepare() {
  fs.mkdirSync(SELF_HOST_CONFIG_DIR, { recursive: true });

  upgradeConfig();

  for (const { to, generator } of files) {
    const targetFilePath = path.join(SELF_HOST_CONFIG_DIR, to);
    if (!fs.existsSync(targetFilePath)) {
      console.log(`creating config file [${targetFilePath}].`);
      fs.writeFileSync(targetFilePath, generator(), 'utf-8');
    }
  }
}

export function getPrismaMigrationDatabaseUrl(databaseUrl) {
  const url = new URL(databaseUrl);
  const sslmode = url.searchParams.get('sslmode');

  if (sslmode !== 'verify-full') {
    return databaseUrl;
  }

  url.searchParams.set('sslmode', 'require');
  url.searchParams.set('sslaccept', 'strict');

  const sslrootcert = url.searchParams.get('sslrootcert');

  if (sslrootcert && !url.searchParams.has('sslcert')) {
    url.searchParams.set('sslcert', sslrootcert);
    url.searchParams.delete('sslrootcert');
  }

  return url.toString();
}

function runStep(command, label, exec, env = process.env) {
  console.log(label);
  exec(command, {
    encoding: 'utf-8',
    env,
    stdio: 'inherit',
  });
}

function fixFailedMigrations(exec, env = process.env) {
  console.log('fixing failed migrations.');
  const maybeFailedMigrations = [
    '20250521083048_fix_workspace_embedding_chunk_primary_key',
    '20261124060000_bound_snapshot_transaction_idle_time',
  ];
  for (const migration of maybeFailedMigrations) {
    try {
      exec(`yarn prisma migrate resolve --rolled-back ${migration}`, {
        encoding: 'utf-8',
        env,
        stdio: 'pipe',
      });
      console.log(`migration [${migration}] has been rolled back.`);
    } catch (err) {
      if (
        err.message.includes(
          'cannot be rolled back because it is not in a failed state'
        ) ||
        err.message.includes(
          'cannot be rolled back because it was never applied'
        ) ||
        err.message.includes(
          'called markMigrationRolledBack on a database without migrations table'
        )
      ) {
        // migration has been rolled back, skip it
        continue;
      }
      // ignore other errors
      console.log(
        `migration [${migration}] rolled back failed. ${err.message}`
      );
    }
  }
}

export function runSelfHostPredeploy({
  prepareConfig = prepare,
  exec = execSync,
} = {}) {
  prepareConfig();
  const prismaMigrationEnv = { ...process.env };

  if (prismaMigrationEnv.DATABASE_URL) {
    prismaMigrationEnv.DATABASE_URL = getPrismaMigrationDatabaseUrl(
      prismaMigrationEnv.DATABASE_URL
    );
  }
  fixFailedMigrations(exec, prismaMigrationEnv);
  runStep(
    'yarn cli admit-legacy-context-blobs',
    'admitting legacy context blobs.',
    exec
  );
  runStep(
    'yarn prisma migrate deploy',
    'running prisma migrations.',
    exec,
    prismaMigrationEnv
  );
  runStep('yarn cli run', 'running data migrations.', exec);
  runStep('yarn cli validate-cutover', 'validating canonical cutover.', exec);
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href
) {
  runSelfHostPredeploy();
}
