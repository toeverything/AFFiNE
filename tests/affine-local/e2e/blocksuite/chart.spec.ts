import { readFile } from 'node:fs/promises';

import { createTable } from '@affine-test/kit/bs/table';
import { test } from '@affine-test/kit/playwright';
import {
  clickNewPageButton,
  waitForEditorLoad,
} from '@affine-test/kit/utils/page-logic';
import { expect, type Page } from '@playwright/test';

async function openExample(page: Page) {
  const sidebar = page.getByRole('navigation').first();
  const link = sidebar.getByText('Explore charts', { exact: true });
  const folder = sidebar.getByText('First Folder', { exact: true });
  await expect(folder).toBeVisible();
  if (!(await link.isVisible())) await folder.click();
  await expect(link).toHaveCount(1);
  await link.click();
}

test('a sheet chart stays editable in a note and on the canvas after reload', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Budget');
  const sheetButton = page.getByTestId('switch-spreadsheet-mode-button');
  const noteButton = page.getByTestId('switch-page-mode-button');
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  await sheetButton.click();
  const field = sheet.getByLabel('Value or formula');
  for (const [address, value] of [
    ['A1', 'Mois'],
    ['B1', 'Budget'],
    ['A2', 'Janvier'],
    ['B2', '=SOMME(2;3)'],
  ]) {
    await sheet.locator(`[data-address="${address}"]`).click();
    await field.fill(value);
    await field.press('Enter');
  }
  await sheet.getByRole('button', { name: 'Insert chart' }).click();
  const plot = { name: 'Budget', exact: true };
  await expect(sheet.getByRole('img', plot)).toContainText('Janvier · 5');
  const place = async (label: string) => {
    await sheet.getByRole('button', { name: 'Chart options' }).click();
    await page
      .getByRole('dialog')
      .getByRole('button', { name: label, exact: true })
      .click();
  };
  await sheet
    .getByRole('button', { name: 'Insert into page', exact: true })
    .click();
  const note = page.locator('affine-page-root affine-chart-block');
  await expect(note.getByRole('img', plot)).toContainText('Janvier · 5');
  await sheetButton.click();
  await sheet.locator('[data-address="B2"]').click();
  await field.fill('=SOMME(7;4)');
  await field.press('Enter');
  await noteButton.click();
  await expect(note.getByRole('img', plot)).toContainText('Janvier · 11');
  await page.reload();
  await expect(note.getByRole('img', plot)).toContainText('Janvier · 11');
  await note.getByRole('tab', { name: 'Data' }).click();
  const source = note.getByRole('textbox', { name: 'Value · B2' });
  await source.fill('12');
  await source.press('Enter');
  await sheetButton.click();
  await expect(sheet.getByRole('img', plot)).toContainText('Janvier · 12');
  await place('Insert into page');
  await expect(note).toHaveCount(1);

  await sheetButton.click();
  await place('Place on canvas');
  const card = page.locator('affine-edgeless-chart');
  await expect(card).toBeInViewport();
  await card.getByRole('tab', { name: 'Data' }).click();
  const value = card.getByRole('textbox', { name: 'Value · B2' });
  await value.fill('23');
  await value.press('Enter');
  await noteButton.click();
  await expect(note.getByRole('img', plot)).toContainText('Janvier · 23');
  await page.reload();
  await expect(note.getByRole('img', plot)).toContainText('Janvier · 23');
  await sheetButton.click();
  await place('Remove from this view');
  await expect(sheet.locator('affine-chart-view')).toHaveCount(0);
  await noteButton.click();
  await expect(note.getByRole('img', plot)).toBeVisible();
});

test('desktop sheet remembers its cell and viewport when revisiting a note', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Position du tableur');
  const sheetButton = page.getByTestId('switch-spreadsheet-mode-button');
  const noteButton = page.getByTestId('switch-page-mode-button');
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  await sheetButton.click();
  const address = sheet.getByLabel('Go to cell');
  await address.fill('N120');
  await address.press('Enter');
  const cell = sheet.locator('[data-address="O121"]');
  await cell.click();
  await expect(cell).toHaveAttribute('aria-selected', 'true');
  const viewport = sheet.locator('.spreadsheet-viewport');
  const offset = () =>
    viewport.evaluate(element => ({
      top: element.scrollTop,
      left: element.scrollLeft,
    }));
  const before = await offset();
  expect(before.top).toBeGreaterThan(0);
  expect(before.left).toBeGreaterThan(0);
  await noteButton.click();
  await expect(sheet).toBeHidden();
  await sheetButton.click();
  await expect(address).toHaveValue('O121');
  await expect(cell).toHaveAttribute('aria-selected', 'true');
  expect(await offset()).toEqual(before);
});

