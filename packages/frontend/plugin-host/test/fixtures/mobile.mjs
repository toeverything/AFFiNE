export function configure(api) {
  const { LifeCycleWatcher } = api.modules['@blocksuite/affine/std'];
  window.mounts = [];
  api.editor.registerView(['mobile-page', 'mobile-edgeless'], scope => {
    class Watcher extends LifeCycleWatcher {
      static key = 'fixture-mobile';

      mounted() {
        window.mounts.push([scope, this.std.store.id]);
      }
    }
    return Watcher;
  });
}

export function activate(ctx) {
  window.mobileContext = ctx;
  ctx.ui.slots.register('mobile.panel', (el, { docId }) => {
    el.textContent = 'Current: ' + docId;
    return {
      dispose() {
        el.replaceChildren();
      },
    };
  });
  ctx.commands.register('mobile.command', () => {
    window.invoked = ctx.workspaces.current.activeDocId;
  });
}
