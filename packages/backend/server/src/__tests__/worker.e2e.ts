import serverNativeModule from '@affine/server-native';
import { Logger } from '@nestjs/common';
import type { ExecutionContext, TestFn } from 'ava';
import ava from 'ava';
import Sinon from 'sinon';
import type { Response } from 'supertest';

import type { TestingApp } from './utils';

type TestContext = {
  app: TestingApp;
};
const test = ava.serial as TestFn<TestContext>;

let safeFetchStub: Sinon.SinonStub | undefined;
let originalDeploymentType: typeof env.DEPLOYMENT_TYPE;
let safeFetchHandler:
  | ((request: { url: string; method?: 'get' | 'head' }) => {
      status?: number;
      finalUrl?: string;
      headers?: Record<string, string>;
      body?: Buffer | string;
    })
  | undefined;

const stubSafeFetch = (
  handler: (request: { url: string; method?: 'get' | 'head' }) => {
    status?: number;
    finalUrl?: string;
    headers?: Record<string, string>;
    body?: Buffer | string;
  }
) => {
  safeFetchHandler = handler;
  return {
    restore() {
      safeFetchHandler = undefined;
    },
  };
};

test.before(async t => {
  originalDeploymentType = env.DEPLOYMENT_TYPE;
  // @ts-expect-error test
  env.DEPLOYMENT_TYPE = 'selfhosted';

  safeFetchStub = Sinon.stub(serverNativeModule, 'safeFetch').callsFake(
    async request => {
      if (!safeFetchHandler) {
        throw new Error('Unexpected safeFetch call');
      }
      const nativeRequest = request as {
        url: string;
        method?: 'get' | 'head';
      };
      const response = safeFetchHandler(nativeRequest);
      return {
        status: response.status ?? 200,
        finalUrl: response.finalUrl ?? nativeRequest.url,
        headers: response.headers ?? {},
        body: Buffer.isBuffer(response.body)
          ? response.body
          : Buffer.from(response.body ?? ''),
      };
    }
  );

  const { createTestingApp } = await import('./utils');
  const app = await createTestingApp();

  t.context.app = app;
});

test.afterEach.always(() => {
  safeFetchHandler = undefined;
});

test.after.always(async t => {
  // @ts-expect-error test
  env.DEPLOYMENT_TYPE = originalDeploymentType;
  safeFetchStub?.restore();
  await t.context.app.close();
});

const assertAndSnapshotRaw = async (
  t: ExecutionContext<TestContext>,
  route: string,
  message: string,
  options?: {
    status?: number;
    origin?: string | null;
    referer?: string | null;
    method?: 'GET' | 'OPTIONS' | 'POST';
    body?: any;
    headers?: Record<string, string>;
    checker?: (res: Response) => any;
  }
) => {
  const {
    status = 200,
    origin = 'http://localhost:3010',
    referer,
    method = 'GET',
    checker = () => {},
  } = options || {};
  const { app } = t.context;
  const req = app[method](route);
  if (origin) {
    req.set('Origin', origin);
  }
  if (referer) {
    req.set('Referer', referer);
  }
  if (options?.headers) {
    req.set(options.headers);
  }

  const res = req.send(options?.body).expect(status).expect(checker);
  await t.notThrowsAsync(res, message);
  t.snapshot((await res).body);
};

