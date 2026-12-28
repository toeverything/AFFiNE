import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import test from 'ava';

const serverRoot = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  '../../..'
);

type PredeployScript = {
  getPrismaMigrationDatabaseUrl: (databaseUrl: string) => string;
  runSelfHostPredeploy: (options?: {
    prepareConfig?: () => void;
    exec?: (
      command: string,
      options?: {
        env?: NodeJS.ProcessEnv;
        stdio?: string;
        encoding?: string;
      }
    ) => string;
  }) => void;
};

test('converts verify-full PostgreSQL TLS URLs for Prisma migrations', async t => {
  const scriptUrl = pathToFileURL(
    path.join(serverRoot, 'scripts/self-host-predeploy.js')
  ).href;

  const { getPrismaMigrationDatabaseUrl } = (await import(
    scriptUrl
  )) as PredeployScript;

  const input =
    'postgresql://user:password@localhost:5432/affine?sslmode=verify-full&sslrootcert=%2Fcerts%2Fca.crt';

  const result = new URL(getPrismaMigrationDatabaseUrl(input));

  t.is(result.searchParams.get('sslmode'), 'require');
  t.is(result.searchParams.get('sslaccept'), 'strict');
  t.is(result.searchParams.get('sslcert'), '/certs/ca.crt');
  t.is(result.searchParams.has('sslrootcert'), false);
});
test('self-host-predeploy uses separate database URLs for Prisma and CLI commands', async t => {
  const originalDatabaseUrl =
    'postgresql://user:password@localhost:5432/affine?sslmode=verify-full&sslrootcert=/certs/ca.crt';

  const originalEnv = process.env.DATABASE_URL;
  process.env.DATABASE_URL = originalDatabaseUrl;

  try {
    const pkg = JSON.parse(
      fs.readFileSync(path.join(serverRoot, 'package.json'), 'utf-8')
    ) as { scripts: { predeploy: string } };

    const expectedPredeploySteps = pkg.scripts.predeploy
      .split('&&')
      .map(step => step.trim());

    const scriptUrl = pathToFileURL(
      path.join(serverRoot, 'scripts/self-host-predeploy.js')
    ).href;

    const { runSelfHostPredeploy } = (await import(
      scriptUrl
    )) as PredeployScript;

    const executed: { command: string; env?: NodeJS.ProcessEnv }[] = [];
    let prepared = false;

    runSelfHostPredeploy({
      prepareConfig: () => {
        prepared = true;
      },
      exec: (command, options) => {
        executed.push({
          command,
          env: options?.env ? { ...options.env } : undefined,
        });
        return '';
      },
    });

    const expectedResolveSteps = [
      'yarn prisma migrate resolve --rolled-back 20250521083048_fix_workspace_embedding_chunk_primary_key',
      'yarn prisma migrate resolve --rolled-back 20261124060000_bound_snapshot_transaction_idle_time',
    ];

    t.true(prepared);
    t.deepEqual(
      executed.slice(0, expectedResolveSteps.length).map(item => item.command),
      expectedResolveSteps
    );
    t.deepEqual(
      executed.slice(expectedResolveSteps.length).map(item => item.command),
      expectedPredeploySteps
    );

    const prismaCommands = executed.filter(item =>
      item.command.includes('prisma migrate')
    );

    const cliCommands = executed.filter(item =>
      item.command.startsWith('yarn cli')
    );

    t.is(prismaCommands.length, 3);
    t.is(cliCommands.length, 3);

    for (const item of prismaCommands) {
      const migrationUrl = new URL(item.env?.DATABASE_URL ?? '');

      t.is(migrationUrl.searchParams.get('sslmode'), 'require');
      t.is(migrationUrl.searchParams.get('sslaccept'), 'strict');
      t.is(migrationUrl.searchParams.get('sslcert'), '/certs/ca.crt');
    }

    for (const item of cliCommands) {
      t.is(item.env?.DATABASE_URL, originalDatabaseUrl);
    }
  } finally {
    if (originalEnv === undefined) {
      delete process.env.DATABASE_URL;
    } else {
      process.env.DATABASE_URL = originalEnv;
    }
  }
});

test('does not modify verify-ca PostgreSQL URLs', async t => {
  const scriptUrl = pathToFileURL(
    path.join(serverRoot, 'scripts/self-host-predeploy.js')
  ).href;

  const { getPrismaMigrationDatabaseUrl } = (await import(
    scriptUrl
  )) as PredeployScript;

  const input =
    'postgresql://user:password@localhost:5432/affine?sslmode=verify-ca&sslrootcert=/certs/ca.crt';

  t.is(getPrismaMigrationDatabaseUrl(input), input);
});
