import { path } from './manifest';
import type { Entry } from './plugin';

export function pluginAssets(entry: Entry, check: () => void) {
  const { source, lifetime } = entry;
  const urls = new Map<string, string>();
  const assetUrl = (file: string) => {
    check();
    const key = path.parse(file);
    if (!source.assets) {
      return new URL(key, source.base).href;
    }
    const blob = source.assets.get(key);
    if (!blob) {
      throw new Error(`Missing offline asset: ${key}`);
    }
    let url = urls.get(key);
    if (!url) {
      const raw = URL.createObjectURL(blob);
      url = raw + '#' + key;
      lifetime.add(() => {
        URL.revokeObjectURL(raw);
        urls.delete(key);
      });
      urls.set(key, url);
    }
    return url;
  };

  return {
    assetUrl,
    createWorker: (file: string) => {
      check();
      const url = assetUrl(file);
      // A Worker entry must be same-origin. Electron's asset and plugin
      // schemes are different origins, but module imports support CORS.
      const bootstrap = url.startsWith('affine-plugin:')
        ? URL.createObjectURL(
            new Blob([`import ${JSON.stringify(url)}`], {
              type: 'text/javascript',
            })
          )
        : undefined;
      if (bootstrap) {
        lifetime.add(() => URL.revokeObjectURL(bootstrap));
      }
      const worker = new Worker(bootstrap ?? url, { type: 'module' });
      lifetime.add(() => worker.terminate());
      return worker;
    },
  };
}