test('should proxy image', async t => {
  const assertAndSnapshot = assertAndSnapshotRaw.bind(null, t);
  const imageUrl = `http://example.com/image-${Date.now()}.png`;

  await assertAndSnapshot(
    '/api/worker/image-proxy',
    'should return proper CORS headers on OPTIONS request',
    {
      status: 204,
      method: 'OPTIONS',
      checker: (res: Response) => {
        if (!res.headers['access-control-allow-methods']) {
          throw new Error('Missing CORS headers');
        }
      },
    }
  );

  {
    await assertAndSnapshot(
      '/api/worker/image-proxy',
      'should return 400 if "url" query parameter is missing',
      { status: 400 }
    );
  }

  {
    await assertAndSnapshot(
      `/api/worker/image-proxy?url=${imageUrl}`,
      'should return 400 if origin and referer are missing',
      { status: 400, origin: null, referer: null }
    );
  }

  {
    await assertAndSnapshot(
      `/api/worker/image-proxy?url=${imageUrl}`,
      'should return 400 for invalid origin header',
      { status: 400, origin: 'http://invalid.com' }
    );
  }

  {
    const fakeBuffer = Buffer.from(
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jfJ8AAAAASUVORK5CYII=',
      'base64'
    );
    const fetchSpy = stubSafeFetch(() => ({
      body: fakeBuffer,
      headers: {
        'content-type': 'image/png',
        'content-disposition': 'inline',
      },
    }));
    try {
      await assertAndSnapshot(
        `/api/worker/image-proxy?url=${imageUrl}`,
        'should return image buffer'
      );
    } finally {
      fetchSpy.restore();
    }
  }

  {
    const invalidImageUrl = `http://example.com/not-image-${Date.now()}.png`;
    const invalidFetchSpy = stubSafeFetch(() => ({
      body: 'not an image',
      headers: { 'content-type': 'image/png' },
    }));
    try {
      await t.context.app
        .GET(`/api/worker/image-proxy?url=${invalidImageUrl}`)
        .set('Origin', 'http://localhost:3010')
        .send()
        .expect(400);
    } finally {
      invalidFetchSpy.restore();
    }

    const validImageUrl = `http://example.com/valid-image-${Date.now()}.png`;
    const fakeBuffer = Buffer.from(
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jfJ8AAAAASUVORK5CYII=',
      'base64'
    );
    const validFetchSpy = stubSafeFetch(() => ({
      body: fakeBuffer,
      headers: { 'content-type': 'image/png' },
    }));
    try {
      await t.context.app
        .GET(`/api/worker/image-proxy?url=${validImageUrl}`)
        .set('Origin', 'http://localhost:3010')
        .send()
        .expect(200);
    } finally {
      validFetchSpy.restore();
    }
  }
});