test('the slash menu creates a chart with editable data in an empty note', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page);
  await waitForEditorLoad(page);
  await page.keyboard.press('Enter');
  await page.keyboard.press('/');
  const slash = page.locator('affine-slash-menu');
  await expect(slash.locator('.slash-menu')).toBeVisible();
  await page.keyboard.type('chart');
  await slash.getByTestId('Chart from spreadsheet').click();
  const chart = page.locator('affine-page-root affine-chart-block');
  await chart.getByRole('button', { name: 'View data' }).click();
  const value = chart.getByRole('textbox', { name: 'Value · B2' });
  await value.fill('7');
  await value.press('Enter');
  await chart.getByRole('tab', { name: 'Chart', exact: true }).click();
  await expect(chart.getByRole('img', { name: 'Chart' })).toContainText(
    'B2 · 7'
  );
});

test('a chart created from an AFFiNE table updates the source cell', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page);
  await waitForEditorLoad(page);
  await page.keyboard.press('Enter');
  await createTable(page);
  await page.getByTestId('header-dropDownButton').click();
  await page.getByTestId('insert-chart').click();
  const chart = page.locator('affine-page-root affine-chart-block');
  await chart.getByRole('tab', { name: 'Data' }).click();
  const value = chart.getByRole('textbox', { name: 'Cell2 · 2' });
  await value.fill('34');
  await value.press('Enter');
  await expect(page.locator('affine-table-cell').last()).toContainText('34');
});

test('the canvas chart tool adds an editable chart beside existing notes', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page);
  await page.getByTestId('switch-edgeless-mode-button').click();
  const canvas = page.locator('affine-edgeless-root');
  const tool = canvas.locator('.spreadsheet-canvas-insert-chart');
  await tool.click();
  await page.getByText('Chart from spreadsheet', { exact: true }).click();
  const chart = canvas.locator('affine-edgeless-chart');
  await expect(chart).toBeInViewport();
  await chart.getByRole('button', { name: 'View data' }).click();
  const value = chart.getByRole('textbox', { name: 'Value · B2' });
  await value.fill('9');
  await value.press('Enter');
  await chart.getByRole('tab', { name: 'Chart', exact: true }).click();
  await expect(chart.getByRole('img', { name: 'Chart' })).toContainText(
    'B2 · 9'
  );
});

