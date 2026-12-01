import 'fake-indexeddb/auto';

import { OpClient, OpConsumer } from '@toeverything/infra/op';
import { beforeEach, expect, test, vi } from 'vitest';

import { StoreManagerClient } from '../client';
import { StoreManagerConsumer } from '../consumer';
import type { WorkerManagerOps } from '../ops';

type Handler = (payload?: unknown) => void;

class FakeSocket {
  readonly handlers = new Map<string, Handler[]>();
  readonly emitted: Array<{ event: string; payload: unknown }> = [];
  connected = true;
  id: string;

  constructor(readonly endpoint: string) {
    this.id = `${endpoint}:socket`;
  }

  on(event: string, handler: Handler) {
    this.handlers.set(event, [...(this.handlers.get(event) ?? []), handler]);
  }

  off(event: string, handler: Handler) {
    this.handlers.set(
      event,
      (this.handlers.get(event) ?? []).filter(current => current !== handler)
    );
  }

  emitWithAck(event: string, payload: unknown) {
    this.emitted.push({ event, payload });
    if (event === 'realtime:subscribe') {
      return Promise.resolve({
        data: { subscriptionId: `${this.id}:sub` },
      });
    }
    if (event === 'realtime:unsubscribe') {
      return Promise.resolve({ data: { ok: true } });
    }
    return Promise.resolve({
      data: {
        access: {
          role: 'Owner',
          permissions: { Workspace_Delete: true },
          team: false,
        },
      },
    });
  }

  disconnect() {
    this.connected = false;
    for (const handler of this.handlers.get('disconnect') ?? []) {
      handler('transport close');
    }
  }
}

const { resetSharedConnection, sockets } = vi.hoisted(() => ({
  resetSharedConnection: vi.fn(),
  sockets: new Map<string, FakeSocket>(),
}));

function getSocket(endpoint: string) {
  let socket = sockets.get(endpoint);
  if (!socket) {
    socket = new FakeSocket(endpoint);
    sockets.set(endpoint, socket);
  }
  return socket;
}

vi.mock('../../impls/cloud/socket', () => ({
  SocketConnection: class {
    static resetSharedConnection = resetSharedConnection;
    readonly inner: { socket: FakeSocket };

    constructor(endpoint: string) {
      this.inner = { socket: getSocket(endpoint) };
    }

    get status() {
      return this.inner.socket.connected ? 'connected' : 'closed';
    }

    get maybeConnection() {
      return this.inner.socket.connected ? this.inner : undefined;
    }

    connect() {}

    async waitForConnected() {}

    disconnect() {
      this.inner.socket.disconnect();
    }
  },
}));

beforeEach(() => {
  vi.stubGlobal('BUILD_CONFIG', { appVersion: 'test' });
  sockets.clear();
  resetSharedConnection.mockClear();
});

test('isolates realtime contexts and requests across multiple server endpoints', async () => {
  const { port1, port2 } = new MessageChannel();
  const consumer = new OpConsumer<WorkerManagerOps>(port2);
  const storeManager = new StoreManagerConsumer([]);
  storeManager.bindConsumer(consumer);
  const client = new StoreManagerClient(new OpClient<WorkerManagerOps>(port1));

  try {
    await client.realtime.configure({
      endpoint: 'https://selfhosted.example.com',
      isSelfHosted: true,
      authenticated: true,
    });
    // Configuring an unauthenticated default cloud server (e.g. local workspace
    // or another tab) must not overwrite or deauthenticate the self-hosted server.
    await client.realtime.configure({
      endpoint: 'https://app.affine.pro',
      isSelfHosted: false,
      authenticated: false,
    });

    const response = await client.realtime.request(
      'workspace.access.get',
      { workspaceId: 'ws-selfhosted' },
      { endpoint: 'https://selfhosted.example.com' }
    );

    expect(response.access.role).toBe('Owner');
    expect(
      sockets.get('https://selfhosted.example.com')?.emitted
    ).toContainEqual({
      event: 'realtime:request',
      payload: {
        op: 'workspace.access.get',
        input: { workspaceId: 'ws-selfhosted' },
        clientVersion: 'test',
      },
    });
    expect(sockets.has('https://app.affine.pro')).toBe(false);
    expect(resetSharedConnection).not.toHaveBeenCalled();
  } finally {
    consumer.destroy();
    port1.close();
    port2.close();
  }
});

