import { createHash } from 'node:crypto';
import {
  mkdir,
  mkdtemp,
  readFile,
  realpath,
  rename,
  rm,
  writeFile,
} from 'node:fs/promises';
import { dirname, isAbsolute, join, relative, sep } from 'node:path';

import { z } from 'zod';

import { identifier, manifest, path } from '../src/manifest';

const digest = z.string().regex(/^[0-9a-f]{64}$/);
const catalog = z.array(
  z.object({
    id: identifier,
    version: z.string().optional(),
    sha256: digest.optional(),
    files: z.record(path, digest),
    enabled: z.boolean().optional(),
  })
);

function contains(parent: string, child: string) {
  const subpath = relative(parent, child);
  return (
    !isAbsolute(subpath) && subpath !== '..' && !subpath.startsWith(`..${sep}`)
  );
}

async function copyPlugin(
  source: string,
  target: string,
  entry: z.infer<typeof catalog>[number],
  desktop: boolean
) {
  const { id, files } = entry;
  const metadata = 'affine-plugin.json';
  const copy = async (file: string) => {
    const input = await realpath(join(source, id, file));
    if (!contains(join(source, id), input)) {
      throw new Error(`File outside plugin directory: ${id}/${file}`);
    }
    const bytes = await readFile(input);
    if (createHash('sha256').update(bytes).digest('hex') !== files[file]) {
      throw new Error(`Integrity mismatch: ${id}/${file}`);
    }
    const destination = join(target, id, file);
    await mkdir(dirname(destination), { recursive: true });
    await writeFile(destination, bytes, { flag: 'wx' });
    return bytes;
  };

  const definition = manifest.parse(
    JSON.parse((await copy(metadata)).toString())
  );
  if (
    definition.id !== id ||
    (entry.version !== undefined && entry.version !== definition.version)
  ) {
    throw new Error(`Catalog and manifest disagree for ${id}`);
  }
  const required = [
    definition.main,
    definition.contributes.settings?.$ref,
    desktop ? definition.node : undefined,
  ];
  for (const file of required) {
    if (file && !files[file]) {
      throw new Error(`Missing catalog entry: ${id}/${file}`);
    }
  }
  if (entry.sha256 && entry.sha256 !== files[definition.main]) {
    throw new Error(`Conflicting renderer hashes for ${id}`);
  }
  for (const file of Object.keys(files)) {
    if (file.endsWith('.d.ts') || (!desktop && file === 'dist/node.js')) {
      delete files[file];
    } else if (file !== metadata) {
      await copy(file);
    }
  }
}

export async function stageCatalog(
  source: string,
  output: string,
  desktop: boolean
) {
  const root = await realpath(source);
  if (contains(output, root) || contains(root, output)) {
    throw new Error('The input catalog and build output must be separate');
  }
  const index = await readFile(join(root, 'index.json'), 'utf8');
  const entries = catalog
    .parse(JSON.parse(index))
    .filter(entry => entry.enabled !== false);
  const temporary = await mkdtemp(output + '.staging-');
  // mkdtemp creates a private directory. The published catalog must be
  // readable by the web server even when another user runs the build.
  const staging = join(temporary, 'catalog');
  try {
    await mkdir(staging);
    const seen = new Set<string>();
    for (const entry of entries) {
      if (seen.has(entry.id)) {
        throw new Error(`Duplicate plugin: ${entry.id}`);
      }
      seen.add(entry.id);
      await copyPlugin(root, staging, entry, desktop);
    }
    await writeFile(
      join(staging, 'index.json'),
      JSON.stringify(entries, null, 2)
    );
    // Keep the previous catalog intact until every file has been verified.
    await rm(output, { recursive: true, force: true });
    await rename(staging, output);
    return entries.length;
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
}
