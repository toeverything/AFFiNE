import { ServerDeploymentType } from '@affine/graphql';
import type {
  RealtimeConfigureInput,
  RealtimeRequestInputOf,
  RealtimeRequestName,
  RealtimeRequestOutputOf,
  RealtimeStatus,
  RealtimeSubscriptionReady,
  RealtimeTopicEventOf,
  RealtimeTopicInputOf,
  RealtimeTopicName,
} from '@affine/realtime';
import { LiveData, OnEvent, Service } from '@toeverything/infra';
import { defer, from, type Observable, switchMap } from 'rxjs';

import type { GlobalContextService } from '../../global-context';
import { ApplicationStarted } from '../../lifecycle';
import type { GlobalState, NbstoreService } from '../../storage';
import type { Server } from '../entities/server';
import type { AuthSessionInfo } from '../entities/session';
import { ServerStarted } from '../events/server-started';
import { normalizeServerBaseUrl } from '../server-url';
import type { ServerService } from './server';
import type { ServersService } from './servers';

const CONNECTION_FAILURE_THRESHOLD = 3;
const INITIAL_RETRY_DELAY = 3000;
const MAX_RETRY_DELAY = 60000;

function isSameRealtimeContext(
  a: RealtimeConfigureInput,
  b: RealtimeConfigureInput
) {
  return (
    a.endpoint === b.endpoint &&
    a.isSelfHosted === b.isSelfHosted &&
    a.authenticated === b.authenticated
  );
}

function getConnectionErrorType(error: unknown) {
  if (!(error instanceof Error)) {
    return 'server';
  }

  const detail = `${error.name} ${error.message}`.toLowerCase();
  if (
    detail.includes('auth') ||
    detail.includes('forbidden') ||
    detail.includes('unauthorized') ||
    detail.includes('jwt')
  ) {
    return 'authentication';
  }
  if (detail.includes('timeout') || detail.includes('timed out')) {
    return 'timeout';
  }
  if (
    detail.includes('network') ||
    detail.includes('transport') ||
    detail.includes('websocket') ||
    detail.includes('xhr') ||
    detail.includes('connect')
  ) {
    return 'network';
  }
  return 'server';
}

export type RealtimeConnectionError = {
  endpoint: string;
  error: unknown;
  type: ReturnType<typeof getConnectionErrorType>;
};

function waitForRetry(delay: number, signal: AbortSignal) {
  return new Promise<void>(resolve => {
    const onAbort = () => {
      clearTimeout(timeout);
      resolve();
    };
    const timeout = setTimeout(() => {
      signal.removeEventListener('abort', onAbort);
      resolve();
    }, delay);
    signal.addEventListener('abort', onAbort, { once: true });
  });
}

@OnEvent(ServerStarted, service => service.onServerStarted)
export class ServerRealtimeService extends Service {
  readonly connectionError$ = new LiveData<RealtimeConnectionError | null>(
    null
  );
  private configured = false;
  private configuredContext?: RealtimeConfigureInput;
  private configurePromise?: Promise<void>;
  private contextGeneration = 0;
  private deauthenticated = false;
  private probeAbort?: AbortController;
  private started = false;

  constructor(
    private readonly serverService: ServerService,
    private readonly nbstoreService: NbstoreService,
    private readonly globalState: GlobalState
  ) {
    super();

    this.disposables.push(() => {
      this.probeAbort?.abort();
      const endpoint = this.endpoint;
      if (this.configured && endpoint) {
        this.configured = false;
        this.configuredContext = undefined;
        Promise.resolve(
          this.nbstoreService.realtime.dispose?.({ endpoint })
        ).catch(() => {});
      }
    });
  }

  private get endpoint() {
    return normalizeServerBaseUrl(this.serverService.server.baseUrl);
  }

  private get authCacheKey() {
    return `${this.serverService.server.id}-auth`;
  }

  private isCachedAuthenticated() {
    return Boolean(
      this.globalState.get<AuthSessionInfo>(this.authCacheKey)?.account
    );
  }

  onServerStarted() {
    if (this.started) {
      return;
    }
    this.started = true;

    const server = this.serverService.server;
    const session$ = LiveData.from<AuthSessionInfo | undefined>(
      this.globalState.watch<AuthSessionInfo>(this.authCacheKey),
      this.globalState.get<AuthSessionInfo>(this.authCacheKey)
    );
    let prevSession = session$.value;
    const subscription = LiveData.computed(get => {
      const session = get(session$);
      if (session !== prevSession) {
        prevSession = session;
        this.deauthenticated = false;
      }
      const config = get(server.config$);
      return {
        endpoint: this.endpoint,
        authenticated: !this.deauthenticated && Boolean(session?.account),
        isSelfHosted: config?.type === ServerDeploymentType.Selfhosted,
      };
    })
      .distinctUntilChanged(isSameRealtimeContext)
      .subscribe(context => {
        const generation = ++this.contextGeneration;
        this.probeAbort?.abort();
        const probeAbort = new AbortController();
        this.probeAbort = probeAbort;
        this.configureAndProbe(context, generation, probeAbort.signal).catch(
          error => {
            console.error('Failed to configure realtime context', error);
          }
        );
      });

    this.disposables.push(() => {
      subscription.unsubscribe();
    });
  }