test('deauthenticating one server does not disconnect another server subscription', async () => {
  const { port1, port2 } = new MessageChannel();
  const consumer = new OpConsumer<WorkerManagerOps>(port2);
  const storeManager = new StoreManagerConsumer([]);
  storeManager.bindConsumer(consumer);
  const client = new StoreManagerClient(new OpClient<WorkerManagerOps>(port1));

  try {
    await client.realtime.configure({
      endpoint: 'https://selfhosted.example.com',
      isSelfHosted: true,
      authenticated: true,
    });
    await client.realtime.configure({
      endpoint: 'https://app.affine.pro',
      isSelfHosted: false,
      authenticated: true,
    });

    const ready = vi.fn();
    const subscription = client.realtime
      .subscribe(
        'workspace.access.changed',
        { workspaceId: 'ws-selfhosted' },
        { endpoint: 'https://selfhosted.example.com' }
      )
      .subscribe({
        next: event => {
          if ('type' in event) {
            ready();
          }
        },
      });

    await vi.waitFor(() => expect(ready).toHaveBeenCalledTimes(1));

    await client.realtime.configure({
      endpoint: 'https://app.affine.pro',
      isSelfHosted: false,
      authenticated: false,
    });

    expect(resetSharedConnection).toHaveBeenCalledTimes(1);
    expect(resetSharedConnection).toHaveBeenCalledWith(
      'https://app.affine.pro',
      false
    );
    expect(sockets.get('https://selfhosted.example.com')?.connected).toBe(true);

    const status = await client.realtime.status({
      endpoint: 'https://selfhosted.example.com',
    });
    expect(status.endpoint).toBe('https://selfhosted.example.com');
    expect(status.connected).toBe(true);
    expect(status.subscriptions).toBe(1);

    subscription.unsubscribe();
  } finally {
    consumer.destroy();
    port1.close();
    port2.close();
  }
});

test('disposes a removed server endpoint without disconnecting other endpoints or active shared tabs', async () => {
  const channel1 = new MessageChannel();
  const channel2 = new MessageChannel();
  const consumer1 = new OpConsumer<WorkerManagerOps>(channel1.port2);
  const consumer2 = new OpConsumer<WorkerManagerOps>(channel2.port2);
  const storeManager = new StoreManagerConsumer([]);
  storeManager.bindConsumer(consumer1);
  storeManager.bindConsumer(consumer2);
  const client1 = new StoreManagerClient(
    new OpClient<WorkerManagerOps>(channel1.port1)
  );
  const client2 = new StoreManagerClient(
    new OpClient<WorkerManagerOps>(channel2.port1)
  );

  try {
    await client1.realtime.configure({
      endpoint: 'https://selfhosted.example.com///',
      isSelfHosted: true,
      authenticated: true,
    });
    await client2.realtime.configure({
      endpoint: 'https://selfhosted.example.com',
      isSelfHosted: true,
      authenticated: true,
    });
    await client1.realtime.configure({
      endpoint: 'https://app.affine.pro',
      isSelfHosted: false,
      authenticated: true,
    });

    await client1.realtime.request(
      'workspace.access.get',
      { workspaceId: 'ws-selfhosted' },
      { endpoint: 'https://selfhosted.example.com' }
    );
    await client1.realtime.request(
      'workspace.access.get',
      { workspaceId: 'ws-cloud' },
      { endpoint: 'https://app.affine.pro' }
    );

    expect(sockets.get('https://selfhosted.example.com')?.connected).toBe(true);
    expect(sockets.get('https://app.affine.pro')?.connected).toBe(true);

    // Disposing one tab must keep the shared endpoint alive for the other tab.
    await client1.realtime.dispose({
      endpoint: 'https://selfhosted.example.com/',
    });
    expect(sockets.get('https://selfhosted.example.com')?.connected).toBe(true);

    // Disposing the last owner disconnects only that endpoint and preserves others.
    await client2.realtime.dispose({
      endpoint: 'https://selfhosted.example.com',
    });
    expect(sockets.get('https://selfhosted.example.com')?.connected).toBe(
      false
    );
    expect(sockets.get('https://app.affine.pro')?.connected).toBe(true);
  } finally {
    consumer1.destroy();
    consumer2.destroy();
    channel1.port1.close();
    channel1.port2.close();
    channel2.port1.close();
    channel2.port2.close();
  }
});
