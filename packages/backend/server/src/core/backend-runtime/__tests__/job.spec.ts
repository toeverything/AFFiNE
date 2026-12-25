import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

import { Logger } from '@nestjs/common';
import { ScheduleModule } from '@nestjs/schedule';
import { PrismaClient } from '@prisma/client';
import ava, { TestFn } from 'ava';
import Sinon from 'sinon';
import {
  applyUpdate,
  Array as YArray,
  Doc,
  encodeStateAsUpdate,
  encodeStateVector,
  Map as YMap,
  mergeUpdates,
  Text as YText,
} from 'yjs';

import {
  createTestingModule,
  type TestingModule,
} from '../../../__tests__/utils';
import {
  Config,
  ConfigFactory,
  CopilotSelectedSourcesFailed,
  CopilotSelectedSourcesLimitExceeded,
  CopilotSelectedSourcesProcessing,
  CopilotSelectedSourcesUnavailable,
  DocUpdateInvalid,
  EventBus,
  metrics,
} from '../../../base';
import { Models } from '../../../models';
import {
  type RuntimeEmbeddingWorkerMetrics,
  ServerConfigHandle,
} from '../../../native';
import {
  DatabaseDocReader,
  DocStorageModule,
  DocStorageOptions,
} from '../../doc';
import { DocJobRunner } from '../../doc-jobs/job';
import {
  BackendRuntimeModule,
  BackendRuntimeProvider,
  BackendRuntimeWorkerModule,
} from '../index';
import {
  BackendRuntimeEmbeddingJob,
  BackendRuntimeEmbeddingService,
  BackendRuntimeHousekeepingJob,
  BackendRuntimeSearchJob,
} from '../job';

interface Context {
  module: TestingModule;
  embeddingService: BackendRuntimeEmbeddingService;
  job: BackendRuntimeHousekeepingJob;
  searchJob: BackendRuntimeSearchJob;
  getCurrentWorkspaceDocV1: Sinon.SinonStub;
  allowEmbedding: Sinon.SinonStub;
  runtime: {
    getCurrentWorkspaceDocV1: Sinon.SinonStub;
    ensureWorkspaceLifecycleV1: Sinon.SinonStub;
    nodeCryptoPrivateKey: Sinon.SinonStub;
    cleanupExpiredRuntimeStates: Sinon.SinonStub;
    cleanupExpiredRuntimeGates: Sinon.SinonStub;
    cleanupExpiredRollingQuota: Sinon.SinonStub;
    cleanupUnreferencedArtifacts: Sinon.SinonStub;
    embeddingEnabled: Sinon.SinonStub;
    embeddingHealth: Sinon.SinonStub;
    syncEmbeddingState: Sinon.SinonStub;
    executeAuthSessionCommandV1: Sinon.SinonStub;
    searchEnabled: Sinon.SinonStub;
    reconcileSearchProjection: Sinon.SinonStub;
    searchStatus: Sinon.SinonStub;
  };
}

const test = ava.serial as TestFn<Context>;

test('embedding reports per-Pod deltas and gates only the database sample', async t => {
  const sandbox = Sinon.createSandbox();
  t.teardown(() => sandbox.restore());
  const add = sandbox.stub();
  const record = sandbox.stub();
  sandbox.stub(metrics.embedding, 'counter').returns({ add });
  sandbox.stub(metrics.embedding, 'gauge').returns({ record });
  const stage = { count: 2, micros: 12000 };
  const snap: RuntimeEmbeddingWorkerMetrics = {
    enabled: true,
    stages: {
      probe: stage,
      claim: stage,
      materialize: stage,
      provider: stage,
      commit: stage,
      gc: stage,
    },
    paused: false,
    activeSlots: 2,
    documents: 4,
    chunks: 8,
    projectionFailures: 0,
    indexFailures: 1,
    terminalFailures: 0,
    errors: 0,
    timeouts: 0,
    backpressure: 1,
  };
  const rt = {
    embeddingEnabled: sandbox.stub().returns(true),
    setEmbeddingMetricsEnabled: sandbox.stub(),
    embeddingWorkerMetrics: sandbox.stub().returns(snap),
    putRuntimeGateIfAbsent: sandbox.stub().resolves(false),
    embeddingQueueSample: sandbox
      .stub()
      .resolves({ oldestPendingSeconds: 19n, expiredLeases: 3n }),
  };
  const flags = { enabled: false };
  const pod = () =>
    new BackendRuntimeEmbeddingJob(
      { metrics: flags } as Config,
      rt as unknown as BackendRuntimeProvider
    );
  const first = pod();
  await first.sampleQueue();
  t.true(rt.setEmbeddingMetricsEnabled.calledOnceWithExactly(false));
  t.true(
    rt.embeddingWorkerMetrics.notCalled &&
      rt.putRuntimeGateIfAbsent.notCalled &&
      rt.embeddingQueueSample.notCalled
  );

  flags.enabled = true;
  await first.sampleQueue();
  t.true(add.calledWithExactly(2, { stage: 'probe' }));
  t.true(record.calledWithExactly(6, { stage: 'gc' }));
  t.true(rt.embeddingQueueSample.notCalled);
  rt.embeddingWorkerMetrics.returns({
    ...snap,
    stages: { ...snap.stages, probe: { ...stage, count: 3, micros: 28000 } },
  });
  rt.putRuntimeGateIfAbsent.onSecondCall().resolves(true);
  await first.sampleQueue();
  t.true(add.calledWithExactly(1, { stage: 'probe' }));
  t.true(record.calledWithExactly(16, { stage: 'probe' }));
  t.true(record.calledWithExactly(19) && record.calledWithExactly(3));
  add.resetHistory();
  await pod().sampleQueue();
  t.true(add.calledWithExactly(3, { stage: 'probe' }));
  t.true(
    rt.putRuntimeGateIfAbsent.alwaysCalledWithExactly(
      'embedding:metrics:queue_counts',
      25000
    )
  );
  t.true(rt.embeddingQueueSample.calledOnce);
});

