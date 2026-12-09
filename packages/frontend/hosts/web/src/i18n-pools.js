// @ts-check

/**
 * Loader of the text pools of the interface languages.
 *
 * A Web build bundles the `en` texts only. This loader fetches the pool file of each other
 * language that a shell asks for (`<baseUrl><code>.pool`) and gives its bytes to the shell. A
 * failed fetch or a refused file keeps the `en` texts of that language.
 *
 * @param {{
 *   baseUrl: string | URL,
 *   fetchImpl?: (url: URL) => Promise<{ ok: boolean, arrayBuffer(): Promise<ArrayBuffer> }>,
 *   missing: (tag: string) => Iterable<string>,
 *   install: (code: string, bytes: Uint8Array) => boolean,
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
  /** @type {Map<string, Promise<boolean>>} */
  const loading = new Map();
  /** @param {string} code */
  const loadPool = code => {
    let pending = loading.get(code);
    if (!pending) {
      pending = (async () => {
        if (!fetchImpl) return false;
        try {
          const response = await fetchImpl(new URL(`${code}.pool`, baseUrl));
          if (!response.ok) return false;
          return install(code, new Uint8Array(await response.arrayBuffer()));
        } catch {
          return false;
        } finally {
          loading.delete(code);
        }
      })();
      loading.set(code, pending);
    }
    return pending;
  };
  return async tag => {
    const codes = [...missing(tag)];
    const results = await Promise.all(codes.map(loadPool));
    return results.every(Boolean);
  };
}
