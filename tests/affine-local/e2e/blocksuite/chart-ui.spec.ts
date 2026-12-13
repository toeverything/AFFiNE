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
  await block.getByRole('button', { name: 'Voir les données' }).click();
  const value = block.getByLabel('Valeur · 1', { exact: true });
  await value.fill('21');
  await value.press('Backspace');
  await expect(value).toHaveValue('2');
  await value.press('Enter');
  await block.getByRole('tab', { name: 'Graphique', exact: true }).click();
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
  await block.getByRole('button', { name: 'Options du graphique' }).click();
  await page.getByRole('button', { name: 'Supprimer le graphique' }).click();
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
  await block
    .getByRole('button', { name: 'Paramètres du graphique' })
    .press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Modifier le graphique' });
  await dialog.getByLabel('Libellé · ligne 2').fill('Février');
  await dialog.getByLabel('Valeur · ligne 2').fill('28');
  await dialog
    .getByRole('button', { name: 'Enregistrer', exact: true })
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
  const grid = page.getByRole('region', { name: 'Tableur du document' });
  const cell = grid.locator('[data-address="D5"]');
  await cell.click();
  const format = page.getByRole('toolbar', {
    name: 'Mise en forme de la cellule',
  });
  await expect(format).toBeVisible({ timeout: 2000 });
  const rect = (await cell.boundingBox())!;
  const tool = (await format.boundingBox())!;
  expect(tool.y + tool.height).toBeLessThanOrEqual(rect.y);
  expect(tool.y + tool.height).toBeGreaterThan(rect.y - 18);
  await format.getByRole('button', { name: 'Gras' }).click();
  await expect(cell).toHaveCSS('font-weight', '700');
  await page.keyboard.press('Escape');
  await expect(format).toBeHidden();
  await expect(grid.getByText('Format', { exact: true })).toHaveCount(0);
  await expect(grid.getByText(/∑ Fonctions/)).toHaveCount(0);
  const check = grid
    .locator('header')
    .getByRole('button', { name: 'Case à cocher' });
  const paste = grid.getByRole('button', { name: 'Coller des données' });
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
  await clickNewPageButton(page, 'Canevas');
  await page.getByTestId('switch-edgeless-mode-button').click();
  const canvas = page.locator('affine-edgeless-root');
  const notes = canvas.locator('affine-edgeless-note');
  const tool = canvas.locator('.spreadsheet-canvas-insert-chart');
  await expect(tool).toBeVisible();
  const count = await notes.count();
  await tool.click();
  await page.getByText('Graphique autonome', { exact: true }).click();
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
  const sheet = canvas.getByRole('region', { name: 'Tableur sur le canevas' });
  await expect(sheet).toBeVisible();
  await expect(sheet.locator('header')).toHaveCount(0);
  const cell = sheet.locator('[data-address="A1"]');
  await cell.dblclick();
  const editor = sheet.getByLabel('Modifier A1');
  await editor.fill('25');
  await editor.press('Enter');
  await expect(cell).toHaveText('25');
  const grip = sheet.getByTitle('Redimensionner le tableur');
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
  await sheet.getByRole('button', { name: 'Ouvrir le tableur' }).click();
  await expect(
    page
      .getByRole('region', { name: 'Tableur du document' })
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
  const sheet = page.getByRole('region', { name: 'Tableur du document' });
  const address = sheet.getByLabel('Aller à une cellule');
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
  const edit = sheet.getByLabel('Modifier XFD1048576');
  await edit.fill('=SUM(3;4)');
  await edit.press('Enter');
  await expect(cell).toHaveText('7');
});