test('the in-app example keeps both sources live across modes and reopens the same document', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Mon document');
  const original = page.url();
  await openExample(page);
  const note = page.locator('affine-page-root');
  const sales = note.locator('affine-chart-block').first();
  const orders = note.locator('affine-chart-block').nth(1);
  const salesPlot = { name: 'Sales', exact: true };
  const ordersPlot = { name: 'Orders by channel', exact: true };
  await expect(sales.getByRole('img', salesPlot)).toContainText(
    'February · 18'
  );
  await expect(orders.getByRole('img', ordersPlot)).toContainText('Online · 6');
  const example = new URL(page.url()).pathname;
  expect(example).not.toBe(new URL(original).pathname);
  await sales.getByRole('tab', { name: 'Data' }).click();
  const february = sales.getByRole('textbox', { name: 'Value · B3' });
  await february.fill('24');
  await february.press('Enter');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  await expect(sheet.locator('[data-address="B3"]')).toHaveText('24');
  await expect(sheet.getByRole('img', salesPlot)).toContainText(
    'February · 24'
  );

  const paste = sheet.getByRole('button', { name: 'Paste data' });
  const dialog = page.getByRole('dialog', { name: 'Paste data' });
  await paste.click();
  await dialog.getByRole('button', { name: 'Load example' }).click();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(sheet.locator('[data-address="B4"]')).toHaveText('15');
  await paste.click();
  await dialog.getByRole('button', { name: 'Load example' }).click();
  await dialog.getByRole('button', { name: 'Import at A1' }).click();
  await expect(sheet.getByRole('img', salesPlot)).toContainText('March · 21');

  await page.getByTestId('switch-edgeless-mode-button').click();
  const canvas = page.locator('affine-edgeless-root');
  const card = canvas.locator('affine-edgeless-note').filter({
    has: page.locator('affine-table'),
  });
  await expect(canvas.getByRole('img', salesPlot)).toContainText('March · 21');
  await card.dblclick();
  await card.getByRole('tab', { name: 'Data' }).click();
  const boutique = card.getByRole('textbox', { name: 'Orders · 2' });
  await boutique.fill('11');
  await boutique.press('Enter');
  await page.getByTestId('switch-page-mode-button').click();
  await expect(note.locator('affine-table-cell').nth(3)).toContainText('11');
  await expect(orders.getByRole('img', ordersPlot)).toContainText('Store · 11');
  await page.reload();
  await expect(sales.getByRole('img', salesPlot)).toContainText('March · 21');
  await page.goto(original);
  await expect(note.locator('affine-chart-block')).toHaveCount(0);
  await openExample(page);
  await expect(page).toHaveURL(url => url.pathname === example);
  await expect(orders.getByRole('img', ordersPlot)).toContainText('Store · 11');
});

test('the document list opens an example with an editable native table and CSV imports', async ({
  page,
}) => {
  await page.goto('/');
  await page.getByRole('link', { name: 'All docs', exact: true }).click();
  await page.getByTestId('new-page-button-trigger').locator('svg').click();
  await expect(
    page.getByTestId('new-spreadsheet-button-in-all-page')
  ).toBeVisible();
  await expect(page.getByTestId('open-chart-example')).toHaveCount(0);
  await page.keyboard.press('Escape');
  await page
    .getByTestId('doc-list-item-title')
    .filter({ hasText: 'Explore charts' })
    .click();
  const note = page.locator('affine-page-root');
  const online = note
    .getByRole('row', { name: 'Online 6' })
    .getByRole('cell', { name: '6', exact: true });
  await online.dblclick();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.type('10');
  await note
    .getByText('From a table on the page to a chart', { exact: true })
    .click();
  await expect(
    note.getByRole('img', { name: 'Orders by channel' })
  ).toContainText('Online · 10');

  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  await sheet.getByRole('button', { name: 'Paste data' }).click();
  const dialog = page.getByRole('dialog', { name: 'Paste data' });
  await dialog
    .getByLabel('Data to import')
    .fill('Mois\tVentes\nJanvier\t7\nFévrier\t8\nMars\t9');
  await dialog.getByRole('button', { name: 'Import at A1' }).click();
  await expect(sheet.getByRole('img', { name: 'Sales' })).toContainText(
    'Janvier · 7'
  );
  const chooser = page.waitForEvent('filechooser');
  await page.getByTestId('header-dropDownButton').click();
  await page.getByTestId('import-csv').click();
  await (
    await chooser
  ).setFiles({
    name: 'ventes.csv',
    mimeType: 'text/csv',
    buffer: Buffer.from('Mois;Ventes\nJanvier;24\nFévrier;30\nMars;42'),
  });
  await page.getByTestId('switch-page-mode-button').click();
  await expect(note.getByRole('img', { name: 'Sales' })).toContainText(
    'Mars · 42'
  );
});

