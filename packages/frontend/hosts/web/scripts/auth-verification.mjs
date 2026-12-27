import assert from 'node:assert/strict';

export const callbackPaths = [
  '/oauth/callback',
  '/magic-link',
  '/open-app/sign-in',
  '/redirect-proxy',
];

export async function verifyAuthAssets(baseUrl, assetPrefix = '', headers) {
  for (const path of ['/sign-in', '/oauth/login', ...callbackPaths]) {
    const response = await fetch(baseUrl + path, { headers });
    assert.equal(response.status, 200, path);
    const html = await response.text();
    assert.match(
      html,
      /\/src\/host\.js|\/desktop\/boot\.js|\/src\/auth-trampoline\.js/
    );
    assert.doesNotMatch(html, /challenges\.cloudflare\.com/);
  }
  const callback = await fetch(baseUrl + assetPrefix + '/auth-callback.html', {
    headers,
  });
  assert.equal(callback.status, 200);
  assert.ok(
    (await callback.text()).includes(
      `src="${assetPrefix}/src/auth-trampoline.js"`
    )
  );
  const captcha = await fetch(
    baseUrl + assetPrefix + '/auth-captcha-frame.html',
    { headers }
  );
  assert.equal(captcha.status, 200);
  assert.match(
    await captcha.text(),
    /https:\/\/challenges\.cloudflare\.com\/turnstile\/v0\/api\.js/
  );
}

export async function verifyColdAuthRoutes(
  tab,
  baseUrl,
  waitFor,
  shellQuery = ''
) {
  for (const [path, kind, fields] of [
    [
      '/sign-in?redirect_uri=%2Fworkspace%2Fdemo%2Fdoc-1&email=alice%40example.com&client=affine&error=oauth_denied&token=discard#discard',
      'sign-in',
      {
        redirectUri: '/workspace/demo/doc-1',
        email: 'alice@example.com',
        client: 'affine',
        error: 'oauth_denied',
      },
    ],
    [
      '/sign-in?token=discard#discard',
      'sign-in',
      { redirectUri: null, email: null, client: null, error: null },
    ],
    [
      '/oauth/login?provider=google&flow=redirect&client=web&redirect_uri=%2Fworkspace%2Fdemo%2Fdoc-1',
      'oauth-login',
      {
        provider: 'google',
        flow: 'redirect',
        client: 'web',
        redirectUri: '/workspace/demo/doc-1',
      },
    ],
    [
      '/redirect-proxy?redirect_uri=%2Fworkspace%2Fdemo%2Fdoc-1#discard',
      'redirect-proxy',
      { redirectUri: '/workspace/demo/doc-1' },
    ],
    [
      '/magic-link?email=alice%40example.com&token=one-use',
      'magic-link',
      { email: 'alice@example.com', token: 'one-use' },
    ],
  ]) {
    await tab.send('Page.navigate', {
      url: baseUrl + path.replace('?', '?' + shellQuery),
    });
    await waitFor(
      tab.evalJs,
      'Boolean(window.__AFFINE_WEB_AUTH__ && !location.search && !location.hash)'
    );
    if (kind === 'sign-in' || kind === 'redirect-proxy') {
      await tab.send('Page.reload', {});
      await waitFor(
        tab.evalJs,
        'Boolean(window.__AFFINE_WEB_AUTH__ && performance.getEntriesByType("navigation")[0]?.type === "reload" && !location.search && !location.hash)'
      );
    }
    const result = await tab.evalJs(`({
      path: location.pathname,
      intent: window.__AFFINE_WEB_AUTH__.takeIntent(),
      second: window.__AFFINE_WEB_AUTH__.takeIntent(),
      embedChildren: document.getElementById('embed-layer').children.length,
    })`);
    assert.ok(['/', '/desktop/'].includes(result.path), result.path);
    assert.equal(result.intent?.kind, kind);
    for (const [key, value] of Object.entries(fields))
      assert.equal(result.intent[key], value);
    assert.equal(result.second, null);
    assert.equal(result.embedChildren, 0);
  }
}
