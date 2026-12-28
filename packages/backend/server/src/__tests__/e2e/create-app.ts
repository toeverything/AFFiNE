import assert from 'node:assert';

import { gqlFetcherFactory } from '@affine/graphql';
import { INestApplication, ModuleMetadata, Type } from '@nestjs/common';
import { NestApplication } from '@nestjs/core';
import {
  Test,
  type TestingModule,
  TestingModuleBuilder,
} from '@nestjs/testing';
import { PrismaClient } from '@prisma/client';
import cookieParser from 'cookie-parser';
import graphqlUploadExpress from 'graphql-upload/graphqlUploadExpress.mjs';
import supertest from 'supertest';

import {
  AFFiNELogger,
  CacheInterceptor,
  CloudThrottlerGuard,
  ConfigFactory,
  EventBus,
  GlobalExceptionFilter,
  OneMB,
} from '../../base';
import { OVERRIDE_CONFIG_TOKEN } from '../../base/config/factory';
import { getDefaultConfig, override } from '../../base/config/register';
import { ThrottlerStorage } from '../../base/throttler';
import { SocketIoAdapter } from '../../base/websocket';
import { AuthGuard, AuthService } from '../../core/auth';
import { BackendRuntimeProvider } from '../../core/backend-runtime';
import { Mailer } from '../../core/mail';
import { StorageRuntimeProvider } from '../../core/storage-runtime';
import { ServerRole } from '../../env';
import { Models } from '../../models';
import { ServerConfigHandle } from '../../native';
import { IndexerService } from '../../plugins/indexer/service';
import {
  createFactory,
  MockedUser,
  MockMailer,
  MockUser,
  MockUserInput,
} from '../mocks';
import { parseCookies, TEST_LOG_LEVEL } from '../utils';
import {
  applyTestConfigOverrides,
  createTestRuntimeConfig,
} from '../utils/runtime-config';

interface TestingAppMetadata {
  tapModule?(m: TestingModuleBuilder): void;
  tapApp?(app: INestApplication): void;
  imports?: ModuleMetadata['imports'];
}

export class TestingApp extends NestApplication {
  private sessionCookie: string | null = null;
  private currentUserCookie: string | null = null;
  private csrfCookie: string | null = null;
  private readonly userCookies: Set<string> = new Set();

  private getOptional<T>(token: Type<T>) {
    try {
      return this.get(token, { strict: false });
    } catch {
      return undefined;
    }
  }

  create = createFactory(this.get(PrismaClient, { strict: false }));
  mails = this.getOptional(Mailer) as unknown as MockMailer;
  eventBus = this.get(EventBus, { strict: false });
  models = this.get(Models, { strict: false });

  get url() {
    const server = this.getHttpServer();
    if (!server.address()) {
      server.listen();
    }
    return `http://localhost:${server.address().port}`;
  }

  async [Symbol.asyncDispose]() {
    await this.close();
  }

  clearAuth() {
    this.resetRateLimit();
    this.sessionCookie = null;
    this.currentUserCookie = null;
    this.csrfCookie = null;
    this.userCookies.clear();
  }

  request(
    method: 'options' | 'get' | 'post' | 'put' | 'delete' | 'patch',
    path: string
  ): supertest.Test {
    const cookies = [
      `${AuthService.sessionCookieName}=${this.sessionCookie ?? ''}`,
      `${AuthService.userCookieName}=${this.currentUserCookie ?? ''}`,
    ];
    if (this.csrfCookie) {
      cookies.push(`${AuthService.csrfCookieName}=${this.csrfCookie}`);
    }

    const req = supertest(this.getHttpServer())
      [method](path)
      .set('Cookie', cookies);

    if (this.csrfCookie) {
      req.set('x-affine-csrf-token', this.csrfCookie);
    }

    return req;
  }

  gql = gqlFetcherFactory('', async (_input, init) => {
    assert(init, 'no request content');
    assert(init.body, 'body is required for gql request');
    assert(init.headers, 'headers is required for gql request');

    const req = this.request('post', '/graphql')
      .set('accept', 'application/json')
      .set(init.headers as Record<string, string>);

    if (init.body instanceof FormData) {
      for (const [key, value] of init.body.entries()) {
        if (value instanceof File) {
          req.attach(key, Buffer.from(await value.arrayBuffer()));
        } else {
          req.field(key, value);
        }
      }
    } else {
      req.send(init.body);
    }

    const res = await req;

    return new Response(Buffer.from(JSON.stringify(res.body)), {
      status: res.status,
      headers: res.headers,
    });
  });

  OPTIONS(path: string): supertest.Test {
    return this.request('options', path);
  }

  GET(path: string): supertest.Test {
    return this.request('get', path);
  }

  POST(path: string): supertest.Test {
    return this.request('post', path).on(
      'response',
      (res: supertest.Response) => {
        const cookies = parseCookies(res);

        if (AuthService.sessionCookieName in cookies) {
          if (this.sessionCookie !== cookies[AuthService.sessionCookieName]) {
            this.userCookies.clear();
          }

          this.sessionCookie = cookies[AuthService.sessionCookieName];
          this.currentUserCookie = cookies[AuthService.userCookieName];
          if (AuthService.csrfCookieName in cookies) {
            this.csrfCookie = cookies[AuthService.csrfCookieName] || null;
          }
          if (this.currentUserCookie) {
            this.userCookies.add(this.currentUserCookie);
          }
        }
        return res;
      }
    );
  }

  PUT(path: string): supertest.Test {
    return this.request('put', path);
  }

  DELETE(path: string): supertest.Test {
    return this.request('delete', path);
  }

  PATCH(path: string): supertest.Test {
    return this.request('patch', path);
  }

