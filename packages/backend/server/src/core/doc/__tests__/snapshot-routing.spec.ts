import test from 'ava';
import Sinon from 'sinon';

import type { Models } from '../../../models';
import { DocEventsListener } from '../event';
import type { DocReader } from '../reader';

for (const [docId, target] of [
  ['db$ws-1$docProperties', 'none'],
  ['userdata$user-1$ws-1$settings', 'none'],
  ['db$unknown', 'none'],
  ['userdata$unknown', 'none'],
  ['ws-1', 'workspace'],
  ['page-1', 'doc'],
  ['page$1', 'doc'],
] as const) {
  test(`snapshot invalidates cache and routes ${docId} to ${target}`, async t => {
    const workspaceId = 'ws-1';
    const blob = Buffer.from([0]);
    const pageContent = { title: 'Page', summary: 'Example summary' };
    const workspaceContent = { name: 'Workspace' };
    const invalidate = Sinon.stub().resolves();
    const parseDoc = Sinon.stub().returns(pageContent);
    const parseWorkspace = Sinon.stub().returns(workspaceContent);
    const get = Sinon.stub().resolves({ id: workspaceId });
    const upsertMeta = Sinon.stub().resolves();
    const update = Sinon.stub().resolves();
    const listener = new DocEventsListener(
      {
        markDocContentCacheStale: invalidate,
        parseDocContent: parseDoc,
        parseWorkspaceContent: parseWorkspace,
      } as unknown as DocReader,
      {
        workspace: { get, update },
        doc: { upsertMeta },
      } as unknown as Models
    );

    await listener.markDocContentCacheStale({ workspaceId, docId, blob });

    t.deepEqual(invalidate.args, [[workspaceId, docId]]);
    t.deepEqual(get.args, target === 'none' ? [] : [[workspaceId]]);
    t.deepEqual(parseDoc.args, target === 'doc' ? [[blob]] : []);
    t.deepEqual(
      upsertMeta.args,
      target === 'doc' ? [[workspaceId, docId, pageContent]] : []
    );
    t.deepEqual(parseWorkspace.args, target === 'workspace' ? [[blob]] : []);
    t.deepEqual(
      update.args,
      target === 'workspace' ? [[workspaceId, workspaceContent]] : []
    );
    if (get.called) t.true(invalidate.calledBefore(get));
  });
}
