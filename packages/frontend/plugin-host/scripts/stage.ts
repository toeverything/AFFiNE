import { access } from 'node:fs/promises';
import { join, resolve } from 'node:path';

import { z } from 'zod';

import { stageCatalog } from './catalog';

const source = process.env.AFFINE_PLUGIN_CATALOG;
if (!source || process.env.AFFINE_ENABLE_PLUGINS !== 'true') {
  throw new Error('Set AFFINE_ENABLE_PLUGINS=true and AFFINE_PLUGIN_CATALOG');
}
const targets = z
  .array(z.enum(['web', 'mobile', 'android']))
  .nonempty()
  .parse(process.argv.slice(2));
const apps = resolve(import.meta.dirname, '../../apps');
for (const target of targets) {
  const dist = join(apps, target, 'dist');
  await access(join(dist, 'index.html'));
  // Capacitor reserves /plugins for Cordova shims.
  const output = join(
    dist,
    target === 'android' ? 'affine-plugins' : 'plugins'
  );
  const count = await stageCatalog(resolve(source), output, false);
  console.log(`${target}: ${count} plugins verified and staged`);
}