test('should preview link', async t => {
  const assertAndSnapshot = assertAndSnapshotRaw.bind(null, t);

  await assertAndSnapshot(
    '/api/worker/link-preview',
    'should return proper CORS headers on OPTIONS request',
    {
      status: 204,
      method: 'OPTIONS',
      headers: {
        'Access-Control-Request-Headers': 'content-type, x-affine-version',
      },
      checker: (res: Response) => {
        if (
          !res.headers['access-control-allow-methods'] ||
          !res.headers['access-control-allow-headers']
            ?.toLowerCase()
            .includes('x-affine-version')
        ) {
          throw new Error(
            `Missing CORS headers: ${JSON.stringify(res.headers)}`
          );
        }
      },
    }
  );

  await assertAndSnapshot(
    '/api/worker/link-preview',
    'should return 400 if request body is invalid',
    { status: 400, method: 'POST' }
  );

  await assertAndSnapshot(
    '/api/worker/link-preview',
    'should return 400 if origin and referer are missing',
    {
      status: 400,
      method: 'POST',
      origin: null,
      referer: null,
      body: { url: 'http://external.com/page' },
    }
  );

  await assertAndSnapshot(
    '/api/worker/link-preview',
    'should return 400 if provided URL is from the same origin',
    { status: 400, method: 'POST', body: { url: 'http://localhost/somepage' } }
  );

  {
    const pageUrl = `http://external.com/page-${Date.now()}`;
    const fakeHTML = `
        <html>
          <head>
            <meta property="og:title" content="Test Title" />
            <meta property="og:description" content="Test Description" />
            <meta property="og:image" content="http://example.com/image.png" />
          </head>
          <body>
            <title>Fallback Title</title>
          </body>
        </html>
      `;

    const fetchSpy = stubSafeFetch(request => {
      if (request.url.includes('/favicon.ico')) {
        return { status: 204, finalUrl: request.url };
      }
      return {
        body: fakeHTML,
        finalUrl: 'http://example.com/page',
        headers: { 'content-type': 'text/html;charset=UTF-8' },
      };
    });
    try {
      await assertAndSnapshot(
        '/api/worker/link-preview',
        'should process a valid external URL and return link preview data',
        {
          status: 200,
          method: 'POST',
          body: { url: pageUrl, include: ['transcript'] },
        }
      );
    } finally {
      fetchSpy.restore();
    }
  }

  {
    const secret = `secret-${Date.now()}`;
    const pageUrl = `http://external.com/private/page?token=${secret}&user=name`;
    const logSpies = [
      Sinon.spy(Logger.prototype, 'debug'),
      Sinon.spy(Logger.prototype, 'warn'),
      Sinon.spy(Logger.prototype, 'error'),
    ];
    const fetchSpy = stubSafeFetch(request => ({
      body: '<title>Safe log test</title>',
      finalUrl: request.url,
      headers: { 'content-type': 'text/html;charset=UTF-8' },
    }));
    try {
      await t.context.app
        .POST('/api/worker/link-preview')
        .set('Origin', 'http://localhost:3010')
        .send({ url: pageUrl })
        .expect(200);
      const logged = logSpies
        .flatMap(spy => spy.getCalls())
        .map(call => JSON.stringify(call.args))
        .join('\n');
      t.true(logged.includes('http://external.com/private/page'));
      t.false(logged.includes(secret));
      t.false(logged.includes('?token='));
    } finally {
      fetchSpy.restore();
      logSpies.forEach(spy => spy.restore());
    }
  }

  {
    const encoded = [
      {
        content: 'xOO6w6OsysC956Gj',
        charset: 'gb2312',
      },
      {
        content: 'grGC8YLJgr+CzYFBkKKKRYFC',
        charset: 'shift-jis',
      },
      {
        content: 'p0GmbqFBpUCsyaFD',
        charset: 'big5',
      },
      {
        content: 'vsiz58fPvLy/5CwgvLyw6C4=',
        charset: 'euc-kr',
      },
    ];

    for (const { content, charset } of encoded) {
      const pageUrl = `http://example.com/${charset}-${Date.now()}`;
      const before = Buffer.from(`<html>
          <head>
            <meta http-equiv="Content-Type" content="text/html; charset=${charset}" />
            <meta property="og:title" content="`);
      const encoded = Buffer.from(content, 'base64');
      const after = Buffer.from(`" />
          </head>
        </html>
      `);
      const fakeHTML = Buffer.concat([before, encoded, after]);

      const fetchSpy = stubSafeFetch(request => {
        if (request.url.includes('/favicon.ico')) {
          return { status: 204, finalUrl: request.url };
        }
        return {
          body: fakeHTML,
          finalUrl: `http://example.com/${charset}`,
          headers: { 'content-type': `text/html;charset=${charset}` },
        };
      });
      try {
        await assertAndSnapshot(
          '/api/worker/link-preview',
          'should decode HTML content with charset',
          {
            status: 200,
            method: 'POST',
            body: { url: pageUrl },
          }
        );
      } finally {
        fetchSpy.restore();
      }
    }
  }
});

