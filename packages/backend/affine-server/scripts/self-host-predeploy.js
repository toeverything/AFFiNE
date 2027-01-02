#!/usr/bin/env node
'use strict';

const { spawnSync } = require('node:child_process');
const { constants: osConstants } = require('node:os');

/**
 * Compatibility shim for existing self-hosted compose files that run
 * `node ./scripts/self-host-predeploy.js`.
 *
 * Forwards execution to `affine-server migrate` while preserving arguments,
 * environment variables, stdio streams, and exit status.
 */
function runSelfHostPredeploy({
  binary = process.env.AFFINE_SERVER_BIN || 'affine-server',
  args = process.argv.slice(2),
  env = process.env,
  spawn = spawnSync,
  stderr = process.stderr,
} = {}) {
  const result = spawn(binary, ['migrate', ...args], {
    env,
    stdio: 'inherit',
  });

  if (result.error) {
    const code = result.error.code === 'ENOENT' ? 127 : 1;
    stderr.write(
      `self-host-predeploy: failed to run ${binary}: ${result.error.message}\n`
    );
    return code;
  }

  if (result.signal) {
    const signalNumber = osConstants.signals[result.signal];
    return typeof signalNumber === 'number' ? 128 + signalNumber : 1;
  }

  return typeof result.status === 'number' ? result.status : 1;
}

module.exports = { runSelfHostPredeploy };

if (require.main === module) {
  process.exitCode = runSelfHostPredeploy();
}
