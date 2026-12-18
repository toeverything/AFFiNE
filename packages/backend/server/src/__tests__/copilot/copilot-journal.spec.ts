import { PrismaClient } from '@prisma/client';
import test from 'ava';
import { Doc, encodeStateAsUpdate, Map as YMap } from 'yjs';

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

test('journal search merges legacy dates before filtering by date', async t => {
  await using module = await createModule();
  const db = module.get(PrismaClient);
  const runtime = module.get(BackendRuntimeProvider);
  const root = new Doc();
  const pages = new YMap();
  root.getMap('affine:workspace-properties').set('pageProperties', pages);
  const entries = [
    { id: 'alpha', legacy: '2026-01-01', current: null },
    { id: 'beta', legacy: '2026-01-02', current: '2026-01-04' },
    { id: 'gamma', legacy: '2026-01-03', current: '' },
  ];
  root.getMap('meta').set(
    'pages',
    entries.map(({ id }) => ({ id, title: id }))
  );
  const properties = new Doc();
  for (const { id, legacy, current } of entries) {
    const page = new YMap();
    const system = new YMap();
    const journal = new YMap();
    journal.set('value', legacy);
    system.set('journal', journal);
    page.set('system', system);
    pages.set(id, page);
    properties.getMap(id).set('journal', current);
  }
  const { id: workspaceId } = await module.create(MockWorkspace, {
    snapshot: encodeStateAsUpdate(root),
  });
  const { id: userId } = await module.create(MockUser);
  await module.create(MockWorkspaceUser, { workspaceId, userId });
  await db.snapshot.createMany({
    data: entries.map(({ id }) => ({
      workspaceId,
      id,
      blob: createDocWithMarkdown(id, 'A plain paragraph.', id),
      updatedAt: new Date(),
    })),
  });
  const search = (date?: string) =>
    runtime.searchJournals(workspaceId, userId, 3, date);
  t.deepEqual(await search('2026-01-03'), [
    { docId: 'gamma', journalDate: '2026-01-03' },
  ]);
  await db.snapshot.create({
    data: {
      workspaceId,
      id: `db$${workspaceId}$docProperties`,
      blob: encodeStateAsUpdate(properties),
      updatedAt: new Date(),
    },
  });
  t.deepEqual(await search(), [
    { docId: 'beta', journalDate: '2026-01-04' },
    { docId: 'alpha', journalDate: '2026-01-01' },
  ]);
  t.deepEqual(await search('2026-01-02'), []);
  t.deepEqual(await search('2026-01-03'), []);
});

test.serial(
  'journal search honors logical and storage ID exclusions across lifecycle migration',
  async t => {
    await using module = await createModule();
    const db = module.get(PrismaClient);
    const runtime = module.get(BackendRuntimeProvider);
    const root = new Doc();
    root.getMap('meta').set('pages', [{ id: 'alpha', title: 'alpha' }]);
    root.getMap('spaces').set('alpha', new Doc({ guid: 'storage-alpha' }));
    const properties = new Doc();
    properties.getMap('alpha').set('journal', '2026-01-03');
    const { id: workspaceId } = await module.create(MockWorkspace, {
      snapshot: encodeStateAsUpdate(root),
    });
    const { id: userId } = await module.create(MockUser);
    await module.create(MockWorkspaceUser, { workspaceId, userId });
    await db.snapshot.createMany({
      data: [
        {
          workspaceId,
          id: 'storage-alpha',
          blob: createDocWithMarkdown(
            'storage-alpha',
            'A plain paragraph.',
            'alpha'
          ),
          updatedAt: new Date(),
        },
        {
          workspaceId,
          id: `db$${workspaceId}$docProperties`,
          blob: encodeStateAsUpdate(properties),
          updatedAt: new Date(),
        },
      ],
    });
    const search = (date?: string) =>
      runtime.searchJournals(workspaceId, userId, 1, date);
    const journalDate = '2026-01-03';
    await withLifecycle(db, async setStatus => {
      await setStatus('inactive');
      t.deepEqual(await search(), [{ docId: 'storage-alpha', journalDate }]);
      await db.aiWorkspaceIgnoredDocs.create({
        data: { workspaceId, docId: 'alpha' },
      });
      t.deepEqual(await search(), []);
      await db.aiWorkspaceIgnoredDocs.updateMany({
        where: { workspaceId, docId: 'alpha' },
        data: { docId: 'storage-alpha' },
      });
      t.deepEqual(await search(), []);
      await setStatus('active');
      t.deepEqual(await search(), []);
      t.deepEqual(await search(journalDate), []);
      await db.aiWorkspaceIgnoredDocs.deleteMany({ where: { workspaceId } });
      t.deepEqual(await search(), [{ docId: 'alpha', journalDate }]);
    });
  }
);

