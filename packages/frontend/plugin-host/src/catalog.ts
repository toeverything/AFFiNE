import { desktop, nodeBridge, nodePorts } from './desktop-bridge';
import { identifier, manifest, path, type Platform } from './manifest';
import type { Source } from './plugin';
import { resource } from './resource';

type CatalogEntry = {
  id: string;
  version?: string;
  bundled?: boolean;
  enabled?: boolean;
  manifest?: unknown;
  sha256?: string;
  files?: Record<string, string>;
};

const renderer = 'dist/renderer.js';
const metadata = 'affine-plugin.json';
const stylesheet = 'dist/style.css';
const sha256 = /^[\da-f]{64}$/;

function isHTML(response: Response) {
  return response.headers.get('content-type')?.includes('text/html');
}

async function readCatalog(root: string, cache: boolean) {
  const index = await resource(new URL('index.json', root).href, cache);
  // Servers without a catalog may serve the SPA shell for missing paths.
  if (index.status === 404 || index.status === 410 || isHTML(index)) {
    return [];
  }
  if (!index.ok) {
    throw new Error(`Plugin catalog HTTP ${index.status}`);
  }
  const json = await index.json();
  const entries = Array.isArray(json) ? json : json?.plugins;
  if (!Array.isArray(entries)) {
    throw new Error('Expected plugin array');
  }
  const list: CatalogEntry[] = [];
  for (const entry of entries) {
    if (typeof entry === 'string') {
      list.push({ id: entry });
    } else if (entry && entry.enabled !== false) {
      list.push(entry);
    }
  }
  return list;
}

function validateIntegrity({ id, files, sha256: digest }: CatalogEntry) {
  if (
    digest !== undefined &&
    (typeof digest !== 'string' || !sha256.test(digest))
  ) {
    throw new Error(`Invalid SHA-256 for ${id}/${renderer}`);
  }
  if (files === undefined) {
    return;
  }
  if (
    !files?.[metadata] ||
    !files[renderer] ||
    (digest && digest !== files[renderer])
  ) {
    throw new Error(`Incomplete or conflicting integrity metadata for ${id}`);
  }
  for (const [file, hash] of Object.entries(files)) {
    path.parse(file);
    if (typeof hash !== 'string' || !sha256.test(hash)) {
      throw new Error(`Invalid SHA-256 for ${id}/${file}`);
    }
  }
}

function assetReader(entry: CatalogEntry, base: string, cache: boolean) {
  return async (file: string) => {
    if (entry.files && !Object.hasOwn(entry.files, file)) {
      throw new Error(`Missing integrity metadata for ${entry.id}/${file}`);
    }
    const hash =
      entry.files?.[file] ?? (file === renderer ? entry.sha256 : undefined);
    const response = await resource(new URL(file, base).href, cache, hash);
    if (!response.ok || isHTML(response)) {
      throw new Error(`${entry.id}/${file}: HTTP ${response.status}`);
    }
    return response;
  };
}

type ReadAsset = ReturnType<typeof assetReader>;

async function readStyles(files: CatalogEntry['files'], read: ReadAsset) {
  if (files) {
    // A listed stylesheet has to pass the same checks as the renderer.
    return files[stylesheet] ? (await read(stylesheet)).text() : undefined;
  }
  // Folder installs and legacy catalogs have no file list. CSS is optional.
  const response = await read(stylesheet).catch(() => undefined);
  return response?.text();
}

async function loadAssets(
  files: string[],
  read: ReadAsset,
  assets: Map<string, Blob>
) {
  const paths = files.filter(
    file => file.startsWith('assets/') || file === 'dist/worker.js'
  );
  await Promise.all(
    paths.map(async file => {
      const blob = await (await read(file)).blob();
      const asset = file.endsWith('.js')
        ? new Blob([blob], { type: 'text/javascript' })
        : blob;
      assets.set(file, asset);
    })
  );
}

async function importRenderer(response: Response) {
  // Import the bytes we just verified. Importing the original URL would
  // make a second request and could run a different version.
  const bytes = await response.arrayBuffer();
  const url = URL.createObjectURL(
    new Blob([bytes], { type: 'text/javascript' })
  );
  try {
    return await import(/* webpackIgnore: true */ url);
  } finally {
    URL.revokeObjectURL(url);
  }
}

async function readSource(
  entry: CatalogEntry,
  root: string,
  cache: boolean,
  installed: boolean
): Promise<Source> {
  const id = identifier.parse(entry.id);
  validateIntegrity(entry);
  const base = installed
    ? `affine-plugin://${id}/`
    : new URL(`${id}/`, root).href;
  const read = assetReader(entry, base, cache);
  const definition = manifest.parse(
    installed ? entry.manifest : await (await read(metadata)).json()
  );
  if (
    definition.id !== id ||
    (entry.version !== undefined && entry.version !== definition.version)
  ) {
    throw new Error(`Catalog and manifest disagree for ${id}`);
  }
  const { settings } = definition.contributes;
  const schema = settings
    ? await (await read(settings.$ref)).json()
    : undefined;
  const css = await readStyles(entry.files, read);
  const assets = entry.files ? new Map<string, Blob>() : undefined;
  return {
    manifest: definition,
    base,
    css,
    schema,
    assets,
    async load() {
      if (assets && entry.files) {
        await loadAssets(Object.keys(entry.files), read, assets);
      }
      if (cache || entry.sha256 || entry.files) {
        return importRenderer(await read(renderer));
      }
      const url = new URL(renderer, base);
      url.searchParams.set('v', definition.version);
      return import(/* webpackIgnore: true */ url.href);
    },
  };
}

export async function discover(
  platform: Platform,
  root: string,
  errors: string[],
  remote = false
) {
  const api = platform === 'desktop' ? desktop() : undefined;
  const cache = remote && platform !== 'web';
  const entries = api ? await api.list() : await readCatalog(root, cache);
  const results = await Promise.allSettled(
    entries.map(async entry => {
      const source = await readSource(entry, root, cache, !!api);
      source.bundled = api
        ? entry.bundled
        : !remote && (platform === 'android' || platform === 'ios');
      if (api) {
        source.enabled = entry.enabled;
        if ('node' in entry && entry.node) {
          nodePorts.set(source, nodeBridge(entry.node));
        }
      }
      return source;
    })
  );
  const sources: Source[] = [];
  for (const result of results) {
    if (result.status === 'fulfilled') {
      sources.push(result.value);
    } else {
      errors.push(String(result.reason));
    }
  }
  return sources;
}
