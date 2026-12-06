import { PrismaClient } from '@prisma/client';
import test from 'ava';
import { Doc, encodeStateAsUpdate } from 'yjs';

import { BackendRuntimeProvider } from '../../core/backend-runtime';
import { createDocWithMarkdown } from '../../native';
import { createJournalSearchTool } from '../../plugins/copilot/tools';
import { createModule } from '../create-module';
import { MockUser, MockWorkspace, MockWorkspaceUser } from '../mocks';

test('journal search filters and orders active readable entries by calendar date', async t => {
  await using module = await createModule();
  const db = module.get(PrismaClient);
  const runtime = module.get(BackendRuntimeProvider);
  const pages = [
    { id: 'alpha', journal: '2026-01-03', edit: '2026-04-04' },
    { id: 'beta', journal: '2026-01-06', edit: '2026-04-01' },
    { id: 'epsilon', journal: '2026-01-04', edit: '2026-04-02' },
    { id: 'zeta', journal: '2026-01-02', edit: '2026-04-05' },
    { id: 'theta', journal: '2026-01-02', edit: '2026-04-06' },
    { id: 'gamma', journal: '2026-01-07', edit: '2026-04-02' },
    { id: 'delta', journal: '2026-01-08', edit: '2026-04-03' },
  ];
  const root = new Doc();
  root.getMap('meta').set(
    'pages',
    pages.map(({ id }) => ({ id, title: id, trash: id === 'delta' }))
  );
  const { id: workspaceId } = await module.create(MockWorkspace, {
    snapshot: encodeStateAsUpdate(root),
  });
  const { id: userId } = await module.create(MockUser);
  await module.create(MockWorkspaceUser, { workspaceId, userId });
  const properties = new Doc();
  for (const { id, journal, edit } of pages) {
    const record = properties.getMap(id);
    record.set('id', id);
    record.set('journal', journal);
    await db.snapshot.create({
      data: {
        workspaceId,
        id,
        blob: createDocWithMarkdown(id, 'A plain paragraph.', id),
        updatedAt: new Date(edit),
      },
    });
    await db.docAccessPolicy.create({
      data: {
        workspaceId,
        docId: id,
        memberDefaultRole: id === 'gamma' ? 'none' : 'reader',
      },
    });
  }
  await db.snapshot.create({
    data: {
      workspaceId,
      id: `db$${workspaceId}$docProperties`,
      blob: encodeStateAsUpdate(properties),
      updatedAt: new Date(),
    },
  });
  const search = (limit = 1, date?: string, ids?: string[]) =>
    runtime.searchJournals(workspaceId, userId, limit, date, ids);
  const beta = { docId: 'beta', journalDate: '2026-01-06' };
  const epsilon = { docId: 'epsilon', journalDate: '2026-01-04' };
  const alpha = { docId: 'alpha', journalDate: '2026-01-03' };
  const selected = createJournalSearchTool(
    runtime,
    { workspace: workspaceId, user: userId },
    { mode: 'selected', allowedDocIds: ['alpha', 'epsilon', 'gamma', 'delta'] }
  );
  t.deepEqual(await selected.execute!({}, {}), {
    hits: [
      {
        doc_id: 'epsilon',
        journal_date: '2026-01-04',
        source: {
          type: 'document',
          workspace_id: workspaceId,
          doc_id: 'epsilon',
          title: '',
        },
      },
    ],
  });
  t.deepEqual(await search(), [beta]);
  t.deepEqual(await search(3), [beta, epsilon, alpha]);
  t.deepEqual(await search(1, '2026-01-03'), [alpha]);
  t.deepEqual(await search(2, '2026-01-02'), [
    { docId: 'theta', journalDate: '2026-01-02' },
    { docId: 'zeta', journalDate: '2026-01-02' },
  ]);
  t.deepEqual(await search(1, '2026-01-05'), []);
  t.deepEqual(await search(3, undefined, ['alpha', 'gamma', 'delta']), [alpha]);
  t.deepEqual(await search(3, undefined, []), []);
  await t.throwsAsync(search(21));
  await t.throwsAsync(search(0));
  await t.throwsAsync(search(1, '2026-02-30'));
  await db.aiWorkspaceIgnoredDocs.create({
    data: { workspaceId, docId: 'beta' },
  });
  t.deepEqual(await search(), [epsilon]);
  t.deepEqual(await search(1, beta.journalDate), []);
});