test.before(async t => {
  const snapshot = readFileSync(
    join(process.cwd(), 'src/__tests__/__fixtures__/test-doc.snapshot.bin')
  );
  t.context.runtime = {
    getCurrentWorkspaceDocV1: Sinon.stub(),
    ensureWorkspaceLifecycleV1: Sinon.stub().resolves(),
    nodeCryptoPrivateKey: Sinon.stub().returns(''),
    cleanupExpiredRuntimeStates: Sinon.stub(),
    cleanupExpiredRuntimeGates: Sinon.stub(),
    cleanupExpiredRollingQuota: Sinon.stub(),
    cleanupUnreferencedArtifacts: Sinon.stub(),
    embeddingEnabled: Sinon.stub().returns(false),
    embeddingHealth: Sinon.stub().resolves({ enabled: true }),
    syncEmbeddingState: Sinon.stub(),
    executeAuthSessionCommandV1: Sinon.stub().resolves({}),
    searchEnabled: Sinon.stub().returns(false),
    reconcileSearchProjection: Sinon.stub().resolves(2),
    searchStatus: Sinon.stub().resolves({ ready: true, state: 'active' }),
  };
  t.context.module = await createTestingModule({
    imports: [
      ScheduleModule.forRoot(),
      BackendRuntimeModule,
      BackendRuntimeWorkerModule,
      DocStorageModule,
    ],
    tapModule: builder => {
      builder
        .overrideProvider(BackendRuntimeProvider)
        .useValue(t.context.runtime);
    },
  });
  const models = t.context.module.get(Models);
  t.context.getCurrentWorkspaceDocV1 =
    t.context.runtime.getCurrentWorkspaceDocV1.resolves({
      bin: snapshot,
      timestamp: new Date('2026-01-02T00:00:00Z').getTime(),
    });
  const root = new Doc();
  const pages = new YArray<YMap<unknown>>();
  root.getMap('meta').set('pages', pages);
  pages.push([new YMap([['id', 'doc-1']])]);
  t.context.getCurrentWorkspaceDocV1
    .withArgs('workspace-1', 'workspace-1')
    .resolves({
      bin: Buffer.from(encodeStateAsUpdate(root)),
      timestamp: new Date('2026-01-02T00:00:00Z').getTime(),
    });
  root.destroy();
  t.context.allowEmbedding = Sinon.stub(
    models.workspace,
    'allowEmbedding'
  ).resolves(true);
  t.context.embeddingService = t.context.module.get(
    BackendRuntimeEmbeddingService
  );
  t.context.job = t.context.module.get(BackendRuntimeHousekeepingJob);
  t.context.searchJob = t.context.module.get(BackendRuntimeSearchJob);
});

test.beforeEach(t => {
  t.context.runtime.cleanupExpiredRuntimeStates.reset();
  t.context.runtime.cleanupExpiredRuntimeGates.reset();
  t.context.runtime.cleanupExpiredRollingQuota.reset();
  t.context.runtime.cleanupUnreferencedArtifacts.reset();
  t.context.runtime.embeddingHealth.resetHistory();
  t.context.runtime.ensureWorkspaceLifecycleV1.resetHistory();
  t.context.runtime.syncEmbeddingState.reset();
  t.context.runtime.searchEnabled.resetHistory();
  t.context.runtime.reconcileSearchProjection.resetHistory();
  t.context.runtime.searchStatus.resetHistory();
  t.context.getCurrentWorkspaceDocV1.resetHistory();
  t.context.allowEmbedding.resetHistory();
});

test.after.always(async t => {
  Sinon.restore();
  await t.context.module?.close();
});

function createDocRunner(
  module: TestingModule,
  runtime: BackendRuntimeProvider
) {
  const models = module.get(Models);
  const service = new BackendRuntimeEmbeddingService(runtime, models);
  const runner = new DocJobRunner(
    module.get(DatabaseDocReader),
    module.get(PrismaClient),
    models,
    runtime,
    service,
    module.get(DocStorageOptions),
    module.get(EventBus),
    module.get(Config)
  );
  return { runner, service };
}

test('document and search jobs sample only when metrics are enabled', async t => {
  const { module, runtime, searchJob } = t.context;
  const backend = new BackendRuntimeProvider(module.get(ServerConfigHandle));
  const { runner } = createDocRunner(module, backend);
  const sandbox = Sinon.createSandbox();
  const factory = module.get(ConfigFactory);
  const previous = factory.config.metrics.enabled;
  t.teardown(() => {
    factory.override({ metrics: { enabled: previous } });
    runtime.searchEnabled.returns(false);
    sandbox.restore();
  });
  const work = [
    sandbox.stub(backend, 'runWorkspaceLifecycleMigrationsV1'),
    sandbox.stub(runner, 'compactPendingDocUpdates'),
    sandbox.stub(runner, 'syncEmbeddingDocuments'),
    sandbox.stub(runner, 'fixEmptySummaries'),
  ];
  const count = sandbox.stub(runner, 'recordPendingDocUpdatesCount');
  runtime.searchEnabled.returns(true);
  for (const [step, enabled] of [false, true, false].entries()) {
    factory.override({ metrics: { enabled } });
    await runner.run();
    t.true(work.every(stub => stub.callCount === step + 1));
    t.is(await searchJob.reconcileProjection(7), 2);
    t.true(runtime.reconcileSearchProjection.alwaysCalledWithExactly(7));
    t.is(count.callCount, Number(step > 0));
    t.is(runtime.searchStatus.callCount, Number(step > 0));
  }
});