  private getContext(
    overrides?: Partial<RealtimeConfigureInput>
  ): RealtimeConfigureInput {
    const server = this.serverService.server;
    return {
      endpoint: this.endpoint,
      authenticated: !this.deauthenticated && this.isCachedAuthenticated(),
      isSelfHosted:
        server.config$?.value?.type === ServerDeploymentType.Selfhosted,
      ...overrides,
    };
  }

  private applyContext(context: RealtimeConfigureInput) {
    if (!context.endpoint) {
      return undefined;
    }
    if (
      this.configuredContext &&
      isSameRealtimeContext(this.configuredContext, context)
    ) {
      return this.configurePromise;
    }

    this.configured = true;
    this.configuredContext = context;
    const promise = Promise.resolve(
      this.nbstoreService.realtime.configure(context)
    )
      .catch(error => {
        if (this.configuredContext === context) {
          this.configuredContext = undefined;
        }
        throw error;
      })
      .finally(() => {
        if (this.configurePromise === promise) {
          this.configurePromise = undefined;
        }
      });
    this.configurePromise = promise;
    return promise;
  }

  private ensureContext(overrides?: Partial<RealtimeConfigureInput>) {
    return this.applyContext(this.getContext(overrides));
  }

  async deauthenticate() {
    this.contextGeneration++;
    this.probeAbort?.abort();
    this.connectionError$.next(null);
    this.deauthenticated = true;
    await this.ensureContext({ authenticated: false });
  }

  async request<Op extends RealtimeRequestName>(
    op: Op,
    input: RealtimeRequestInputOf<Op>,
    options?: { timeoutMs?: number; signal?: AbortSignal }
  ): Promise<RealtimeRequestOutputOf<Op>> {
    const pending = this.ensureContext();
    if (pending) {
      await pending;
    }
    return await this.nbstoreService.realtime.request(op, input, {
      ...options,
      endpoint: this.endpoint,
    });
  }

  subscribe<Topic extends RealtimeTopicName>(
    topic: Topic,
    input: RealtimeTopicInputOf<Topic>
  ): Observable<RealtimeTopicEventOf<Topic> | RealtimeSubscriptionReady> {
    return defer(() => {
      const endpoint = this.endpoint;
      const pending = this.ensureContext();
      if (!pending) {
        return this.nbstoreService.realtime.subscribe(topic, input, {
          endpoint,
        });
      }
      return from(pending).pipe(
        switchMap(() =>
          this.nbstoreService.realtime.subscribe(topic, input, {
            endpoint,
          })
        )
      );
    });
  }

  status(): Promise<RealtimeStatus> {
    return this.nbstoreService.realtime.status({
      endpoint: this.endpoint,
    });
  }

  private async configureAndProbe(
    context: RealtimeConfigureInput,
    generation: number,
    signal: AbortSignal
  ) {
    await this.applyContext(context);
    if (generation !== this.contextGeneration || signal.aborted) return;
    if (!context.endpoint || !context.authenticated) {
      this.connectionError$.next(null);
      return;
    }

    let failures = 0;
    let retryDelay = INITIAL_RETRY_DELAY;
    while (generation === this.contextGeneration && !signal.aborted) {
      try {
        await this.nbstoreService.realtime.request(
          'user.profile.get',
          {},
          { endpoint: context.endpoint, timeoutMs: 10_000, signal }
        );
        if (generation === this.contextGeneration && !signal.aborted) {
          this.connectionError$.next(null);
        }
        return;
      } catch (error) {
        if (signal.aborted || generation !== this.contextGeneration) {
          return;
        }
        failures++;
        if (failures >= CONNECTION_FAILURE_THRESHOLD) {
          this.connectionError$.next({
            endpoint: context.endpoint,
            error,
            type: getConnectionErrorType(error),
          });
        }
      }
      await waitForRetry(retryDelay, signal);
      retryDelay = Math.min(retryDelay * 2, MAX_RETRY_DELAY);
    }
  }
}

@OnEvent(ApplicationStarted, service => service.onApplicationStarted)
export class RealtimeService extends Service {
  readonly connectionError$ =
    this.globalContextService.globalContext.serverId.$.selector(id =>
      id
        ? this.serversService.server$(id)
        : new LiveData<Server | undefined>(undefined)
    )
      .flat()
      .selector(server =>
        server
          ? server.realtime.connectionError$
          : new LiveData<RealtimeConnectionError | null>(null)
      )
      .flat();

  constructor(
    private readonly globalContextService: GlobalContextService,
    private readonly serversService: ServersService
  ) {
    super();

    const subscription = this.serversService.servers$.subscribe();
    this.disposables.push(() => {
      subscription.unsubscribe();
    });
  }

  onApplicationStarted() {}
}
