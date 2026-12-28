import test from 'ava';
import Sinon from 'sinon';
import {
  Array as YArray,
  Doc as YDoc,
  encodeStateAsUpdate,
  Map as YMap,
} from 'yjs';

import {
  Config,
  InternalServerError,
  InvalidIndexerInput,
  SearchIndexFailed,
  SearchIndexNotReady,
  SearchPermissionSyncing,
  SearchProviderUnavailable,
  SpaceAccessDenied,
  UserFriendlyError,
} from '../../../base';
import { BackendRuntimeProvider } from '../../../core/backend-runtime';
import { BackendRuntimeSearchJob } from '../../../core/backend-runtime/job';
import { ServerFeature, ServerService } from '../../../core/config';
import { DatabaseDocReader } from '../../../core/doc/reader';
import { Models } from '../../../models';
import { IndexerResolver } from '../resolver';
import { IndexerService } from '../service';
import { SearchQueryType, SearchTable } from '../types';

test.afterEach.always(() => {
  Sinon.restore();
});

function enabledServer() {
  return {
    enableFeature: Sinon.stub(),
    disableFeature: Sinon.stub(),
  };
}

test('exposes the indexer capability while its projection is building', async t => {
  const runtime = {
    searchEnabled: Sinon.stub().returns(true),
    searchStatus: Sinon.stub(),
    searchAuthorized: Sinon.stub().resolves({
      ok: true,
      value: { total: 0, nodes: [] },
    }),
  };
  const server = enabledServer();
  const service = new IndexerService(
    runtime as unknown as BackendRuntimeProvider,
    {} as Models,
    server as unknown as ServerService
  );

  await service.onApplicationBootstrap();
  await service.onConfigApplied({ updates: { indexer: {} } } as never);
  await service.search('actor', 'workspace', {} as never);

  t.is(server.enableFeature.callCount, 3);
  t.false(server.disableFeature.called);
  t.false(runtime.searchStatus.called);
});

test('does not query native search when the indexer is disabled', async t => {
  const runtime = {
    searchEnabled: Sinon.stub().returns(false),
    searchStatus: Sinon.stub(),
  };
  const server = {
    enableFeature: Sinon.stub(),
    disableFeature: Sinon.stub(),
  };
  const service = new IndexerService(
    runtime as unknown as BackendRuntimeProvider,
    {} as Models,
    server as unknown as ServerService
  );

  await service.onApplicationBootstrap();

  t.false(runtime.searchStatus.called);
  t.true(server.disableFeature.calledOnceWith(ServerFeature.Indexer));
});

test('does not schedule or run native search reconciliation when disabled', async t => {
  const runtime = {
    searchEnabled: Sinon.stub().returns(false),
    reconcileSearchProjection: Sinon.stub(),
    searchStatus: Sinon.stub(),
  };
  const job = new BackendRuntimeSearchJob(
    runtime as unknown as BackendRuntimeProvider,
    { metrics: { enabled: false } } as Config
  );

  t.is(await job.reconcileProjection(), 0);
  t.false(runtime.reconcileSearchProjection.called);
  t.false(runtime.searchStatus.called);

  runtime.searchEnabled.returns(true);
  runtime.reconcileSearchProjection.resolves(0);
  runtime.searchStatus.resolves({ ready: true });
  t.is(await job.reconcileProjection(), 0);
  t.true(runtime.reconcileSearchProjection.calledOnceWithExactly(100));
});

