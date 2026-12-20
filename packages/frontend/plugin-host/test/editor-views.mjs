import assert from 'node:assert/strict';

async function createLink(page) {
  await page.locator('doc-title .inline-editor').first().click();
  await page.keyboard.press('Enter');
  await page.keyboard.type('@', { delay: 50 });
  const menu = page.locator('.linked-doc-popover');
  await menu.waitFor();
  await page.keyboard.type('ProbeTarget', { delay: 50 });
  await menu
    .locator('icon-button')
    .filter({ hasText: 'New "ProbeTarget" page' })
    .click();
  return page.locator('affine-reference').first();
}

export async function checkSplitView(page) {
  await page.getByTestId('sidebar-new-page-button').first().click();
  const link = await createLink(page);
  await link.click({ modifiers: ['ControlOrMeta', 'Alt'] });
  const panels = page.getByTestId('split-view-panel');
  await panels.nth(1).locator('[data-affine-editor-container]').waitFor();
  for (const index of [0, 1, 0]) {
    const panel = panels.nth(index);
    await panel.locator('doc-title .inline-editor').first().click();
    const editor = await panel
      .locator('[data-affine-editor-container]')
      .getAttribute('data-testid');
    await page.waitForFunction(
      editor => `editor-${probe.workspaces.current?.activeDocId}` === editor,
      editor
    );
    assert.equal(
      await page.evaluate(
        async () => `editor-${(await probe.docs.current()).id}`
      ),
      editor
    );
  }
  console.log('Split-view plugin binding followed focus A → B → A');
}

// Register after the first editor exists. The mounted editor must stay in
// place. Each newly created editor should pick up the additional watcher.
export async function checkEditorViews(page) {
  const first = await page.evaluate(() => {
    const { LifeCycleWatcher } = probe.modules['@blocksuite/affine/std'];
    window.viewMounts = [];
    window.viewToken = probe.editor.registerView(
      ['page', 'edgeless', 'preview-page', 'preview-edgeless'],
      scope => {
        class LateWatcher extends LifeCycleWatcher {
          static key = 'matrix-late-watcher';

          mounted() {
            viewMounts.push({ id: this.std.store.id, scope });
          }
        }
        return LateWatcher;
      }
    );
    return probe.workspaces.current.activeDocId;
  });
  await page.getByTestId('sidebar-new-page-button').first().click();
  await page.waitForFunction(
    first =>
      !window.probe ||
      viewMounts.some(v => v.scope === 'page' && v.id !== first),
    first
  );
  assert.equal(
    await page.evaluate(() =>
      window.probe ? null : document.body.innerText.slice(-800)
    ),
    null
  );
  const doc = await page.evaluate(() => viewMounts.at(-1).id);
  const link = await createLink(page);
  await link.click({ modifiers: ['Shift'] });
  const peek = page.getByTestId('peek-view-modal');
  await peek.waitFor();
  await page.waitForFunction(
    id => viewMounts.some(v => v.id !== id && /page/.test(v.scope)),
    doc
  );
  await page.keyboard.press('Escape');
  await peek.waitFor({ state: 'hidden' });
  await page.getByTestId('switch-edgeless-mode-button').first().click();
  await page.waitForFunction(
    id => viewMounts.some(v => v.scope === 'edgeless' && v.id === id),
    doc
  );
  const mounts = await page.evaluate(() => {
    viewToken.dispose();
    return viewMounts;
  });
  assert(!mounts.some(m => m.id === first));
  assert(new Set(mounts.map(m => m.id)).size >= 2);
  await page.getByTestId('switch-page-mode-button').first().click();
  await page
    .locator('[data-testid="switch-page-mode-button"][aria-checked="true"]')
    .first()
    .waitFor();
  await page.waitForFunction(
    id => matrixEditor.store.id === id && matrixEditor.isConnected,
    doc
  );
  assert.deepEqual(await page.evaluate(() => viewMounts), mounts);
  // The container owns onEditorReady and its viewport subscriptions. A new
  // Lit child alone would leave the old controller and proxy in place.
  await page.evaluate(() => {
    window.previousEditor = window.currentEditor;
    window.previousHost = window.currentEditor.host;
  });
  await assert.rejects(
    page.evaluate(() => probe.commands.execute('matrix.failView')),
    /Failure after registering a view/
  );
  await page.waitForFunction(
    () =>
      currentEditor !== previousEditor &&
      !previousHost.isConnected &&
      currentEditor.host === matrixEditor &&
      matrixEditor.isConnected
  );
  console.log('Failed view replaced the editor and its initialization owner');
  console.log(
    'Late view registration: new page, center peek, edgeless and disposal',
    mounts
  );
}