test('search reconciliation logs failure changes and recovery around shared backoff', async t => {
  const sandbox = Sinon.createSandbox();
  t.teardown(() => sandbox.restore());
  const warn = sandbox.stub(Logger.prototype, 'warn');
  const log = sandbox.stub(Logger.prototype, 'log');
  const add = sandbox.stub();
  const record = sandbox.stub();
  sandbox.stub(metrics.search, 'counter').returns({ add });
  sandbox.stub(metrics.search, 'gauge').returns({ record });
  sandbox.stub(metrics.search, 'histogram').returns({ record });
  const runtime = {
    searchEnabled: sandbox.stub().returns(true),
    reconcileSearchProjection: sandbox
      .stub()
      .rejects(new Error('temporary\noutage')),
    searchStatus: sandbox
      .stub()
      .resolves({ ready: true, state: 'active', retrying: true }),
  };
  const metricFlags = { enabled: true };
  const job = new BackendRuntimeSearchJob(
    runtime as unknown as BackendRuntimeProvider,
    { metrics: metricFlags } as Config
  );

  t.is(await job.reconcileProjection(), 0);
  t.true(
    warn.calledOnceWithExactly(
      'Search projection reconciliation failed: temporary outage'
    )
  );
  t.true(record.calledWithExactly(1, { state: 'active' }));
  runtime.searchStatus.rejects(new Error('status failed'));
  t.is(await job.reconcileProjection(), 0);
  t.true(warn.calledOnce);
  t.true(add.alwaysCalledWithExactly(1));
  t.is(add.callCount, 2);

  runtime.reconcileSearchProjection.rejects(new Error('other error'));
  t.is(await job.reconcileProjection(), 0);
  t.true(warn.calledTwice);
  runtime.reconcileSearchProjection.resolves(0);
  runtime.searchStatus.resolves({
    ready: true,
    state: 'active',
    retrying: true,
  });
  t.is(await job.reconcileProjection(), 0);
  t.true(log.notCalled);
  metricFlags.enabled = false;
  for (const state of ['failed', 'missing']) {
    runtime.searchStatus.resolves({ ready: false, state, retrying: false });
    t.is(await job.reconcileProjection(), 0);
    t.true(log.notCalled);
  }
  runtime.searchStatus.resolves({
    ready: true,
    state: 'active',
    retrying: false,
  });
  runtime.reconcileSearchProjection.resolves(2);
  t.is(await job.reconcileProjection(), 2);
  t.true(
    log.calledOnceWithExactly('Backend runtime search projection recovered')
  );
});

test('search reconciliation continuously drains backlog and stops cleanly on module destroy', async t => {
  const sandbox = Sinon.createSandbox();
  t.teardown(() => sandbox.restore());
  const reconcileSearchProjection = sandbox.stub();
  reconcileSearchProjection.onCall(0).resolves(5);
  reconcileSearchProjection.onCall(1).resolves(5);
  reconcileSearchProjection.onCall(2).resolves(2);
  const runtime = {
    searchEnabled: sandbox.stub().returns(true),
    reconcileSearchProjection,
    searchStatus: sandbox
      .stub()
      .resolves({ ready: false, state: 'building', retrying: false }),
  };
  const job = new BackendRuntimeSearchJob(
    runtime as unknown as BackendRuntimeProvider,
    { metrics: { enabled: false } } as Config
  );
  t.is(await job.reconcileProjection(5), 12);
  t.is(reconcileSearchProjection.callCount, 3);

  const stopReconcile = sandbox.stub();
  const stopJob = new BackendRuntimeSearchJob(
    {
      searchEnabled: sandbox.stub().returns(true),
      reconcileSearchProjection: stopReconcile,
      searchStatus: sandbox.stub().resolves({ ready: false }),
    } as unknown as BackendRuntimeProvider,
    { metrics: { enabled: false } } as Config
  );
  stopReconcile.callsFake(async () => {
    stopJob.onModuleDestroy();
    return 5;
  });
  t.is(await stopJob.reconcileProjection(5), 5);
  t.is(stopReconcile.callCount, 1);
  t.is(await stopJob.reconcileProjection(5), 0);
  t.is(stopReconcile.callCount, 1);
});

test('search reconciliation records throughput, pending workspaces, and bulk metrics', async t => {
  const sandbox = Sinon.createSandbox();
  t.teardown(() => sandbox.restore());
  const gauges = new Map<string, Sinon.SinonStub>();
  sandbox.stub(metrics.search, 'counter').returns({ add: sandbox.stub() });
  sandbox.stub(metrics.search, 'histogram').returns({ record: sandbox.stub() });
  sandbox.stub(metrics.search, 'gauge').callsFake((name: string) => {
    let record = gauges.get(name);
    if (!record) {
      record = sandbox.stub();
      gauges.set(name, record);
    }
    return { record };
  });

  const searchStatus = sandbox.stub().resolves({
    ready: false,
    state: 'building',
    retrying: false,
    metrics: {
      scanCursor: 500,
      scanHighWater: 1000,
      pendingWorkspaces: 420,
      pendingPublications: 12,
      gcBacklog: 0,
      providerRequests: 33,
      providerLatencyMicrosAvg: 1200,
      bulkRequests: 17,
      bulk413Splits: 2,
      generationGcFailures: 0,
      throughput: {
        workspacesPerHour: 185000,
        documentsPerSecond: 95.5,
        etaSeconds: 8,
      },
      filterDrops: {
        missingPublished: 0,
        projectionMismatch: 0,
        canonicalPermission: 0,
      },
    },
  });
  const runtime = {
    searchEnabled: sandbox.stub().returns(true),
    reconcileSearchProjection: sandbox.stub().resolves(10),
    searchStatus,
  };
  const job = new BackendRuntimeSearchJob(
    runtime as unknown as BackendRuntimeProvider,
    { metrics: { enabled: true } } as Config
  );

  t.is(await job.reconcileProjection(100), 10);
  t.true(gauges.get('pending_workspaces')?.calledWithExactly(420));
  t.true(gauges.get('bulk_requests')?.calledWithExactly(17));
  t.true(gauges.get('bulk_413_splits')?.calledWithExactly(2));
  t.true(
    gauges.get('throughput_workspaces_per_hour')?.calledWithExactly(185000)
  );
  t.true(
    gauges.get('throughput_documents_per_second')?.calledWithExactly(95.5)
  );
  t.true(gauges.get('throughput_eta_seconds')?.calledWithExactly(8));

  gauges.get('throughput_eta_seconds')?.resetHistory();
  searchStatus.resolves({
    ready: true,
    state: 'active',
    retrying: false,
    metrics: {
      pendingWorkspaces: 0,
      throughput: {
        workspacesPerHour: 0,
        documentsPerSecond: 0,
        etaSeconds: null,
      },
    },
  });
  t.is(await job.reconcileProjection(100), 10);
  t.true(gauges.get('throughput_eta_seconds')?.notCalled);
});

