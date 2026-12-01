import ava from 'ava';
import type {
  Request as ExpressRequest,
  Response as ExpressResponse,
} from 'express';

import { BadRequest, Config } from '../../../base';
import { URLHelper } from '../../../base/helpers';
import { WorkerController } from '../controller';
import { WorkerService } from '../service';

const test = ava;

function createController(cachedValue?: string) {
  const config = Object.assign(new Config(), {
    server: {
      externalUrl: '',
      host: 'selfhosted.example',
      hosts: [],
      port: 3010,
      https: true,
      path: '',
    },
    worker: {
      allowedOrigin: [],
    },
  });
  const url = new URLHelper(config);
  const service = new WorkerService(config, url);
  service.onConfigInit();
  const cache = {
    get: async () => cachedValue,
    set: async () => {},
  };
  return new WorkerController(cache as any, url, service);
}

function createMockResponse() {
  const headers = new Map<string, string>();
  let statusCode = 200;
  let body: unknown;
  const resp = {
    status(code: number) {
      statusCode = code;
      return resp;
    },
    header(entries: Record<string, string>) {
      for (const [key, value] of Object.entries(entries)) {
        headers.set(key.toLowerCase(), value);
      }
      return resp;
    },
    setHeader(key: string, value: string) {
      headers.set(key.toLowerCase(), value);
      return resp;
    },
    getHeader(key: string) {
      return headers.get(key.toLowerCase());
    },
    send(payload?: unknown) {
      body = payload;
      return resp;
    },
  };
  return {
    resp: resp as unknown as ExpressResponse,
    get statusCode() {
      return statusCode;
    },
    get body() {
      return body;
    },
    headers,
  };
}

const PNG_1X1_BASE64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jfJ8AAAAASUVORK5CYII=';

test('allows client origins and custom-scheme referers on imageProxy while rejecting missing or untrusted headers', async t => {
  const controller = createController(PNG_1X1_BASE64);

  const allowedCases: Array<{
    name: string;
    headers: Record<string, string>;
    expectedAcao?: string;
  }> = [
    {
      name: 'desktop Origin assets://.',
      headers: { origin: 'assets://.' },
      expectedAcao: 'assets://.',
    },
    {
      name: 'iOS Origin capacitor://localhost',
      headers: { origin: 'capacitor://localhost' },
      expectedAcao: 'capacitor://localhost',
    },
    {
      name: 'Android Origin https://localhost',
      headers: { origin: 'https://localhost' },
      expectedAcao: 'https://localhost',
    },
    {
      name: 'desktop Referer assets://./',
      headers: { referer: 'assets://./' },
    },
    {
      name: 'same-origin Web Referer',
      headers: { referer: 'https://selfhosted.example/workspace/1' },
    },
  ];

  for (const item of allowedCases) {
    const mockResp = createMockResponse();
    const req = {
      url: '/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Fa.png',
      headers: item.headers,
    } as unknown as ExpressRequest;

    await controller.imageProxy(req, mockResp.resp);
    t.is(mockResp.statusCode, 200, item.name);
    if (item.expectedAcao) {
      t.is(
        mockResp.headers.get('access-control-allow-origin'),
        item.expectedAcao,
        item.name
      );
      t.is(mockResp.headers.get('vary'), 'Origin', item.name);
    }
  }

  const rejectedCases: Array<{
    name: string;
    headers: Record<string, string>;
  }> = [
    { name: 'missing Origin and Referer', headers: {} },
    {
      name: 'untrusted Origin',
      headers: { origin: 'https://evil.example' },
    },
    {
      name: 'untrusted Referer',
      headers: { referer: 'https://evil.example/page' },
    },
  ];

  for (const item of rejectedCases) {
    const mockResp = createMockResponse();
    const req = {
      url: '/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Fa.png',
      headers: item.headers,
    } as unknown as ExpressRequest;

    await t.throwsAsync(
      () => controller.imageProxy(req, mockResp.resp),
      { instanceOf: BadRequest, message: 'Invalid header' },
      item.name
    );
  }
});

test('allows x-affine-client-kind in linkPreview preflight CORS headers', t => {
  const controller = createController();
  const mockResp = createMockResponse();
  const req = {
    headers: { origin: 'capacitor://localhost' },
  } as unknown as ExpressRequest;

  controller.linkPreviewOption(req, mockResp.resp);

  t.is(mockResp.statusCode, 204);
  t.is(
    mockResp.headers.get('access-control-allow-origin'),
    'capacitor://localhost'
  );
  const allowedHeaders =
    mockResp.headers.get('access-control-allow-headers')?.toLowerCase() ?? '';
  t.true(allowedHeaders.includes('content-type'));
  t.true(allowedHeaders.includes('x-affine-version'));
  t.true(allowedHeaders.includes('x-affine-client-kind'));
});
