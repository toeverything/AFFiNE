import type { BaseTextAttributes } from '@blocksuite/store';

import {
  androidBlockHandledInputs,
  androidInputTypeBindings,
  getAndroidIMEBridge,
  isAndroidIME,
} from '../../event/android-ime.js';
import { INLINE_ROOT_ATTR, ZERO_WIDTH_FOR_EMPTY_LINE } from '../consts.js';
import type { InlineEditor } from '../inline-editor.js';
import type { InlineRange } from '../types.js';
import {
  isInEmbedElement,
  isInEmbedGap,
  isInEmptyLine,
} from '../utils/index.js';
import { isMaybeInlineRangeEqual } from '../utils/inline-range.js';
import { isIMEKeyEvent } from '../utils/keyboard.js';
import { transformInput } from '../utils/transform-input.js';
import type { BeforeinputHookCtx, CompositionEndHookCtx } from './hook.js';

type AndroidIMEInputType = 'deleteContentBackward' | 'deleteContentForward';

type AndroidIMEInputDetail = {
  inputType?: AndroidIMEInputType;
  handled?: boolean;
};

declare global {
  interface HTMLElementEventMap {
    'affine-android-ime-input': CustomEvent<AndroidIMEInputDetail>;
  }
}

export class EventService<TextAttributes extends BaseTextAttributes> {
  private _composition: {
    selection: InlineRange | null;
    hasInput: boolean;
    target?: InlineRange | null;
  } | null = null;

  private _pendingAndroidInput: Promise<void> | null = null;

  private readonly _dispatchAndroidBoundaryKeydown = (isBackward: boolean) => {
    const key = isBackward ? 'Backspace' : 'Delete';
    const keyCode = isBackward ? 8 : 46;
    this.editor.eventSource?.dispatchEvent(
      new KeyboardEvent('keydown', {
        key,
        code: key,
        keyCode,
        which: keyCode,
        bubbles: true,
        cancelable: true,
        composed: true,
      })
    );
  };

  private readonly _finishAndroidComposingSession = (isDelete: boolean) => {
    if (!getAndroidIMEBridge()) return;

    window.setTimeout(() => {
      const bridge = getAndroidIMEBridge();
      if (isDelete) {
        bridge?.finishDeleteSession?.();
      } else {
        bridge?.finishComposingSession?.();
      }
    }, 0);
  };

  private readonly _finishAndroidBeforeInput = (inputType: string) => {
    const isDelete =
      inputType === 'deleteContentBackward' ||
      inputType === 'deleteContentForward';
    if (
      isDelete ||
      inputType === 'insertParagraph' ||
      inputType === 'insertLineBreak'
    ) {
      this._finishAndroidComposingSession(isDelete);
    }
  };

  private readonly _getTargetInlineRange = (
    event: InputEvent
  ): InlineRange | null => {
    try {
      const staticRange = event.getTargetRanges()[0];
      if (!staticRange) return null;
      const targetRange = document.createRange();
      targetRange.setStart(staticRange.startContainer, staticRange.startOffset);
      targetRange.setEnd(staticRange.endContainer, staticRange.endOffset);
      return this.editor.toInlineRange(targetRange);
    } catch {
      return null;
    }
  };

  private readonly _getClosestInlineRoot = (node: Node): Element | null => {
    const el = node instanceof Element ? node : node.parentElement;
    return el?.closest(`[${INLINE_ROOT_ATTR}]`) ?? null;
  };

  private readonly _isRangeCompletelyInRoot = (range: Range) => {
    if (range.commonAncestorContainer.ownerDocument !== document) return false;

    const rootElement = this.editor.rootElement;
    if (!rootElement) return false;
    // Avoid `Range.comparePoint` here — Firefox/Chrome have subtle differences
    // around selection points in `contenteditable` and comment marker nodes.
    const containsStart =
      range.startContainer === rootElement ||
      rootElement.contains(range.startContainer);
    const containsEnd =
      range.endContainer === rootElement ||
      rootElement.contains(range.endContainer);
    return containsStart && containsEnd;
  };

