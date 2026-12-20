import assert from 'node:assert/strict';
import { cp, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { extname, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

import { _electron, chromium } from 'playwright';

import {
  checkActivation,
  checkEditing,
  checkOverlay,
  checkQuickPick,
  checkSettings,
  checkSidebars,
  checkWorkers,
} from './check-contributions.mjs';
import { installFixtures, matrixId } from './install-fixtures.mjs';

const root = resolve(import.meta.dirname, '../../../..');
const apps = join(root, 'packages/frontend/apps');
const desktop = process.argv.includes('--desktop');
const dist = join(
  apps,
  desktop ? 'electron-renderer' : 'web',
  desktop ? 'dist' : (process.env.AFFINE_WEB_DIR ?? 'dist')
);
const home = await mkdtemp(join(apps, 'electron', 'e2e-ext-'));
const dir = join(home, 'user');
let app;
let browser;
let page;
let account = 'fixture-account';
const errors = [];
const watch = candidate => {
  candidate.on('pageerror', err => errors.push(err.message.slice(0, 250)));
  candidate.on('console', message => {
    if (
      ['warning', 'error'].includes(message.type()) &&
      /plugin|matrix|failed|cannot|error/i.test(message.text())
    ) {
      errors.push(message.text().slice(0, 260));
    }
  });
};
try {
  const catalog = await installFixtures(dir, apps);
  if (desktop) {
    const electron = join(apps, 'electron');
    await cp(join(electron, 'dist'), join(home, 'dist'), { recursive: true });
    await cp(join(electron, 'resources/icons'), join(home, 'resources/icons'), {
      recursive: true,
    });
    await cp(dist, join(home, 'resources/web-static'), { recursive: true });
    await writeFile(
      join(home, 'package.json'),
      JSON.stringify({
        name: 'affine-plugin-test',
        main: 'dist/main.js',
        version: JSON.parse(await readFile(join(electron, 'package.json')))
          .version,
      })
    );
    const env = {
      ...process.env,
      HOME: home,
      XDG_CONFIG_HOME: home,
      SKIP_ONBOARDING: '1',
      AFFINE_E2E: '1',
    };
    delete env.DEV_SERVER_URL;
    delete env.ELECTRON_RUN_AS_NODE;
    app = await _electron.launch({
      args: [`--user-data-dir=${dir}`, '--disable-gpu', home],
      cwd: home,
      env,
      timeout: 150000,
    });
    app.context().on('page', watch);
    app.context().pages().forEach(watch);
    app.process().stderr.on('data', data => {
      if (/failed|error|plugin/i.test(String(data))) {
        errors.push(String(data).slice(0, 360));
      }
    });
    console.log(
      'Electron profile',
      await app.evaluate(({ app }) => app.getPath('userData'))
    );
    const end = Date.now() + 90000;
    while (!page && Date.now() < end) {
      for (const win of app.context().pages()) {
        if (
          await win
            .evaluate(() => !!window.probe?.workspaces.current?.activeDocId)
            .catch(() => false)
        ) {
          page = win;
          break;
        }
      }
      if (!page) {
        await delay(200);
      }
    }
    if (!page) {
      console.error(
        await app.evaluate(({ webContents }) =>
          webContents.getAllWebContents().map(c => c.getURL())
        )
      );
      console.error(
        await Promise.all(
          app
            .context()
            .pages()
            .map(w =>
              w
                .evaluate(async () => [
                  location.href,
                  document.body.innerText.slice(0, 160),
                  Object.keys(window.__apis?.plugins ?? {}),
                  await window.__apis?.plugins?.list(),
                  [...(window.probeHooks ?? [])],
                ])
                .catch(String)
            )
        )
      );
      console.error(
        (
          await readFile(join(dir, 'logs/main.log'), 'utf8').catch(() => '')
        ).slice(-1800)
      );
      throw new Error('No active AFFiNE plugin tab');
    }
  } else {
    browser = await chromium.launch();
    page = await browser.newPage();
    watch(page);
    await page.addInitScript(() => {
      localStorage.setItem('disableSharedWorker', 'true');
      localStorage.setItem('app_config', '{"onBoarding":false}');
    });
    await page.route('**/*', async route => {
      const url = new URL(route.request().url());
      const pathname = url.pathname;
      if (url.hostname !== 'localhost') {
        return route.abort();
      }
      if (pathname === '/api/auth/session') {
        return route.fulfill({ json: { user: { id: account } } });
      }
      if (pathname.startsWith('/api/') || pathname === '/graphql') {
        return route.fulfill({ status: 404 });
      }
      if (pathname === '/plugins/index.json') {
        return route.fulfill({ json: catalog });
      }
      const base = pathname.startsWith('/plugins/') ? dir : dist;
      const file = resolve(
        base,
        '.' + (extname(pathname) ? pathname : '/index.html')
      );
      if (!file.startsWith(base + '/')) {
        return route.abort();
      }
      return route
        .fulfill({ path: file })
        .catch(() => route.fulfill({ status: 404 }));
    });
    await page.goto('http://localhost:33211/', {
      waitUntil: 'domcontentloaded',
    });
  }

  await checkActivation(page, desktop);
  await checkEditing(page);
  await checkQuickPick(page);
  if (!desktop || process.env.AFFINE_TRANSFER_DIR) {
    const { sendDocument, receiveDocument } =
      await import('./sync-fixture.mjs');
    const transfer = desktop ? sendDocument : receiveDocument;
    await transfer(page, process.env.AFFINE_TRANSFER_DIR);
  }

  await checkWorkers(page, desktop);
  await checkSidebars(page, desktop);
  await checkOverlay(page, root);
  if (!desktop) {
    const { checkEditorViews } = await import('./editor-views.mjs');
    await checkEditorViews(page);
  }

  await checkSettings(page, desktop);
  assert.deepEqual(pageErrors, []);
  if (!desktop) {
    const confirmation = page.waitForEvent('dialog').then(async dialog => {
      assert.match(dialog.message(), /Disabling Matrix also disables/);
      await dialog.accept();
    });
    await page
      .locator('article')
      .filter({ hasText: 'Matrix 1.0.0' })
      .getByRole('button', { name: 'Disable', exact: true })
      .click();
    await confirmation;
    await page.waitForFunction(() => !window.probe && window.currentWorkspace);
    assert.equal(
      await page.evaluate(
        id => localStorage.getItem(`extensions:fixture-account:enabled:${id}`),
        matrixId
      ),
      'false'
    );
    account = 'other-account';
    await page.reload({ waitUntil: 'domcontentloaded' });
    await page.waitForFunction(
      () => window.probe?.workspaces.current?.activeDocId
    );
    assert.equal(
      await page.evaluate(() => window.probe.settings.get('greeting')),
      'initial'
    );
    account = 'fixture-account';
    await page.reload({ waitUntil: 'domcontentloaded' });
    await page.waitForFunction(() => window.currentWorkspace);
    assert.equal(
      await page.evaluate(() => typeof window.probeHooks),
      'undefined'
    );
    console.log(
      'Per-account preferences and disabled renderer isolation passed'
    );
    account = 'other-account';
    await page.goto('http://localhost:33211/?plugins=off', {
      waitUntil: 'domcontentloaded',
    });
    await page.waitForFunction(() => window.currentWorkspace);
    assert.equal(await page.evaluate(() => typeof window.probe), 'undefined');
  } else {
    await app.close();
    app = await _electron.launch({
      args: [
        `--user-data-dir=${dir}`,
        '--disable-plugins',
        '--disable-gpu',
        home,
      ],
      cwd: home,
      env: {
        ...process.env,
        HOME: home,
        XDG_CONFIG_HOME: home,
        SKIP_ONBOARDING: '1',
        AFFINE_E2E: '1',
      },
      timeout: 150000,
    });
    const safePage = async candidate => {
      await candidate.waitForFunction(
        () => window.currentWorkspace && window.__apis?.plugins,
        undefined,
        { timeout: 60000 }
      );
      return candidate;
    };
    const candidates = app.context().pages().map(safePage);
    candidates.push(
      app.context().waitForEvent('page', {
        timeout: 60000,
        predicate: async candidate => {
          try {
            await safePage(candidate);
            return true;
          } catch {
            return false;
          }
        },
      })
    );
    const safe = await Promise.any(candidates);
    assert.deepEqual(
      await safe.evaluate(async () => [
        await window.__apis.plugins.safeMode(),
        typeof window.probeHooks,
        await window.__apis.plugins.list(),
      ]),
      [true, 'undefined', []]
    );
    console.log(
      'Electron --disable-plugins rendered workspace without importing the fixture'
    );
  }
  console.log('Settings, slots, service override and command passed');
} catch (error) {
  console.error(
    errors.slice(-14),
    await page
      ?.evaluate(() => [
        document.body.innerText.slice(0, 300),
        [...(window.probeHooks ?? [])],
        window.viewMounts,
        window.probe?.workspaces.current,
        window.matrixEditor?.store.id,
      ])
      .catch(String)
  );
  throw error;
} finally {
  await app?.close();
  await browser?.close();
  await rm(home, { recursive: true, force: true, maxRetries: 4 });
}
