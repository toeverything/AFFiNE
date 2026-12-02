import { EmbedIframeBlockModel } from '@blocksuite/affine-model';
import { BlockSchemaIdentifier, Slice } from '@blocksuite/store';
import { TestWorkspace } from '@blocksuite/store/test';
import { describe, expect, test } from 'vitest';

import { AffineSchemas } from '../schemas.js';
import { createJob } from './utils/create-job.js';
import { getProvider } from './utils/get-provider.js';
import { testStoreExtensions } from './utils/store.js';

function createNoteDoc(collection: TestWorkspace, id: string) {
  const store = collection.createDoc(id).getStore({ id });
  store.load();
  const rootId = store.addBlock('affine:page');
  const noteId = store.addBlock('affine:note', {}, rootId);
  return { store, rootId, noteId };
}

describe('AffineSchemas', () => {
  test('contains every block schema registered in the store', () => {
    const registered = [...getProvider().getAll(BlockSchemaIdentifier).keys()];
    const flavours = AffineSchemas.map(schema => schema.model.flavour);

    expect(flavours.sort()).toEqual(registered.sort());
  });

  test('copies an embed iframe block to another doc', async () => {
    const collection = new TestWorkspace();
    collection.storeExtensions = testStoreExtensions;
    collection.meta.initialize();
    const source = createNoteDoc(collection, 'source');
    const target = createNoteDoc(collection, 'target');
    const url = 'https://open.spotify.com/track/0TK2YIli7K1leLovkQiNik';
    source.store.addBlock('affine:embed-iframe', { url }, source.noteId);

    const job = createJob();
    const snapshot = job.sliceToSnapshot(
      Slice.fromModels(source.store, [...source.store.root!.children])
    );
    expect(snapshot).toBeDefined();
    await job.snapshotToSlice(snapshot!, target.store, target.rootId);

    const [copied] = target.store.getModelsByFlavour('affine:embed-iframe');
    expect(copied).toBeInstanceOf(EmbedIframeBlockModel);
    expect((copied as EmbedIframeBlockModel).props.url).toBe(url);
  });
});