test('summary repair batches each sid page and continues after a document error', async t => {
  const { module } = t.context;
  const backend = new BackendRuntimeProvider(module.get(ServerConfigHandle));
  const { runner } = createDocRunner(module, backend);
  const { workspace, doc } = module.get(Models);
  const sandbox = Sinon.createSandbox();
  t.teardown(() => sandbox.restore());
  const page = Array.from({ length: 100 }, (_, i) => ({
    id: `workspace-${i + 1}`,
    sid: i + 1,
  }));
  const last = { id: 'workspace-101', sid: 101 };
  const list = sandbox.stub(workspace, 'list');
  const pages = [page, [last]] as Awaited<ReturnType<typeof workspace.list>>[];
  list.resolves(pages[0]).onSecondCall().resolves(pages[1]);
  const sources = [
    [page[1].id, 'second'],
    [page[0].id, 'first'],
    [last.id, 'last'],
  ].map(([workspaceId, docId]) => ({
    workspaceId,
    docId,
    lifecycleChangedAt: null,
  }));
  const find = sandbox.stub(doc, 'findEmptySummaryDocs').resolves([]);
  find.onFirstCall().resolves(sources.slice(0, 2));
  find.onSecondCall().resolves(sources.slice(2));
  const read = sandbox
    .stub(module.get(DatabaseDocReader), 'getDocContent')
    .resolves({ title: 'Title', summary: 'Summary' });
  read.withArgs(page[0].id, 'first').rejects();
  sandbox
    .stub(doc, 'fillEmptySummary')
    .resolves(false)
    .onFirstCall()
    .resolves(true);
  for (const [cursor, workspaces, fixed] of [
    [0, page, 1],
    [100, [last], 0],
    [0, page, 0],
  ] as const) {
    t.deepEqual(await runner.fixEmptySummaries(), {
      scanned: workspaces.length,
      fixed,
    });
    t.deepEqual(list.lastCall.args[0], { sid: { gt: cursor } });
    t.deepEqual(
      find.lastCall.args[0],
      workspaces.map(({ id }) => id)
    );
  }
  t.is(find.callCount, 3);
  t.deepEqual(read.args, [
    [page[0].id, 'first'],
    [page[1].id, 'second'],
    [last.id, 'last'],
  ]);
});

test('compaction rotates past the first hundred failing documents', async t => {
  const { module } = t.context;
  const backend = new BackendRuntimeProvider(module.get(ServerConfigHandle));
  const { runner } = createDocRunner(module, backend);
  const { doc } = module.get(Models);
  const sandbox = Sinon.createSandbox();
  t.teardown(() => sandbox.restore());
  const first = Array.from({ length: 100 }, (_, index) => ({
    workspaceId: 'workspace-1',
    id: `doc-${String(index).padStart(3, '0')}`,
    _count: 1,
  }));
  const last = { workspaceId: 'workspace-1', id: 'doc-100', _count: 1 };
  const groups = sandbox.stub(doc, 'groupedUpdatesCount');
  groups.onFirstCall().resolves(first);
  groups.onSecondCall().resolves([last]);
  groups.onThirdCall().resolves(first);
  sandbox.stub(module.get(DocStorageOptions), 'historyMaxAge').resolves(0);
  sandbox.stub(doc, 'getSnapshot').resolves(null);
  const compact = sandbox
    .stub(backend, 'compactPendingDocUpdates')
    .rejects(new Error('fixture compaction failure'));
  compact.withArgs(last.workspaceId, last.id).resolves({
    lockAcquired: true,
    workspaceId: last.workspaceId,
    docId: last.id,
    merged: true,
    updatesMerged: 1,
    historyCreated: false,
  });
  t.deepEqual(await runner.compactPendingDocUpdates(), {
    scanned: 100,
    merged: 0,
  });
  t.deepEqual(await runner.compactPendingDocUpdates(), {
    scanned: 1,
    merged: 1,
  });
  t.deepEqual(await runner.compactPendingDocUpdates(), {
    scanned: 100,
    merged: 0,
  });
  t.deepEqual(
    groups.args.map(([, after]) => after?.id),
    [undefined, 'doc-099', undefined]
  );
});

