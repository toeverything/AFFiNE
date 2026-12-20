import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';

import { expect } from '@playwright/test';

import { matrixId } from './install-fixtures.mjs';
import { assertIndexed } from './search-proof.mjs';

export async function checkActivation(page, desktop) {
  page.setDefaultTimeout(60000);
  await page.waitForFunction(
    () =>
      window.probe?.workspaces.current?.activeDocId &&
      window.probeHooks?.has('editor')
  );
  const result = await page.evaluate(async () => {
    const ctx = window.probe;
    const ws = ctx.workspaces.current;
    const doc = await ctx.docs.get(ws, ws.activeDocId);
    const id = doc.blocks()[0].id;
    doc.transact(() => doc.ext(id).set('answer', 42));
    ctx.storage.workspace.set('key', 42);
    const blob = await ctx.storage.blobs.put(
      new Blob(['hello'], { type: 'text/plain' })
    );
    return {
      hooks: [...window.probeHooks],
      command: await ctx.commands.execute('matrix.probe'),
      setting: ctx.settings.get('greeting'),
      ext: doc.ext(id).get('answer'),
      workspace: ctx.storage.workspace.get('key'),
      blob: await (await ctx.storage.blobs.get(blob)).text(),
    };
  });
  console.log(desktop ? 'Desktop' : 'Web', result);
  for (const key of [
    'configure',
    'framework',
    'store',
    'view',
    'activate',
    'editor',
    'schema',
  ]) {
    assert(result.hooks.includes(key), key);
  }
  assert.equal(result.command, desktop ? 84 : 42);
  assert.equal(await page.evaluate(() => window.matrixRuns), 1);
  await page.keyboard.press('ControlOrMeta+Shift+KeyY');
  await page.waitForFunction(() => window.matrixRuns === 2);
  console.log('Manifest keybinding invoked the registered plugin command');
  assert.equal(await page.evaluate(() => window.attemptedRollback), true);
  assert.equal(await page.evaluate(() => window.probeServiceAtStartup), 42);
  console.log('Failed Framework override rolled back');
  assert.equal(result.setting, 'initial');
  assert.equal(result.ext, 42);
  assert.equal(result.workspace, 42);
  assert.equal(result.blob, 'hello');
}

export async function checkEditing(page) {
  const editing = await page.evaluate(async () => {
    const ctx = window.probe;
    const doc = await ctx.docs.current();
    const note = doc.blocks().find(b => b.flavour === 'affine:note').id;
    let first;
    let second;
    doc.transact(() => {
      first = doc.insertBlock(note, {
        flavour: 'affine:paragraph',
        text: 'Example',
      });
      second = doc.insertBlock(
        note,
        { flavour: 'affine:list', text: 'Task', props: { type: 'todo' } },
        first
      );
    });
    const before =
      doc.block(note).children.indexOf(second) <
      doc.block(note).children.indexOf(first);
    doc.transact(() => {
      doc.updateBlock(second, { checked: true });
      doc.replaceText(first, 0, 1, 'e');
      doc.formatText(first, 1, 2, { bold: true });
      doc.moveBlock(second, first);
    });
    doc.transact(() => doc.moveBlock(second, first, second));
    const nested =
      doc.parent(second) === first && doc.block(second).props.checked === true;
    ctx.selection.set({
      workspace: ctx.workspaces.current.id,
      doc: doc.id,
      id: first,
      offset: 1,
      length: 2,
    });
    const selected = ctx.selection.get()?.selected;
    let guarded = 0;
    for (const fn of [
      () => doc.moveBlock(first, second),
      () => doc.deleteBlock(first),
      () => doc.updateBlock(first, { 'sys:children': [] }),
    ]) {
      try {
        doc.transact(fn);
      } catch {
        guarded++;
      }
    }
    const formatted = doc
      .textRuns(first)
      .some(run => run.insert === 'xa' && run.attributes?.bold);
    doc.transact(() => doc.deleteBlock(first, { recursive: true }));
    return {
      before,
      nested,
      formatted,
      selected,
      guarded,
      removed: !doc.block(first) && !doc.block(second),
    };
  });
  console.log('Stable native edits', editing);
  assert.deepEqual(editing, {
    before: true,
    nested: true,
    formatted: true,
    selected: 'xa',
    guarded: 3,
    removed: true,
  });
  const ids = await page.evaluate(async () => {
    const doc = await probe.docs.current();
    const note = doc.blocks().find(b => b.flavour === 'affine:note').id;
    const ids = [];
    doc.transact(() => {
      for (const text of ['First', 'Middle', 'Last']) {
        ids.push(doc.insertBlock(note, { flavour: 'affine:paragraph', text }));
      }
    });
    return ids;
  });
  await page
    .locator(`[data-block-id="${ids[2]}"] .inline-editor`)
    .first()
    .waitFor();
  const ranges = await page.evaluate(([first, , last]) => {
    const { TextSelection } = probe.modules['@blocksuite/affine/std'];
    const { selection } = matrixEditor.std;
    selection.setGroup('note', [
      selection.create(TextSelection, {
        from: { blockId: first, index: 2, length: 3 },
        to: { blockId: last, index: 0, length: 2 },
      }),
    ]);
    const ranges = probe.selection
      .getAll()
      .map(({ offset, length, selected }) => [offset, length, selected]);
    selection.setGroup('note', []);
    return ranges;
  }, ids);
  assert.deepEqual(ranges, [
    [2, 3, 'rst'],
    [0, 6, 'Middle'],
    [0, 2, 'La'],
  ]);
  console.log('Multi-block selection', ranges);
}