test('duplicating a document preserves both linked sources and edits only the copy', async ({
  page,
}) => {
  await page.goto('/');
  await openExample(page);
  const note = page.locator('affine-page-root');
  const sales = note.getByRole('img', { name: 'Sales', exact: true });
  const orders = note.getByRole('img', {
    name: 'Orders by channel',
    exact: true,
  });
  await expect(sales).toContainText('February · 18');
  await expect(orders).toContainText('Online · 6');
  const original = page.url();
  await page.reload();
  await expect(sales).toBeVisible();
  await page.getByTestId('header-dropDownButton').click();
  await page.getByTestId('editor-option-menu-duplicate').press('Enter');
  await expect(page.locator('doc-title .inline-editor').first()).toHaveText(
    /Explore charts\(1\)/
  );
  await expect(sales).toContainText('February · 18');
  await expect(orders).toContainText('Online · 6');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  await sheet.locator('[data-address="B3"]').click();
  await sheet.getByLabel('Value or formula').fill('37');
  await sheet.getByLabel('Value or formula').press('Enter');
  await page.getByTestId('switch-page-mode-button').click();
  const cell = note
    .getByRole('row', { name: 'Online 6' })
    .getByRole('cell', { name: '6', exact: true });
  await cell.dblclick();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.type('14');
  await note
    .getByText('From a table on the page to a chart', { exact: true })
    .click();
  await expect(orders).toContainText('Online · 14');
  await page.reload();
  await expect(sales).toContainText('February · 37');
  await expect(orders).toContainText('Online · 14');
  await page.goto(original);
  await expect(sales).toContainText('February · 18');
  await expect(orders).toContainText('Online · 6');
});

test('changing the default mode from the document menu leaves the spreadsheet', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Edgeless');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  await expect(sheet).toBeVisible();
  await sheet.getByRole('button', { name: 'Set as default' }).click();
  await page.getByTestId('header-dropDownButton').click();
  await page.getByTestId('editor-option-menu-edgeless').press('Enter');
  await expect(sheet).toBeHidden();
  await expect(page.locator('affine-edgeless-root')).toBeVisible();
  await page.reload();
  await expect(page.locator('affine-edgeless-root')).toBeVisible();
  await expect(sheet).toBeHidden();
});

test('the spreadsheet exports and reimports accented text, checkbox values and calculated results', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Export');
  const openSheet = page.getByTestId('switch-spreadsheet-mode-button');
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  await openSheet.click();
  const field = sheet.getByLabel('Value or formula');
  await sheet.locator('[data-address="A1"]').click();
  await field.fill('Été; "Nord"');
  await field.press('Enter');
  await sheet.locator('[data-address="B1"]').click();
  await field.fill('=SOMME(4;8)');
  await field.press('Enter');
  await sheet.locator('[data-address="C1"]').click();
  await sheet.getByRole('button', { name: 'Checkbox' }).click();
  await sheet.locator('[data-address="C1"] input').check();
  await page.getByTestId('header-dropDownButton').click();
  await page.getByTestId('export-menu').hover();
  const download = page.waitForEvent('download');
  await page.getByTestId('export-to-csv').click();
  const csv = await download;
  expect(csv.suggestedFilename()).toBe('Spreadsheet.csv');
  const bytes = await readFile((await csv.path())!);
  expect(bytes.toString('utf8')).toBe('\ufeff"Été; ""Nord""";"12";"VRAI"');
  await clickNewPageButton(page, 'Réimport');
  await openSheet.click();
  const firstCell = sheet.locator('[data-address="A1"]');
  await expect(firstCell).toHaveText('');
  await firstCell.click();
  await page.getByTestId('header-dropDownButton').click();
  const [chooser] = await Promise.all([
    page.waitForEvent('filechooser'),
    page.getByTestId('import-csv').click(),
  ]);
  await chooser.setFiles({
    name: csv.suggestedFilename(),
    mimeType: 'text/csv',
    buffer: bytes,
  });
  await expect(sheet.locator('[data-address="A1"]')).toHaveText('Été; "Nord"');
  await expect(sheet.locator('[data-address="B1"]')).toHaveText('12');
  await expect(sheet.locator('[data-address="C1"]')).toHaveText('VRAI');
});