test('background embedding continues after one document read fails', async t => {
  const { module } = t.context;
  const backend = new BackendRuntimeProvider(module.get(ServerConfigHandle));
  const { service } = createDocRunner(module, backend);
  const healthy = await t.context.getCurrentWorkspaceDocV1(
    'workspace-1',
    'doc-1'
  );
  t.truthy(healthy);
  if (!healthy) return;
  const sandbox = Sinon.createSandbox();
  t.teardown(() => sandbox.restore());
  sandbox
    .stub(backend, 'embeddingHealth')
    .resolves(await t.context.runtime.embeddingHealth());
  const read = sandbox.stub(backend, 'getCurrentWorkspaceDocV1');
  read
    .withArgs('workspace-1', 'unreadable')
    .rejects(new Error('fixture read failure'));
  read.withArgs('workspace-1', 'doc-1').resolves(healthy);
  const sync = sandbox.stub(backend, 'syncEmbeddingState').resolves({
    workspaceId: 'workspace-1',
    indexEpoch: 1,
    runtimeState: 'active',
  });
  t.is(
    await service.syncDocuments('workspace-1', [
      { docId: 'unreadable', revision: '1' },
      { docId: 'doc-1', revision: healthy.timestamp.toString() },
    ]),
    1
  );
  t.deepEqual(
    sync.firstCall.args[0].documents?.map(doc => doc.docId),
    ['doc-1']
  );
});

test('embedding skips a broken legacy workspace before the batch limit and retries it after repair', async t => {
  const { module } = t.context;
  const config = module.get(ServerConfigHandle);
  const runtime = new BackendRuntimeProvider(config);
  const restartedRuntime = new BackendRuntimeProvider(config);
  const db = module.get(PrismaClient);
  const broken = randomUUID();
  const healthy = randomUUID();
  const root = await t.context.getCurrentWorkspaceDocV1(
    'workspace-1',
    'workspace-1'
  );
  const body = await t.context.getCurrentWorkspaceDocV1('workspace-1', 'doc-1');
  await runtime.start();
  try {
    await runtime.runMigrations();
    await db.$executeRaw`INSERT INTO workspaces(id,enable_doc_embedding) VALUES(${broken},true),(${healthy},true)`;
    await db.$executeRaw`INSERT INTO snapshots(workspace_id,guid,blob,updated_at)
      VALUES(${broken},${broken},decode('ff','hex'),to_timestamp(1)),
            (${healthy},${healthy},${root.bin},to_timestamp(2)),
            (${healthy},'doc-1',${body.bin},to_timestamp(2))`;
    await db.$executeRaw`INSERT INTO snapshots(workspace_id,guid,blob,updated_at)
      SELECT ${broken},'doc-'||i::text,${body.bin},to_timestamp(1) FROM generate_series(1,100) i`;
    const { runner, service } = createDocRunner(module, runtime);
    const sync = Sinon.spy(service, 'syncDocuments');
    t.deepEqual(await runner.syncEmbeddingDocuments(), {
      scannedDocuments: 100,
      syncedDocuments: 0,
    });
    t.is(sync.callCount, 1);
    const [quarantine] = await db.$queryRaw<
      { revision: string; code: string }[]
    >`
      SELECT metadata->>'rootRevision' AS revision, metadata->>'errorCode' AS code
      FROM storage_reconciliation_checkpoints
      WHERE kind='legacy_root_quarantine' AND scope=${broken} AND status='failed'
    `;
    t.deepEqual(quarantine, {
      revision: '1000000:1:0:0',
      code: 'invalid_binary',
    });
    await runtime.stop();
    await restartedRuntime.start();
    const restarted = createDocRunner(module, restartedRuntime).runner;
    t.deepEqual(await restarted.syncEmbeddingDocuments(), {
      scannedDocuments: 1,
      syncedDocuments: 1,
    });

    t.deepEqual(await restarted.syncEmbeddingDocuments(), {
      scannedDocuments: 0,
      syncedDocuments: 0,
    });
    await db.$executeRaw`UPDATE snapshots SET blob=${root.bin},updated_at=to_timestamp(3)
      WHERE workspace_id=${broken} AND guid=${broken}`;
    t.deepEqual(await restarted.syncEmbeddingDocuments(), {
      scannedDocuments: 100,
      syncedDocuments: 100,
    });
    const rows = await db.$queryRaw<{ reason: string | null }[]>`
      SELECT document_projection->>'skipReason' AS reason FROM embedding_sources
      WHERE workspace_id IN (${broken},${healthy}) AND source_key='doc-1'`;
    t.is(rows.length, 2);
    t.true(rows.every(row => row.reason === null));
  } finally {
    await restartedRuntime.stop();
    await runtime.stop();
    await db.$executeRaw`DELETE FROM storage_reconciliation_checkpoints
      WHERE kind='legacy_root_quarantine' AND scope IN (${broken},${healthy})`;
    await db.$executeRaw`DELETE FROM embedding_sources WHERE workspace_id IN (${broken},${healthy})`;
    await db.$executeRaw`DELETE FROM embedding_workspace_states WHERE workspace_id IN (${broken},${healthy})`;
    await db.$executeRaw`DELETE FROM snapshots WHERE workspace_id IN (${broken},${healthy})`;
    await db.$executeRaw`DELETE FROM search_projection.workspace_states WHERE workspace_id IN (${broken},${healthy})`;
    await db.$executeRaw`DELETE FROM workspaces WHERE id IN (${broken},${healthy})`;
  }
});

