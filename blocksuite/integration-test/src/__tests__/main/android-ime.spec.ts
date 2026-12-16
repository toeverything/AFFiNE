import {
  asyncSetInlineRange,
  focusTextModel,
  getInlineEditorByModel,
} from '@blocksuite/affine-rich-text';
import { type BlockModel, Text } from '@blocksuite/store';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { page, userEvent } from 'vitest/browser';

import { addNote } from '../utils/edgeless.js';
import { setupEditor } from '../utils/setup.js';

const bridge = {
  getProtocolVersion: () => 1,
  finishDeleteSession: vi.fn(),
  finishComposingSession: vi.fn(),
  setEditorFocused: vi.fn(),
};

const eventOptions = { bubbles: true, cancelable: true, composed: true };

function selectionTarget() {
  const anchor = document.getSelection()?.anchorNode;
  return (
    (anchor?.nodeType === Node.TEXT_NODE ? anchor.parentElement : anchor) ??
    document.activeElement ??
    document.body
  );
}

function sendImeDelete(key: 'Backspace' | 'Delete') {
  const target = selectionTarget();
  const backward = key === 'Backspace';
  const keyCode = backward ? 8 : 46;
  const detail = {
    inputType: backward ? 'deleteContentBackward' : 'deleteContentForward',
    handled: false,
  };
  const dispatched = target.dispatchEvent(
    new CustomEvent('affine-android-ime-input', { ...eventOptions, detail })
  );
  const handled = detail.handled || !dispatched;
  if (!handled) {
    const options = {
      ...eventOptions,
      key,
      code: key,
      keyCode,
      which: keyCode,
    };
    target.dispatchEvent(new KeyboardEvent('keydown', options));
  }
  return handled;
}

async function selectParagraph(
  paragraph: BlockModel,
  index: number,
  length = 0
) {
  focusTextModel(editor.std, paragraph.id, index);
  await asyncSetInlineRange(editor.std, paragraph, { index, length });
  getInlineEditorByModel(editor.std, paragraph)?.rootElement?.focus();
  await expect
    .poll(() => paragraphSelection(paragraph))
    .toEqual({ index, length });
  editor.std.event.active = true;
}

function paragraphSelection(paragraph: BlockModel) {
  const inlineEditor = getInlineEditorByModel(editor.std, paragraph);
  const range = inlineEditor?.getNativeRange();
  const root = inlineEditor?.rootElement;
  if (
    !range ||
    !root?.contains(range.startContainer) ||
    !root.contains(range.endContainer)
  ) {
    return null;
  }
  return inlineEditor?.toInlineRange(range);
}

function makeNote(paragraphs: string[]) {
  const note = doc.getBlock(addNote(doc))!.model;
  doc.updateBlock(note.children[0], { text: new Text(paragraphs[0]) });
  for (const text of paragraphs.slice(1)) {
    doc.addBlock('affine:paragraph', { text: new Text(text) }, note);
  }
  return note;
}

function paragraphTexts(note: BlockModel) {
  return note.children.map(block => block.text?.toString());
}

beforeEach(() => {
  bridge.finishDeleteSession.mockClear();
  bridge.finishComposingSession.mockClear();
  bridge.setEditorFocused.mockClear();
  vi.stubGlobal('AffineAndroidIME', bridge);
  return setupEditor();
});

afterEach(() => vi.unstubAllGlobals());