test('a document snapshot restores the sheet, both charts and their editable sources', async ({
  page,
}) => {
  await page.goto('/');
  const menu = page.getByTestId('header-dropDownButton');
  await expect(menu).toBeVisible({ timeout: 30000 });
  await menu.click();
  await expect(page.getByTestId('insert-chart')).toBeVisible();
  await expect(page.getByTestId('open-chart-example')).toHaveCount(0);
  await page.keyboard.press('Escape');
  await openExample(page);
  const note = page.locator('affine-page-root');
  const sales = note.getByRole('img', { name: 'Sales', exact: true });
  const orders = note.getByRole('img', {
    name: 'Orders by channel',
    exact: true,
  });
  await expect(sales).toContainText('February · 18');
  const documentId = await note.evaluate(
    root => (root as HTMLElement & { store: { id: string } }).store.id
  );
  await expect(page).toHaveURL(url => url.pathname.endsWith('/' + documentId));
  const original = page.url();
  await page.reload();
  await expect(sales).toContainText('February · 18');
  await menu.click();
  await page.getByTestId('export-menu').press('ArrowRight');
  const downloaded = page.waitForEvent('download');
  await page.getByTestId('export-to-snapshot').click();
  const zip = await downloaded;
  const bytes = await readFile((await zip.path())!);
  await clickNewPageButton(page, 'Restaurer une archive');
  const beforeImport = page.url();
  await menu.click();
  await page.getByTestId('editor-option-menu-import').press('Enter');
  const chooser = page.waitForEvent('filechooser');
  await page.getByTestId('editor-option-menu-import-snapshot').click();
  await (
    await chooser
  ).setFiles({
    name: zip.suggestedFilename(),
    mimeType: 'application/zip',
    buffer: bytes,
  });
  await page.getByRole('button', { name: 'Complete', exact: true }).click();
  await expect(page).not.toHaveURL(beforeImport);
  await expect(page).not.toHaveURL(original);
  await expect(sales).toContainText('February · 18');
  await expect(orders).toContainText('Online · 6');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  await sheet.locator('[data-address="B3"]').click();
  await sheet.getByLabel('Value or formula').fill('45');
  await sheet.getByLabel('Value or formula').press('Enter');
  await page.getByTestId('switch-page-mode-button').click();
  await expect(sales).toContainText('February · 45');
  await page.goto(original);
  await expect(sales).toContainText('February · 18');
});

test('a linked chart and the spreadsheet stay in sync across two open tabs', async ({
  page,
  context,
}) => {
  await page.goto('/');
  await openExample(page);
  const plot = { name: 'Sales', exact: true };
  const charts = 'affine-page-root affine-chart-block';
  await expect(
    page.locator(charts).first().getByRole('img', plot)
  ).toContainText('February · 18');
  const reader = await context.newPage();
  await reader.goto(page.url());
  const chart = reader.locator(charts).first();
  const sales = chart.getByRole('img', plot);
  await expect(sales).toContainText('February · 18');

  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  const cell = sheet.locator('[data-address="B3"]');
  await cell.click();
  const field = sheet.getByLabel('Value or formula');
  await field.fill('37');
  await field.press('Enter');
  await expect(sales).toContainText('February · 37');

  await chart.getByRole('tab', { name: 'Data' }).click();
  const source = chart.getByRole('textbox', { name: 'Value · B3' });
  await source.fill('41');
  await source.press('Enter');
  await expect(cell).toHaveText('41');
  await reader.reload();
  await expect(sales).toContainText('February · 41');
  await reader.close();
});

test('English UI round-trips a French sparse CSV without moving distant cells to A1', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'CSV');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  const menu = page.getByTestId('header-dropDownButton');
  await menu.click();
  const [chooser] = await Promise.all([
    page.waitForEvent('filechooser'),
    page.getByTestId('import-csv').click(),
  ]);
  await chooser.setFiles({
    name: 'Tableur-cellules (1).csv',
    mimeType: 'text/csv',
    buffer: Buffer.from('\ufeffCellule;Valeur\r\nXFD1048576;"Février"'),
  });
  await expect(page.getByTestId('import-csv')).toBeHidden();
  const address = sheet.getByLabel('Go to cell');
  await address.fill('XFD1048576');
  await address.press('Enter');
  await expect(sheet.locator('[data-address="XFD1048576"]')).toHaveText(
    'Février'
  );
  await menu.click();
  await page.getByTestId('export-menu').press('ArrowRight');
  const download = page.waitForEvent('download');
  await page.getByTestId('export-to-csv').click();
  const file = await download;
  expect(file.suggestedFilename()).toBe('Spreadsheet-cells.csv');
  expect(await readFile((await file.path())!, 'utf8')).toBe(
    '\ufeffCell;Value\r\nXFD1048576;"Février"'
  );
});
