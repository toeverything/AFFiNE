import { Prisma } from '@prisma/client';
import ava from 'ava';
import Sinon from 'sinon';

import type { ConfigFactory, EventBus } from '../../../base';
import type { SocketIoRedis } from '../../../base/redis';
import { type Env, Flavor } from '../../../env';
import type { Models } from '../../../models';
import type { ServerConfigHandle } from '../../../native';
import type { BackendRuntimeProvider } from '../../backend-runtime';
import { ServerService } from '../service';

const test = ava.serial;

function createServerService(loadStub: Sinon.SinonStub) {
  const replaceDbOverrides = Sinon.stub();
  const config = {
    flags: {
      allowGuestDemoWorkspace: false,
    },
  };
  const configFactory = {
    config,
    clone: Sinon.stub().returns(config),
    replaceDbOverrides,
  } as unknown as ConfigFactory;
  const models = {
    appConfig: {
      load: loadStub,
    },
  } as unknown as Models;
  const event = {
    emitAsync: Sinon.stub().resolves(),
    emit: Sinon.stub(),
  } as unknown as EventBus;
  const socketRedis = {
    off: Sinon.stub(),
    on: Sinon.stub(),
  } as unknown as SocketIoRedis;
  const runtime = {} as unknown as BackendRuntimeProvider;
  const serverConfig = {
    nativeSecretAppConfigKeys: () => [],
  } as unknown as ServerConfigHandle;

  const service = new ServerService(
    models,
    configFactory,
    event,
    socketRedis,
    runtime,
    serverConfig
  );

  return { service, replaceDbOverrides };
}

function createPrismaError(code: string, message: string) {
  return new Prisma.PrismaClientKnownRequestError(message, {
    code,
    clientVersion: '6.6.0',
  });
}

function withFlavor<T>(flavor: Flavor, fn: () => Promise<T>): Promise<T> {
  const mutableEnv = env as Env;
  const previous = mutableEnv.FLAVOR;
  mutableEnv.FLAVOR = flavor;
  return fn().finally(() => {
    mutableEnv.FLAVOR = previous;
  });
}

test('loadDbOverrides returns empty overrides on missing app_configs table in script flavor', async t => {
  const loadStub = Sinon.stub().rejects(
    createPrismaError(
      'P2021',
      'The table `public.app_configs` does not exist in the current database.'
    )
  );
  const { service, replaceDbOverrides } = createServerService(loadStub);

  await withFlavor(Flavor.Script, async () => {
    await service.onApplicationBootstrap();
  });

  t.true(loadStub.calledOnceWith(['auth.session.signingKeys']));
  t.true(replaceDbOverrides.calledOnceWith({}));
});

test('loadDbOverrides rethrows P2021 outside script flavor', async t => {
  const error = createPrismaError(
    'P2021',
    'The table `public.app_configs` does not exist in the current database.'
  );
  const loadStub = Sinon.stub().rejects(error);
  const { service, replaceDbOverrides } = createServerService(loadStub);

  await withFlavor(Flavor.AllInOne, async () => {
    const thrown = await t.throwsAsync(service.onApplicationBootstrap());
    t.is(thrown, error);
  });

  t.false(replaceDbOverrides.called);
});

test('loadDbOverrides rethrows non-P2021 errors even in script flavor', async t => {
  const error = createPrismaError('P2024', 'Timed out fetching a connection.');
  const loadStub = Sinon.stub().rejects(error);
  const { service, replaceDbOverrides } = createServerService(loadStub);

  await withFlavor(Flavor.Script, async () => {
    const thrown = await t.throwsAsync(service.onApplicationBootstrap());
    t.is(thrown, error);
  });

  t.false(replaceDbOverrides.called);
});