  async createUser(overrides?: Partial<MockUserInput>) {
    return await this.create(MockUser, overrides);
  }

  resetRateLimit() {
    this.get(ThrottlerStorage, { strict: false }).storage.clear();
  }

  async signup(overrides?: Partial<MockUserInput>) {
    const user = await this.create(MockUser, overrides);
    await this.login(user);
    return user;
  }

  async login(user: MockedUser) {
    this.resetRateLimit();
    return await this.POST('/api/auth/sign-in').send({
      email: user.email,
      password: user.password,
    });
  }

  async switchUser(userOrId: string | { id: string }) {
    if (!this.sessionCookie) {
      throw new Error('No user is logged in.');
    }

    const userId = typeof userOrId === 'string' ? userOrId : userOrId.id;

    if (userId === this.currentUserCookie) {
      return;
    }

    if (this.userCookies.has(userId)) {
      this.currentUserCookie = userId;
    } else {
      throw new Error(`User [${userId}] is not logged in.`);
    }
  }

  async logout(userId?: string) {
    this.resetRateLimit();
    const res = await this.POST(
      '/api/auth/sign-out' + (userId ? `?user_id=${userId}` : '')
    ).expect(200);
    const cookies = parseCookies(res);
    this.sessionCookie = cookies[AuthService.sessionCookieName];
    if (AuthService.csrfCookieName in cookies) {
      this.csrfCookie = cookies[AuthService.csrfCookieName] || null;
    }
    if (!this.sessionCookie) {
      this.currentUserCookie = null;
      this.csrfCookie = null;
      this.userCookies.clear();
    } else {
      this.currentUserCookie = cookies[AuthService.userCookieName];
      if (userId) {
        this.userCookies.delete(userId);
      }
    }
  }
}

export async function createApp(
  metadata: TestingAppMetadata = {}
): Promise<TestingApp> {
  const config = getDefaultConfig();
  const { indexer } = JSON.parse(
    globalThis.env.serverConfigHandle.publicNativeBaselineJson()
  ) as DeepPartial<AppConfig>;
  if (indexer) {
    override(config, { indexer });
  }
  const runtimeConfig = await createTestRuntimeConfig(
    config.db.datasourceUrl,
    config.indexer
  );
  const { buildAppModule } = await import('../../app.module');
  const { tapModule, tapApp } = metadata;

  const builder = Test.createTestingModule({
    imports: [buildAppModule(globalThis.env), ...(metadata.imports ?? [])],
  });

  builder.overrideProvider(Mailer).useValue(new MockMailer());
  builder.overrideProvider(ServerConfigHandle).useFactory({
    factory: (overrides?: DeepPartial<AppConfig>) => {
      applyTestConfigOverrides(runtimeConfig.configPath, overrides);
      return new ServerConfigHandle(runtimeConfig.configPath);
    },
    inject: [{ token: OVERRIDE_CONFIG_TOKEN, optional: true }],
  });

  // when custom override happens
  if (tapModule) {
    tapModule(builder);
  }

  let module: TestingModule;
  try {
    module = await builder.compile();
  } catch (error) {
    await runtimeConfig.cleanup();
    throw error;
  }
  module.get(ConfigFactory).override({
    storages: {
      avatar: {
        storage: {
          provider: 'assetpack',
          bucket: 'avatars',
          config: { path: runtimeConfig.storagePath },
        },
      },
      blob: {
        storage: {
          provider: 'assetpack',
          bucket: 'blobs',
          config: { path: runtimeConfig.storagePath },
        },
      },
    },
    copilot: {
      storage: {
        provider: 'assetpack',
        bucket: 'copilot',
        config: { path: runtimeConfig.storagePath },
      },
    },
  });

  module.useCustomApplicationConstructor(TestingApp);

  const app = module.createNestApplication<TestingApp>({
    cors: true,
    bodyParser: true,
    rawBody: true,
  });
  const close = app.close.bind(app);
  let closePromise: Promise<void> | undefined;
  app.close = () => {
    return (closePromise ??= (async () => {
      try {
        await close();
      } finally {
        await runtimeConfig.cleanup();
      }
    })());
  };

  const logger = new AFFiNELogger();
  logger.setLogLevels([TEST_LOG_LEVEL]);
  app.useLogger(logger);
  app.use(cookieParser());
  app.useBodyParser('raw', { limit: 1 * OneMB });
  app.use(
    graphqlUploadExpress({
      maxFileSize: 100 * OneMB,
      maxFiles: 5,
    })
  );

  if (globalThis.env.role === ServerRole.Worker) {
    app.useGlobalGuards(app.get(CloudThrottlerGuard));
  } else {
    app.useGlobalGuards(app.get(AuthGuard), app.get(CloudThrottlerGuard));
  }
  app.useGlobalInterceptors(app.get(CacheInterceptor));
  app.useGlobalFilters(new GlobalExceptionFilter(app.getHttpAdapter()));

  const adapter = new SocketIoAdapter(app);
  app.useWebSocketAdapter(adapter);
  app.enableShutdownHooks();

  if (tapApp) {
    tapApp(app);
  }

  try {
    await app.init();
    await app.get(BackendRuntimeProvider, { strict: false }).runMigrations();
    await app.get(StorageRuntimeProvider, { strict: false }).runMigrations();
    await app
      .get(BackendRuntimeProvider, { strict: false })
      .activateWorkspaceLifecycleV1();
    if (globalThis.env.isApi || globalThis.env.isFrontend) {
      await app.get(IndexerService, { strict: false }).onApplicationBootstrap();
    }
    await app.listen(0);
  } catch (error) {
    await app.close();
    throw error;
  }

  return app;
}
