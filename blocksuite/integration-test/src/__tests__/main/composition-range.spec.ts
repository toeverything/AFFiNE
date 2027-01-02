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
  onCompositionStart: vi.fn(),
  onCompositionEnd: vi.fn(),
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
  type: 'compositionstart' | 'compositionupdate' | 'compositionend',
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

function dispatchInput(paragraph: BlockModel, data: string) {
  inlineEditor(paragraph).rootElement!.dispatchEvent(
    new InputEvent('input', {
      ...eventOptions,
      inputType: 'insertCompositionText',
      data,
      isComposing: true,
    })
  );
}

// WebKit drops `targetRanges` from a constructed InputEvent, so these replayed
// events cannot carry the range a real composition would report there.
const canReplayTargetRanges =
  insertCompositionText(
    '',
    new StaticRange(document.createRange())
  ).getTargetRanges().length === 1;

function setupAndroidEditor() {
  vi.stubGlobal('AffineAndroidIME', bridge);
  return setupEditor();
}

describe.skipIf(!canReplayTargetRanges)('composition target ranges', () => {
  describe.each([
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
      await expect
        .poll(() => caret(paragraph))
        .toEqual({ index: 7, length: 0 });
    });

    test('emptying a composition over an existing word deletes it', async () => {
      const paragraph = makeParagraph('say teh');
      await placeCaret(paragraph, 7);

      compose(paragraph, 'compositionstart', 'teh');
      composeText(paragraph, '', staticRange(paragraph, 4, 3));
      compose(paragraph, 'compositionend');

      await expect.poll(() => paragraph.text?.toString()).toBe('say ');
      await expect
        .poll(() => caret(paragraph))
        .toEqual({ index: 4, length: 0 });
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
      await expect
        .poll(() => caret(paragraph))
        .toEqual({ index: 5, length: 0 });
    });
  });

  describe('Android composition lifecycle', () => {
    beforeEach(setupAndroidEditor);

    afterEach(() => vi.unstubAllGlobals());

    test('uses the first target when the selection has left the paragraph', async () => {
      const first = makeParagraph('say teh');
      const second = makeParagraph('abc');
      await placeCaret(first, 7);
      const next = staticRange(second, 1, 0);
      compose(first, 'compositionstart');
      document.getSelection()!.collapse(next.startContainer, next.startOffset);
      composeText(first, 'the', staticRange(first, 4, 3));
      compose(first, 'compositionend', 'the');
      await expect.poll(() => first.text?.toString()).toBe('say the');
      expect(second.text?.toString()).toBe('abc');
      expect(caret(second)).toEqual({ index: 1, length: 0 });
    });

    test('the first target survives a missing native selection', async () => {
      const paragraph = makeParagraph('say teh');
      await placeCaret(paragraph, 7);
      const target = staticRange(paragraph, 4, 3);
      compose(paragraph, 'compositionstart');
      document.getSelection()!.removeAllRanges();
      composeText(paragraph, 'the', target);
      document.getSelection()!.collapse(target.endContainer, target.endOffset);
      compose(paragraph, 'compositionend', 'the');

      await expect.poll(() => paragraph.text?.toString()).toBe('say the');
      await expect
        .poll(() => caret(paragraph))
        .toEqual({ index: 7, length: 0 });
    });

    test.each([0, 2])(
      'keeps the WebView caret at %i after replacing a word',
      async index => {
        const paragraph = makeParagraph('你好か');
        await placeCaret(paragraph, 3);
        const target = staticRange(paragraph, 0, 2);
        compose(paragraph, 'compositionstart');
        compose(paragraph, 'compositionupdate', '你好');
        composeText(paragraph, '我的', target);
        const node = target.startContainer as CharacterData;
        node.replaceData(target.startOffset, 2, '我的');
        document.getSelection()!.collapse(node, target.startOffset + index);
        dispatchInput(paragraph, '我的');
        compose(paragraph, 'compositionend', '我的');

        await expect.poll(() => paragraph.text?.toString()).toBe('我的か');
        await expect.poll(() => caret(paragraph)).toEqual({ index, length: 0 });
      }
    );
  });
});