  private readonly _onBeforeInput = async (event: InputEvent) => {
    const range = this.editor.rangeService.getNativeRange();
    if (this.editor.isReadonly) return;
    const rootElement = this.editor.rootElement;
    if (!rootElement) return;

    if (event.isComposing || event.inputType === 'insertCompositionText') {
      // Only the first event refers to the document before the IME changed the DOM.
      // Later ranges cover the preedit, even if the first event had no target.
      if (
        this._composition &&
        event.inputType === 'insertCompositionText' &&
        this._composition.target === undefined &&
        this._ownsCompositionEvent(event, range)
      ) {
        this._composition.target = this._getTargetInlineRange(event);
        if (
          !this._composition.selection &&
          range &&
          this._isRangeCompletelyInRoot(range)
        ) {
          this._composition.selection = this.editor.toInlineRange(range);
        }
      }
      return;
    }
    this._clearComposition();
    const androidIME = isAndroidIME();
    if (
      androidIME &&
      this._pendingAndroidInput &&
      event.target instanceof Node &&
      rootElement.contains(event.target) &&
      (!range || this._isRangeCompletelyInRoot(range))
    ) {
      event.preventDefault();
      this._onAndroidBeforeInput(event, null);
      return;
    }
    if (!range) return;

    const startInRoot =
      range.startContainer === rootElement ||
      rootElement.contains(range.startContainer);
    const endInRoot =
      range.endContainer === rootElement ||
      rootElement.contains(range.endContainer);

    // Not this inline editor.
    if (!startInRoot && !endInRoot) return;

    // If selection spans into another inline editor, let the range binding handle it.
    if (startInRoot !== endInRoot) {
      const otherNode = startInRoot ? range.endContainer : range.startContainer;
      const otherRoot = this._getClosestInlineRoot(otherNode);
      if (otherRoot && otherRoot !== rootElement) return;
    }

    // Always prevent native DOM mutations inside inline editor. Browsers (notably
    // Firefox) may remove Lit marker comment nodes during native edits, which
    // will crash subsequent Lit updates with `ChildPart has no parentNode`.
    event.preventDefault();

    // Some browsers may report selection points on non-text nodes inside
    // `contenteditable`. Prefer the target range if available.
    let inlineRange =
      this.editor.toInlineRange(range) ?? this._getTargetInlineRange(event);
    if (!inlineRange && startInRoot !== endInRoot) {
      // Clamp a partially-outside selection to this editor so native editing
      // won't touch Lit marker nodes.
      const pointRange = document.createRange();
      if (startInRoot) {
        pointRange.setStart(range.startContainer, range.startOffset);
        pointRange.setEnd(range.startContainer, range.startOffset);
        const startPoint = this.editor.toInlineRange(pointRange);
        if (startPoint) {
          inlineRange = {
            index: startPoint.index,
            length: this.editor.yTextLength - startPoint.index,
          };
        }
      } else {
        pointRange.setStart(range.endContainer, range.endOffset);
        pointRange.setEnd(range.endContainer, range.endOffset);
        const endPoint = this.editor.toInlineRange(pointRange);
        if (endPoint) {
          inlineRange = {
            index: 0,
            length: endPoint.index,
          };
        }
      }
    }
    if (!inlineRange) {
      // Try to recover from an unexpected DOM/selection state by rebuilding the
      // editor DOM and retrying the range conversion.
      this.editor.rerenderWholeEditor();
      await this.editor.waitForUpdate();
      const newRange = this.editor.rangeService.getNativeRange();
      inlineRange = newRange ? this.editor.toInlineRange(newRange) : null;
      if (!inlineRange) return;
    }

    // Keep a non-collapsed selection: Firefox may start the target range at the inline root.
    let ifHandleTargetRange = inlineRange.length === 0;

    if (
      event.inputType.startsWith('delete') &&
      (isInEmbedGap(range.commonAncestorContainer) ||
        // https://github.com/toeverything/blocksuite/issues/5381
        isInEmptyLine(range.commonAncestorContainer)) &&
      inlineRange.length === 0 &&
      inlineRange.index > 0
    ) {
      // do not use target range when deleting across lines
      inlineRange = {
        index: inlineRange.index - 1,
        length: 1,
      };
      ifHandleTargetRange = false;
    }

    if (ifHandleTargetRange) {
      const targetRanges = event.getTargetRanges();
      if (targetRanges.length > 0) {
        const staticRange = targetRanges[0];
        const range = document.createRange();
        range.setStart(staticRange.startContainer, staticRange.startOffset);
        range.setEnd(staticRange.endContainer, staticRange.endOffset);
        const targetInlineRange = this.editor.toInlineRange(range);

        // Ignore an un-resolvable target range to avoid swallowing the input.
        if (
          targetInlineRange &&
          !isMaybeInlineRangeEqual(inlineRange, targetInlineRange)
        ) {
          inlineRange = targetInlineRange;
        }
      }
    }
    if (!inlineRange) return;

    if (androidIME) {
      this._onAndroidBeforeInput(event, inlineRange);
    } else {
      this._applyBeforeInput(event, inlineRange);
    }
  };

