import { test } from '@affine-test/kit/playwright';
import { clickNewPageButton } from '@affine-test/kit/utils/page-logic';
import { expect } from '@playwright/test';

test('a chart can be selected, deleted and restored in a note', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Sélection');
  await page.getByTestId('header-dropDownButton').click();
  await page.getByTestId('insert-chart').click();
  const block = page.locator('affine-page-root affine-chart-block');
  await block.getByRole('button', { name: 'View data' }).click();
  const value = block.getByLabel('Value · 1', { exact: true });
  await value.fill('21');
  await value.press('Backspace');
  await expect(value).toHaveValue('2');
  await value.press('Enter');
  await block.getByRole('tab', { name: 'Chart', exact: true }).click();
  const plot = block.locator('svg[role=img]');
  await expect(plot).toContainText('1 · 2');
  await plot.getByRole('button', { name: '1 · 2', exact: true }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(block.locator('affine-block-selection')).toBeVisible({
    timeout: 2000,
  });
  await page.keyboard.press('Backspace');
  await expect(block).toHaveCount(0, { timeout: 3000 });
  await page.keyboard.press('ControlOrMeta+z');
  await expect(plot).toContainText('1 · 2');
  await plot.click({ position: { x: 14, y: 14 } });
  await page.keyboard.press('Delete');
  await expect(block).toHaveCount(0);
  await page.keyboard.press('ControlOrMeta+z');
  await expect(plot).toContainText('1 · 2');
  await block.getByRole('button', { name: 'Chart options' }).click();
  await page.getByRole('button', { name: 'Delete chart' }).click();
  await expect(block).toHaveCount(0);
});

test('a chart keeps selection after saving settings with a previous text caret', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Graphique après un paragraphe');
  await page.locator('doc-title .inline-editor').first().press('Enter');
  await page.keyboard.insertText('Conserver cette phrase.');
  const paragraph = page.locator('affine-page-root affine-paragraph').first();
  await expect(paragraph).toContainText('Conserver cette phrase.');
  await page.getByTestId('header-dropDownButton').click();
  await page.getByTestId('insert-chart').click();
  const block = page.locator('affine-page-root affine-chart-block');
  await block.getByRole('button', { name: 'Chart settings' }).press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Edit chart' });
  await dialog.getByLabel('Label · row 2').fill('Février');
  await dialog.getByLabel('Value · row 2').fill('28');
  await dialog
    .getByRole('button', { name: 'Save', exact: true })
    .press('Enter');
  await block
    .getByRole('button', { name: 'Février · 28', exact: true })
    .click();
  await expect(block.locator('affine-block-selection')).toBeVisible({
    timeout: 2000,
  });
  await page.keyboard.press('Backspace');
  await expect(block).toHaveCount(0, { timeout: 3000 });
  await expect(paragraph).toContainText('Conserver cette phrase.');
});

test('the spreadsheet formats the clicked cell and groups checkbox with the other actions', async ({
  page,
}) => {
  await page.setViewportSize({ width: 1000, height: 800 });
  await page.goto('/');
  await clickNewPageButton(page, 'Mise en forme');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const grid = page.getByRole('region', { name: 'Document spreadsheet' });
  const cell = grid.locator('[data-address="D5"]');
  await cell.click();
  const format = page.getByRole('toolbar', {
    name: 'Cell formatting',
  });
  await expect(format).toBeVisible({ timeout: 2000 });
  const rect = (await cell.boundingBox())!;
  const tool = (await format.boundingBox())!;
  expect(tool.y + tool.height).toBeLessThanOrEqual(rect.y);
  expect(tool.y + tool.height).toBeGreaterThan(rect.y - 18);
  await format.getByRole('button', { name: 'Bold' }).click();
  await expect(cell).toHaveCSS('font-weight', '700');
  await page.keyboard.press('Escape');
  await expect(format).toBeHidden();
  await expect(grid.getByText('Format', { exact: true })).toHaveCount(0);
  await expect(grid.getByText(/∑ Fonctions/)).toHaveCount(0);
  const check = grid
    .locator('header')
    .getByRole('button', { name: 'Checkbox' });
  const paste = grid.getByRole('button', { name: 'Paste data' });
  expect((await check.boundingBox())!.y).toBe((await paste.boundingBox())!.y);
  await check.click();
  const checkbox = cell.getByRole('checkbox');
  // The global input reset can hide the native checkmark while checked stays true.
  await expect(checkbox).not.toHaveCSS('appearance', 'none', { timeout: 2000 });
  await checkbox.check();
  await expect(checkbox).toBeChecked();
  const next = grid.locator('[data-address="E6"]');
  await next.dblclick();
  await expect(format).toBeHidden();
  await page.keyboard.press('Escape');
});

