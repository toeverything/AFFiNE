import { DatabaseSelection } from '@blocksuite/affine/blocks/database';
import { TableSelection } from '@blocksuite/affine/blocks/table';
import type { DocTitle } from '@blocksuite/affine/fragments/doc-title';
import {
  asyncSetInlineRange,
  focusTextModel,
  getInlineEditorByModel,
} from '@blocksuite/affine-rich-text';
import {
  BlockSelection,
  SurfaceSelection,
  TextSelection,
} from '@blocksuite/std';
import { type BaseSelection, type BlockModel, Text } from '@blocksuite/store';
import { beforeEach, expect, test } from 'vitest';

import { wait } from '../utils/common.js';
import { addNote } from '../utils/edgeless.js';
import { setupEditor } from '../utils/setup.js';

type InlineEditor = NonNullable<ReturnType<typeof getInlineEditorByModel>>;

function makeNote(first: string, ...rest: string[]) {
  const note = doc.getBlock(addNote(doc))!.model;
  doc.updateBlock(note.children[0], { text: new Text(first) });
  for (const text of rest) {
    doc.addBlock('affine:paragraph', { text: new Text(text) }, note);
  }
  return note;
}

function childTexts(block: BlockModel) {
  return block.children.map(child => child.text?.toString());
}

async function placeCaret(paragraph: BlockModel, index: number) {
  getInlineEditorByModel(editor.std, paragraph)!.eventSource!.focus();
  focusTextModel(editor.std, paragraph.id, index);
  await asyncSetInlineRange(editor.std, paragraph, { index, length: 0 });
  await expectCaret(paragraph, index);
}

async function expectCaret(paragraph: BlockModel, index: number) {
  const inlineEditor = getInlineEditorByModel(editor.std, paragraph)!;
  const caret = { index, length: 0 };
  await expect.poll(() => inlineEditor.getInlineRange()).toEqual(caret);
  await expect
    .poll(() => inlineEditor.toInlineRange(inlineEditor.getNativeRange()!))
    .toEqual(caret);
}

// These steps run in one task with the key, so the browser reports the caret
// only after the key.
function moveNativeCaret(inlineEditor: InlineEditor, index: number) {
  const range = inlineEditor.toDomRange({ index, length: 0 })!;
  inlineEditor.eventSource!.focus();
  document.getSelection()!.collapse(range.startContainer, range.startOffset);
}

function press(inlineEditor: InlineEditor, key: string, keyCode?: number) {
  inlineEditor.eventSource!.dispatchEvent(
    new KeyboardEvent('keydown', {
      key,
      code: key,
      keyCode,
      bubbles: true,
      cancelable: true,
      composed: true,
    })
  );
}

async function setupParagraphs() {
  const note = makeNote('aaa', 'bbb', 'ccc');
  const [first, second, third] = note.children;
  await wait();
  await placeCaret(third, 3);
  const inlineEditor = getInlineEditorByModel(editor.std, second)!;
  return { note, first, second, third, inlineEditor };
}

async function setupTitle() {
  const note = makeNote('aaa');
  const { title } = (doc.root as BlockModel<{ title: Text }>).props;
  title.insert('title', 0);
  await wait();
  await placeCaret(note.children[0], 3);
  const inlineEditor =
    editor.querySelector<DocTitle>('doc-title')!.inlineEditor!;
  return { note, title, inlineEditor };
}

beforeEach(() => setupEditor());

test('Tab indents the paragraph that holds the native caret before selectionchange', async () => {
  const { note, first, second, inlineEditor } = await setupParagraphs();

  moveNativeCaret(inlineEditor, 2);
  press(inlineEditor, 'Tab');

  expect(childTexts(note)).toEqual(['aaa', 'ccc']);
  expect(childTexts(first)).toEqual(['bbb']);
  await wait();
  await expectCaret(second, 2);
});

test('Tab indents the paragraph that holds the native caret while selectionchange waits for the view', async () => {
  const { note, first, second, inlineEditor } = await setupParagraphs();
  // Let the selectionchange throttle run the next event at once.
  await wait(20);

  moveNativeCaret(inlineEditor, 2);
  document.dispatchEvent(new Event('selectionchange'));
  press(inlineEditor, 'Tab');

  expect(childTexts(note)).toEqual(['aaa', 'ccc']);
  expect(childTexts(first)).toEqual(['bbb']);
  await wait();
  await expectCaret(second, 2);
});

test('Tab indents the paragraph of a text selection that is newer than the native caret', async () => {
  const { note, second, third, inlineEditor } = await setupParagraphs();

  moveNativeCaret(inlineEditor, 2);
  focusTextModel(editor.std, third.id, 1);
  press(inlineEditor, 'Tab');

  expect(childTexts(note)).toEqual(['aaa', 'bbb']);
  expect(childTexts(second)).toEqual(['ccc']);
  await wait();
  await expectCaret(third, 1);
});