  private readonly _onAndroidBeforeInput = (
    event: InputEvent,
    inlineRange: InlineRange | null
  ) => {
    const isBackward = event.inputType === 'deleteContentBackward';
    const isDelete = isBackward || event.inputType === 'deleteContentForward';
    const apply = () => {
      if (androidBlockHandledInputs.has(event)) {
        this._finishAndroidBeforeInput(event.inputType);
        return;
      }

      const previous = this._pendingAndroidInput;
      const update = async () => {
        if (previous) await previous;
        if (this.editor.isReadonly || !this.editor.mounted) return;
        let range = inlineRange;
        if (previous || !range) {
          // An overlapping input uses the caret left by the previous edit.
          range = this.editor.getInlineRange();
          if (isDelete && range?.length === 0) {
            const index = range.index - (isBackward ? 1 : 0);
            if (index < 0 || index >= this.editor.yTextLength) {
              this._dispatchAndroidBoundaryKeydown(isBackward);
              this._finishAndroidComposingSession(true);
              return;
            }
            range = { index, length: 1 };
          }
        }
        if (!range) return;
        this.editor.rerenderWholeEditor();
        await this.editor.waitForUpdate();
        if (this.editor.mounted) {
          this._applyBeforeInput(event, range, true);
        }
      };
      const pending = update()
        .catch(console.error)
        .finally(() => {
          if (this._pendingAndroidInput === pending) {
            this._pendingAndroidInput = null;
          }
        });
      this._pendingAndroidInput = pending;
    };

    if (inlineRange === null && isDelete) {
      // The block keymap must use the updated caret for queued deletes.
      event.stopPropagation();
      apply();
      return;
    }

    const { eventSource } = this.editor;
    const host = eventSource?.closest('editor-host');
    if (
      host &&
      host !== eventSource &&
      event.bubbles &&
      (event.eventPhase === Event.AT_TARGET ||
        event.eventPhase === Event.BUBBLING_PHASE) &&
      Object.hasOwn(androidInputTypeBindings, event.inputType)
    ) {
      // The host keymap checks this event before the inline editor changes its DOM.
      const onHostBeforeInput = (hostEvent: Event) => {
        if (hostEvent === event) {
          host.removeEventListener('beforeinput', onHostBeforeInput);
          apply();
        }
      };
      host.addEventListener('beforeinput', onHostBeforeInput);
    } else {
      apply();
    }
  };

  private readonly _applyBeforeInput = (
    event: InputEvent,
    inlineRange: InlineRange,
    androidIME = false
  ) => {
    const ctx: BeforeinputHookCtx<TextAttributes> = {
      inlineEditor: this.editor,
      raw: event,
      inlineRange,
      data: event.data ?? event.dataTransfer?.getData('text/plain') ?? null,
      attributes: {} as TextAttributes,
    };
    this.editor.hooks.beforeinput?.(ctx);

    transformInput<TextAttributes>(
      ctx.raw.inputType,
      ctx.data,
      ctx.attributes,
      ctx.inlineRange,
      this.editor as never
    );

    this.editor.slots.inputting.next(event.data ?? '');

    if (androidIME) {
      this._finishAndroidBeforeInput(ctx.raw.inputType);
    }
  };

