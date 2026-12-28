import { IS_ANDROID } from '@blocksuite/global/env';

type AndroidIMEBridge = {
  getProtocolVersion?: () => number;
  onCompositionStart?: () => void;
  onCompositionEnd?: () => void;
  finishComposingSession?: () => void;
  finishDeleteSession?: () => void;
  setEditorFocused?: (focused: boolean) => void;
};

export function getAndroidIMEBridge() {
  const bridge = (
    globalThis as typeof globalThis & { AffineAndroidIME?: AndroidIMEBridge }
  ).AffineAndroidIME;
  return bridge?.getProtocolVersion?.() === 1 ? bridge : undefined;
}

export function isAndroidIME() {
  return IS_ANDROID || getAndroidIMEBridge() !== undefined;
}

export const androidInputTypeBindings: Record<string, string> = {
  deleteContentBackward: 'Backspace',
  deleteContentForward: 'Delete',
  insertParagraph: 'Enter',
};

export const androidBlockHandledInputs = new WeakSet<InputEvent>();