test.each(['keydown', 'beforeinput'] as const)(
  'Android IME Backspace removes successive empty paragraphs created by %s Enter',
  async inputEvent => {
    const note = makeNote(['abc']);
    const host = editor.host!;
    // The Android page uses a separate editing host for each paragraph.
    host.querySelector('affine-page-root')!.contentEditable = 'false';
    await selectParagraph(note.children[0], 3);
    const expected = ['abc', '', '', ''];
    const beforeInput = vi.fn<(event: InputEvent) => void>();
    host.addEventListener('beforeinput', beforeInput, { capture: true });

    for (let index = 1; index < expected.length; index++) {
      const paragraph = note.children[index - 1];
      const root = getInlineEditorByModel(editor.std, paragraph)!.rootElement!;
      await page.elementLocator(root).click();
      await selectParagraph(paragraph, index === 1 ? 3 : 0);
      if (inputEvent === 'beforeinput') {
        host.addEventListener('keydown', event => event.stopPropagation(), {
          once: true,
        });
        await userEvent.keyboard('{Enter}');
        expect(beforeInput).toHaveBeenCalledTimes(index);
        expect(beforeInput.mock.lastCall?.[0]).toMatchObject({
          inputType: 'insertParagraph',
          isTrusted: true,
          defaultPrevented: true,
        });
        await expect
          .poll(() => bridge.finishComposingSession.mock.calls.length)
          .toBe(index);
      } else {
        const enter = new KeyboardEvent('keydown', {
          ...eventOptions,
          key: 'Enter',
          code: 'Enter',
          keyCode: 13,
          which: 13,
        });
        expect(selectionTarget().dispatchEvent(enter)).toBe(false);
        expect(beforeInput).not.toHaveBeenCalled();
      }
      expect(paragraphTexts(note)).toEqual(expected.slice(0, index + 1));
      await expect
        .poll(() => paragraphSelection(note.children[index]))
        .toEqual({
          index: 0,
          length: 0,
        });
    }

    for (let index = expected.length - 2; index >= 0; index--) {
      expect(sendImeDelete('Backspace')).toBe(false);
      expect(paragraphTexts(note)).toEqual(expected.slice(0, index + 1));
      await expect
        .poll(() => paragraphSelection(note.children[index]))
        .toEqual({
          index: index === 0 ? 3 : 0,
          length: 0,
        });
      await expect
        .poll(() => bridge.finishDeleteSession.mock.calls.length)
        .toBe(expected.length - 1 - index);
    }
  }
);

test('Android IME applies an adjacent Backspace and text commit in order', async () => {
  const note = makeNote(['teh']);
  const paragraph = note.children[0];
  await selectParagraph(paragraph, 1, 2);
  const root = getInlineEditorByModel(editor.std, paragraph)!.rootElement!;

  root.dispatchEvent(
    new InputEvent('beforeinput', {
      ...eventOptions,
      inputType: 'deleteContentBackward',
    })
  );
  root.dispatchEvent(
    new InputEvent('beforeinput', {
      ...eventOptions,
      inputType: 'insertText',
      data: 'he',
    })
  );

  await expect.poll(() => bridge.finishDeleteSession.mock.calls.length).toBe(1);
  expect(paragraphTexts(note)).toEqual(['the']);
  await expect
    .poll(() => paragraphSelection(paragraph))
    .toEqual({ index: 3, length: 0 });
});

test.each([
  {
    inputType: 'deleteContentBackward',
    blocks: ['ab'],
    index: 2,
    expected: ['abd'],
    caret: 3,
  },
  {
    inputType: 'deleteContentForward',
    blocks: ['ab'],
    index: 1,
    expected: ['acd'],
    caret: 3,
  },
  {
    inputType: 'deleteContentBackward',
    blocks: ['ab', ''],
    index: 0,
    expected: ['ab', 'd'],
    caret: 1,
  },
])(
  'Android IME applies overlapping $inputType at $index in $blocks',
  async ({ inputType, blocks, index, expected, caret }) => {
    const note = makeNote(blocks);
    const paragraph = note.children.at(-1)!;
    await selectParagraph(paragraph, index);
    const root = getInlineEditorByModel(editor.std, paragraph)!.rootElement!;

    for (const input of [
      { inputType: 'insertText', data: 'c' },
      { inputType },
      { inputType: 'insertText', data: 'd' },
    ]) {
      root.dispatchEvent(
        new InputEvent('beforeinput', { ...eventOptions, ...input })
      );
    }

    await expect.poll(() => paragraphTexts(note)).toEqual(expected);
    await expect
      .poll(() => paragraphSelection(paragraph))
      .toEqual({ index: caret, length: 0 });
  }
);

test('Android IME insertParagraph keeps the soft line break in a quote', async () => {
  const note = makeNote(['abc']);
  const paragraph = note.children[0];
  doc.updateBlock(paragraph, { type: 'quote' });
  await selectParagraph(paragraph, 3);

  selectionTarget().dispatchEvent(
    new InputEvent('beforeinput', {
      ...eventOptions,
      inputType: 'insertParagraph',
    })
  );

  await expect
    .poll(() => bridge.finishComposingSession.mock.calls.length)
    .toBe(1);
  expect(paragraphTexts(note)).toEqual(['abc\n']);
  await expect
    .poll(() => paragraphSelection(paragraph))
    .toEqual({ index: 4, length: 0 });
});