  private readonly _onAndroidIMEInput = async (
    event: CustomEvent<AndroidIMEInputDetail>
  ) => {
    if (!isAndroidIME()) return;

    const inputType = event.detail?.inputType;
    if (
      inputType !== 'deleteContentBackward' &&
      inputType !== 'deleteContentForward'
    ) {
      return;
    }

    const range = this.editor.rangeService.getNativeRange();
    if (!range || !this._isRangeCompletelyInRoot(range)) return;

    const claimInput = () => {
      event.detail.handled = true;
      event.preventDefault();
      event.stopPropagation();
    };
    if (this.editor.isReadonly) {
      claimInput();
      return;
    }

    const isBackward = inputType === 'deleteContentBackward';
    const offset = isBackward ? -1 : 0;
    const isOutsideInlineText = (index: number) =>
      index < 0 || index >= this.editor.yTextLength;

    this._clearComposition();

    // Let the Android bridge send a keydown at a text boundary.
    const isEmpty = this.editor.yTextLength === 0;
    let inlineRange = isEmpty ? null : this.editor.toInlineRange(range);
    if (
      isEmpty ||
      (inlineRange?.length === 0 &&
        isOutsideInlineText(inlineRange.index + offset))
    ) {
      this._finishAndroidComposingSession(true);
      return;
    }

    claimInput();

    if (!inlineRange) {
      this.editor.rerenderWholeEditor();
      await this.editor.waitForUpdate();
      const newRange = this.editor.rangeService.getNativeRange();
      if (!newRange || !this._isRangeCompletelyInRoot(newRange)) return;
      inlineRange = this.editor.toInlineRange(newRange);
      if (!inlineRange) return;
    }

    if (inlineRange.length === 0) {
      const index = inlineRange.index + offset;
      if (isOutsideInlineText(index)) {
        // The bridge already returned after this editor claimed the input.
        this._dispatchAndroidBoundaryKeydown(isBackward);
        this._finishAndroidComposingSession(true);
        return;
      }
      inlineRange = { index, length: 1 };
    }

    const raw = new InputEvent('beforeinput', {
      inputType,
      bubbles: true,
      cancelable: true,
      composed: true,
    });
    const ctx: BeforeinputHookCtx<TextAttributes> = {
      inlineEditor: this.editor,
      raw,
      inlineRange,
      data: null,
      attributes: {} as TextAttributes,
    };
    this.editor.hooks.beforeinput?.(ctx);

    transformInput<TextAttributes>(
      ctx.raw.inputType,
      ctx.data,
      ctx.attributes,
      ctx.inlineRange,
      this.editor as never
    );
    this.editor.slots.inputting.next('');
    this._finishAndroidComposingSession(true);
  };

  private readonly _onClick = (event: MouseEvent) => {
    // select embed element when click on it
    if (event.target instanceof Node && isInEmbedElement(event.target)) {
      const selection = document.getSelection();
      if (!selection) return;
      if (event.target instanceof HTMLElement) {
        const vElement = event.target.closest('v-element');
        if (vElement) {
          selection.selectAllChildren(vElement);
        }
      } else {
        const vElement = event.target.parentElement?.closest('v-element');
        if (vElement) {
          selection.selectAllChildren(vElement);
        }
      }
    }
  };

  private readonly _ownsCompositionEvent = (
    event: Event,
    range: Range | null
  ) => {
    const root =
      event.target instanceof Node && this._getClosestInlineRoot(event.target);
    return root
      ? root === this.editor.rootElement
      : !!range && this._isRangeCompletelyInRoot(range);
  };

  private readonly _clearComposition = () => {
    if (!this._composition) return;
    this._composition = null;
    this.editor.rootElement
      ?.querySelectorAll('[data-v-embed="true"]')
      .forEach(embed => {
        embed.setAttribute('contenteditable', 'false');
      });
    getAndroidIMEBridge()?.onCompositionEnd?.();
  };

  private readonly _compositionCaret = (range: Range) => {
    const caret = this.editor.toInlineRange(range);
    const node = range.startContainer;
    // A preedit can share the placeholder's text node before the next render.
    if (
      caret &&
      node instanceof Text &&
      range.startOffset > 0 &&
      node.length > 1 &&
      node.data.startsWith(ZERO_WIDTH_FOR_EMPTY_LINE) &&
      (isInEmptyLine(node) || isInEmbedGap(node))
    ) {
      caret.index--;
    }
    return caret;
  };

