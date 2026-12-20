import { loadModule } from './load-module.mjs';

const { Host } = await loadModule('../src/host.ts');

export const memory = () => {
  const map = new Map();
  return {
    getItem: key => map.get(key) ?? null,
    setItem: (key, value) => map.set(key, value),
    removeItem: key => map.delete(key),
  };
};

export const createHost = (options = {}) =>
  new Host({
    version: '0.27.5',
    platform: 'web',
    modules: {},
    storage: memory(),
    ...options,
  });

export const fixture = (id, changes = {}, plugin = {}) => ({
  base: 'https://example.test/plugins/' + id + '/',
  manifest: {
    id,
    version: '1.0.0',
    name: id,
    main: 'dist/renderer.js',
    tier: 'stable',
    platforms: ['web'],
    apiVersion: '^1',
    ...changes,
  },
  load: async () => plugin,
});
export const id = 'org.example.test';
export const dependencyId = 'org.example.dependency';
