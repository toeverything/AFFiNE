import { once } from 'node:events';
import { createServer, type IncomingMessage } from 'node:http';
import type { AddressInfo } from 'node:net';

import ava from 'ava';

import type { Config } from '../../base';
import { createExaCrawlTool } from '../../plugins/copilot/tools/exa-crawl';
import { createExaSearchTool } from '../../plugins/copilot/tools/exa-search';

const test = ava;

test('exa tools send requests to the configured base URL', async t => {
  const requests: Array<{ path?: string; apiKey?: string | string[] }> = [];
  const server = createServer((req: IncomingMessage, res) => {
    requests.push({ path: req.url, apiKey: req.headers['x-api-key'] });
    req.resume();
    res.setHeader('content-type', 'application/json');
    res.end(
      JSON.stringify({
        results: [
          {
            title: 'AFFiNE',
            url: 'https://affine.pro',
            summary: 'summary',
            text: 'text',
          },
        ],
      })
    );
  });
  await once(server.listen(0, '127.0.0.1'), 'listening');
  t.teardown(() => server.close());
  const { port } = server.address() as AddressInfo;
  const config = {
    copilot: {
      exa: { key: 'test-key', baseURL: `http://127.0.0.1:${port}` },
    },
  } as unknown as Config;

  const search = await createExaSearchTool(config).execute!(
    { query: 'AFFiNE', mode: 'AUTO' },
    {}
  );
  const crawl = await createExaCrawlTool(config).execute!(
    { url: 'https://affine.pro' },
    {}
  );

  t.like(search, [{ url: 'https://affine.pro', content: 'summary' }]);
  t.like(crawl, [{ url: 'https://affine.pro', content: 'text' }]);
  t.deepEqual(requests, [
    { path: '/search', apiKey: 'test-key' },
    { path: '/contents', apiKey: 'test-key' },
  ]);
});