test.each([
  {
    name: 'Backspace at a nonempty start',
    key: 'Backspace',
    blocks: ['ab', 'cd'],
    selected: 1,
    offset: 0,
    anchor: 'text',
    handled: false,
  },
  {
    name: 'Backspace at an empty start',
    key: 'Backspace',
    blocks: ['ab', ''],
    selected: 1,
    offset: 0,
    anchor: 'text',
    handled: false,
  },
  {
    name: 'Backspace on an empty line element',
    key: 'Backspace',
    blocks: ['ab', ''],
    selected: 1,
    offset: 0,
    anchor: 'element',
    handled: false,
  },
  {
    name: 'Backspace at a restored start',
    key: 'Backspace',
    blocks: ['ab', 'cd'],
    selected: 1,
    offset: 0,
    anchor: 'restore',
    handled: true,
  },
  {
    name: 'Delete at a paragraph end',
    key: 'Delete',
    blocks: ['ab', 'cd'],
    selected: 0,
    offset: 2,
    anchor: 'text',
    handled: false,
  },
  {
    name: 'Delete at a restored end',
    key: 'Delete',
    blocks: ['ab', 'cd'],
    selected: 0,
    offset: 2,
    anchor: 'restore',
    handled: true,
  },
] as const)(
  'Android IME $name merges paragraphs and finishes the delete session',
  async ({ key, blocks, selected, offset, anchor, handled }) => {
    const note = makeNote([...blocks]);
    const paragraph = note.children[selected];
    await selectParagraph(paragraph, offset);
    const inlineEditor = getInlineEditorByModel(editor.std, paragraph)!;
    if (anchor === 'element') {
      const span = inlineEditor.rootElement!.querySelector(
        'span[data-v-text="true"]'
      )!;
      const selection = document.getSelection()!;
      selection.collapse(span, 0);
      expect(selection.anchorNode).toBe(span);
      expect(paragraphSelection(paragraph)).toEqual({ index: 0, length: 0 });
    }
    if (anchor === 'restore') {
      vi.spyOn(inlineEditor, 'toInlineRange').mockReturnValueOnce(null);
    }

    expect(sendImeDelete(key)).toBe(handled);
    await expect
      .poll(() => bridge.finishDeleteSession.mock.calls.length)
      .toBe(1);
    expect(paragraphTexts(note)).toEqual([blocks.join('')]);
    await expect
      .poll(() => paragraphSelection(note.children[0]))
      .toEqual({ index: 2, length: 0 });
  }
);

test.each([
  { key: 'Backspace', index: 2, length: 0, expected: 'acd', caret: 1 },
  { key: 'Delete', index: 2, length: 0, expected: 'abd', caret: 2 },
  { key: 'Backspace', index: 0, length: 2, expected: 'cd', caret: 0 },
  { key: 'Delete', index: 2, length: 2, expected: 'ab', caret: 2 },
] as const)(
  'Android IME $key deletes within a paragraph at $index with selection length $length',
  async ({ key, index, length, expected, caret }) => {
    const note = makeNote(['abcd']);
    const paragraph = note.children[0];
    await selectParagraph(paragraph, index, length);

    expect(sendImeDelete(key)).toBe(true);
    expect(paragraphTexts(note)).toEqual([expected]);
    await expect
      .poll(() => paragraphSelection(paragraph))
      .toEqual({ index: caret, length: 0 });
    await expect
      .poll(() => bridge.finishDeleteSession.mock.calls.length)
      .toBe(1);
  }
);

test.each([
  { key: 'Backspace', index: 0 },
  { key: 'Backspace', index: 1 },
  { key: 'Delete', index: 1 },
  { key: 'Delete', index: 2 },
] as const)(
  'Android IME $key at $index consumes input in a read-only paragraph',
  async ({ key, index }) => {
    const note = makeNote(['ab', 'cd', 'ef']);
    const paragraph = note.children[1];
    await selectParagraph(paragraph, index);
    doc.readonly = true;
    const inlineEditor = getInlineEditorByModel(editor.std, paragraph)!;
    await expect.poll(() => inlineEditor.isReadonly).toBe(true);
    const nativeRange = inlineEditor.toDomRange({ index, length: 0 })!;
    const selection = document.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(nativeRange);

    expect(sendImeDelete(key)).toBe(true);
    expect(paragraphTexts(note)).toEqual(['ab', 'cd', 'ef']);
  }
);
