import { createHash, randomUUID } from 'node:crypto';
import {
  copyFile,
  lstat,
  mkdir,
  readdir,
  readFile,
  rename,
  rm,
  writeFile,
} from 'node:fs/promises';
import { dirname, join } from 'node:path';

import { unzipSync } from 'fflate';

import { type Manifest, manifest, path } from './manifest';

const limit = 128 * 1024 * 1024;

export async function inspectFolder(root: string) {
  const parsed = manifest.parse(
    JSON.parse(await readFile(join(root, 'affine-plugin.json'), 'utf8'))
  );
  for (const file of [
    parsed.main,
    parsed.node,
    parsed.contributes.settings?.$ref,
  ]) {
    if (file && !(await lstat(join(root, file))).isFile()) {
      throw new Error(`Missing ${file}`);
    }
  }
  return parsed;
}

export async function installFolder(
  root: string,
  source: string,
  hash: string | undefined,
  approve: (definition: Manifest) => Promise<boolean>,
  commit: (id: string, replace: () => Promise<void>) => Promise<void> = (
    _id,
    replace
  ) => replace()
) {
  const stage = join(root, '.install-' + randomUUID());
  await mkdir(stage, { recursive: true });
  let total = 0;
  let count = 0;
  const target = async (name: string, size: number) => {
    total += size;
    if (++count > 4096 || total > limit) {
      throw new Error('Plugin too large');
    }
    const file = join(stage, path.parse(name));
    await mkdir(dirname(file), { recursive: true });
    return file;
  };
  try {
    const url = source.startsWith('https://');
    if (!url && (await lstat(source)).isDirectory()) {
      const walk = async (prefix: string): Promise<void> => {
        for (const entry of await readdir(join(source, prefix), {
          withFileTypes: true,
        })) {
          if (entry.name === '.git' || entry.name === 'node_modules') {
            continue;
          }
          const name = path.parse(prefix + entry.name);
          if (entry.isDirectory()) {
            await walk(name + '/');
          } else if (entry.isFile()) {
            const file = join(source, name);
            await copyFile(file, await target(name, (await lstat(file)).size));
          } else {
            throw new Error('Unsupported file type');
          }
        }
      };
      await walk('');
    } else {
      let bytes: Uint8Array;
      if (url) {
        if (!hash || !/^[a-f\d]{64}$/i.test(hash)) {
          throw new Error('Provide SHA-256 before downloading');
        }
        const res = await fetch(source, {
          signal: AbortSignal.timeout(30000),
          redirect: 'error',
        });
        if (!res.ok || !res.body) {
          throw new Error(`Download HTTP ${res.status}`);
        }
        const reader = res.body.getReader();
        const chunks: Uint8Array[] = [];
        let length = 0;
        while (true) {
          const { done, value } = await reader.read();
          if (done) {
            break;
          }
          length += value.byteLength;
          if (length > limit) {
            await reader.cancel();
            throw new Error('Download too large');
          }
          chunks.push(value);
        }
        bytes = Buffer.concat(chunks);
      } else {
        if ((await lstat(source)).size > limit) {
          throw new Error('Archive too large');
        }
        bytes = await readFile(source);
      }
      const digest = createHash('sha256').update(bytes).digest('hex');
      if (hash && hash.toLowerCase() !== digest) {
        throw new Error('SHA-256 mismatch');
      }
      let size = 0;
      let files = 0;
      const archive = unzipSync(bytes, {
        filter: entry => {
          if (entry.name.endsWith('/')) {
            return false;
          }
          path.parse(entry.name);
          size += entry.originalSize;
          if (++files > 4096 || size > limit) {
            throw new Error('Archive exceeds size limit');
          }
          return true;
        },
      });
      for (const [name, data] of Object.entries(archive)) {
        await writeFile(await target(name, data.length), data, { flag: 'wx' });
      }
    }
    const definition = await inspectFolder(stage);
    if (!(await approve(definition))) {
      throw new Error('Install cancelled');
    }
    await commit(definition.id, () =>
      replaceFolder(stage, join(root, definition.id))
    );
    return definition.id;
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

async function replaceFolder(stage: string, dir: string) {
  const old = stage + '-previous';
  const exists = await lstat(dir).then(
    () => true,
    () => false
  );
  if (exists) {
    await rename(dir, old);
  }
  try {
    await rename(stage, dir);
  } catch (err) {
    if (exists) {
      await rename(old, dir);
    }
    throw err;
  }
  await rm(old, { recursive: true, force: true });
}
