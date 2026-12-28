import {
  deleteWorkspaceMutation,
  indexerAggregateQuery,
  SearchQueryType,
  SearchTable,
} from '@affine/graphql';
import { PrismaClient } from '@prisma/client';

import { BackendRuntimeProvider } from '../../../core/backend-runtime';
import { ServerService } from '../../../core/config';
import { createDocWithMarkdown } from '../../../native';
import { Mockers } from '../../mocks';
import {
  addDocumentToRoot,
  app,
  e2e,
  reconcileSearchProjection,
} from '../test';

const indexer = (await app.get(ServerService).getEffectiveAdminConfig())
  .indexer;
const elasticsearchEnabled =
  indexer?.enabled && indexer.provider?.type === 'elasticsearch';
if (process.env.AFFINE_REQUIRE_ELASTICSEARCH === '1') {
  e2e('uses Elasticsearch for remote provider tests', t => {
    if (!elasticsearchEnabled) {
      t.fail('The remote provider tests require the Elasticsearch provider');
    } else {
      t.pass();
    }
  });
}
const remoteE2e = elasticsearchEnabled ? e2e.serial : e2e.skip;

async function indexDocument(
  workspaceId: string,
  user: { id: string },
  docId: string,
  markdown: string
) {
  await app.create(Mockers.DocMeta, { workspaceId, docId });
  await addDocumentToRoot(workspaceId, docId);
  await app.create(Mockers.DocSnapshot, {
    workspaceId,
    docId,
    user,
    blob: createDocWithMarkdown(docId, markdown, docId),
  });
  await reconcileSearchProjection();
}

remoteE2e(
  'aggregates remote documents and removes workspace projections after deletion',
  async t => {
    const owner = await app.signup();
    const workspace = await app.create(Mockers.Workspace, {
      owner,
      snapshot: true,
    });
    const suffix = Date.now();
    for (const index of [0, 1, 2]) {
      await indexDocument(
        workspace.id,
        owner,
        `remote-aggregate-${suffix}-${index}`,
        `remote aggregate marker ${index}`
      );
    }

    const result = await app.gql({
      query: indexerAggregateQuery,
      variables: {
        id: workspace.id,
        input: {
          table: SearchTable.block,
          query: {
            type: SearchQueryType.match,
            field: 'content',
            match: 'remote aggregate marker',
          },
          field: 'docId',
          options: {
            pagination: { limit: 2, skip: 0 },
            hits: {
              pagination: { limit: 1, skip: 0 },
              fields: ['docId', 'blockId'],
            },
          },
        },
      },
    });

    t.is(result.workspace.aggregate.buckets.length, 2);
    t.is(result.workspace.aggregate.pagination.count, 2);
    t.true(result.workspace.aggregate.pagination.hasMore);

    const [generation] = await app.get(PrismaClient).$queryRaw<
      { manifest: Record<string, string> }[]
    >`SELECT manifest FROM search_projection.generations WHERE state = 'active'`;
    const provider = indexer!.provider!;
    const countWorkspaceRows = async () => {
      return await Promise.all(
        ['doc', 'block'].map(async table => {
          const response = await fetch(
            new URL(
              `${generation.manifest[table]}/_count`,
              `${provider.endpoint}/`
            ),
            {
              method: 'POST',
              headers: {
                'Content-Type': 'application/json',
                ...(provider.apiKey
                  ? { Authorization: `ApiKey ${provider.apiKey}` }
                  : provider.username
                    ? {
                        Authorization: `Basic ${Buffer.from(
                          `${provider.username}:${provider.password}`
                        ).toString('base64')}`,
                      }
                    : {}),
              },
              body: JSON.stringify({
                query: { term: { workspace_id: workspace.id } },
              }),
            }
          );
          t.is(response.status, 200);
          const body = (await response.json()) as { count: number };
          return body.count;
        })
      );
    };
    t.true((await countWorkspaceRows()).every(count => count > 0));
    await app.gql({
      query: deleteWorkspaceMutation,
      variables: { id: workspace.id },
    });
    const runtime = app.get(BackendRuntimeProvider);
    const db = app.get(PrismaClient);
    let projectionRemoved = false;
    for (let attempt = 0; attempt < 50; attempt++) {
      // Advance this workspace's quiet period so the test can verify final cleanup.
      await db.$executeRaw`
        UPDATE search_projection.workspace_states SET available_at = now()
        WHERE workspace_id = ${workspace.id}
          AND progress @> '{"kind":"deleted","quiet":true}'::jsonb
      `;
      await runtime.reconcileSearchProjection(1000);
      const [state] = await db.$queryRaw<{ pending: boolean }[]>`
        SELECT EXISTS (
          SELECT 1 FROM search_projection.workspace_states
          WHERE workspace_id = ${workspace.id}
        ) AS pending
      `;
      if (!state.pending) {
        projectionRemoved = true;
        break;
      }
    }
    t.true(projectionRemoved);
    t.deepEqual(await countWorkspaceRows(), [0, 0]);
  }
);
