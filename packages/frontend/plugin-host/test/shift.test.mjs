import assert from 'node:assert/strict';
import { test } from 'node:test';

import { loadModule } from './load-module.mjs';

test('the Shift helper matches the Forge package even when cross-compiling', async () => {
  const { pluginShiftTarget } = await loadModule(
    '../../apps/electron/scripts/plugin-shift.ts'
  );
  assert.equal(
    pluginShiftTarget('linux', 'arm64'),
    'aarch64-unknown-linux-gnu'
  );
  assert.equal(pluginShiftTarget('darwin', 'x64'), 'x86_64-apple-darwin');
  assert.equal(pluginShiftTarget('win32', 'x64'), 'x86_64-pc-windows-msvc');
  assert.throws(
    () => pluginShiftTarget('darwin', 'arm64', 'x86_64-apple-darwin'),
    /does not match/
  );
  assert.throws(() => pluginShiftTarget('linux', 'unknown'), /Unsupported/);
});