test('a floating chart uses the canvas resize handles and retains its size', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Edgeless');
  await page.getByTestId('switch-edgeless-mode-button').click();
  const canvas = page.locator('affine-edgeless-root');
  const notes = canvas.locator('affine-edgeless-note');
  const tool = canvas.locator('.spreadsheet-canvas-insert-chart');
  await expect(tool).toBeVisible();
  const count = await notes.count();
  await tool.click();
  await page.getByText('Standalone chart', { exact: true }).click();
  const chart = canvas.locator('affine-edgeless-chart');
  await expect(chart).toBeInViewport();
  await expect(notes).toHaveCount(count);
  const handle = page.locator('.handle[aria-label="bottom-right"] .resize');
  await expect(handle).toBeVisible();
  await handle.hover();
  const size = await chart.evaluate(e => [e.clientWidth, e.clientHeight]);
  const box = (await handle.boundingBox())!;
  const x = box.x + box.width / 2,
    y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + 72, y + 42, { steps: 10 });
  await page.mouse.up();
  await expect
    .poll(() => chart.evaluate(e => e.clientWidth))
    .toBeGreaterThan(size[0] + 35);
  await expect
    .poll(() => chart.evaluate(e => e.clientHeight))
    .toBeGreaterThan(size[1] + 20);
  const resized = await chart.evaluate(e => [e.clientWidth, e.clientHeight]);
  await page.getByTestId('switch-page-mode-button').click();
  await expect(page.locator('affine-page-root affine-chart-block')).toHaveCount(
    0
  );
  await page.getByTestId('switch-edgeless-mode-button').click();
  await expect(chart).toBeVisible();
  expect(await chart.evaluate(e => [e.clientWidth, e.clientHeight])).toEqual(
    resized
  );
});

test('a dropped spreadsheet stays editable and resizable in one frame', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Tableur flottant');
  await page.getByTestId('switch-edgeless-mode-button').click();
  const canvas = page.locator('affine-edgeless-root');
  const source = page.locator('[data-spreadsheet-drag-handle=true]');
  const target = canvas.locator('.edgeless-background');
  await source.dragTo(target, { targetPosition: { x: 120, y: 145 } });
  const sheet = canvas.getByRole('region', { name: 'Spreadsheet on canvas' });
  await expect(sheet).toBeVisible();
  await expect(sheet.locator('header')).toHaveCount(0);
  const cell = sheet.locator('[data-address="A1"]');
  await cell.dblclick();
  const editor = sheet.getByLabel('Edit A1');
  await editor.fill('25');
  await editor.press('Enter');
  await expect(cell).toHaveText('25');
  const grip = sheet.getByTitle('Resize spreadsheet');
  const old = await sheet.evaluate(e => [e.clientWidth, e.clientHeight]);
  await grip.hover();
  const box = (await grip.boundingBox())!;
  const x = box.x + box.width / 2,
    y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + 55, y + 20, { steps: 10 });
  await page.mouse.up();
  await expect
    .poll(() => sheet.evaluate(e => e.clientWidth))
    .toBeGreaterThan(old[0]);
  const resized = await sheet.evaluate(e => [e.clientWidth, e.clientHeight]);
  await sheet.getByRole('button', { name: 'Open spreadsheet' }).click();
  await expect(
    page
      .getByRole('region', { name: 'Document spreadsheet' })
      .locator('[data-address="A1"]')
  ).toHaveText('25');
  await page.getByTestId('switch-edgeless-mode-button').click();
  await expect(cell).toHaveText('25');
  expect(await sheet.evaluate(e => [e.clientWidth, e.clientHeight])).toEqual(
    resized
  );
});

