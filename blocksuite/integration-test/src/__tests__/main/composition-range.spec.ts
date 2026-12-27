import {
  asyncSetInlineRange,
  focusTextModel,
  getInlineEditorByModel,
} from '@blocksuite/affine-rich-text';
import { type BlockModel, Text } from '@blocksuite/store';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { page } from 'vitest/browser';

import { addNote } from '../utils/edgeless.js';
import { setupEditor } from '../utils/setup.js';

const eventOptions = { bubbles: true, cancelable: true, composed: true };

const bridge = {
  getProtocolVersion: () => 1,
  finishDeleteSession: vi.fn(),
  finishComposingSession: vi.fn(),
  setEditorFocused: vi.fn(),
};

function makeParagraph(text: string) {
  const note = doc.getBlock(addNote(doc))!.model;
  doc.updateBlock(note.children[0], { text: new Text(text) });
  return note.children[0];
}

function inlineEditor(paragraph: BlockModel) {
  return getInlineEditorByModel(editor.std, paragraph)!;
}

async function placeCaret(paragraph: BlockModel, index: number) {
  // Click once the paragraph has rendered: a fresh editor can otherwise drop
  // the programmatic selection below.
  await expect
    .poll(() => getInlineEditorByModel(editor.std, paragraph)?.rootElement)
    .toBeTruthy();
  await page.elementLocator(inlineEditor(paragraph).rootElement!).click();
  focusTextModel(editor.std, paragraph.id, index);
  await asyncSetInlineRange(editor.std, paragraph, { index, length: 0 });
  await expect.poll(() => caret(paragraph)).toEqual({ index, length: 0 });
  editor.std.event.active = true;
}

// The DOM caret: on Firefox it is the selection that went missing.
function caret(paragraph: BlockModel) {
  const inline = inlineEditor(paragraph);
  const range = inline.getNativeRange();
  if (!range || !inline.rootElement?.contains(range.startContainer))
    return null;
  return inline.toInlineRange(range);
}

function staticRange(paragraph: BlockModel, index: number, length: number) {
  const range = inlineEditor(paragraph).toDomRange({ index, length })!;
  return new StaticRange(range);
}

function compose(
  paragraph: BlockModel,
  type: 'compositionstart' | 'compositionend',
  data = ''
) {
  inlineEditor(paragraph).rootElement!.dispatchEvent(
    new CompositionEvent(type, { ...eventOptions, data })
  );
}

function insertCompositionText(data: string, target: StaticRange) {
  return new InputEvent('beforeinput', {
    ...eventOptions,
    inputType: 'insertCompositionText',
    data,
    isComposing: true,
    targetRanges: [target],
  });
}

function composeText(paragraph: BlockModel, data: string, target: StaticRange) {
  inlineEditor(paragraph).rootElement!.dispatchEvent(
    insertCompositionText(data, target)
  );
}

// WebKit drops `targetRanges` from a constructed InputEvent, so these replayed
// events cannot carry the range a real composition would report there.
const canReplayTargetRanges =
  insertCompositionText(
    '',
    new StaticRange(document.createRange())
  ).getTargetRanges().length === 1;

describe.skipIf(!canReplayTargetRanges).each([
  ['desktop', false],
  ['Android', true],
] as const)('composition range (%s)', (_platform, android) => {
  beforeEach(() => {
    if (android) vi.stubGlobal('AffineAndroidIME', bridge);
    return setupEditor();
  });

  afterEach(() => vi.unstubAllGlobals());

  // Android keyboards re-open the word at the caret with setComposingRegion.
  test('a composition over an existing word replaces that word', async () => {
    const paragraph = makeParagraph('say teh');
    await placeCaret(paragraph, 7);

    compose(paragraph, 'compositionstart', 'teh');
    composeText(paragraph, 'the', staticRange(paragraph, 4, 3));
    compose(paragraph, 'compositionend', 'the');

    await expect.poll(() => paragraph.text?.toString()).toBe('say the');
    await expect.poll(() => caret(paragraph)).toEqual({ index: 7, length: 0 });
  });

  test('emptying a composition over an existing word deletes it', async () => {
    const paragraph = makeParagraph('say teh');
    await placeCaret(paragraph, 7);

    compose(paragraph, 'compositionstart', 'teh');
    composeText(paragraph, '', staticRange(paragraph, 4, 3));
    compose(paragraph, 'compositionend');

    await expect.poll(() => paragraph.text?.toString()).toBe('say ');
    await expect.poll(() => caret(paragraph)).toEqual({ index: 4, length: 0 });
  });

  // Gecko leaves the caret after the composing text it writes into the DOM.
  test('a composition at the end of a paragraph stays at its start when the caret moves on', async () => {
    const paragraph = makeParagraph('abc');
    await placeCaret(paragraph, 3);
    const start = staticRange(paragraph, 3, 0);

    compose(paragraph, 'compositionstart');
    composeText(paragraph, 'x', start);
    const node = start.startContainer as CharacterData;
    node.insertData(start.startOffset, 'xy');
    document.getSelection()!.collapse(node, start.startOffset + 2);
    composeText(paragraph, 'xy', start);
    compose(paragraph, 'compositionend', 'xy');

    await expect.poll(() => paragraph.text?.toString()).toBe('abcxy');
    await expect.poll(() => caret(paragraph)).toEqual({ index: 5, length: 0 });
  });
});
