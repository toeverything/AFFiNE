// @vitest-environment happy-dom
import { ServerDeploymentType } from '@affine/graphql';
import { Framework, LiveData, MemoryMemento } from '@toeverything/infra';
import { Observable, Subject } from 'rxjs';
import { describe, expect, test, vi } from 'vitest';

import { GlobalDialogService } from '../../dialogs';
import { GlobalContextService } from '../../global-context';
import {
  GlobalCache,
  GlobalState,
  GlobalStateService,
  NbstoreService,
} from '../../storage';
import { UrlService } from '../../url';
import type { Server } from '../entities/server';
import { AccountChanged } from '../events/account-changed';
import { ServerStarted } from '../events/server-started';
import { configureCloudModule } from '../index';
import { AuthService } from './auth';
import { RealtimeService, ServerRealtimeService } from './realtime';
import { ServerService } from './server';
import { ServersService } from './servers';

function createServerHarness({
  id,
  baseUrl,
  type,
  account = null,
  nbstoreRealtime,
}: {
  id: string;
  baseUrl: string;
  type: ServerDeploymentType;
  account?: { id: string } | null;
  nbstoreRealtime: {
    configure: ReturnType<typeof vi.fn>;
    request: ReturnType<typeof vi.fn>;
    subscribe: ReturnType<typeof vi.fn>;
    status: ReturnType<typeof vi.fn>;
    dispose?: ReturnType<typeof vi.fn>;
  };
}) {
  const globalState = new MemoryMemento();
  if (account) {
    globalState.set(`${id}-auth`, { account });
  }
  const config$ = new LiveData({ type });
  const framework = new Framework();
  const server = {
    id,
    baseUrl,
    config$,
  } as unknown as Server;

  framework
    .impl(GlobalState, globalState)
    .service(ServerService, { server } as ServerService)
    .service(NbstoreService, {
      realtime: nbstoreRealtime,
    } as unknown as NbstoreService)
    .service(ServerRealtimeService, [
      ServerService,
      NbstoreService,
      GlobalState,
    ]);

  const provider = framework.provider();
  const realtime = provider.get(ServerRealtimeService);
  (server as unknown as { realtime: ServerRealtimeService }).realtime =
    realtime;

  return { server, globalState, config$, realtime, provider };
}