test('keyboard navigation reveals clipped cells and the last grid cell remains editable', async ({
  page,
}) => {
  await page.setViewportSize({ width: 1150, height: 532 });
  await page.goto('/');
  await clickNewPageButton(page, 'Dernière cellule');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  const address = sheet.getByLabel('Go to cell');
  const first = sheet.locator('[data-address="A1"]');
  await first.click();
  const viewport = sheet.locator('.spreadsheet-viewport');
  const cellSize = (await first.boundingBox())!;
  const height = await viewport.evaluate(el => el.clientHeight);
  const lastFullRow = Math.floor(height / cellSize.height) - 1;
  await sheet.locator(`[data-address="A${lastFullRow}"]`).click();
  await page.keyboard.press('ArrowDown');
  await expect(
    sheet.locator(`[data-address="A${lastFullRow + 1}"]`)
  ).toBeInViewport({ ratio: 0.99, timeout: 2500 });
  await address.fill('XFD1048576');
  await address.press('Enter');
  const cell = sheet.locator('[data-address="XFD1048576"]');
  await expect(cell).toHaveAttribute('aria-selected', 'true');
  await expect(cell).toBeInViewport({ ratio: 0.99, timeout: 2500 });
  await page.keyboard.press('F2');
  const edit = sheet.getByLabel('Edit XFD1048576');
  await edit.fill('=SUM(3;4)');
  await edit.press('Enter');
  await expect(cell).toHaveText('7');
});

test('French sheet, chart settings and formulas survive a switch to English', async ({
  page,
}) => {
  await page.addInitScript(() => {
    if (!localStorage.getItem('global-cache:i18n_lng'))
      localStorage.setItem('global-cache:i18n_lng', JSON.stringify('fr'));
  });
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('lang', 'fr');
  await clickNewPageButton(page, 'Atelier');
  const sheetButton = page.getByTestId('switch-spreadsheet-mode-button');
  await sheetButton.click();
  const sheet = page.getByRole('region', { name: 'Tableur du document' });
  await sheet.getByRole('button', { name: 'Coller des données' }).click();
  const dialog = page.getByRole('dialog', { name: 'Coller des données' });
  await dialog.getByRole('button', { name: 'Charger l’exemple' }).click();
  await dialog.getByRole('button', { name: 'Importer en A1' }).click();
  await sheet.locator('[data-address="B3"]').click();
  const field = sheet.getByLabel('Valeur ou formule');
  await field.fill('=SO');
  await expect(sheet.getByRole('option').first()).toContainText(
    'Additionner les valeurs'
  );
  await field.fill('=SOMME(12;9)');
  await field.press('Enter');
  await sheet.getByRole('button', { name: 'Insérer un graphique' }).click();
  await sheet.getByRole('button', { name: 'Insérer dans la note' }).click();
  const chart = page.locator('affine-page-root affine-chart-block').first();
  await expect(chart.getByRole('img', { name: 'Ventes' })).toContainText(
    'Février · 21'
  );
  await chart.getByRole('button', { name: 'Paramètres du graphique' }).click();
  const settings = page.getByRole('dialog', { name: 'Modifier le graphique' });
  await expect(settings.getByRole('tab', { name: 'Données' })).toBeVisible();
  await expect(settings.getByLabel('Source des données')).toHaveValue('sheet');
  await settings.getByRole('button', { name: 'Annuler' }).click();
  await page.evaluate(() =>
    localStorage.setItem('global-cache:i18n_lng', JSON.stringify('en'))
  );
  await page.reload();
  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  await expect(chart.getByRole('tab', { name: 'Data' })).toBeVisible();
  await expect(chart.getByRole('img', { name: 'Ventes' })).toContainText(
    'Février · 21'
  );
  await sheetButton.click();
  const english = page.getByRole('region', { name: 'Document spreadsheet' });
  await english.locator('[data-address="B3"]').click();
  await expect(english.getByLabel('Value or formula')).toHaveValue(
    '=SOMME(12;9)'
  );
});

test('a composition stays in the cell and Tab can leave the grid in both directions', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Keyboard');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  const first = sheet.locator('[data-address="A1"]');
  await first.dblclick();
  const input = first.locator('input');
  await input.fill('東京');
  for (const key of ['Enter', 'Tab', 'Escape']) {
    await input.dispatchEvent('keydown', {
      key,
      isComposing: true,
      bubbles: true,
      cancelable: true,
    });
    await expect(input).toBeFocused();
  }
  await input.press('Tab');
  await expect(first).toHaveText('東京');
  await expect(sheet.locator('[data-address="B1"]')).toBeFocused();
  await page.keyboard.press('Shift+Tab');
  await expect(first).toBeFocused();
  await page.keyboard.press('Shift+Tab');
  await expect(sheet.locator('[data-address]:focus')).toHaveCount(0);
  await first.click();
  await page.keyboard.press('Tab');
  await expect(sheet.locator('[data-address="B1"]')).toBeFocused();
  const cells = sheet.locator('[data-address]:focus');
  const columns = await sheet.locator('[data-address$="1"]').count();
  for (let i = 0; i < columns && (await cells.count()); i++)
    await page.keyboard.press('Tab');
  await expect(cells).toHaveCount(0);
});