async function withLifecycle(
  db: PrismaClient,
  run: (
    setStatus: (status: 'active' | 'inactive') => Promise<number>
  ) => Promise<void>
) {
  const [previous] = await db.$queryRaw<{ status: string }[]>`
    SELECT status FROM storage_reconciliation_checkpoints
    WHERE kind = 'workspace_doc_lifecycle_activation' AND scope = 'global'
  `;
  const setStatus = (status: string) => db.$executeRaw`
    INSERT INTO storage_reconciliation_checkpoints(kind, scope, status)
    VALUES ('workspace_doc_lifecycle_activation', 'global', ${status})
    ON CONFLICT (kind, scope) DO UPDATE SET status = excluded.status
  `;
  try {
    await run(setStatus);
  } finally {
    if (previous) {
      await setStatus(previous.status);
    } else {
      await db.$executeRaw`
        DELETE FROM storage_reconciliation_checkpoints
        WHERE kind = 'workspace_doc_lifecycle_activation' AND scope = 'global'
      `;
    }
  }
}

test.serial(
  'current journal dates override legacy aliases before filtering',
  async t => {
    await using module = await createModule();
    const db = module.get(PrismaClient);
    const runtime = module.get(BackendRuntimeProvider);
    const root = new Doc();
    const pages = new YMap();
    root.getMap('affine:workspace-properties').set('pageProperties', pages);
    const entries = [
      { id: 'zeta', storage: 'alpha', current: '2026-01-04' },
      { id: 'beta', storage: 'theta', current: '2026-01-02' },
      { id: 'gamma', storage: 'delta', current: '' },
    ];
    root.getMap('meta').set(
      'pages',
      entries.map(({ id }) => ({ id, title: id }))
    );
    const props = new Doc();
    for (const { id, storage, current } of entries) {
      root.getMap('spaces').set(id, new Doc({ guid: storage }));
      const page = new YMap();
      page.set('system', { journal: { value: '2026-01-08' } });
      pages.set(id, page);
      props.getMap(storage).set('journal', current);
    }
    const { id: workspaceId } = await module.create(MockWorkspace, {
      snapshot: encodeStateAsUpdate(root),
    });
    const { id: userId } = await module.create(MockUser);
    await module.create(MockWorkspaceUser, { workspaceId, userId });
    await db.snapshot.createMany({
      data: [
        ...entries.map(({ storage }) => ({
          workspaceId,
          id: storage,
          blob: createDocWithMarkdown(storage, 'A plain paragraph.', storage),
          updatedAt: new Date(),
        })),
        {
          workspaceId,
          id: `db$${workspaceId}$docProperties`,
          blob: encodeStateAsUpdate(props),
          updatedAt: new Date(),
        },
      ],
    });
    const search = (date?: string) =>
      runtime.searchJournals(workspaceId, userId, 3, date);
    await withLifecycle(db, async setStatus => {
      for (const mode of ['inactive', 'active'] as const) {
        await setStatus(mode);
        t.deepEqual(await search(), [
          { docId: 'alpha', journalDate: '2026-01-04' },
          { docId: 'theta', journalDate: '2026-01-02' },
        ]);
        t.deepEqual(await search('2026-01-08'), []);
      }
    });
  }
);

test.serial(
  'migrated journals can use current properties when the root is corrupt',
  async t => {
    await using module = await createModule();
    const db = module.get(PrismaClient);
    const runtime = module.get(BackendRuntimeProvider);
    const { id: workspaceId } = await module.create(MockWorkspace, {
      snapshot: Buffer.from([255]),
    });
    const { id: userId } = await module.create(MockUser);
    await module.create(MockWorkspaceUser, { workspaceId, userId });
    const props = new Doc();
    props.getMap('alpha').set('journal', '2026-01-03');
    await db.snapshot.createMany({
      data: [
        {
          workspaceId,
          id: 'alpha',
          blob: createDocWithMarkdown('alpha', 'A plain paragraph.', 'alpha'),
          updatedAt: new Date(),
        },
        {
          workspaceId,
          id: `db$${workspaceId}$docProperties`,
          blob: encodeStateAsUpdate(props),
          updatedAt: new Date(),
        },
      ],
    });
    const search = () => runtime.searchJournals(workspaceId, userId, 1);
    await withLifecycle(db, async setStatus => {
      await setStatus('inactive');
      await t.throwsAsync(search());
      await setStatus('active');
      t.deepEqual(await search(), [
        { docId: 'alpha', journalDate: '2026-01-03' },
      ]);
      // The unreadable root may hold aliases required to enforce an exclusion.
      await db.aiWorkspaceIgnoredDocs.create({
        data: { workspaceId, docId: 'storage-alpha' },
      });
      await t.throwsAsync(search());
    });
  }
);
