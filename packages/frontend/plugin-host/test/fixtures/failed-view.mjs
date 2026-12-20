export function activate(ctx) {
  ctx.editor.registerView(['page', 'edgeless'], () => []);
  throw new Error('Failure after registering a view');
}
