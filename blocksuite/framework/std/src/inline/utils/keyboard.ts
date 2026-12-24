/**
 * Whether the input method handles the key. The key that starts a composition,
 * and in Safari the key that ends it, only report this through the key code.
 */
export function isIMEKeyEvent(event: KeyboardEvent) {
  return event.isComposing || event.keyCode === 229;
}
