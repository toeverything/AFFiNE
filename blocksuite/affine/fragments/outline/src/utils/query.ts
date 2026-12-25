import {
  NoteBlockModel,
  NoteDisplayMode,
  ParagraphBlockModel,
  RootBlockModel,
} from '@blocksuite/affine-model';
import { matchModels } from '@blocksuite/affine-shared/utils';
import type { BlockModel, Store } from '@blocksuite/store';

import { headingKeys } from '../config.js';

export function getNotesFromStore(
  store: Store,
  modes: NoteDisplayMode[] = [
    NoteDisplayMode.DocAndEdgeless,
    NoteDisplayMode.DocOnly,
    NoteDisplayMode.EdgelessOnly,
  ]
) {
  const rootModel = store.root;
  if (!rootModel) return [];

  const notes: NoteBlockModel[] = [];

  rootModel.children.forEach(block => {
    if (!matchModels(block, [NoteBlockModel])) return;

    if (modes.includes(block.props.displayMode$.value)) {
      notes.push(block);
    }
  });

  return notes;
}

export function isRootBlock(block: BlockModel): block is RootBlockModel {
  return matchModels(block, [RootBlockModel]);
}

export function isHeadingBlock(
  block: BlockModel
): block is ParagraphBlockModel {
  return (
    matchModels(block, [ParagraphBlockModel]) &&
    headingKeys.has(block.props.type$.value)
  );
}

export function getHeadingBlocksFromNote(
  note: NoteBlockModel,
  ignoreEmpty = false
) {
  return note.children.filter(
    (block): block is ParagraphBlockModel =>
      isHeadingBlock(block) && (!ignoreEmpty || block.props.text.length > 0)
  );
}

export function getHeadingBlocksFromDoc(
  store: Store,
  modes: NoteDisplayMode[] = [
    NoteDisplayMode.DocAndEdgeless,
    NoteDisplayMode.DocOnly,
    NoteDisplayMode.EdgelessOnly,
  ],
  ignoreEmpty = false
) {
  const notes = getNotesFromStore(store, modes);
  return notes.flatMap(note => getHeadingBlocksFromNote(note, ignoreEmpty));
}

export function getHeadingNumbers(store: Store) {
  const numbers = new Map<string, string>();
  const parents = [{ level: 0, childCount: 0 }];
  const headings = getHeadingBlocksFromDoc(
    store,
    [NoteDisplayMode.DocAndEdgeless, NoteDisplayMode.DocOnly],
    true
  );

  for (const block of headings) {
    const level = Number(block.props.type$.value.slice(1));
    while (parents[parents.length - 1].level >= level) parents.pop();
    const parent = parents[parents.length - 1];
    parent.childCount++;
    numbers.set(
      block.id,
      parents.map(({ childCount }) => childCount).join('.')
    );
    parents.push({ level, childCount: 0 });
  }
  return numbers;
}
