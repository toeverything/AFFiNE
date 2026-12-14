import { test } from '@affine-test/kit/playwright';
import { expect } from '@playwright/test';

// The normal cloud suite serves /workspace through the desktop dev server.
// Only a self-hosted instance with both web bundles can test this route.
const selfhostUrl = process.env.AFFINE_SELFHOST_TEST_URL;
test.use({ baseURL: selfhostUrl ?? 'http://localhost:3010/' });

test('a self-hosted document link serves the mobile editor to a phone', async ({
  request,
}) => {
  if (!selfhostUrl) {
    const config = await request.post('/graphql', {
      data: { query: '{ serverConfig { type } }' },
    });
    expect(config.ok()).toBe(true);
    const { data } = await config.json();
    test.skip(
      data.serverConfig.type !== 'Selfhosted',
      'Set AFFINE_SELFHOST_TEST_URL to an instance with web and mobile assets'
    );
  }

  const url = '/workspace/routing-check/document';
  const [desktop, mobile, mobileEntry] = await Promise.all([
    request.get(url, {
      headers: { 'Sec-CH-UA-Mobile': '?0', 'User-Agent': 'Desktop' },
    }),
    request.get(url, {
      headers: {
        'Sec-CH-UA-Mobile': '?1',
        'User-Agent': 'Mozilla/5.0 (Linux; Android) Mobile',
      },
    }),
    request.get('/mobile/selfhost.html'),
  ]);
  const runtimes: string[] = [];
  for (const response of [desktop, mobile, mobileEntry]) {
    expect(response.ok()).toBe(true);
    const runtime = (await response.text()).match(
      /src="([^"]*\/js\/runtime\.[^"]+\.js)"/
    );
    expect(
      runtime,
      'The HTML contains an application entry point'
    ).not.toBeNull();
    runtimes.push(runtime![1]);
  }
  expect(runtimes[1]).toBe(runtimes[2]);
  expect(runtimes[0]).not.toBe(runtimes[1]);
  expect(mobile.headers().vary.toLowerCase()).toContain('user-agent');
  for (const url of new Set(runtimes)) {
    const script = await request.get(url);
    expect(script.ok()).toBe(true);
    expect(script.headers()['content-type']).toMatch(/javascript/);
  }
});
