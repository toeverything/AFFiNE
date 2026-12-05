import { PrismaClient } from '@prisma/client';
import test from 'ava';
import { Doc, encodeStateAsUpdate } from 'yjs';

import { BackendRuntimeProvider } from '../../core/backend-runtime';
import { createDocWithMarkdown } from '../../native';
import { createModule } from '../create-module';
import { MockUser, MockWorkspace, MockWorkspaceUser } from '../mocks';

test('latest journal uses calendar dates within the active readable scope', async t => {
  await using module = await createModule();
  const db = module.get(PrismaClient);
  const runtime = module.get(BackendRuntimeProvider);
  const pages = [
    { id: 'alpha', journal: '2025-03-01', edit: '2025-04-04' },
    { id: 'beta', journal: '2025-03-02', edit: '2025-04-01' },
    { id: 'gamma', journal: '2025-03-03', edit: '2025-04-02' },
    { id: 'delta', journal: '2025-03-04', edit: '2025-04-03' },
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
  const latest = (ids?: string[]) =>
    runtime.latestJournal(workspaceId, userId, ids);
  t.deepEqual(await latest(), { docId: 'beta', journalDate: '2025-03-02' });
  t.deepEqual(await latest(['alpha', 'gamma', 'delta']), {
    docId: 'alpha',
    journalDate: '2025-03-01',
  });
  t.is(await latest(['gamma', 'delta']), null);
  await db.aiWorkspaceIgnoredDocs.create({
    data: { workspaceId, docId: 'beta' },
  });
  t.deepEqual(await latest(), { docId: 'alpha', journalDate: '2025-03-01' });
  t.is(await latest(['beta']), null);
});
