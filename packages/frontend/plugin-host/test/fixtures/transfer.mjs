import {
  removeBlockData,
  snapshotMiddleware,
} from '@affine/plugin-host/snapshot';
import {
  BlockSchemaExtension,
  defineBlockSchema,
  Slice,
  transferHooks,
  Transformer,
} from '@blocksuite/store';
import { TestWorkspace } from '@blocksuite/store/test';
import * as Y from 'yjs';

import { WorkspaceBinding } from '../../src/workspace';

window.test = async () => {
  const workspace = new TestWorkspace({ id: 'matrix' });
  workspace.meta.initialize();
  const extensions = ['root', 'content'].map(role =>
    BlockSchemaExtension(
      defineBlockSchema({
        flavour: role === 'root' ? 'affine:page' : 'example:paragraph',
        props: () => ({}),
        metadata: { version: 1, role },
      })
    )
  );
  const create = id => workspace.createDoc(id).getStore({ extensions });
  const source = create('source');
  source.load();
  const parent = source.addBlock('affine:page');
  const id = source.addBlock('example:paragraph', {}, parent);
  const ns = 'ext:org.example.widget';
  source.spaceDoc.getMap(ns).set(id, new Y.Map([['answer', 42]]));
  const tx = () =>
    new Transformer({
      schema: source.schema,
      blobCRUD: workspace.blobSync,
      docCRUD: {
        create,
        get: id => workspace.getDoc(id)?.getStore({ extensions }),
        delete: id => workspace.removeDoc(id),
      },
      middlewares: [snapshotMiddleware()],
    });
  const snapshot = JSON.parse(JSON.stringify(tx().docToSnapshot(source)));
  snapshot.meta.id = 'dest';
  snapshot.blocks.children[0].id = 'imported';
  const dest = await tx().snapshotToDoc(snapshot);
  const imported = dest.spaceDoc.getMap(ns).get('imported')?.get('answer');
  const slice = Slice.fromModels(source, [source.getModelById(id)]);
  const cut = JSON.parse(JSON.stringify(tx().sliceToSnapshot(slice)));
  cut.content[0].id = 'pasted';
  const binding = new WorkspaceBinding();
  const detach = binding.attach(source.spaceDoc, source.history.undoManager);
  const late = 'ext:org.example.late';
  cut.content[0].pluginData[late] = { score: 7 };
  await tx().snapshotToSlice(cut, source, parent);
  const data = source.spaceDoc.getMap(ns);
  const pasted = data.get('pasted')?.get('answer');
  transferHooks.beforeDelete.add(removeBlockData);
  source.captureSync();
  const updates = [];
  source.spaceDoc.on('update', () => updates.push(1));
  source.deleteBlock(source.getModelById('pasted'));
  const deleted =
    !data.has('pasted') && !source.spaceDoc.getMap(late).has('pasted');
  const count = updates.length;
  source.undo();
  const restored = source.spaceDoc.getMap(late).get('pasted')?.get('score');
  detach();
  return {
    imported,
    pasted,
    deleted,
    restored,
    original: data.get(id).get('answer'),
    updates: count,
  };
};