  private readonly _onCompositionEnd = async (event: CompositionEvent) => {
    const composition = this._composition;
    if (!composition) return;
    const root = this.editor.rootElement;
    // A shared editing host can deliver the end after selection moved elsewhere.
    const owner =
      event.target instanceof Node && this._getClosestInlineRoot(event.target);
    if (owner && owner !== root) return;
    this._clearComposition();
    if (!root?.isConnected || this.editor.isReadonly) return;

    const range = this.editor.getNativeRange();
    const inRoot = range && this._isRangeCompletelyInRoot(range);
    const { target, selection, hasInput } = composition;
    const android = isAndroidIME();
    if (android && target === undefined && !hasInput) {
      if (inRoot) this._onSelectionChange();
      this.editor.slots.inputting.next(event.data);
      return;
    }

    const caret =
      android && hasInput && inRoot && range.collapsed
        ? this._compositionCaret(range)
        : null;

    // Rendering normally restores the model selection. A click or blur owns it now.
    if (!inRoot) this.editor.rangeService.lockSyncInlineRange();
    try {
      this.editor.rerenderWholeEditor();
      const next = this._commitComposition(event, target, selection, caret);
      if (inRoot && next) this.editor.setInlineRange(next);
      this.editor.slots.inputting.next(event.data ?? '');
      if (!inRoot) await this.editor.waitForUpdate();
    } finally {
      if (!inRoot) this.editor.rangeService.unlockSyncInlineRange();
    }
  };

  private readonly _commitComposition = (
    event: CompositionEvent,
    target: InlineRange | null | undefined,
    selection: InlineRange | null,
    caret: InlineRange | null
  ): InlineRange | null => {
    const inlineRange = target ?? selection;
    if (!inlineRange) return null;
    const ctx: CompositionEndHookCtx<TextAttributes> = {
      inlineEditor: this.editor,
      raw: event,
      inlineRange: { ...inlineRange },
      data: event.data,
      attributes: {} as TextAttributes,
    };
    this.editor.hooks.compositionEnd?.(ctx);
    const { inlineRange: replacement, data } = ctx;
    if (!this.editor.isValidInlineRange(replacement)) return null;
    if (data) {
      this.editor.insertText(replacement, data, ctx.attributes);
    } else if (target && replacement.length > 0) {
      this.editor.deleteText(replacement);
    } else {
      return null;
    }

    return caret &&
      data === event.data &&
      isMaybeInlineRangeEqual(inlineRange, replacement) &&
      this.editor.isValidInlineRange(caret)
      ? caret
      : { index: replacement.index + (data?.length ?? 0), length: 0 };
  };

  private readonly _onCompositionStart = (event: CompositionEvent) => {
    const root = this.editor.rootElement;
    const range = this.editor.getNativeRange();
    if (
      !root ||
      this.editor.isReadonly ||
      !this._ownsCompositionEvent(event, range)
    )
      return;
    root.querySelectorAll('[data-v-embed="true"]').forEach(embed => {
      embed.removeAttribute('contenteditable');
    });
    this._composition = {
      selection:
        range && this._isRangeCompletelyInRoot(range)
          ? this.editor.toInlineRange(range)
          : null,
      hasInput: false,
    };
    getAndroidIMEBridge()?.onCompositionStart?.();
    this.editor.slots.inputting.next(event.data ?? '');
  };

  private readonly _onCompositionUpdate = (event: CompositionEvent) => {
    if (
      this._composition &&
      this._ownsCompositionEvent(event, this.editor.getNativeRange())
    ) {
      this.editor.slots.inputting.next(event.data ?? '');
    }
  };

  private readonly _onKeyDown = (event: KeyboardEvent) => {
    // A key can arrive before the browser reports the caret it acts on.
    // The inline range is newer than the native one until rendering completes.
    if (
      !this.editor.inlineRangeProviderOverride &&
      !this.editor.renderService.rendering &&
      !isIMEKeyEvent(event) &&
      // Editors can share an event source. Skip those without a caret.
      (this.editor.getInlineRange() ||
        this.editor.rootElement?.contains(
          document.getSelection()?.focusNode ?? null
        ))
    ) {
      this._onSelectionChange();
    }

    const inlineRange = this.editor.getInlineRange();
    if (!inlineRange) return;

    this.editor.slots.keydown.next(event);

    if (
      !event.shiftKey &&
      (event.key === 'ArrowLeft' || event.key === 'ArrowRight')
    ) {
      if (inlineRange.length !== 0) return;

      const prevent = () => {
        event.preventDefault();
        event.stopPropagation();
      };

      const deltas = this.editor.getDeltasByInlineRange(inlineRange);
      if (deltas.length === 2) {
        if (event.key === 'ArrowLeft' && this.editor.isEmbed(deltas[0][0])) {
          prevent();
          this.editor.setInlineRange({
            index: inlineRange.index - 1,
            length: 1,
          });
        } else if (
          event.key === 'ArrowRight' &&
          this.editor.isEmbed(deltas[1][0])
        ) {
          prevent();
          this.editor.setInlineRange({
            index: inlineRange.index,
            length: 1,
          });
        }
      } else if (deltas.length === 1) {
        const delta = deltas[0][0];
        if (this.editor.isEmbed(delta)) {
          if (event.key === 'ArrowLeft' && inlineRange.index - 1 >= 0) {
            prevent();
            this.editor.setInlineRange({
              index: inlineRange.index - 1,
              length: 1,
            });
          } else if (
            event.key === 'ArrowRight' &&
            inlineRange.index + 1 <= this.editor.yTextLength
          ) {
            prevent();
            this.editor.setInlineRange({
              index: inlineRange.index,
              length: 1,
            });
          }
        }
      }
    }
  };

