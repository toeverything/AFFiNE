import { randomUUID } from 'node:crypto';

import { PrismaClient } from '@prisma/client';
import test from 'ava';

import { createModule } from '../../__tests__/create-module';
import { Mockers } from '../../__tests__/mocks';
import { Models } from '../index';

const module = await createModule({});

const models = module.get(Models);
const owner = await module.create(Mockers.User);

test.after.always(async () => {
  await module.close();
});

test('finds missing summaries across the requested workspaces in cursor order', async t => {
  const db = module.get(PrismaClient);
  const [first, second, outside] = await Promise.all(
    Array.from({ length: 3 }, () => module.create(Mockers.Workspace, { owner }))
  );
  const ids = [first.id, second.id].sort((a, b) => a.localeCompare(b));
  const wanted = ids.map(workspaceId => ({
    workspaceId,
    docId: randomUUID(),
    lifecycleChangedAt: null,
  }));
  await db.workspaceDoc.createMany({
    data: [
      ...wanted,
      { workspaceId: first.id, docId: first.id },
      { workspaceId: outside.id, docId: randomUUID() },
      { workspaceId: first.id, docId: randomUUID(), summary: 'Present' },
      { workspaceId: first.id, docId: randomUUID(), lifecycleState: 'trashed' },
      {
        workspaceId: second.id,
        docId: randomUUID(),
        lifecycleState: 'deleted',
      },
    ],
  });
  t.deepEqual(await models.doc.findEmptySummaryDocs(ids), wanted);
});

test('only fills summaries for documents still eligible under the lock', async t => {
  const db = module.get(PrismaClient);
  const workspace = await module.create(Mockers.Workspace, { owner });
  const recovered = { title: 'Recovered title', summary: 'Recovered summary' };
  const cases = [
    {},
    { summary: 'Concurrent summary' },
    { lifecycleState: 'trashed' },
    { lifecycleState: 'deleted' },
    { lifecycleChangedAt: new Date('2026-01-01') },
  ] as const;
  const candidate = () => ({
    workspaceId: workspace.id,
    docId: randomUUID(),
    lifecycleChangedAt: null,
  });
  for (const [index, change] of cases.entries()) {
    const doc = candidate();
    const where = {
      workspaceId_docId: { workspaceId: doc.workspaceId, docId: doc.docId },
    };
    await db.workspaceDoc.create({ data: doc });
    t.deepEqual(await models.doc.findEmptySummaryDocs([workspace.id]), [doc]);
    if (index > 0) await db.workspaceDoc.update({ where, data: change });
    t.is(await models.doc.fillEmptySummary(doc, recovered), index === 0);
    const actual = await db.workspaceDoc.findUniqueOrThrow({ where });
    t.is(
      actual.summary,
      index === 0
        ? recovered.summary
        : 'summary' in change
          ? change.summary
          : null
    );
    t.is(
      actual.lifecycleState,
      'lifecycleState' in change ? change.lifecycleState : null
    );
  }
  t.false(await models.doc.fillEmptySummary(candidate(), recovered));
});
