import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

export const matrixId = 'org.example.matrix';

function script(name) {
  return readFile(new URL(`./fixtures/${name}.mjs`, import.meta.url), 'utf8');
}

export async function installFixtures(dir, apps) {
  const fixture = join(dir, 'plugins', matrixId);
  const observer = 'org.example.shortcuts';
  const manifest = {
    id: matrixId,
    name: 'Matrix',
    version: '1.0.0',
    apiVersion: '^1',
    tier: 'internals',
    engines: {
      affine:
        '~' +
        JSON.parse(await readFile(join(apps, 'web/package.json'))).version,
    },
    main: 'dist/renderer.js',
    node: 'dist/node.js',
    platforms: ['web', 'desktop'],
    activation: ['onStartup'],
    capabilities: ['node', 'storage', 'workspace.write'],
    contributes: {
      commands: [
        {
          id: 'matrix.probe',
          title: 'Matrix test',
          keybinding: '$mod+Shift+KeyY',
        },
      ],
      slots: [
        ...['app.sidebar', 'doc.sidebar', 'viewer.pdf.overlay', 'settings'].map(
          slot => ({ slot, id: 'matrix.' + slot, title: slot })
        ),
        { slot: 'settings', id: 'matrix.error', title: 'Error boundary' },
      ],
      blockFlavours: [`${matrixId}:card`],
      settings: { $ref: './settings.json' },
    },
  };
  const settings = {
    type: 'object',
    required: ['visible', 'caption', 'quantity', 'ratio'],
    properties: {
      greeting: { type: 'string', title: 'Greeting', default: 'initial' },
      visible: { type: 'boolean', title: 'Always visible' },
      hints: { type: 'boolean', title: 'Show hints' },
      caption: { type: 'string', title: 'Required caption' },
      subtitle: { type: 'string', title: 'Optional subtitle' },
      quantity: { type: 'integer', title: 'Required quantity' },
      ratio: { type: 'number', title: 'Required ratio' },
      count: { type: 'integer', title: 'Optional count' },
      weight: { type: 'number', title: 'Optional weight' },
      limit: { type: ['integer', 'null'], title: 'Optional limit' },
    },
  };
  await mkdir(join(fixture, 'dist'), { recursive: true });
  for (const [file, value] of Object.entries({
    'affine-plugin.json': manifest,
    'settings.json': settings,
    'dist/renderer.js': await script('matrix'),
    'dist/worker.js': await script('worker'),
    'dist/node.js': await script('node'),
  })) {
    await writeFile(
      join(fixture, file),
      typeof value === 'string' ? value : JSON.stringify(value)
    );
  }
  const broken = 'org.example.rollback';
  const shortcut = join(dir, 'plugins', observer);
  await mkdir(join(shortcut, 'dist'), { recursive: true });
  await writeFile(
    join(shortcut, 'affine-plugin.json'),
    JSON.stringify({
      id: observer,
      name: 'Shortcut listener',
      version: '1.0.0',
      tier: 'stable',
      platforms: manifest.platforms,
      main: manifest.main,
      apiVersion: '^1',
      activation: ['onCommand:affine:open-settings'],
      dependencies: { [matrixId]: '^1' },
    })
  );
  await writeFile(join(shortcut, 'dist/renderer.js'), await script('shortcut'));
  const indirect = 'org.example.indirect';
  const dependent = join(dir, 'plugins', indirect);
  await mkdir(join(dependent, 'dist'), { recursive: true });
  await writeFile(
    join(dependent, 'affine-plugin.json'),
    JSON.stringify({
      id: indirect,
      name: 'Indirect dependent',
      version: '1.0.0',
      tier: 'stable',
      platforms: manifest.platforms,
      main: manifest.main,
      apiVersion: '^1',
      dependencies: { [observer]: '^1' },
    })
  );
  await writeFile(join(dependent, 'dist/renderer.js'), 'export {}');
  const failure = join(dir, 'plugins', broken);
  await mkdir(join(failure, 'dist'), { recursive: true });
  await writeFile(
    join(failure, 'affine-plugin.json'),
    JSON.stringify({
      id: broken,
      name: 'Rollback',
      version: '1.0.0',
      apiVersion: '^1',
      tier: 'internals',
      engines: manifest.engines,
      platforms: manifest.platforms,
      main: manifest.main,
      dependencies: { [matrixId]: '^1' },
    })
  );
  await writeFile(join(failure, 'dist/renderer.js'), await script('rollback'));
  const viewId = 'org.example.failed-view';
  const view = join(dir, 'plugins', viewId);
  await mkdir(join(view, 'dist'), { recursive: true });
  await writeFile(
    join(view, 'affine-plugin.json'),
    JSON.stringify({
      id: viewId,
      name: 'Failed view',
      version: '1.0.0',
      apiVersion: '^1',
      tier: 'internals',
      engines: manifest.engines,
      platforms: manifest.platforms,
      main: manifest.main,
      activation: ['onCommand:matrix.failView'],
      contributes: {
        commands: [{ id: 'matrix.failView', title: 'Fail view' }],
      },
    })
  );
  await writeFile(join(view, 'dist/renderer.js'), await script('failed-view'));
  return [matrixId, 'invalid', broken, observer, indirect, viewId];
}