test('Enter splits the title at the native caret before selectionchange', async () => {
  const { note, title, inlineEditor } = await setupTitle();

  moveNativeCaret(inlineEditor, 2);
  press(inlineEditor, 'Enter');

  expect(title.toString()).toBe('ti');
  expect(childTexts(note)).toEqual(['tle', 'aaa']);
});

test('Enter splits the title at an inline range that is newer than the native caret', async () => {
  const { note, title, inlineEditor } = await setupTitle();

  moveNativeCaret(inlineEditor, 3);
  inlineEditor.insertText({ index: 0, length: 0 }, 'x');
  inlineEditor.setInlineRange({ index: 1, length: 0 });
  press(inlineEditor, 'Enter');

  expect(title.toString()).toBe('x');
  expect(childTexts(note)).toEqual(['title', 'aaa']);
});

test('a key of the input method does not sync the native selection', async () => {
  const { second, third, inlineEditor } = await setupParagraphs();
  const thirdEditor = getInlineEditorByModel(editor.std, third)!;
  const start = inlineEditor.toDomRange({ index: 1, length: 0 })!;
  const end = thirdEditor.toDomRange({ index: 2, length: 0 })!;
  const points = [
    start.startContainer,
    start.startOffset,
    end.startContainer,
    end.startOffset,
  ] as const;
  const native = document.getSelection()!;

  native.setBaseAndExtent(...points);
  const before = editor.std.selection.value;
  press(inlineEditor, 'Process', 229);

  expect(editor.std.selection.value).toBe(before);
  expect([
    native.anchorNode,
    native.anchorOffset,
    native.focusNode,
    native.focusOffset,
  ]).toEqual(points);

  press(inlineEditor, 'Shift', 16);
  expect(editor.std.selection.find(TextSelection)).toMatchObject({
    from: { blockId: second.id, index: 1, length: 2 },
    to: { blockId: third.id, index: 0, length: 2 },
  });
});

test('a key of the input method does not sync the title caret', async () => {
  const { inlineEditor } = await setupTitle();

  moveNativeCaret(inlineEditor, 2);
  press(inlineEditor, 'Process', 229);
  expect(inlineEditor.getInlineRange()).toBeNull();

  press(inlineEditor, 'Shift', 16);
  expect(inlineEditor.getInlineRange()).toEqual({ index: 2, length: 0 });
});

test('Backspace deletes a selected block even when a native caret sits in another paragraph', async () => {
  const { note, first, inlineEditor } = await setupParagraphs();

  editor.std.selection.setGroup('note', [
    editor.std.selection.create(BlockSelection, { blockId: first.id }),
  ]);
  await wait();

  moveNativeCaret(inlineEditor, 0);
  press(inlineEditor, 'Backspace');

  expect(childTexts(note)).toEqual(['bbb', 'ccc']);
});

test.each<{
  name: string;
  create: (note: BlockModel, block: BlockModel) => BaseSelection;
}>([
  {
    name: 'block',
    create: (_note, block) =>
      editor.std.selection.create(BlockSelection, { blockId: block.id }),
  },
  {
    name: 'surface',
    create: note => new SurfaceSelection(doc.root!.id, [note.id], false),
  },
  {
    name: 'table',
    create: (_note, block) =>
      new TableSelection({
        blockId: block.id,
        data: {
          type: 'area',
          rowStartIndex: 0,
          rowEndIndex: 0,
          columnStartIndex: 0,
          columnEndIndex: 0,
        },
      }),
  },
  {
    name: 'database',
    create: (_note, block) =>
      new DatabaseSelection({
        blockId: block.id,
        viewSelection: {
          viewId: 'view-1',
          type: 'table',
          selectionType: 'area',
          rowsSelection: { start: 0, end: 0 },
          columnsSelection: { start: 0, end: 0 },
          focus: { rowIndex: 0, columnIndex: 0 },
          isEditing: false,
        },
      }),
  },
])(
  'a key does not replace a $name selection with a native caret',
  async ({ create }) => {
    const { note, first, inlineEditor } = await setupParagraphs();
    const selection = create(note, first);

    editor.std.selection.set([selection]);
    await wait();

    moveNativeCaret(inlineEditor, 1);
    press(inlineEditor, 'Shift', 16);

    expect(editor.std.selection.find(TextSelection)).toBeUndefined();
    expect(editor.std.selection.value).toEqual([selection]);
  }
);

test('Tab still syncs the native caret while editing a note on the surface', async () => {
  const { note, first, second, inlineEditor } = await setupParagraphs();

  editor.std.selection.setGroup('gfx', [
    new SurfaceSelection(doc.root!.id, [note.id], true),
  ]);
  await wait();

  moveNativeCaret(inlineEditor, 2);
  press(inlineEditor, 'Tab');

  expect(childTexts(note)).toEqual(['aaa', 'ccc']);
  expect(childTexts(first)).toEqual(['bbb']);
  await wait();
  await expectCaret(second, 2);
});