  private readonly _onSelectionChange = () => {
    const rootElement = this.editor.rootElement;
    if (!rootElement) return;

    const previousInlineRange = this.editor.getInlineRange();
    if (this._composition) {
      return;
    }

    const selection = document.getSelection();
    if (!selection) return;
    if (selection.rangeCount === 0) {
      if (previousInlineRange !== null) {
        this.editor.setInlineRange(null);
      }

      return;
    }

    const range = selection.getRangeAt(0);
    if (!range.intersectsNode(rootElement)) {
      const isContainerSelected =
        range.endContainer.contains(rootElement) &&
        Array.from(range.endContainer.childNodes).filter(
          node => node instanceof HTMLElement
        ).length === 1 &&
        range.startContainer.contains(rootElement) &&
        Array.from(range.startContainer.childNodes).filter(
          node => node instanceof HTMLElement
        ).length === 1;
      if (isContainerSelected) {
        this.editor.focusEnd();
        return;
      } else {
        if (previousInlineRange !== null) {
          this.editor.setInlineRange(null);
        }
        return;
      }
    }

    const inlineRange = this.editor.toInlineRange(selection.getRangeAt(0));
    if (!isMaybeInlineRangeEqual(previousInlineRange, inlineRange)) {
      this.editor.rangeService.lockSyncInlineRange();
      this.editor.setInlineRange(inlineRange);
      this.editor.rangeService.unlockSyncInlineRange();
    }
  };

  mount = () => {
    const eventSource = this.editor.eventSource;
    const rootElement = this.editor.rootElement;

    if (!this.editor.inlineRangeProviderOverride) {
      this.editor.disposables.addFromEvent(
        document,
        'selectionchange',
        this._onSelectionChange
      );
    }

    if (!eventSource) {
      console.error('Mount inline editor without event source ready');
      return;
    }

    this.editor.disposables.add({ dispose: this._clearComposition });
    this.editor.disposables.addFromEvent(eventSource, 'input', event => {
      if (
        this._composition &&
        this._ownsCompositionEvent(event, this.editor.getNativeRange())
      )
        this._composition.hasInput = true;
    });
    this.editor.disposables.addFromEvent(eventSource, 'beforeinput', e => {
      this._onBeforeInput(e).catch(console.error);
    });
    this.editor.disposables.addFromEvent(
      eventSource,
      'affine-android-ime-input',
      e => {
        this._onAndroidIMEInput(e).catch(console.error);
      }
    );
    this.editor.disposables.addFromEvent(eventSource, 'focusin', () => {
      getAndroidIMEBridge()?.setEditorFocused?.(true);
    });
    this.editor.disposables.addFromEvent(
      eventSource,
      'focusout',
      (event: FocusEvent) => {
        const relatedTarget = event.relatedTarget;
        if (
          relatedTarget instanceof Node &&
          this.editor.rootElement?.contains(relatedTarget)
        ) {
          return;
        }
        getAndroidIMEBridge()?.setEditorFocused?.(false);
      }
    );
    this.editor.disposables.addFromEvent(
      eventSource,
      'compositionstart',
      this._onCompositionStart
    );
    this.editor.disposables.addFromEvent(
      eventSource,
      'compositionupdate',
      this._onCompositionUpdate
    );
    this.editor.disposables.addFromEvent(eventSource, 'compositionend', e => {
      this._onCompositionEnd(e).catch(console.error);
    });
    this.editor.disposables.addFromEvent(
      eventSource,
      'keydown',
      this._onKeyDown
    );
    if (rootElement) {
      this.editor.disposables.addFromEvent(rootElement, 'click', this._onClick);
    }
  };

  get isComposing() {
    return this._composition !== null;
  }

  constructor(readonly editor: InlineEditor<TextAttributes>) {}
}