export async function checkQuickPick(page) {
  await assert.rejects(
    page.evaluate(() => {
      probe.ui.openPanel('Invalid mount', async () => {
        throw new Error('Rejected panel');
      });
    }),
    /must be synchronous/
  );
  await expect(page.getByRole('dialog', { name: 'Invalid mount' })).toHaveCount(
    0
  );
  await page.evaluate(() => {
    const { ui } = window.probe;
    window.pickerResult = ui
      .quickPick(['one', 'two', 'three', 'four', 'five', 'six'])
      .then(choice => ui.input(`Selected ${choice}`));
  });
  const search = page.getByLabel('Filter options', { exact: true });
  await search.fill('five');
  await search.press('Enter');
  const prompt = page.getByRole('textbox', { name: 'Selected five' });
  await prompt.fill('confirmed', { timeout: 5000 });
  await prompt.press('Enter');
  assert.equal(await page.evaluate(() => window.pickerResult), 'confirmed');
  console.log('Keyboard selection left the following input open for editing');
}

export async function checkWorkers(page, desktop) {
  assert.equal(
    await page.evaluate(
      () =>
        new Promise((resolve, reject) => {
          const worker = probe.createWorker('dist/worker.js');
          const timer = setTimeout(
            () => reject(new Error('No plugin worker response')),
            10000
          );
          worker.onmessage = ({ data }) => {
            clearTimeout(timer);
            worker.terminate();
            resolve(data);
          };
          worker.onerror = e =>
            reject(new Error(e.message || 'Plugin worker failed'));
          worker.postMessage(21);
        })
    ),
    42
  );
  console.log('Plugin worker returned 42');
  if (desktop) {
    await page.evaluate(async () => {
      const event = probe.node.onEvent('answer', n => {
        window.eventAnswer = n;
        event.dispose();
      });
      await probe.node.emit('question', 21);
    });
    await page.waitForFunction(() => window.eventAnswer === 21);
    await assert.rejects(
      page.evaluate(() => probe.node.call('exit')),
      /stopped/
    );
    assert.equal(await page.evaluate(() => probe.node.call('double', 5)), 10);
    console.log('Utility event, crash and restart passed');
  }
}

export async function checkSidebars(page, desktop) {
  await page
    .locator('[data-matrix="app.sidebar"]')
    .first()
    .waitFor({ state: 'attached' });
  if (desktop) {
    await page.evaluate(() => window.__apis.ui.toggleRightSidebar());
  } else {
    await page.getByTestId('right-sidebar-toggle').first().click();
  }
  await page.getByTestId('sidebar-tab-plugins').first().click();
  await page.locator('[data-matrix="doc.sidebar"]').first().waitFor();
  if (desktop) {
    await page.evaluate(() => window.__apis.ui.toggleRightSidebar());
  } else {
    await page.getByTestId('right-sidebar-close').first().click();
  }
}

export async function checkOverlay(page, root) {
  const pdf = await readFile(join(root, 'tests/fixtures/lorem-ipsum.pdf'));
  const attachment = await page.evaluate(async data => {
    const blob = new Blob([Uint8Array.fromBase64(data)], {
      type: 'application/pdf',
    });
    const sourceId = await probe.storage.blobs.put(blob);
    const store = matrixEditor.store;
    const note = store.getModelsByFlavour('affine:note')[0];
    window.matrixAttachment = store.addBlock(
      'affine:attachment',
      {
        sourceId,
        name: 'sample.pdf',
        type: blob.type,
        size: blob.size,
      },
      note.id,
      0
    );
    return { sourceId, id: window.matrixAttachment };
  }, pdf.toString('base64'));
  await page
    .locator(`affine-attachment[data-block-id="${attachment.id}"]`)
    .first()
    .dblclick({ timeout: 15000 });
  await page.getByTestId('pdf-viewer').first().waitFor({ timeout: 15000 });
  await page
    .locator('[data-matrix="viewer.pdf.overlay"]')
    .first()
    .waitFor({ timeout: 20000 });
  const overlay = await page.evaluate(() => window.overlayProps);
  assert.equal(overlay.blobId, attachment.sourceId);
  assert.equal(overlay.transform.length, 6);
  console.log('PDF overlay', overlay);
  assert(overlay.width > 0 && overlay.height > 0 && overlay.page >= 0);
  await page.keyboard.press('Escape');
  await assertIndexed(
    page,
    'probe',
    'matrixsearchproof',
    attachment.id
  ).finally(async () => {
    console.log(
      'Matching attachment provider calls:',
      await page.evaluate(() => window.matrixIndexed ?? 0)
    );
  });
  await page.evaluate(() => {
    window.lateProvider = probe.search.registerContentProvider(
      async ({ blockId }) => {
        if (blockId !== window.matrixAttachment) {
          return '';
        }
        await new Promise(resolve => setTimeout(resolve, 120));
        return 'latematrixproof';
      }
    );
  });
  await assertIndexed(page, 'probe', 'latematrixproof', attachment.id);
  await page.evaluate(() => lateProvider.dispose());
  await assertIndexed(page, 'probe', 'latematrixproof', attachment.id, false);
}

