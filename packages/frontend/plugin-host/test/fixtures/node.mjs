export function double(n) {
  return n * 2;
}
const unsubscribe = globalThis.onPluginEvent('question', () => {});
unsubscribe();
globalThis.onPluginEvent('question', n =>
  globalThis.emitPluginEvent('answer', n)
);
unsubscribe();
export function exit() {
  process.exit(17);
}
