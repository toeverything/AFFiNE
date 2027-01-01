import type {
  ConnectorElementModel,
  FrameBlockModel,
  GroupElementModel,
} from '@blocksuite/affine/model';
import { replaceIdMiddleware } from '@blocksuite/affine/shared/adapters';
import { Slice, Text } from '@blocksuite/store';
import { beforeEach, expect, test } from 'vitest';
import * as Y from 'yjs';

import { wait } from '../utils/common.js';
import { addNote, getDocRootBlock, getSurface } from '../utils/edgeless.js';
import { setupEditor } from '../utils/setup.js';

beforeEach(async () => {
  const cleanup = await setupEditor('edgeless');

  return cleanup;
});

test('connectors, groups and frames keep their notes in a duplicated doc', async () => {
  const { crud, surface } = getDocRootBlock(doc, editor, 'edgeless').service;
  const noteA = addNote(doc, { xywh: '[0,0,400,100]' });
  const noteB = addNote(doc, { xywh: '[600,0,400,100]' });
  const noteC = addNote(doc, { xywh: '[1200,0,400,100]' });
  crud.addElement('connector', {
    source: { id: noteA },
    target: { id: noteC },
  });
  const children = new Y.Map<boolean>();
  children.set(noteA, true);
  children.set(noteB, true);
  crud.addElement('group', { children });
  doc.addBlock(
    'affine:frame',
    { xywh: '[1100,-100,600,300]', childElementIds: { [noteC]: true } },
    surface.id
  );

  const copy = collection.createDoc('copy').getStore();
  copy.load(() => {
    copy.addBlock('affine:page', { title: new Text() });
  });
  const transformer = copy.getTransformer([
    replaceIdMiddleware(collection.idGenerator),
  ]);
  const snapshot = transformer.sliceToSnapshot(
    Slice.fromModels(doc, doc.root!.children)
  );
  await transformer.snapshotToSlice(snapshot!, copy, copy.root!.id);
  editor.doc = copy;
  await wait();

  const [copyA, copyB, copyC] = copy
    .getModelsByFlavour('affine:note')
    .map(note => note.id);
  const surfaceCopy = getSurface(copy, editor).model;
  const [connector] = surfaceCopy.getElementsByType(
    'connector'
  ) as ConnectorElementModel[];
  const [group] = surfaceCopy.getElementsByType('group') as GroupElementModel[];
  const [frame] = copy.getModelsByFlavour('affine:frame') as FrameBlockModel[];

  expect(connector.source.id).toBe(copyA);
  expect(connector.target.id).toBe(copyC);
  expect(connector.path.length).toBeGreaterThan(0);
  expect(group.childIds).toEqual([copyA, copyB]);
  expect(frame.childIds).toEqual([copyC]);
});