export async function checkSettings(page, desktop) {
  if (desktop) {
    await page.getByTestId('settings-modal-trigger').first().click();
  } else {
    assert.equal(
      await page.evaluate(() => window.shortcutActivations),
      undefined
    );
    await page.keyboard.press('ControlOrMeta+,');
    await page.waitForFunction(() => window.shortcutActivations === 1);
    console.log('Native AFFiNE settings shortcut activated onCommand observer');
  }
  await page.getByTestId(`plugin-settings-${matrixId}`).first().click();
  await page.locator('[data-matrix="settings"]').first().waitFor();
  await page
    .getByRole('alert')
    .filter({ hasText: 'Fixture mount failed' })
    .first()
    .waitFor();
  console.log('Failed panel isolated alongside a healthy settings slot');
  assert.equal(await page.getByLabel('Greeting').inputValue(), 'initial');
  await page.getByTestId('plugin-settings').first().click();
  if (desktop) {
    await page.getByRole('button', { name: 'Add plugin', exact: true }).click();
    const install = page.getByRole('button', {
      name: 'Install plugin',
      exact: true,
    });
    await page
      .getByLabel('Plugin path or URL')
      .fill(' https://example.test/a.zip ');
    await page.getByLabel('Expected SHA-256').fill('   ');
    assert.equal(await install.isDisabled(), true);
    await page.getByLabel('Expected SHA-256').fill('a'.repeat(64));
    assert.equal(await install.isEnabled(), true);
    await page.getByRole('button', { name: 'Add plugin', exact: true }).click();
  }
  await page
    .getByRole('button', { name: 'Matrix details', exact: true })
    .click();
  await page.locator('[data-matrix="settings"]').first().waitFor();
  await page.getByLabel('Greeting').fill('updated');
  assert.equal(await page.getByLabel('Always visible').isChecked(), false);
  assert.equal(await page.getByLabel('Required caption').inputValue(), '');
  const quantity = page.getByLabel('Required quantity');
  const ratio = page.getByLabel('Required ratio');
  await quantity.fill('0');
  await ratio.fill('0.5');
  await page.getByLabel('Optional count').fill('3');
  await page.getByLabel('Optional weight').fill('2.5');
  await page.getByLabel('Optional limit').fill('4');
  const save = page.getByRole('button', { name: 'Save settings', exact: true });
  const settings = (...keys) =>
    page.evaluate(keys => keys.map(key => probe.settings.get(key)), keys);
  await save.click();
  assert.deepEqual(await settings('greeting', 'visible', 'limit', 'hints'), [
    'updated',
    false,
    4,
    undefined,
  ]);
  assert.deepEqual(await settings('caption', 'subtitle'), ['', undefined]);
  assert.deepEqual(
    await settings('quantity', 'ratio', 'count', 'weight'),
    [0, 0.5, 3, 2.5]
  );
  await page.getByLabel('Optional count').clear();
  await page.getByLabel('Optional weight').clear();
  await quantity.clear();
  await save.click();
  assert.deepEqual(await settings('count', 'weight'), [3, 2.5]);
  await quantity.fill('1');
  await ratio.clear();
  await save.click();
  assert.deepEqual(await settings('quantity', 'ratio'), [0, 0.5]);
  await ratio.fill('1.5');
  // The plugin can update an unrelated field while the form is open.
  await page.evaluate(() => probe.settings.set('greeting', 'external'));
  await page.getByLabel('Optional subtitle').fill('Draft');
  await page.getByLabel('Optional subtitle').clear();
  await page.getByLabel('Show hints', { exact: true }).check();
  await page.getByLabel('Show hints', { exact: true }).uncheck();
  await page.getByLabel('Optional limit').fill('null');
  await save.click();
  assert.deepEqual(await settings('quantity', 'ratio', 'count', 'weight'), [
    1,
    1.5,
    undefined,
    undefined,
  ]);
  assert.deepEqual(await settings('limit', 'hints', 'subtitle'), [
    null,
    false,
    '',
  ]);
  assert.deepEqual(await settings('greeting'), ['external']);
  assert.equal(await page.getByLabel('Greeting').inputValue(), 'external');
  const limit = page.getByLabel('Optional limit');
  await page.evaluate(() => probe.settings.set('limit', 8));
  await expect(limit).toHaveValue('8');
  await limit.fill('invalid');
  await expect(limit).toHaveValue('invalid');
  await save.click();
  assert.deepEqual(await settings('limit'), [8]);
  await limit.clear();
  await save.click();
  assert.deepEqual(await settings('limit'), [undefined]);
  console.log(
    'Settings preserved concurrent changes, rejected invalid input and distinguished omitted, null, empty, zero and false'
  );
}
