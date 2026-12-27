import '../../base/prisma/config';

import { spawn } from 'node:child_process';
import { generateKeyPairSync } from 'node:crypto';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { Prisma, PrismaClient } from '@prisma/client';
import test from 'ava';

import { getDefaultConfig } from '../../base/config/register';

const serverRoot = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  '../../..'
);
const repoRoot = path.resolve(serverRoot, '../../..');
const registerUrl = pathToFileURL(
  path.join(repoRoot, 'tools/cli/register.js')
).href;
const entryPath = path.join(serverRoot, 'src/index.ts');

function createTempSelfHostHome(databaseUrl: string) {
  const homeDir = mkdtempSync(path.join(tmpdir(), 'affine-cli-exit-'));
  const configDir = path.join(homeDir, '.affine', 'config');
  const storagePath = path.join(homeDir, 'storage');
  mkdirSync(configDir, { recursive: true });
  mkdirSync(storagePath, { recursive: true });

  const { privateKey } = generateKeyPairSync('ec', { namedCurve: 'P-256' });
  const pem = privateKey.export({ format: 'pem', type: 'pkcs8' }).toString();
  const storage = (bucket: string) => ({
    provider: 'assetpack',
    bucket,
    config: { path: storagePath },
  });

  writeFileSync(
    path.join(configDir, 'config.json'),
    JSON.stringify({
      deployment: { type: 'selfhosted' },
      crypto: { privateKey: pem },
      db: { datasourceUrl: databaseUrl },
      storages: {
        'avatar.storage': storage('avatars'),
        'blob.storage': storage('blobs'),
      },
    }),
    { mode: 0o600 }
  );

  return {
    homeDir,
    cleanup: () => rmSync(homeDir, { recursive: true, force: true }),
  };
}

function runCliProcess(
  args: string[],
  envOverrides: Record<string, string | undefined>,
  timeoutMs = 20_000
) {
  return new Promise<{
    code: number | null;
    signal: NodeJS.Signals | null;
    stdout: string;
    stderr: string;
    timedOut: boolean;
  }>((resolve, reject) => {
    const child = spawn(
      process.execPath,
      [`--import=${registerUrl}`, entryPath, ...args],
      {
        cwd: serverRoot,
        env: {
          ...process.env,
          SERVER_FLAVOR: 'script',
          ...envOverrides,
        },
        stdio: ['ignore', 'pipe', 'pipe'],
      }
    );

    let stdout = '';
    let stderr = '';
    let timedOut = false;

    child.stdout.on('data', chunk => {
      stdout += String(chunk);
    });
    child.stderr.on('data', chunk => {
      stderr += String(chunk);
    });

    const timer = setTimeout(() => {
      timedOut = true;
      child.kill('SIGKILL');
    }, timeoutMs);

    child.on('error', err => {
      clearTimeout(timer);
      reject(err);
    });

    child.on('exit', (code, signal) => {
      clearTimeout(timer);
      resolve({ code, signal, stdout, stderr, timedOut });
    });
  });
}

test('CLI exits with code 0 when command succeeds in script flavor', async t => {
  const result = await runCliProcess(['--help'], {});

  t.false(result.timedOut, 'CLI process should exit promptly without hanging');
  t.is(result.code, 0);
  t.regex(result.stdout, /AFFiNE server CLI/);
});

test('CLI exits with code 1 without hanging when bootstrap fails on unreachable DATABASE_URL', async t => {
  const unreachableDbUrl =
    'postgresql://affine:affine@127.0.0.1:1/affine?connect_timeout=1';
  const tempHome = createTempSelfHostHome(unreachableDbUrl);

  try {
    const result = await runCliProcess(['admit-legacy-context-blobs'], {
      HOME: tempHome.homeDir,
      DATABASE_URL: unreachableDbUrl,
      REDIS_SERVER_HOST: '127.0.0.1',
      REDIS_SERVER_PORT: '1',
    });

    t.false(
      result.timedOut,
      `CLI process hung instead of exiting on bootstrap failure (stderr: ${result.stderr})`
    );
    t.is(result.code, 1);
    t.regex(result.stdout + result.stderr, /\[Cli\]/);
  } finally {
    tempHome.cleanup();
  }
});

for (const profile of [
  {
    id: 'anthropic-default',
    type: 'anthropic',
    config: { apiKey: '' },
    priority: 2,
  },
  { id: 'fal-default', type: 'fal', config: {}, priority: 2 },
]) {
  test.serial(
    `CLI admits legacy context blobs with an incomplete ${profile.type} profile`,
    async t => {
      const databaseUrl = getDefaultConfig().db.datasourceUrl;
      const db = new PrismaClient({ datasourceUrl: databaseUrl });
      const tempHome = createTempSelfHostHome(databaseUrl);
      t.teardown(async () => {
        tempHome.cleanup();
        await db.$disconnect();
      });

      const id = 'copilot.providers.profiles';
      const where = { id };
      const original = await db.appConfig.findUnique({ where });
      try {
        await db.appConfig.upsert({
          where,
          create: { id, value: [profile] },
          update: { value: [profile] },
        });

        const { code, stdout, stderr, timedOut } = await runCliProcess(
          ['admit-legacy-context-blobs'],
          {
            HOME: tempHome.homeDir,
            DATABASE_URL: databaseUrl,
            DEPLOYMENT_TYPE: 'selfhosted',
          },
          45_000
        );

        t.false(timedOut, stdout + stderr);
        t.is(code, 0, stdout + stderr);
        t.deepEqual((await db.appConfig.findUniqueOrThrow({ where })).value, [
          { ...profile, enabled: false },
        ]);
      } finally {
        if (original) {
          await db.appConfig.update({
            where,
            data: {
              value: original.value ?? Prisma.JsonNull,
              updatedAt: original.updatedAt,
            },
          });
        } else {
          await db.appConfig.deleteMany({ where });
        }
      }
    }
  );
}
