import { IS_MAC } from '@blocksuite/global/env';
import { BlockSuiteError, ErrorCode } from '@blocksuite/global/exceptions';
import { base, keyName } from 'w3c-keyname';

import {
  androidBlockHandledInputs,
  androidInputTypeBindings,
} from './android-ime.js';
import type { UIEventHandler } from './base.js';
import { KeyboardEventState } from './state/index.js';

function normalizeKeyName(name: string) {
  const parts = name.split(/-(?!$)/);
  let result = parts.at(-1);
  if (result === 'Space') {
    result = ' ';
  }
  let alt, ctrl, shift, meta;
  parts.slice(0, -1).forEach(mod => {
    if (/^(cmd|meta|m)$/i.test(mod)) {
      meta = true;
      return;
    }
    if (/^a(lt)?$/i.test(mod)) {
      alt = true;
      return;
    }
    if (/^(c|ctrl|control)$/i.test(mod)) {
      ctrl = true;
      return;
    }
    if (/^s(hift)?$/i.test(mod)) {
      shift = true;
      return;
    }
    if (/^mod$/i.test(mod)) {
      if (IS_MAC) {
        meta = true;
      } else {
        ctrl = true;
      }
      return;
    }

    throw new BlockSuiteError(
      ErrorCode.EventDispatcherError,
      'Unrecognized modifier name: ' + mod
    );
  });
  if (alt) result = 'Alt-' + result;
  if (ctrl) result = 'Ctrl-' + result;
  if (meta) result = 'Meta-' + result;
  if (shift) result = 'Shift-' + result;
  return result as string;
}

function modifiers(name: string, event: KeyboardEvent, shift = true) {
  if (event.altKey) name = 'Alt-' + name;
  if (event.ctrlKey) name = 'Ctrl-' + name;
  if (event.metaKey) name = 'Meta-' + name;
  if (shift && event.shiftKey) name = 'Shift-' + name;
  return name;
}

function normalize(map: Record<string, UIEventHandler>) {
  const copy: Record<string, UIEventHandler> = Object.create(null);
  for (const prop in map) copy[normalizeKeyName(prop)] = map[prop];
  return copy;
}

export function bindKeymap(
  bindings: Record<string, UIEventHandler>
): UIEventHandler {
  const map = normalize(bindings);
  return ctx => {
    const state = ctx.get('keyboardState');
    const event = state.raw;
    const name = keyName(event);
    const direct = map[modifiers(name, event)];
    if (direct && direct(ctx)) {
      return true;
    }
    if (name.length !== 1 || name === ' ') {
      return false;
    }

    if (event.shiftKey) {
      const noShift = map[modifiers(name, event, false)];
      if (noShift && noShift(ctx)) {
        return true;
      }
    }

    // For non-standard keyboards, fallback to keyCode only when modifier keys are pressed.
    // Do NOT fallback when the key produces a non-ASCII character (e.g., Cyrillic 'х' on Russian keyboard),
    // because the user intends to type that character, not trigger a shortcut bound to the physical key.
    // See: https://github.com/toeverything/AFFiNE/issues/14059
    const hasModifier =
      event.shiftKey || event.altKey || event.ctrlKey || event.metaKey;
    const baseName = base[event.keyCode];
    const isSingleAscii = name.length === 1 && name.charCodeAt(0) <= 0x7e;
    const isAltInputChar =
      event.altKey && !event.ctrlKey && !event.metaKey && !isSingleAscii;
    // Keep supporting existing Alt+digit shortcuts (e.g. Alt-0/1/2 in edgeless)
    // while preventing Alt-based locale input characters from triggering letter shortcuts.
    const isDigitBaseKey =
      baseName != null && baseName.length === 1 && /[0-9]/.test(baseName);
    if (
      hasModifier &&
      baseName &&
      baseName !== name &&
      !(isAltInputChar && !isDigitBaseKey)
    ) {
      const fromCode = map[modifiers(baseName, event)];
      if (fromCode && fromCode(ctx)) {
        return true;
      }
    }

    return false;
  };
}

// Native formatting controls, such as the iOS selection menu, send these
// input types without any keyboard event.
export const formatInputTypeBindings: Record<string, string> = {
  formatBold: 'Mod-b',
  formatItalic: 'Mod-i',
  formatUnderline: 'Mod-u',
};

// Runs the binding that `inputTypeBindings` maps the input type of a
// `beforeinput` event to, as if its key had been pressed.
export function bindInputTypeKeymap(
  bindings: Record<string, UIEventHandler>,
  inputTypeBindings: Record<string, string>
): UIEventHandler {
  const map = normalize(bindings);
  return ctx => {
    const event = ctx.get('defaultState').event;
    if (!(event instanceof InputEvent)) return;

    const bindingName = inputTypeBindings[event.inputType];
    const binding = bindingName && map[normalizeKeyName(bindingName)];
    if (!binding) return false;

    if (!ctx.has('keyboardState')) {
      const keyboardEvent = new KeyboardEvent('keydown', {
        key: bindingName.split('-').at(-1),
        cancelable: true,
      });
      Object.defineProperty(keyboardEvent, 'isComposing', {
        configurable: true,
        value: event.isComposing,
      });
      ctx.add(
        new KeyboardEventState({
          event: keyboardEvent,
          composing: event.isComposing,
        })
      );
    }

    const handled = binding(ctx);
    const keyPrevented = ctx.get('keyboardState').raw.defaultPrevented;
    if (handled || keyPrevented) {
      event.preventDefault();
      // A block can accept Enter and still leave the line break to the inline editor.
      if (
        inputTypeBindings === androidInputTypeBindings &&
        (event.inputType !== 'insertParagraph' || keyPrevented)
      ) {
        androidBlockHandledInputs.add(event);
      }
    }
    return handled;
  };
}

export function androidBindKeymapPatch(
  bindings: Record<string, UIEventHandler>
): UIEventHandler {
  return bindInputTypeKeymap(bindings, androidInputTypeBindings);
}
