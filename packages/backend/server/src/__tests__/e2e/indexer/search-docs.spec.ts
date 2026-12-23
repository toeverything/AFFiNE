import { indexerSearchDocsQuery } from '@affine/graphql';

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

const enabled = app.get(BackendRuntimeProvider).searchEnabled();
if (process.env.AFFINE_REQUIRE_ELASTICSEARCH === '1') {
  e2e('uses Elasticsearch for document search', async t => {
    const { indexer } = await app.get(ServerService).getEffectiveAdminConfig();
    if (!enabled || indexer?.provider?.type !== 'elasticsearch') {
      t.fail(
        'The Elasticsearch document search tests require the Elasticsearch provider'
      );
    } else {
      t.pass();
    }
  });
}
const indexerE2e = enabled ? e2e.serial : e2e.skip;

indexerE2e('should search docs by keyword', async t => {
  const owner = await app.signup();
  const workspace = await app.create(Mockers.Workspace, {
    owner,
    snapshot: true,
  });
  for (const docId of ['doc-0', 'doc-1', 'doc-2']) {
    await app.create(Mockers.DocMeta, { workspaceId: workspace.id, docId });
    await addDocumentToRoot(workspace.id, docId);
    await app.create(Mockers.DocSnapshot, {
      workspaceId: workspace.id,
      docId,
      user: owner,
      blob: createDocWithMarkdown(docId, `${docId} hello`, docId),
    });
    await reconcileSearchProjection();
  }

  const search = app.gql({
    query: indexerSearchDocsQuery,
    variables: { id: workspace.id, input: { keyword: 'hello', limit: 2 } },
  });
  const result = await search;
  t.is(result.workspace.searchDocs.length, 2);
  t.true(result.workspace.searchDocs.every(doc => doc.highlight.length > 0));
});

indexerE2e(
  'should search docs by keyword failed when workspace is no permission',
  async t => {
    const owner = await app.signup();
    const workspace = await app.create(Mockers.Workspace, {
      owner,
      snapshot: true,
    });
    await app.signup();
    await t.throwsAsync(
      app.gql({
        query: indexerSearchDocsQuery,
        variables: { id: workspace.id, input: { keyword: 'hello' } },
      }),
      { message: /You do not have permission to access Space/ }
    );
  }
);
