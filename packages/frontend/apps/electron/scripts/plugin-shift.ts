import { execFileSync } from 'node:child_process';
import path from 'node:path';

export function pluginShiftTarget(
  platform: string,
  arch: string,
  target?: string
) {
  const cpu =
    arch === 'arm64' ? 'aarch64' : arch === 'x64' ? 'x86_64' : undefined;
  const systems: Record<string, string> = {
    linux: 'unknown-linux-gnu',
    darwin: 'apple-darwin',
    win32: 'pc-windows-msvc',
  };
  if (!cpu || !Object.hasOwn(systems, platform)) {
    throw new Error(`Unsupported plugin-shift target: ${platform}/${arch}`);
  }
  const expected = `${cpu}-${systems[platform]}`;
  if (target && target !== expected) {
    throw new Error(
      `TARGET=${target} does not match the package target ${expected}`
    );
  }
  return expected;
}

export function buildPluginShiftHelper(
  rootDir: string,
  electronDir: string,
  target?: string
) {
  const windows = target
    ? target.includes('windows')
    : process.platform === 'win32';
  execFileSync(
    'rustc',
    [
      '--edition=2024',
      '-O',
      '-C',
      'strip=symbols',
      ...(target ? ['--target', target] : []),
      path.join(rootDir, 'packages/frontend/plugin-host/native/shift.rs'),
      '-o',
      path.join(
        electronDir,
        'dist',
        windows ? 'plugin-shift.exe' : 'plugin-shift'
      ),
    ],
    { stdio: 'inherit' }
  );
}