test('maps native search results and typed errors at the Node boundary', async t => {
  const runtime = {
    searchEnabled: Sinon.stub().returns(true),
    searchStatus: Sinon.stub().resolves({ ready: true }),
    searchAuthorized: Sinon.stub(),
    aggregateAuthorized: Sinon.stub(),
  };
  const service = new IndexerService(
    runtime as unknown as BackendRuntimeProvider,
    {} as Models,
    enabledServer() as unknown as ServerService
  );
  const input = {
    table: SearchTable.block,
    query: { type: SearchQueryType.match, field: 'content', match: 'hello' },
    options: { fields: ['docId', 'createdAt'] },
  };
  runtime.searchAuthorized.resolves({
    ok: true,
    value: {
      total: 99,
      nodes: [
        {
          id: 'node',
          score: 1,
          fields: {
            workspace_id: ['workspace'],
            doc_id: ['doc'],
            created_at: [2_000],
          },
          highlights: { markdown_preview: ['<b>hello</b>'] },
        },
      ],
    },
  });

  const result = await service.search('actor', 'workspace', input);
  t.deepEqual(result.nodes[0]._source, {
    workspaceId: 'workspace',
    docId: 'doc',
  });
  t.true(result.nodes[0].fields.createdAt[0] instanceof Date);
  t.deepEqual(result.nodes[0].highlights, {
    markdownPreview: ['<b>hello</b>'],
  });

  const root = new YDoc();
  const pages = new YArray();
  root.getMap('meta').set('pages', pages);
  pages.push([new YMap([['id', 'logical-doc']])]);
  root.getMap('spaces').set('logical-doc', new YDoc({ guid: 'doc' }));
  const loadRoot = Sinon.stub().resolves({ bin: encodeStateAsUpdate(root) });
  const lifecycleActive = Sinon.stub().resolves(false);
  const reader = new DatabaseDocReader(
    {} as never,
    {} as never,
    {} as never,
    { getDoc: loadRoot } as never,
    { getWorkspaceLifecycleActiveV1: lifecycleActive } as never
  );
  t.is(await reader.resolveStorageDocId('workspace', 'logical-doc'), 'doc');
  loadRoot.resetHistory();
  const resolver = new IndexerResolver(
    service,
    {
      user: Sinon.stub().returns({
        workspace: Sinon.stub().returns({ assert: Sinon.stub().resolves() }),
      }),
    } as never,
    reader
  );
  const searchResult = await resolver.search(
    { id: 'actor' } as never,
    { id: 'workspace' } as never,
    input
  );
  t.is(searchResult.pagination.count, 1);
  t.deepEqual(searchResult.nodes[0].fields, {
    workspaceId: ['workspace'],
    docId: ['logical-doc'],
    createdAt: [new Date(2000)],
  });
  t.true(loadRoot.calledOnce);
  t.is(result.nodes[0]._source.docId, 'doc');
  loadRoot.resetHistory();

  runtime.aggregateAuthorized.resolves({
    ok: true,
    value: {
      total: 99,
      hasMore: true,
      buckets: [
        {
          key: 'doc',
          count: 1,
          hits: {
            nodes: [
              {
                id: 'node',
                score: 1,
                fields: { doc_id: ['doc'], workspace_id: ['workspace'] },
              },
            ],
          },
        },
      ],
    },
  });
  const aggregateResult = await resolver.aggregate(
    { id: 'actor' } as never,
    { id: 'workspace' } as never,
    { field: 'docId' } as never
  );
  t.is(aggregateResult.pagination.count, 1);
  t.is(aggregateResult.buckets[0].key, 'logical-doc');
  t.deepEqual(aggregateResult.buckets[0].hits.nodes[0].fields, {
    docId: ['logical-doc'],
    workspaceId: ['workspace'],
  });
  t.true(loadRoot.calledOnce);
  loadRoot.resetHistory();
  Sinon.stub(service, 'searchDocsByKeyword').resolves([
    { docId: 'doc' } as never,
  ]);
  t.deepEqual(
    await resolver.searchDocs(
      { id: 'actor' } as never,
      { id: 'workspace' } as never,
      { keyword: 'hello' }
    ),
    [{ docId: 'logical-doc' }]
  );
  t.true(loadRoot.calledOnce);
  lifecycleActive.resolves(true);
  loadRoot.resetHistory();
  t.deepEqual(await reader.getDocIdAliases('workspace'), new Map());
  t.false(loadRoot.called);
  root.destroy();

  const mappings = [];
  for (const [errorCode, expected] of [
    ['workspace_denied', SpaceAccessDenied],
    ['invalid_request', InvalidIndexerInput],
    ['unsupported_query', InvalidIndexerInput],
    ['provider_unavailable', SearchProviderUnavailable],
    ['index_not_ready', SearchIndexNotReady],
    ['permission_syncing', SearchPermissionSyncing],
    ['index_failed', SearchIndexFailed],
    ['unexpected', InternalServerError],
  ] as const) {
    runtime.searchAuthorized.resolves({ ok: false, errorCode });
    const error = await t.throwsAsync(
      service.search('actor', 'workspace', input)
    );
    if (!(error instanceof UserFriendlyError)) {
      throw error;
    }
    t.true(error instanceof expected, errorCode);
    mappings.push({
      errorCode,
      name: error.name,
      status: error.status,
      type: error.type,
    });
  }
  t.snapshot(mappings);
});

