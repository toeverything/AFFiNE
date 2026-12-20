let key;
const hooks = (window.probeHooks = new Set());

export function configure(host) {
  hooks.add('configure');
  const { createIdentifier } = host.modules['@toeverything/infra'];
  const { defineBlockSchema } = host.modules['@blocksuite/affine/store'];
  key = createIdentifier('org.example.matrix.test');
  host.framework.configure(framework => {
    framework.addValue(key, 1);
    framework.override(key, 42);
    hooks.add('framework');
  });
  host.editor.registerSchema(
    defineBlockSchema({
      flavour: 'org.example.matrix:card',
      metadata: { role: 'content', version: 1 },
      props: internal => ({ text: internal.Text('Card') }),
    })
  );
  host.editor.registerStore(() => ({ setup: () => hooks.add('store') }));
  host.editor.registerView(['page', 'edgeless'], () => ({
    setup: () => hooks.add('view'),
  }));
  host.editor.onDidCreate(editor => {
    window.matrixEditor = editor;
    if (editor.store.schema.flavourSchemaMap.has('org.example.matrix:card')) {
      hooks.add('schema');
    }
    hooks.add('editor');
  });
}

export function activate(ctx) {
  window.probe = ctx;
  window.probeServiceAtStartup = ctx.framework.get(key);
  ctx.search.registerContentProvider(({ blockId }) => {
    if (blockId !== window.matrixAttachment) {
      return '';
    }
    window.matrixIndexed = (window.matrixIndexed ?? 0) + 1;
    return 'matrixsearchproof';
  });
  hooks.add('activate');
  ctx.commands.register('matrix.probe', async () => {
    window.matrixRuns = (window.matrixRuns ?? 0) + 1;
    const result = ctx.framework.get(key);
    return ctx.node ? ctx.node.call('double', result) : result;
  });
  ctx.onDispose(() => delete window.probe);
  ctx.ui.slots.register('matrix.error', () => {
    throw new Error('Fixture mount failed');
  });
  for (const name of [
    'app.sidebar',
    'doc.sidebar',
    'viewer.pdf.overlay',
    'settings',
  ]) {
    ctx.ui.slots.register('matrix.' + name, (el, props) => {
      if (name === 'viewer.pdf.overlay') {
        window.overlayProps = props;
      }
      el.dataset.matrix = name;
      el.textContent = 'Matrix ' + name;
      return { dispose: () => el.replaceChildren() };
    });
  }
}
