import { dedentBlock, indentBlock } from '@blocksuite/affine-block-note';
import {
  type ListBlockModel,
  ListBlockSchemaExtension,
  NoteBlockSchemaExtension,
  ParagraphBlockSchemaExtension,
  RootBlockSchemaExtension,
} from '@blocksuite/affine-model';
import type { BlockStdScope } from '@blocksuite/std';
import { type Store, Text } from '@blocksuite/store';
import {
  createAutoIncrementIdGenerator,
  TestWorkspace,
} from '@blocksuite/store/test';
import { describe, expect, test } from 'vitest';

const extensions = [
  RootBlockSchemaExtension,
  NoteBlockSchemaExtension,
  ParagraphBlockSchemaExtension,
  ListBlockSchemaExtension,
];

function createStore(): Store {
  const collection = new TestWorkspace({
    id: 'test-collection',
    idGenerator: createAutoIncrementIdGenerator(),
  });
  collection.meta.initialize();
  const doc = collection.createDoc('doc0');
  doc.load();
  return doc.getStore({ extensions });
}

function addNumbered(
  store: Store,
  parent: string,
  text: string,
  order: number
) {
  return store.addBlock(
    'affine:list',
    { type: 'numbered', order, text: new Text(text) },
    parent
  );
}

function orderOf(store: Store, id: string) {
  const model = store.getBlock(id)?.model as ListBlockModel | undefined;
  return model?.props.order;
}

function run(
  command: typeof indentBlock | typeof dedentBlock,
  store: Store,
  blockId: string
) {
  command(
    { std: { store } as unknown as BlockStdScope, blockId, stopCapture: false },
    () => {}
  );
}

describe('note indent and dedent keep numbered list order', () => {
  test('indent restarts the moved item and renumbers the items after it', () => {
    const store = createStore();
    const root = store.addBlock('affine:page');
    const note = store.addBlock('affine:note', {}, root);
    const one = addNumbered(store, note, 'One', 1);
    const two = addNumbered(store, note, 'Two', 2);
    const three = addNumbered(store, note, 'Three', 3);

    run(indentBlock, store, two);

    expect(store.getParent(two)?.id).toBe(one);
    expect(orderOf(store, two)).toBe(1);
    expect(orderOf(store, three)).toBe(2);
  });

  test('dedent continues the outer list and restarts the adopted siblings', () => {
    const store = createStore();
    const root = store.addBlock('affine:page');
    const note = store.addBlock('affine:note', {}, root);
    const one = addNumbered(store, note, 'One', 1);
    addNumbered(store, one, 'A', 1);
    const b = addNumbered(store, one, 'B', 2);
    const c = addNumbered(store, one, 'C', 3);

    run(dedentBlock, store, b);

    expect(store.getParent(b)?.id).toBe(note);
    expect(orderOf(store, b)).toBe(2);
    expect(store.getParent(c)?.id).toBe(b);
    expect(orderOf(store, c)).toBe(1);
  });
});
