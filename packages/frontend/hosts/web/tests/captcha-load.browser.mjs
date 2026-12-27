import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { test } from 'node:test';

import { chromium } from '@playwright/test';

const widget = `
  window.turnstile = {
    render(selector, options) {
      const button = document.createElement('button');
      button.textContent = 'Complete challenge';
      button.addEventListener('click', () => options.callback('fixture-token'));
      document.querySelector(selector).append(button);
    },
  };
  window.renderChallenge();
`;
const framePath = '/auth-captcha-frame.html';

await test('Chromium keeps the CAPTCHA load deadline until the widget is ready', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_PATH || process.env.CHROME_BIN,
  });
  t.after(() => browser.close());

  for (const [scenario, status] of [
    ['HTTP 404', 404],
    ['HTTP 500', 500],
    ['blocked Turnstile script', 200],
    ['ready widget', 200],
  ]) {
    await t.test(scenario, async t => {
      const server = createServer((req, res) => {
        if (req.url === '/') {
          res
            .writeHead(200, { 'Content-Type': 'text/html' })
            .end(
              '<!doctype html><main>Sign in</main><div id="embed-layer" inert></div>'
            );
        } else if (req.url === framePath && status !== 200) {
          res
            .writeHead(status, { 'Content-Type': 'text/html' })
            .end(`<!doctype html><p>HTTP ${status}</p>`);
        } else if (
          req.url === framePath ||
          /^\/src\/auth-[\w-]+\.js$/.test(req.url)
        ) {
          const asset = readFileSync(new URL('..' + req.url, import.meta.url));
          res
            .writeHead(200, {
              'Content-Type':
                req.url === framePath ? 'text/html' : 'text/javascript',
            })
            .end(asset);
        } else {
          res.writeHead(404).end();
        }
      });
      await new Promise((resolve, reject) => {
        server.once('error', reject);
        server.listen(0, '127.0.0.1', resolve);
      });
      t.after(() => {
        server.close();
        server.closeAllConnections();
      });

      const page = await browser.newPage();
      t.after(() => page.close());
      const port = server.address().port;
      const startTime = new Date('2026-01-01T00:00:00Z');
      const pausedTime = new Date(startTime.getTime() + 1000);
      await page.clock.install({ time: startTime });
      await page.clock.pauseAt(pausedTime);
      await page.route(
        'https://challenges.cloudflare.com/turnstile/v0/api.js?**',
        route =>
          scenario === 'blocked Turnstile script'
            ? route.abort()
            : route.fulfill({ contentType: 'text/javascript', body: widget })
      );
      await page.goto('http://127.0.0.1:' + port);

      const [response] = await Promise.all([
        page.waitForResponse(
          response => new URL(response.url()).pathname === framePath
        ),
        page.evaluate(async frameOrigin => {
          const { mountTurnstile } = await import('/src/auth-host.js');
          const layer = document.getElementById('embed-layer');
          window.captcha = { errors: [], tokens: [], ready: false };
          window.addEventListener('message', event => {
            if (event.data?.ready === true) window.captcha.ready = true;
          });
          const loaded = new Promise(resolve =>
            layer.addEventListener('load', resolve, {
              capture: true,
              once: true,
            })
          );
          mountTurnstile({
            frameOrigin,
            sitekey: 'fixture-key',
            onError: error => window.captcha.errors.push(error),
            onToken: token => window.captcha.tokens.push(token),
          });
          await loaded;
        }, 'http://localhost:' + port),
      ]);
      assert.equal(response.status(), status);
      const frame = page.locator('iframe[title="Security check"]');
      const complete = frame
        .contentFrame()
        .getByRole('button', { name: 'Complete challenge' });
      const ready = scenario === 'ready widget';
      if (ready)
        await page.waitForFunction(() => window.captcha.ready, null, {
          polling: 25,
        });

      await page.clock.fastForward(59_999);
      assert.equal(await frame.count(), 1);
      await page.clock.fastForward(1);
      if (ready) {
        await page.clock.fastForward(1_000);
        assert.equal(await frame.count(), 1);
        assert.deepEqual(await page.evaluate(() => window.captcha.errors), []);
        await complete.click();
        await frame.waitFor({ state: 'detached' });
      }
      assert.equal(await frame.count(), 0);
      assert.deepEqual(await page.evaluate(() => window.captcha), {
        ready,
        errors: ready ? [] : ['timeout'],
        tokens: ready ? ['fixture-token'] : [],
      });
      assert.equal(
        await page.locator('#embed-layer').evaluate(layer => layer.inert),
        true
      );
    });
  }
});