describe('ServerRealtimeService & RealtimeService', () => {
  test('routes requests and subscriptions to each server endpoint independently of active serverId', async () => {
    const events$ = new Subject<
      { type: 'ready' } | { changed: true; reason: string }
    >();
    const nbstoreRealtime = {
      configure: vi.fn().mockResolvedValue(undefined),
      request: vi.fn().mockResolvedValue({
        access: { role: 'Owner', permissions: {}, team: false },
      }),
      subscribe: vi.fn().mockReturnValue(events$),
      status: vi.fn().mockResolvedValue({
        endpoint: 'https://selfhosted.example.com',
        connected: true,
        connecting: false,
        subscriptions: 1,
      }),
      dispose: vi.fn().mockResolvedValue(undefined),
    };

    const cloud = createServerHarness({
      id: 'affine-cloud',
      baseUrl: 'https://app.affine.pro',
      type: ServerDeploymentType.Affine,
      account: null,
      nbstoreRealtime,
    });
    const selfHosted = createServerHarness({
      id: 'self-hosted-1',
      baseUrl: 'https://selfhosted.example.com',
      type: ServerDeploymentType.Selfhosted,
      account: { id: 'user-self' },
      nbstoreRealtime,
    });

    const serverId$ = new LiveData<string | null>('affine-cloud');
    const servers$ = new LiveData<Server[]>([cloud.server, selfHosted.server]);
    const globalFramework = new Framework();
    globalFramework
      .service(GlobalContextService, {
        globalContext: {
          serverId: { $: serverId$ },
        },
      } as unknown as GlobalContextService)
      .service(ServersService, {
        servers$,
        server$: (id: string) =>
          servers$.map(list => list.find(item => item.id === id)),
      } as unknown as ServersService)
      .service(RealtimeService, [GlobalContextService, ServersService]);

    const globalRealtime = globalFramework.provider().get(RealtimeService);

    cloud.provider.eventBus.emit(ServerStarted, cloud.server);
    selfHosted.provider.eventBus.emit(ServerStarted, selfHosted.server);

    expect(nbstoreRealtime.configure).toHaveBeenCalledWith({
      endpoint: 'https://app.affine.pro',
      isSelfHosted: false,
      authenticated: false,
    });
    expect(nbstoreRealtime.configure).toHaveBeenCalledWith({
      endpoint: 'https://selfhosted.example.com',
      isSelfHosted: true,
      authenticated: true,
    });

    await selfHosted.realtime.request('workspace.access.get', {
      workspaceId: 'ws-self',
    });
    expect(nbstoreRealtime.request).toHaveBeenCalledWith(
      'workspace.access.get',
      { workspaceId: 'ws-self' },
      { endpoint: 'https://selfhosted.example.com' }
    );

    const subscription = selfHosted.realtime
      .subscribe('workspace.access.changed', { workspaceId: 'ws-self' })
      .subscribe();
    await vi.waitFor(() =>
      expect(nbstoreRealtime.subscribe).toHaveBeenCalledWith(
        'workspace.access.changed',
        { workspaceId: 'ws-self' },
        { endpoint: 'https://selfhosted.example.com' }
      )
    );

    await cloud.realtime.deauthenticate();
    expect(nbstoreRealtime.configure).not.toHaveBeenCalledWith(
      expect.objectContaining({
        endpoint: 'https://selfhosted.example.com',
        authenticated: false,
      })
    );

    const selfHostedError = {
      endpoint: 'https://selfhosted.example.com',
      error: new Error('network failed'),
      type: 'network' as const,
    };
    selfHosted.realtime.connectionError$.next(selfHostedError);
    expect(globalRealtime.connectionError$.value).toBeNull();

    serverId$.next('self-hosted-1');
    expect(globalRealtime.connectionError$.value).toEqual(selfHostedError);

    subscription.unsubscribe();
    globalRealtime.dispose();
    cloud.realtime.dispose();
    selfHosted.realtime.dispose();
  });

  test('ensures server context is configured before request or subscribe even before ServerStarted', async () => {
    const order: string[] = [];
    const events$ = new Subject<
      { type: 'ready' } | { changed: true; reason: string }
    >();
    const nbstoreRealtime = {
      configure: vi.fn(async () => {
        order.push('configure');
      }),
      request: vi.fn(async () => {
        order.push('request');
        return { count: 2 };
      }),
      subscribe: vi.fn(() => {
        order.push('subscribe');
        return events$;
      }),
      status: vi.fn(),
      dispose: vi.fn().mockResolvedValue(undefined),
    };

    const selfHosted = createServerHarness({
      id: 'self-hosted-1',
      baseUrl: 'https://selfhosted.example.com',
      type: ServerDeploymentType.Selfhosted,
      account: { id: 'user-self' },
      nbstoreRealtime,
    });

    await selfHosted.realtime.request('notification.count.get', {});
    const sub = selfHosted.realtime
      .subscribe('user.profile.changed', {})
      .subscribe();

    expect(order).toEqual(['configure', 'request', 'subscribe']);
    expect(nbstoreRealtime.configure).toHaveBeenCalledTimes(1);
    expect(nbstoreRealtime.configure).toHaveBeenCalledWith({
      endpoint: 'https://selfhosted.example.com',
      isSelfHosted: true,
      authenticated: true,
    });

    sub.unsubscribe();
    selfHosted.realtime.dispose();
    expect(nbstoreRealtime.dispose).toHaveBeenCalledWith({
      endpoint: 'https://selfhosted.example.com',
    });
  });

  test('does not recursively construct AuthService or storm /api/auth/session when starting with cached auth', async () => {
    const events$ = new Subject<
      { type: 'ready' } | { changed: true; reason: string }
    >();
    let activeProfileSubscriptions = 0;
    const configureCalls: Array<{
      endpoint?: string;
      authenticated?: boolean;
      isSelfHosted?: boolean;
    }> = [];
    const nbstoreRealtime = {
      configure: vi.fn(async input => {
        configureCalls.push(input);
      }),
      request: vi.fn().mockResolvedValue({}),
      subscribe: vi.fn((topic: string) => {
        if (topic === 'user.profile.changed') {
          return new Observable(observer => {
            activeProfileSubscriptions++;
            const sub = events$.subscribe(observer);
            return () => {
              activeProfileSubscriptions--;
              sub.unsubscribe();
            };
          });
        }
        return events$;
      }),
      status: vi.fn(),
      dispose: vi.fn().mockResolvedValue(undefined),
    };

    const globalState = new MemoryMemento();
    const globalCache = new MemoryMemento();
    globalState.set('serverList', [
      { id: 'self-hosted-1', baseUrl: 'https://selfhosted.example.com' },
    ]);
    globalState.set('serverConfig:self-hosted-1', {
      serverName: 'Self Hosted',
      features: [],
      oauthProviders: [],
      type: ServerDeploymentType.Selfhosted,
      version: '0.27.2',
      initialized: true,
      credentialsRequirement: {
        password: { minLength: 8, maxLength: 32 },
      },
    });
    globalState.set('self-hosted-1-auth', {
      account: {
        id: 'user-self',
        email: 'lin@example.com',
        label: 'Lin',
      },
    });

    let selfHostedSessionFetches = 0;
    let cloudSessionFetches = 0;
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation((async (
      input: string | URL | Request
    ) => {
      const url = typeof input === 'string' ? input : input.toString();
      if (url.endsWith('/api/auth/session')) {
        const isSelfHosted =
          new URL(url).origin === 'https://selfhosted.example.com';
        if (isSelfHosted) {
          selfHostedSessionFetches++;
        } else {
          cloudSessionFetches++;
        }
        return new Response(
          JSON.stringify({
            user: isSelfHosted ? { id: 'user-self' } : null,
          }),
          { status: 200, headers: { 'content-type': 'application/json' } }
        );
      }
      if (url.endsWith('/graphql')) {
        return new Response(
          JSON.stringify({
            data: {
              currentUser: {
                id: 'user-self',
                email: 'lin@example.com',
                name: 'Lin',
                avatarUrl: null,
                hasPassword: true,
                emailVerified: true,
                features: [],
              },
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } }
        );
      }
      if (url.endsWith('/api/auth/methods')) {
        return new Response(JSON.stringify({}), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      if (url.endsWith('/api/info')) {
        return new Response(
          JSON.stringify({
            name: 'Self Hosted',
            features: [],
            oauthProviders: [],
            type: ServerDeploymentType.Selfhosted,
            version: '0.27.2',
            initialized: true,
            credentialsRequirement: {
              password: { minLength: 8, maxLength: 32 },
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } }
        );
      }
      return new Response('{}', {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    }) as typeof fetch);

    const framework = new Framework();
    configureCloudModule(framework);
    framework
      .impl(GlobalState, globalState)
      .impl(GlobalCache, globalCache)
      .service(GlobalStateService, {
        globalState,
      } as unknown as GlobalStateService)
      .service(GlobalContextService, {
        globalContext: {
          serverId: { $: new LiveData<string | null>('self-hosted-1') },
        },
      } as unknown as GlobalContextService)
      .service(UrlService, {
        getClientScheme: () => null,
      } as unknown as UrlService)
      .service(GlobalDialogService, {
        open: vi.fn(),
      } as unknown as GlobalDialogService)
      .service(NbstoreService, {
        realtime: nbstoreRealtime,
      } as unknown as NbstoreService);

    const provider = framework.provider();
    const serversService = provider.get(ServersService);
    const serversSub = serversService.servers$.subscribe();

    try {
      const selfHosted = serversService.servers$.value.find(
        s => s.id === 'self-hosted-1'
      );
      expect(selfHosted).toBeDefined();

      // Resolving AuthService after ServerStarted must return the single cached instance.
      const auth1 = selfHosted!.scope.get(AuthService);
      const auth2 = selfHosted!.scope.get(AuthService);
      expect(auth1).toBe(auth2);

      const accountChanged = vi.fn();
      const unsubscribeAccountChanged = selfHosted!.scope.eventBus.on(
        AccountChanged,
        accountChanged
      );

      // Flush microtasks for configure -> subscribe('user.profile.changed')
      await vi.waitFor(() => {
        expect(activeProfileSubscriptions).toBe(1);
      });

      // Emit realtime ready event and verify there is no /api/auth/session storm
      // and no spurious AccountChanged (which would close open cloud workspaces).
      events$.next({ type: 'ready' });
      await new Promise(resolve => setTimeout(resolve, 50));

      expect(activeProfileSubscriptions).toBe(1);
      expect(cloudSessionFetches).toBe(1);
      expect(accountChanged).not.toHaveBeenCalled();
      expect(selfHostedSessionFetches).toBe(1);

      // A real profile update for the same user must revalidate without emitting AccountChanged.
      events$.next({ changed: true, reason: 'user-updated' });
      await vi.waitFor(() => {
        expect(selfHostedSessionFetches).toBe(2);
      });
      await new Promise(resolve => setTimeout(resolve, 50));
      expect(accountChanged).not.toHaveBeenCalled();

      // Trailing-slash alias must resolve to the existing server rather than a duplicate.
      expect(
        serversService.getServerByBaseUrl('https://selfhosted.example.com/')
      ).toBe(selfHosted);
      await expect(
        serversService.addOrGetServerByBaseUrl(
          'https://selfhosted.example.com/'
        )
      ).resolves.toBe(selfHosted);

      unsubscribeAccountChanged();
      expect(
        configureCalls.filter(
          c => c.endpoint === 'https://selfhosted.example.com'
        )
      ).toEqual([
        {
          endpoint: 'https://selfhosted.example.com',
          isSelfHosted: true,
          authenticated: true,
        },
      ]);
      expect(
        configureCalls.filter(
          c => c.endpoint !== 'https://selfhosted.example.com'
        )
      ).toContainEqual(
        expect.objectContaining({
          authenticated: false,
        })
      );

      // Clearing cached auth session must transition realtime context to unauthenticated.
      globalState.set('self-hosted-1-auth', null);
      await vi.waitFor(() => {
        expect(
          configureCalls.filter(
            c => c.endpoint === 'https://selfhosted.example.com'
          )
        ).toEqual([
          {
            endpoint: 'https://selfhosted.example.com',
            isSelfHosted: true,
            authenticated: true,
          },
          {
            endpoint: 'https://selfhosted.example.com',
            isSelfHosted: true,
            authenticated: false,
          },
        ]);
      });

      // Removing a server must dispose only its endpoint's realtime manager.
      serversService.removeServer('self-hosted-1');
      await vi.waitFor(
        () => {
          expect(nbstoreRealtime.dispose).toHaveBeenCalledWith({
            endpoint: 'https://selfhosted.example.com',
          });
        },
        { timeout: 2500 }
      );
      expect(nbstoreRealtime.dispose).toHaveBeenCalledTimes(1);
    } finally {
      serversSub.unsubscribe();
      provider.dispose();
      fetchSpy.mockRestore();
    }
  });
});