test('backend-runtime jobs ingest documents and clean runtime state', async t => {
  await t.context.embeddingService.syncDocument('workspace-1', 'doc-1', '1');
  t.is(t.context.getCurrentWorkspaceDocV1.callCount, 1);
  t.is(t.context.runtime.syncEmbeddingState.callCount, 1);
  t.like(t.context.runtime.syncEmbeddingState.firstCall.args[0], {
    workspaceId: 'workspace-1',
    enabled: true,
  });
  t.is(
    t.context.runtime.syncEmbeddingState.firstCall.args[0].documents[0].docId,
    'doc-1'
  );
  t.true(
    t.context.runtime.syncEmbeddingState.firstCall.args[0].documents[0].units
      .length > 0
  );

  await t.context.embeddingService.prepareSelectedDocuments('workspace-1', [
    'doc-1',
    'doc-1',
  ]);
  t.true(
    t.context.runtime.ensureWorkspaceLifecycleV1.calledOnceWithExactly(
      'workspace-1'
    )
  );
  t.like(t.context.runtime.syncEmbeddingState.secondCall.args[0], {
    workspaceId: 'workspace-1',
    enabled: true,
    priority: 1000,
    waitForReadyMs: 90_000,
  });
  t.is(
    t.context.runtime.syncEmbeddingState.secondCall.args[0].documents.length,
    1
  );

  const original = await t.context.getCurrentWorkspaceDocV1(
    'workspace-1',
    'doc-1'
  );
  const edited = new Doc();
  applyUpdate(edited, original.bin);
  const before = encodeStateVector(edited);
  const editedText = [...edited.getMap<YMap<unknown>>('blocks').values()]
    .map(block => block.get('prop:text'))
    .find((value): value is YText => value instanceof YText)!;
  editedText.insert(0, 'uncompacted-current-text ');
  const timestamp = original.timestamp + 1;
  t.context.getCurrentWorkspaceDocV1.withArgs('workspace-1', 'doc-1').resolves({
    bin: Buffer.from(
      mergeUpdates([original.bin, encodeStateAsUpdate(edited, before)])
    ),
    timestamp,
  });
  await t.context.embeddingService.prepareSelectedDocuments('workspace-1', [
    'doc-1',
  ]);
  const projected =
    t.context.runtime.syncEmbeddingState.lastCall.args[0].documents[0];
  t.is(projected.revision, timestamp.toString());
  t.true(
    projected.units.some((unit: { text: string }) =>
      unit.text.includes('uncompacted-current-text')
    )
  );
  t.context.getCurrentWorkspaceDocV1
    .withArgs('workspace-1', 'doc-1')
    .resolves(original);
  edited.destroy();

  for (const [nativeError, expectedError] of [
    ['embedding_selected_sources_processing', CopilotSelectedSourcesProcessing],
    ['embedding_selected_sources_failed', CopilotSelectedSourcesFailed],
    [
      'embedding_selected_sources_unavailable',
      CopilotSelectedSourcesUnavailable,
    ],
  ] as const) {
    t.context.runtime.syncEmbeddingState.rejects(new Error(nativeError));
    const error = await t.throwsAsync(() =>
      t.context.embeddingService.prepareSelectedDocuments('workspace-1', [
        'doc-1',
      ])
    );
    t.true(error instanceof expectedError);
  }
  t.context.runtime.syncEmbeddingState.resolves(undefined);

  await t.throwsAsync(
    () =>
      t.context.embeddingService.prepareSelectedDocuments(
        'workspace-1',
        Array.from({ length: 65 }, (_, index) => `doc-${index}`)
      ),
    { instanceOf: CopilotSelectedSourcesLimitExceeded }
  );
  const healthyRoot = await t.context.getCurrentWorkspaceDocV1(
    'workspace-1',
    'workspace-1'
  );
  const partialRoot = new Doc();
  partialRoot.getMap('meta').set('version', 1);
  const priorState = encodeStateVector(partialRoot);
  const rootPages = new YArray<YMap<unknown>>();
  partialRoot.getMap('meta').set('pages', rootPages);
  rootPages.push([
    new YMap<unknown>([
      ['id', 'doc-1'],
      ['trash', true],
    ]),
  ]);
  t.context.getCurrentWorkspaceDocV1
    .withArgs('workspace-1', 'workspace-1')
    .resolves({
      ...healthyRoot,
      bin: Buffer.from(encodeStateAsUpdate(partialRoot, priorState)),
    });
  await t.context.embeddingService.syncDocument('workspace-1', 'doc-1', '1');
  t.true(
    t.context.runtime.syncEmbeddingState.lastCall.args[0].documents[0].units
      .length > 0
  );
  partialRoot.destroy();
  t.context.getCurrentWorkspaceDocV1
    .withArgs('workspace-1', 'workspace-1')
    .resolves(healthyRoot);
  const healthySnapshot = await t.context.getCurrentWorkspaceDocV1(
    'workspace-1',
    'doc-1'
  );
  const viewOnly = new Doc();
  viewOnly.getMap('view').set('mode', 'page');
  const cyclic = new Doc();
  const block = new YMap<unknown>();
  cyclic.getMap('blocks').set('loop', block);
  block.set('sys:id', 'loop');
  block.set('sys:flavour', 'affine:page');
  block.set('sys:children', YArray.from(['loop']));
  const nulDoc = new Doc();
  applyUpdate(nulDoc, healthySnapshot.bin);
  const text = [...nulDoc.getMap<YMap<unknown>>('blocks').values()]
    .map(block => block.get('prop:text'))
    .find((value): value is YText => value instanceof YText)!;
  text.insert(0, '\0');
  for (const [blob, reason] of [
    [Buffer.from([0, 0]), 'empty_document'],
    [Buffer.from(encodeStateAsUpdate(cyclic)), 'invalid_document'],
    [Buffer.from(encodeStateAsUpdate(viewOnly)), 'document_blocks_missing'],
    [Buffer.from(encodeStateAsUpdate(nulDoc)), 'document_contains_nul'],
  ] as const) {
    t.context.getCurrentWorkspaceDocV1
      .withArgs('workspace-1', 'doc-1')
      .resolves({ ...healthySnapshot, bin: blob });
    await t.context.embeddingService.syncDocument('workspace-1', 'doc-1', '1');
    t.like(t.context.runtime.syncEmbeddingState.lastCall.args[0].documents[0], {
      docId: 'doc-1',
      revision: healthySnapshot.timestamp.toString(),
      skipReason: reason,
      units: [],
    });
  }
  t.context.getCurrentWorkspaceDocV1
    .withArgs('workspace-1', 'doc-1')
    .rejects(new DocUpdateInvalid());
  await t.context.embeddingService.syncDocument(
    'workspace-1',
    'doc-1',
    'old-candidate'
  );
  t.like(t.context.runtime.syncEmbeddingState.lastCall.args[0].documents[0], {
    revision: 'old-candidate',
    skipReason: 'invalid_document',
    units: [],
  });
  await t.throwsAsync(
    () =>
      t.context.embeddingService.prepareSelectedDocuments('workspace-1', [
        'doc-1',
      ]),
    { instanceOf: CopilotSelectedSourcesFailed }
  );
  const databaseFailure = new Error('database unavailable');
  t.context.getCurrentWorkspaceDocV1
    .withArgs('workspace-1', 'doc-1')
    .rejects(databaseFailure);
  await t.throwsAsync(
    () =>
      t.context.embeddingService.syncDocument(
        'workspace-1',
        'doc-1',
        'old-candidate'
      ),
    { is: databaseFailure }
  );
  viewOnly.destroy();
  nulDoc.destroy();
  cyclic.destroy();
  t.context.getCurrentWorkspaceDocV1
    .withArgs('workspace-1', 'doc-1')
    .resolves(healthySnapshot);
  await t.context.embeddingService.syncDocument('workspace-1', 'doc-1', '1');
  t.true(
    t.context.runtime.syncEmbeddingState.lastCall.args[0].documents[0].units
      .length > 0
  );
  t.context.getCurrentWorkspaceDocV1.resolves(null);
  await t.throwsAsync(
    () =>
      t.context.embeddingService.prepareSelectedDocuments('workspace-1', [
        'missing-doc',
      ]),
    { instanceOf: CopilotSelectedSourcesUnavailable }
  );
  const callsBeforeMissingBackgroundDoc =
    t.context.runtime.syncEmbeddingState.callCount;
  await t.context.embeddingService.syncDocument(
    'workspace-1',
    'missing-doc',
    '1'
  );
  t.is(
    t.context.runtime.syncEmbeddingState.callCount,
    callsBeforeMissingBackgroundDoc
  );

  t.context.runtime.cleanupExpiredRuntimeStates.onCall(0).resolves(1000);
  t.context.runtime.cleanupExpiredRuntimeStates.onCall(1).resolves(2);
  t.context.runtime.cleanupExpiredRuntimeGates.resolves(1);
  t.context.runtime.cleanupExpiredRollingQuota.resolves(1);
  t.context.runtime.cleanupUnreferencedArtifacts.resolves(1);

  await t.context.job.cleanExpiredRuntimeHousekeeping();

  t.is(t.context.runtime.cleanupExpiredRuntimeStates.callCount, 2);
  t.is(t.context.runtime.cleanupExpiredRuntimeGates.callCount, 1);
  t.is(t.context.runtime.cleanupExpiredRollingQuota.callCount, 1);
  t.is(t.context.runtime.cleanupUnreferencedArtifacts.callCount, 1);

  t.is(await t.context.searchJob.reconcileProjection(7), 0);
  t.false(t.context.runtime.reconcileSearchProjection.called);
  t.context.runtime.searchEnabled.returns(true);
  t.is(await t.context.searchJob.reconcileProjection(7), 2);
  t.true(t.context.runtime.reconcileSearchProjection.calledOnceWithExactly(7));

  const module = t.context.module;
  const db = module.get(PrismaClient);
  const nativeProvider = new BackendRuntimeProvider(
    module.get(ServerConfigHandle)
  );
  const workspaceId = `embedding-poison-${randomUUID()}`;
  await nativeProvider.start();
  try {
    await nativeProvider.runMigrations();
    await nativeProvider.activateWorkspaceLifecycleV1();
    await db.$executeRaw`INSERT INTO workspaces(id,enable_doc_embedding) VALUES(${workspaceId},true)`;
    await db.$executeRaw`INSERT INTO storage_reconciliation_checkpoints(kind,scope,status)
      VALUES('workspace_doc_lifecycle',${workspaceId},'completed')`;
    await db.$executeRaw`INSERT INTO snapshots(workspace_id,guid,blob,updated_at)
      SELECT ${workspaceId},'bad-'||lpad(i::text,3,'0'),decode('ff','hex'),to_timestamp(1)
      FROM generate_series(1,100) i`;
    await db.$executeRaw`INSERT INTO snapshots(workspace_id,guid,blob,updated_at)
      VALUES(${workspaceId},'healthy',${healthySnapshot.bin},to_timestamp(2))`;
    const { runner, service } = createDocRunner(module, nativeProvider);
    await t.throwsAsync(
      () => nativeProvider.getCurrentWorkspaceDocV1(workspaceId, 'bad-001'),
      {
        instanceOf: DocUpdateInvalid,
      }
    );
    await t.throwsAsync(
      () => service.prepareSelectedDocuments(workspaceId, ['bad-001']),
      {
        instanceOf: CopilotSelectedSourcesFailed,
      }
    );
    const getCurrent =
      nativeProvider.getCurrentWorkspaceDocV1.bind(nativeProvider);
    const read = Sinon.stub(
      nativeProvider,
      'getCurrentWorkspaceDocV1'
    ).callsFake(async (workspace, docId) => {
      try {
        return await getCurrent(workspace, docId);
      } catch (error) {
        if (docId === 'bad-001') {
          await db.$executeRaw`UPDATE snapshots SET blob=${healthySnapshot.bin},updated_at=to_timestamp(2)
            WHERE workspace_id=${workspaceId} AND guid='bad-001'`;
        }
        throw error;
      }
    });
    try {
      t.deepEqual(await runner.syncEmbeddingDocuments(), {
        scannedDocuments: 100,
        syncedDocuments: 100,
      });
    } finally {
      read.restore();
    }
    const raced = await db.$queryRaw<
      { count: bigint }[]
    >`SELECT count(*) FROM embedding_sources
      WHERE workspace_id=${workspaceId} AND source_key='bad-001'`;
    t.is(raced[0].count, 0n);
    t.deepEqual(await runner.syncEmbeddingDocuments(), {
      scannedDocuments: 2,
      syncedDocuments: 2,
    });
    t.deepEqual(await runner.syncEmbeddingDocuments(), {
      scannedDocuments: 0,
      syncedDocuments: 0,
    });
    const sources = await db.$queryRaw<
      { source_key: string; content_revision: string; reason: string | null }[]
    >`
      SELECT source_key,content_revision,document_projection->>'skipReason' AS reason FROM embedding_sources
      WHERE workspace_id=${workspaceId} ORDER BY source_key`;
    t.is(sources.length, 101);
    t.is(
      sources.filter(source => source.reason === 'invalid_document').length,
      99
    );
    t.like(
      sources.find(source => source.source_key === 'bad-001'),
      { content_revision: '2000', reason: null }
    );
    t.like(
      sources.find(source => source.source_key === 'healthy'),
      { content_revision: '2000', reason: null }
    );
  } finally {
    await nativeProvider.stop();
    await db.$executeRaw`DELETE FROM embedding_sources WHERE workspace_id=${workspaceId}`;
    await db.$executeRaw`DELETE FROM embedding_workspace_states WHERE workspace_id=${workspaceId}`;
    await db.$executeRaw`DELETE FROM snapshots WHERE workspace_id=${workspaceId}`;
    await db.$executeRaw`DELETE FROM storage_reconciliation_checkpoints WHERE scope=${workspaceId}`;
    await db.$executeRaw`DELETE FROM search_projection.workspace_states WHERE workspace_id=${workspaceId}`;
    await db.$executeRaw`DELETE FROM workspaces WHERE id=${workspaceId}`;
  }
});