describe('Android composition lifecycle', () => {
  beforeEach(setupAndroidEditor);

  afterEach(() => vi.unstubAllGlobals());

  test.each([
    ['ni', '你'],
    ['にほ', '日本'],
    ['ｋ', 'か'],
    ['ㅎ', '한'],
    ['word', 'word'],
  ])('commits %s as %s on an empty first line', async (preedit, result) => {
    const paragraph = makeParagraph('');
    await placeCaret(paragraph, 0);
    compose(paragraph, 'compositionstart');
    composeText(paragraph, preedit, staticRange(paragraph, 0, 0));
    compose(paragraph, 'compositionend', result);

    await expect.poll(() => paragraph.text?.toString()).toBe(result);
    await expect
      .poll(() => caret(paragraph))
      .toEqual({
        index: result.length,
        length: 0,
      });
  });

  test('only the active paragraph starts composition on a shared event source', async () => {
    const first = makeParagraph('one');
    const second = makeParagraph('two');
    await placeCaret(first, 1);
    const active = inlineEditor(first);
    const other = inlineEditor(second);
    expect(active.eventSource).toBe(other.eventSource);
    bridge.onCompositionStart.mockClear();
    bridge.onCompositionEnd.mockClear();
    active.eventSource!.dispatchEvent(
      new CompositionEvent('compositionstart', eventOptions)
    );
    expect(active.isComposing).toBe(true);
    expect(other.isComposing).toBe(false);
    expect(bridge.onCompositionStart).toHaveBeenCalledTimes(1);
    dispatchInput(second, 'x');
    compose(second, 'compositionend');
    expect(bridge.onCompositionEnd).not.toHaveBeenCalled();
    expect(active.isComposing).toBe(true);
    compose(first, 'compositionend', 'one');
    expect(first.text?.toString()).toBe('one');
    expect(active.isComposing).toBe(false);
    expect(bridge.onCompositionEnd).toHaveBeenCalledTimes(1);
  });

  test('typing a space after a word does not restart the keyboard', async () => {
    const paragraph = makeParagraph('word');
    await placeCaret(paragraph, 4);
    bridge.finishComposingSession.mockClear();
    inlineEditor(paragraph).rootElement!.dispatchEvent(
      new InputEvent('beforeinput', {
        ...eventOptions,
        inputType: 'insertText',
        data: ' ',
      })
    );
    await expect.poll(() => paragraph.text?.toString()).toBe('word ');
    await expect.poll(() => caret(paragraph)).toEqual({ index: 5, length: 0 });
    expect(bridge.finishComposingSession).not.toHaveBeenCalled();
  });

  test('plain input recovers from a missing compositionend', async () => {
    const paragraph = makeParagraph('ab');
    await placeCaret(paragraph, 1);
    const inline = inlineEditor(paragraph);
    compose(paragraph, 'compositionstart');
    inline.rootElement!.dispatchEvent(
      new InputEvent('beforeinput', {
        ...eventOptions,
        inputType: 'insertText',
        data: 'x',
      })
    );
    expect(inline.isComposing).toBe(false);
    await expect.poll(() => paragraph.text?.toString()).toBe('axb');
  });

  test.each(['another paragraph', 'no selection'])(
    'commits preedit without moving the caret back from %s',
    async destination => {
      const first = makeParagraph('a');
      const second = makeParagraph('bc');
      await placeCaret(first, 1);
      const target = staticRange(first, 1, 0);
      const next = staticRange(second, 1, 0);
      compose(first, 'compositionstart');
      composeText(first, '你', target);
      (target.startContainer as CharacterData).appendData('你');
      dispatchInput(first, '你');
      const selection = document.getSelection()!;
      if (destination === 'no selection') selection.removeAllRanges();
      else selection.collapse(next.startContainer, next.startOffset);
      compose(first, 'compositionend', '你');
      await inlineEditor(first).waitForUpdate();
      expect(first.text?.toString()).toBe('a你');
      expect(inlineEditor(first).rootElement!.textContent).toBe('a你');
      expect(second.text?.toString()).toBe('bc');
      expect(caret(first)).toBeNull();
      if (destination === 'no selection') expect(selection.rangeCount).toBe(0);
      else expect(caret(second)).toEqual({ index: 1, length: 0 });
    }
  );

  test('leaving a marked word keeps the new caret without rebuilding the DOM', async () => {
    const paragraph = makeParagraph('Quick fox');
    await placeCaret(paragraph, 2);
    const next = staticRange(paragraph, 8, 0);
    compose(paragraph, 'compositionstart');
    document.getSelection()!.collapse(next.startContainer, next.startOffset);
    compose(paragraph, 'compositionend', 'Quick');
    await inlineEditor(paragraph).waitForUpdate();
    expect(next.startContainer.isConnected).toBe(true);
    expect(inlineEditor(paragraph).getInlineRange()).toEqual({
      index: 8,
      length: 0,
    });
    expect(caret(paragraph)).toEqual({ index: 8, length: 0 });
  });

  test.each([
    ['empty first line', '\nb', 0],
    ['empty soft line', 'a\n\nb', 2],
    ['embed gap', ' ', 0],
  ] as const)(
    'the %s placeholder does not advance the caret',
    async (kind, text, index) => {
      const paragraph = makeParagraph(text);
      if (kind === 'embed gap')
        paragraph.text!.format(0, 1, {
          reference: { type: 'LinkedPage', pageId: 'missing' },
        });
      await placeCaret(paragraph, index);
      const target = staticRange(paragraph, index, 0);
      const node = target.startContainer as CharacterData;
      expect(node.data).toMatch(/^[\u200B\u200C]$/);
      compose(paragraph, 'compositionstart');
      composeText(paragraph, '你', target);
      node.appendData('你');
      document.getSelection()!.collapse(node, 2);
      dispatchInput(paragraph, '你');
      compose(paragraph, 'compositionend', '你');
      await expect
        .poll(() => paragraph.text?.toString())
        .toBe(text.slice(0, index) + '你' + text.slice(index));
      await expect
        .poll(() => caret(paragraph))
        .toEqual({ index: index + 1, length: 0 });
    }
  );

  test('uses the hook replacement for the caret and ends composition without a restart', async () => {
    const paragraph = makeParagraph('abc');
    await placeCaret(paragraph, 1);
    bridge.onCompositionEnd.mockClear();
    bridge.finishComposingSession.mockClear();
    const inline = inlineEditor(paragraph);
    inline.hooks.compositionEnd = ctx => {
      ctx.inlineRange = { index: 0, length: 1 };
      ctx.data = 'XYZ';
    };
    compose(paragraph, 'compositionstart');
    composeText(paragraph, 'x', staticRange(paragraph, 1, 0));
    dispatchInput(paragraph, 'x');
    compose(paragraph, 'compositionend', 'x');
    await expect.poll(() => paragraph.text?.toString()).toBe('XYZbc');
    await expect.poll(() => caret(paragraph)).toEqual({ index: 3, length: 0 });
    expect(bridge.onCompositionEnd).toHaveBeenCalledTimes(1);
    expect(bridge.finishComposingSession).not.toHaveBeenCalled();
  });

  test('finishing a marked word without an edit keeps the text and caret', async () => {
    const paragraph = makeParagraph('Quick');
    await placeCaret(paragraph, 3);
    compose(paragraph, 'compositionstart');
    compose(paragraph, 'compositionupdate', 'Quick');
    compose(paragraph, 'compositionend', 'Quick');
    await inlineEditor(paragraph).waitForUpdate();

    expect(paragraph.text?.toString()).toBe('Quick');
    await expect.poll(() => caret(paragraph)).toEqual({ index: 3, length: 0 });
  });

  test('a later preedit range cannot replace text after the original caret', async () => {
    const paragraph = makeParagraph('ab');
    await placeCaret(paragraph, 1);
    const editor = inlineEditor(paragraph);
    const start = staticRange(paragraph, 1, 0);
    compose(paragraph, 'compositionstart');
    editor.rootElement!.dispatchEvent(
      new InputEvent('beforeinput', {
        ...eventOptions,
        inputType: 'insertCompositionText',
        data: 'n',
        isComposing: true,
      })
    );
    const node = start.startContainer as CharacterData;
    node.insertData(start.startOffset, 'n');
    document.getSelection()!.collapse(node, start.startOffset + 1);
    composeText(
      paragraph,
      'ni',
      new StaticRange({
        startContainer: node,
        startOffset: start.startOffset,
        endContainer: node,
        endOffset: start.startOffset + 1,
      })
    );
    compose(paragraph, 'compositionend', '你');

    await expect.poll(() => paragraph.text?.toString()).toBe('a你b');
    await expect.poll(() => caret(paragraph)).toEqual({ index: 2, length: 0 });
  });
});
