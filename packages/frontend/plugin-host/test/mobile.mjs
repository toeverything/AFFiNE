import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { extname, join, resolve, sep } from 'node:path';

import { expect } from '@playwright/test';
import { chromium, devices, webkit } from 'playwright';

const app = resolve(import.meta.dirname, '../../apps/mobile');
const root = join(app, 'dist');
const id = 'org.example.mobile';
const manifest = {
  id,
  name: 'Mobile fixture',
  tier: 'internals',
  version: '1.0.0',
  main: 'dist/renderer.js',
  apiVersion: '^1',
  platforms: ['mobile'],
  engines: {
    affine: '~' + JSON.parse(await readFile(join(app, 'package.json'))).version,
  },
  activation: ['onDoc'],
  capabilities: ['workspace.write'],
  contributes: {
    slots: [{ id: 'mobile.panel', slot: 'doc.sidebar', title: 'Mobile panel' }],
    commands: [
      { id: 'mobile.command', title: 'Mobile command' },
      { id: 'mobile.second', title: 'Second marker' },
    ],
  },
};

const script = await readFile(
  new URL('./fixtures/mobile.mjs', import.meta.url),
  'utf8'
);
const origin = 'http://localhost:33142';
const safari = process.argv.includes('--webkit');
const browser = await (safari ? webkit : chromium).launch();
try {
  const page = await browser.newPage(devices[safari ? 'iPhone 14' : 'Pixel 5']);
  page.setDefaultTimeout(45000);
  await page.addInitScript(() => {
    localStorage.setItem('app_config', '{"onBoarding":false}');
  });
  await page.route('**/*', async route => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) {
      return route.abort();
    }
    const p = url.pathname;
    if (p === '/api/auth/session') {
      return route.fulfill({ json: { user: null } });
    }
    if (p === '/plugins/index.json') {
      return route.fulfill({ json: [id] });
    }
    if (p === `/plugins/${id}/affine-plugin.json`) {
      return route.fulfill({ json: manifest });
    }
    if (p === `/plugins/${id}/dist/renderer.js`) {
      return route.fulfill({ contentType: 'text/javascript', body: script });
    }
    if (
      p.startsWith('/api/') ||
      p.startsWith('/plugins/') ||
      p === '/graphql'
    ) {
      return route.fulfill({ status: 404 });
    }
    const file = resolve(root, extname(p) ? '.' + p : 'index.html');
    if (!file.startsWith(root + sep)) {
      return route.abort();
    }
    return route
      .fulfill({ path: file })
      .catch(() => route.fulfill({ status: 404 }));
  });
  await page.goto(origin);
  // Let first-run navigation finish before leaving the welcome document.
  // Reloading the page here can interrupt workspace initialization in WebKit.
  await page.getByTestId('detail-page-header-more-button').waitFor();
  await page.getByTestId('page-header-back').tap();
  await page.getByTestId('settings-button').tap();
  const settings = page.getByRole('dialog').filter({
    has: page.getByText('Mobile fixture 1.0.0', { exact: true }),
  });
  await settings.waitFor();
  await settings.getByTestId('page-header-back').tap();
  await settings.waitFor({ state: 'hidden' });
  await page.getByRole('tab', { name: 'New Page' }).tap();
  await page.waitForFunction(
    () =>
      window.mobileContext?.workspaces.current?.activeDocId &&
      window.mounts.some(
        ([scope, id]) =>
          scope === 'mobile-page' &&
          id === mobileContext.workspaces.current.activeDocId
      )
  );
  const doc = await page.evaluate(async () => {
    const ctx = mobileContext;
    if (ctx.node !== undefined) {
      throw new Error('Node is desktop-only');
    }
    const ws = ctx.workspaces.current;
    const doc = await ctx.docs.get(ws, ws.activeDocId);
    const data = doc.ext(doc.blocks()[0].id);
    window.write = value => {
      try {
        doc.transact(() => data.set('value', value));
        return data.get('value');
      } catch (error) {
        return String(error);
      }
    };
    return doc.id;
  });
  const checkWrite = value =>
    page.evaluate(value => window.write(value), value);
  assert.equal(await checkWrite(1), 1);
  await page.evaluate(async () => {
    const doc = await mobileContext.docs.current();
    const block = doc.blocks().find(b => b.flavour === 'affine:paragraph');
    window.markers = ['mobile.command', 'mobile.second'].map(command => {
      const marker = mobileContext.ui.registerBlockMarkers(command);
      marker.set(doc.id, [block.id]);
      return marker;
    });
  });
  const marked = page
    .locator('.affine-block-component:has(> .affine-ext-marker)')
    .first();
  await expect(marked).toHaveCSS('padding-inline-end', '48px');
  await page.evaluate(() => markers.pop().dispose());
  await expect(marked).toHaveCSS('padding-inline-end', '18px');
  await page.evaluate(() => markers.pop().dispose());
  await expect(marked).toHaveCount(0);
  console.log('Mobile marker padding tracks two, one and zero markers');
  const toggle = page.getByTestId('readonly-toggle-button');
  await toggle.tap();
  await expect.poll(() => checkWrite(2)).toMatch(/Read-only document/);
  await toggle.tap();
  await expect.poll(() => checkWrite(3)).toBe(3);
  await page.getByRole('button', { name: 'Plugins', exact: true }).tap();
  await page.getByText('Current: ' + doc, { exact: true }).waitFor();
  await page.getByText('Plugin commands', { exact: true }).tap();
  await page.getByRole('button', { name: 'Mobile command', exact: true }).tap();
  await page.waitForFunction(id => window.invoked === id, doc);
  await page.getByTestId('detail-page-header-more-button').tap();
  await page.getByRole('button', { name: 'Default to Edgeless mode' }).tap();
  await page.waitForFunction(
    id =>
      mounts.some(([scope, key]) => scope === 'mobile-edgeless' && key === id),
    doc
  );
  console.log(
    `Mobile ${browser.browserType().name()}: settings, live write permission, sheet, command and scopes`,
    await page.evaluate(() => mounts)
  );
} finally {
  await browser.close();
}