test('should decode HTML entities in link preview data', async t => {
  let title = 'Q&amp;A &ndash; caf&eacute;';
  const fetchSpy = stubSafeFetch(request => {
    if (request.url.includes('/favicon.ico')) {
      return { status: 404, finalUrl: request.url };
    }
    return {
      body: request.url.includes('title-only')
        ? `<html>
            <head><title>${title}</title></head>
            <body><svg><title>Icon</title></svg></body>
          </html>`
        : `<html>
            <head>
              <title>Tom &amp; Jerry</title>
              <meta property="og:title" content="Tom &amp; Jerry &#8211; it&#39;s &quot;fun&quot;" />
              <meta property="og:site_name" content="Arts &amp; Crafts" />
              <meta name="description" content="&lt;iframe&gt; isn&#x2019;t a title" />
              <meta property="og:image" content="https://cdn.example.com/a.png?w=640&amp;s=1f&copy=2" />
              <link rel="icon" href="https://cdn.example.com/icon?a=1&amp;b=2" />
            </head>
          </html>`,
      finalUrl: request.url,
      headers: { 'content-type': 'text/html;charset=UTF-8' },
    };
  });

  const preview = async (url: string) => {
    const res = await t.context.app
      .POST('/api/worker/link-preview')
      .set('Origin', 'http://localhost:3010')
      .send({ url })
      .expect(200);
    return res.body;
  };

  try {
    const page = await preview(`http://external.com/entities-${Date.now()}`);
    t.is(page.title, `Tom & Jerry \u2013 it's "fun"`);
    t.is(page.siteName, 'Arts & Crafts');
    t.is(page.description, '<iframe> isn\u2019t a title');
    t.deepEqual(page.images, [
      'https://cdn.example.com/a.png?w=640&s=1f&copy=2',
    ]);
    t.deepEqual(page.favicons, ['https://cdn.example.com/icon?a=1&b=2']);

    const titleOnly = await preview(
      `http://external.com/title-only-${Date.now()}`
    );
    t.is(titleOnly.title, 'Q&A \u2013 caf\u00e9');

    title = `${'A'.repeat(1020)}&notin;B`;
    const longTitle = await preview(
      `http://external.com/title-only-long-${Date.now()}`
    );
    t.is(longTitle.title, `${'A'.repeat(1020)}\u2209B`);
  } finally {
    fetchSpy.restore();
  }
});

test('should not forward Accept-Encoding when fetching a link-preview target', async t => {
  const capturedHeaders: Record<string, string>[] = [];
  const fetchSpy = stubSafeFetch(request => {
    capturedHeaders.push(
      (request as { headers?: Record<string, string> }).headers ?? {}
    );
    return {
      body: '<html><head><meta property="og:title" content="Test" /></head></html>',
      finalUrl: request.url,
      headers: { 'content-type': 'text/html;charset=UTF-8' },
    };
  });

  try {
    const pageUrl = `http://external.com/accept-encoding-${Date.now()}`;
    await t.context.app
      .POST('/api/worker/link-preview')
      .set('Origin', 'http://localhost:3010')
      .set('Accept-Encoding', 'gzip, deflate, br')
      .send({ url: pageUrl })
      .expect(200);

    t.true(capturedHeaders.length > 0, 'expected at least one fetch');
    for (const headers of capturedHeaders) {
      t.false(
        Object.keys(headers).some(k => k.toLowerCase() === 'accept-encoding'),
        'Accept-Encoding should not be forwarded to the fetch target'
      );
    }
  } finally {
    fetchSpy.restore();
  }
});

test('should not forward Accept-Encoding when proxying an image', async t => {
  const capturedHeaders: Record<string, string>[] = [];
  const fakeBuffer = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jfJ8AAAAASUVORK5CYII=',
    'base64'
  );
  const fetchSpy = stubSafeFetch(request => {
    capturedHeaders.push(
      (request as { headers?: Record<string, string> }).headers ?? {}
    );
    return {
      body: fakeBuffer,
      headers: { 'content-type': 'image/png' },
    };
  });

  try {
    const imageUrl = `http://example.com/accept-encoding-${Date.now()}.png`;
    await t.context.app
      .GET(`/api/worker/image-proxy?url=${imageUrl}`)
      .set('Origin', 'http://localhost:3010')
      .set('Accept-Encoding', 'gzip, deflate, br')
      .send()
      .expect(200);

    t.true(capturedHeaders.length > 0, 'expected at least one fetch');
    for (const headers of capturedHeaders) {
      t.false(
        Object.keys(headers).some(k => k.toLowerCase() === 'accept-encoding'),
        'Accept-Encoding should not be forwarded to the fetch target'
      );
    }
  } finally {
    fetchSpy.restore();
  }
});
