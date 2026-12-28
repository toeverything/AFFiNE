import test from 'ava';
import { Doc as YDoc, encodeStateAsUpdate } from 'yjs';

import { WorkspaceSyncUnavailable } from '../../../base/error';
import { WorkspaceLifecycleMigration } from '../workspace-lifecycle';

test('migrate handles 200,000 root pages without stack overflow and preserves rootStatus', async t => {
  const count = 200_000;
  const doc = new YDoc();
  const pages = Array.from({ length: count }, (_, i) => ({
    id: `doc-${i}`,
    trash: i % 10 === 0,
  }));
  doc.getMap('meta').set('pages', pages);
  const rootBin = Buffer.from(encodeStateAsUpdate(doc));

  let migratedInput:
    | {
        workspaceId: string;
        sourceRevision: string;
        rootStatus: string;
        docs: { docId: string; trashed: boolean }[];
      }
    | undefined;

  const migration = new WorkspaceLifecycleMigration({
    async listWorkspaceLifecycleMigrationCandidatesV1() {
      return [];
    },
    async prepareWorkspaceLifecycleMigrationV1() {
      return {
        completed: false,
        revision: 'rev-200k',
        rootStatus: 'present',
        bin: rootBin,
      } as any;
    },
    async migrateWorkspaceLifecycleV1(input) {
      migratedInput = input as any;
      return true;
    },
  });

  await migration.ensure('ws-200k');

  t.truthy(migratedInput);
  t.is(migratedInput!.rootStatus, 'present');
  t.is(migratedInput!.docs.length, count);
  t.deepEqual(migratedInput!.docs[0], { docId: 'doc-0', trashed: true });
  t.deepEqual(migratedInput!.docs[1], { docId: 'doc-1', trashed: false });
  t.deepEqual(migratedInput!.docs[count - 1], {
    docId: `doc-${count - 1}`,
    trashed: false,
  });
});

test('migrate quarantines the resource-limited root revision and retries an edited root', async t => {
  const doc = new YDoc();
  doc.getMap('meta').set('name', 'Budget Test Workspace');
  doc.getMap('meta').set('pages', [
    { id: 'doc-trashed', trash: true },
    { id: 'doc-active', trash: false },
  ]);
  const rootBin = Buffer.from(encodeStateAsUpdate(doc));

  let migrateCalls = 0;
  let quarantined = false;
  let rootRevision = '1000';
  let migratedInput:
    | {
        workspaceId: string;
        sourceRevision: string;
        rootStatus: string;
        docs: { docId: string; trashed: boolean }[];
      }
    | undefined;

  const runtime = {
    async listWorkspaceLifecycleMigrationCandidatesV1() {
      return [];
    },
    async prepareWorkspaceLifecycleMigrationV1() {
      return {
        completed: false,
        revision: 'rev-budget',
        rootRevision,
        rootStatus: quarantined ? 'quarantined' : 'present',
        bin: quarantined ? undefined : rootBin,
      } as any;
    },
    async migrateWorkspaceLifecycleV1(input: any) {
      migrateCalls += 1;
      migratedInput = input;
      quarantined = input.rootStatus === 'resource_limit';
      return true;
    },
  };

  const constrained = new WorkspaceLifecycleMigration(runtime, {
    maxStructs: 1,
  });
  await t.throwsAsync(() => constrained.ensure('ws-budget'), {
    instanceOf: WorkspaceSyncUnavailable,
  });
  t.is(migrateCalls, 1);
  t.deepEqual(migratedInput, {
    workspaceId: 'ws-budget',
    sourceRevision: rootRevision,
    rootStatus: 'resource_limit',
    docs: [],
  });

  const defaultBudget = new WorkspaceLifecycleMigration(runtime);
  await t.throwsAsync(() => defaultBudget.ensure('ws-budget'), {
    instanceOf: WorkspaceSyncUnavailable,
  });
  t.is(migrateCalls, 1);
  rootRevision = '2000';
  quarantined = false;
  await defaultBudget.ensure('ws-budget');
  t.is(migrateCalls, 2);
  t.truthy(migratedInput);
  t.is(migratedInput!.sourceRevision, 'rev-budget');
  t.is(migratedInput!.rootStatus, 'present');
  t.deepEqual(migratedInput!.docs, [
    { docId: 'doc-trashed', trashed: true },
    { docId: 'doc-active', trashed: false },
  ]);
});

test('migrate still degrades corrupt binary to invalid_metadata with empty docs', async t => {
  let migratedInput:
    | {
        workspaceId: string;
        sourceRevision: string;
        rootStatus: string;
        docs: { docId: string; trashed: boolean }[];
      }
    | undefined;

  const migration = new WorkspaceLifecycleMigration({
    async listWorkspaceLifecycleMigrationCandidatesV1() {
      return [];
    },
    async prepareWorkspaceLifecycleMigrationV1() {
      return {
        completed: false,
        revision: 'rev-corrupt',
        rootStatus: 'present',
        bin: Buffer.from([255]),
      } as any;
    },
    async migrateWorkspaceLifecycleV1(input) {
      migratedInput = input as any;
      return true;
    },
  });

  await migration.ensure('ws-corrupt');
  t.truthy(migratedInput);
  t.is(migratedInput!.rootStatus, 'invalid_metadata');
  t.deepEqual(migratedInput!.docs, []);
});

test('ensure fast path skips migration transaction when active and completed, validates protocol, and falls back with coalescing', async t => {
  let status = { active: true, completed: true };
  let statusCalls = 0;
  let prepareCalls = 0;
  let migrateCalls = 0;
  let gate: ReturnType<typeof Promise.withResolvers<void>> | undefined;

  const migration = new WorkspaceLifecycleMigration({
    async getWorkspaceLifecycleStatusV1() {
      statusCalls += 1;
      return status;
    },
    async listWorkspaceLifecycleMigrationCandidatesV1() {
      return [];
    },
    async prepareWorkspaceLifecycleMigrationV1() {
      prepareCalls += 1;
      if (gate) await gate.promise;
      return {
        completed: false,
        revision: 'rev-1',
        rootStatus: 'absent',
      } as any;
    },
    async migrateWorkspaceLifecycleV1() {
      migrateCalls += 1;
      status = { active: true, completed: true };
      return true;
    },
  });

  // Steady-state active + completed: single status check, 0 prepare/migrate calls.
  await migration.ensure('ws-1', 2);
  await migration.ensure('ws-1');
  t.is(statusCalls, 2);
  t.is(prepareCalls, 0);
  t.is(migrateCalls, 0);

  // Protocol mismatch throws WorkspaceSyncUnavailable without prepare.
  await t.throwsAsync(() => migration.ensure('ws-1', 1), {
    instanceOf: WorkspaceSyncUnavailable,
  });
  t.is(prepareCalls, 0);

  // Deactivated (e.g. checkpoint deleted): protocol 1 succeeds without prepare, protocol 2 throws.
  status = { active: false, completed: false };
  await migration.ensure('ws-1', 1);
  await migration.ensure('ws-1');
  await t.throwsAsync(() => migration.ensure('ws-1', 2), {
    instanceOf: WorkspaceSyncUnavailable,
  });
  t.is(prepareCalls, 0);

  // Active + unmigrated: falls back to migration and coalesces concurrent callers.
  status = { active: true, completed: false };
  gate = Promise.withResolvers<void>();
  const first = migration.ensure('ws-1', 2);
  const second = migration.ensure('ws-1', 2);
  await Promise.resolve();
  gate.resolve();
  await Promise.all([first, second]);
  t.is(prepareCalls, 1);
  t.is(migrateCalls, 1);
});