test('embedding document sync skips ignored documents until unignored', async t => {
  const { module } = t.context;
  const runtime = new BackendRuntimeProvider(module.get(ServerConfigHandle));
  const db = module.get(PrismaClient);
  const workspaceId = `embedding-ignored-${randomUUID()}`;
  const body = await t.context.getCurrentWorkspaceDocV1('workspace-1', 'doc-1');
  await runtime.start();
  try {
    await runtime.runMigrations();
    await runtime.activateWorkspaceLifecycleV1();
    await db.$executeRaw`INSERT INTO workspaces(id,enable_doc_embedding) VALUES(${workspaceId},true)`;
    await db.$executeRaw`INSERT INTO storage_reconciliation_checkpoints(kind,scope,status)
      VALUES('workspace_doc_lifecycle',${workspaceId},'completed')`;
    await db.$executeRaw`INSERT INTO snapshots(workspace_id,guid,blob,updated_at)
      VALUES(${workspaceId},'doc-included',${body.bin},to_timestamp(1)),
            (${workspaceId},'doc-ignored',${body.bin},to_timestamp(1))`;
    await db.$executeRaw`INSERT INTO ai_workspace_ignored_docs(workspace_id,doc_id)
      VALUES(${workspaceId},'doc-ignored')`;

    const { runner } = createDocRunner(module, runtime);
    t.deepEqual(await runner.syncEmbeddingDocuments(), {
      scannedDocuments: 1,
      syncedDocuments: 1,
    });
    const before = await db.$queryRaw<{ source_key: string }[]>`
      SELECT source_key FROM embedding_sources
      WHERE workspace_id=${workspaceId} ORDER BY source_key`;
    t.deepEqual(
      before.map(row => row.source_key),
      ['doc-included']
    );

    await db.$executeRaw`DELETE FROM ai_workspace_ignored_docs
      WHERE workspace_id=${workspaceId} AND doc_id='doc-ignored'`;
    t.deepEqual(await runner.syncEmbeddingDocuments(), {
      scannedDocuments: 1,
      syncedDocuments: 1,
    });
    const after = await db.$queryRaw<{ source_key: string }[]>`
      SELECT source_key FROM embedding_sources
      WHERE workspace_id=${workspaceId} ORDER BY source_key`;
    t.deepEqual(
      after.map(row => row.source_key),
      ['doc-ignored', 'doc-included']
    );
  } finally {
    await runtime.stop();
    await db.$executeRaw`DELETE FROM ai_workspace_ignored_docs WHERE workspace_id=${workspaceId}`;
    await db.$executeRaw`DELETE FROM embedding_sources WHERE workspace_id=${workspaceId}`;
    await db.$executeRaw`DELETE FROM embedding_workspace_states WHERE workspace_id=${workspaceId}`;
    await db.$executeRaw`DELETE FROM snapshots WHERE workspace_id=${workspaceId}`;
    await db.$executeRaw`DELETE FROM storage_reconciliation_checkpoints WHERE scope=${workspaceId}`;
    await db.$executeRaw`DELETE FROM search_projection.workspace_states WHERE workspace_id=${workspaceId}`;
    await db.$executeRaw`DELETE FROM workspaces WHERE id=${workspaceId}`;
  }
});