test('searchDocs keeps filtering and enrichment in Node', async t => {
  const blockNode = {
    id: 'block',
    score: 1,
    fields: {
      workspace_id: ['workspace'],
      doc_id: ['doc'],
      block_id: ['block'],
      unit_id: ['unit'],
      projection_version: [1],
      source_hash: ['hash'],
      visibility: ['visible'],
      source_block_id: ['source-block'],
      flavour: ['affine:paragraph'],
      content: ['body'],
      created_at: [2_000],
      updated_at: [3_000],
      created_by_user_id: ['creator'],
      updated_by_user_id: ['updater'],
    },
    highlights: { content: ['<b>body</b>'] },
  };
  const runtime = {
    searchEnabled: Sinon.stub().returns(true),
    searchStatus: Sinon.stub().resolves({ ready: true }),
    aggregateAuthorized: Sinon.stub().resolves({
      ok: true,
      value: {
        total: 1,
        hasMore: false,
        buckets: [
          {
            key: 'doc',
            count: 1,
            hits: {
              nodes: [blockNode],
            },
          },
        ],
      },
    }),
    searchAuthorized: Sinon.stub().resolves({
      ok: true,
      value: {
        total: 2,
        nodes: [blockNode, { ...blockNode, id: 'duplicate-block' }],
      },
    }),
  };
  const creator = { id: 'creator', name: 'Creator' };
  const updater = { id: 'updater', name: 'Updater' };
  const models = {
    doc: {
      findMetas: Sinon.stub().resolves([
        { docId: 'doc', title: 'Fallback title' },
      ]),
    },
    user: {
      getPublicUsersMap: Sinon.stub().resolves(
        new Map([
          ['creator', creator],
          ['updater', updater],
        ])
      ),
    },
  };
  const service = new IndexerService(
    runtime as unknown as BackendRuntimeProvider,
    models as unknown as Models,
    enabledServer() as unknown as ServerService
  );

  for (const limit of [0, -1]) {
    const error = await t.throwsAsync(
      service.searchDocsByKeyword('actor', 'workspace', 'body', { limit })
    );
    t.true(error instanceof InvalidIndexerInput);
  }
  t.false(runtime.aggregateAuthorized.called);
  t.deepEqual(
    await service.searchDocsByKeyword('actor', 'workspace', 'body', {
      docIds: [],
    }),
    []
  );
  t.false(runtime.aggregateAuthorized.called);
  const docs = await service.searchDocsByKeyword('actor', 'workspace', 'body', {
    limit: 5,
    docIds: ['doc'],
  });

  t.is(docs[0].docId, 'doc');
  t.is(docs[0].blockId, 'source-block');
  t.is(docs[0].title, 'Fallback title');
  t.is(docs[0].highlight, '<b>body</b>');
  t.deepEqual(docs[0].createdByUser, creator);
  t.deepEqual(docs[0].updatedByUser, updater);
  const request = runtime.aggregateAuthorized.firstCall.args[2];
  t.is(request.options.pagination?.limit, 5);
  t.true(JSON.stringify(request.query).includes('doc'));
  t.true(
    models.doc.findMetas.calledOnceWithExactly(
      [{ workspaceId: 'workspace', docId: 'doc' }],
      {
        select: { title: true },
      }
    )
  );

  runtime.aggregateAuthorized.resolves({
    ok: false,
    errorCode: 'unsupported_query',
  });
  const basicDocs = await service.searchDocsByKeyword(
    'actor',
    'workspace',
    'body',
    { limit: 5, docIds: ['doc'] }
  );
  t.is(basicDocs.length, 1);
  t.is(basicDocs[0].docId, 'doc');
  const basicRequest = runtime.searchAuthorized.firstCall.args[2];
  t.true(basicRequest.options.fields.includes('docId'));
  t.is(basicRequest.options.pagination?.limit, 20);
  t.true(JSON.stringify(basicRequest.query).includes('doc'));
  t.true(JSON.stringify(basicRequest.query).includes('workspace'));
});
