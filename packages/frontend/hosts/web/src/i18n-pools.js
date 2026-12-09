// @ts-check

// `<code>` or `<catalog>/<code>`: no dot, backslash, query, or fragment can leave the base.
const POOL_KEY = /^(?:[a-z0-9_-]{1,32}\/)?[A-Za-z0-9-]{2,16}$/;

/**
 * Loader of the text pools of the interface languages.
 *
 * A Web build bundles the `en` texts only. This loader fetches the pool file of each key that a
 * shell asks for and gives its bytes to the shell: the key `<code>` of the shell texts reads
 * `<baseUrl>/<code>.pool`, and the key `<catalog>/<code>` of another text catalog reads
 * `<baseUrl>/<catalog>/<code>.pool`. A key of another form, a failed fetch, or a refused file
 * keeps the `en` texts.
 *
 * @param {{
 *   baseUrl: string | URL,
 *   fetchImpl?: (url: URL) => Promise<{ ok: boolean, arrayBuffer(): Promise<ArrayBuffer> }>,
 *   missing: (tag: string) => Iterable<string>,
 *   install: (key: string, bytes: Uint8Array) => boolean,
 * }} options
 * @returns {(tag: string) => Promise<boolean>} Loads the pools that the language tag still
 *   needs. Resolves `true` when every needed pool loaded.
 */
export function createLanguagePoolLoader({
  baseUrl,
  fetchImpl,
  missing,
  install,
}) {
  const base = new URL(baseUrl);
  if (!base.pathname.endsWith('/')) base.pathname += '/';
  /** @type {Map<string, Promise<boolean>>} */
  const loading = new Map();
  /** @param {string} key */
  const fetchPool = async key => {
    try {
      if (!fetchImpl || !POOL_KEY.test(key)) return false;
      const url = new URL(`${key}.pool`, base);
      if (!url.href.startsWith(base.href)) return false;
      const response = await fetchImpl(url);
      if (!response.ok) return false;
      return install(key, new Uint8Array(await response.arrayBuffer()));
    } catch {
      return false;
    }
  };
  /** @param {string} key */
  const loadPool = key => {
    let pending = loading.get(key);
    if (!pending) {
      pending = fetchPool(key);
      loading.set(key, pending);
      // Runs after `set`, also when `fetchPool` ended before its first `await`.
      void pending.finally(() => loading.delete(key));
    }
    return pending;
  };
  return async tag => {
    const keys = [...missing(tag)];
    const results = await Promise.all(keys.map(loadPool));
    return results.every(Boolean);
  };
}
