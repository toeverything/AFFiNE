import { beforeEach, describe, expect, test, vi } from 'vitest';

const state = vi.hoisted(() => ({
  beforeSendListener: null as
    | ((
        details: {
          url: string;
          initiatorOrigin?: string;
          requestHeaders: Record<string, string>;
        },
        callback: (response: {
          cancel?: boolean;
          requestHeaders?: Record<string, string>;
        }) => void
      ) => void)
    | null,
}));

vi.mock('electron', () => ({
  app: {
    getPath: () => '/test-electron-path',
  },
  net: {
    fetch: vi.fn(),
  },
  protocol: {
    handle: vi.fn(),
  },
  session: {
    defaultSession: {
      webRequest: {
        onHeadersReceived: vi.fn(),
        onBeforeSendHeaders: vi.fn(listener => {
          state.beforeSendListener = listener;
        }),
      },
    },
  },
}));

vi.mock('../../src/main/auth/auth-session', () => ({
  executeAuthSessionRequest: vi.fn(),
  getAccessTokenForUrl: vi.fn(async () => null),
  initializeAuthSessions: vi.fn(async () => {}),
  isManagedAuthEndpoint: vi.fn(() => false),
}));

vi.mock('../../src/main/config', () => ({
  buildType: 'canary',
  isDev: false,
}));

vi.mock('../../src/main/logger', () => ({
  logger: { error: vi.fn() },
}));

import { registerProtocol } from '../../src/main/protocol';

async function runBeforeSendHeaders(details: {
  url: string;
  initiatorOrigin?: string;
  requestHeaders: Record<string, string>;
}) {
  return await new Promise<{
    cancel?: boolean;
    requestHeaders?: Record<string, string>;
  }>(resolve => {
    state.beforeSendListener!(details, resolve);
  });
}

describe('Electron protocol worker headers', () => {
  beforeEach(async () => {
    state.beforeSendListener = null;
    await registerProtocol();
  });

  test.each([
    [
      'adds Referer for main window image-proxy request without Origin or Referer',
      {
        url: 'https://selfhosted.example/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Fa.png',
        initiatorOrigin: 'assets://.',
        requestHeaders: {},
      },
      'assets://./',
    ],
    [
      'adds Referer for popup window image-proxy request without Origin or Referer',
      {
        url: 'https://selfhosted.example/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Fa.png',
        initiatorOrigin: 'assets://another-host',
        requestHeaders: {},
      },
      'assets://another-host/',
    ],
    [
      'preserves existing Origin header without injecting Referer',
      {
        url: 'https://selfhosted.example/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Fa.png',
        initiatorOrigin: 'assets://.',
        requestHeaders: { Origin: 'assets://.' },
      },
      undefined,
    ],
    [
      'does not inject Referer for untrusted initiator',
      {
        url: 'https://selfhosted.example/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Fa.png',
        initiatorOrigin: 'https://untrusted.example',
        requestHeaders: {},
      },
      undefined,
    ],
    [
      'does not inject Referer for non-worker URLs',
      {
        url: 'https://external.example/image.png',
        initiatorOrigin: 'assets://.',
        requestHeaders: {},
      },
      undefined,
    ],
  ])('%s', async (_name, details, expectedReferer) => {
    const result = await runBeforeSendHeaders({
      ...details,
      requestHeaders: { ...details.requestHeaders },
    });

    expect(result.cancel).toBe(false);
    expect(result.requestHeaders?.Referer).toBe(expectedReferer);
  });
});
