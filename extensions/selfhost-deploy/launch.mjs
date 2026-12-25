import { execFileSync, spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { runSelfHostPredeploy } from './packages/backend/server/scripts/self-host-predeploy.js';

const root = fileURLToPath(new URL('.', import.meta.url));
const server = resolve(root, 'packages/backend/server');
const main = resolve(server, 'dist/main.js');
const require = createRequire(resolve(server, 'package.json'));
const command = process.argv[2] ?? 'start';
const env = {
  ...process.env,
  NODE_ENV: 'production',
  AFFINE_ENV: 'production',
  DEPLOYMENT_TYPE: 'selfhosted',
  SELFHOST_AI_WORKER:
    process.env.SELFHOST_AI_WORKER ??
    resolve(root, 'bin/affine-opencode-worker'),
};

if (!existsSync(main) || !env.DATABASE_URL) {
  console.error('An AFFiNE deployment package and DATABASE_URL are required.');
  process.exitCode = 1;
} else if (command === 'migrate') {
  const prisma = require.resolve('prisma/build/index.js');
  process.chdir(server);
  runSelfHostPredeploy({
    exec(script, options) {
      const [, tool, ...args] = script.split(' ');
      if (tool === 'prisma') {
        return execFileSync(process.execPath, [prisma, ...args], {
          ...options,
          env,
        });
      }
      if (tool !== 'cli') throw new Error(`Unknown migration command: ${tool}`);
      return execFileSync(process.execPath, [main, ...args], {
        ...options,
        env: { ...env, SERVER_FLAVOR: 'script' },
      });
    },
  });
} else if (command === 'start') {
  const child = spawn(process.execPath, [main], {
    cwd: server,
    env,
    stdio: 'inherit',
  });
  for (const signal of ['SIGINT', 'SIGTERM']) {
    process.on(signal, () => child.kill(signal));
  }
  child.on('error', error => {
    console.error(error.message);
    process.exitCode = 1;
  });
  child.on('exit', (code, signal) => {
    process.exitCode = code ?? (signal === 'SIGINT' ? 130 : 143);
  });
} else {
  console.error('Usage: bin/affine start|migrate');
  process.exitCode = 1;
}
