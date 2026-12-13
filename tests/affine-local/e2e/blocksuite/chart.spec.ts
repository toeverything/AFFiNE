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
  const link = sidebar.getByText('Découvrir les graphiques', { exact: true });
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
  const sheet = page.getByRole('region', { name: 'Tableur du document' });
  await sheetButton.click();
  const field = sheet.getByLabel('Valeur ou formule');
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
  await sheet.getByRole('button', { name: 'Insérer un graphique' }).click();
  const plot = { name: 'Budget', exact: true };
  await expect(sheet.getByRole('img', plot)).toContainText('Janvier · 5');
  const place = async (label: string) => {
    await sheet.getByRole('button', { name: 'Options du graphique' }).click();
    await page
      .getByRole('dialog')
      .getByRole('button', { name: label, exact: true })
      .click();
  };
  await sheet
    .getByRole('button', { name: 'Insérer dans la note', exact: true })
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
  await note.getByRole('tab', { name: 'Données' }).click();
  const source = note.getByRole('textbox', { name: 'Valeur · B2' });
  await source.fill('12');
  await source.press('Enter');
  await sheetButton.click();
  await expect(sheet.getByRole('img', plot)).toContainText('Janvier · 12');
  await place('Insérer dans la note');
  await expect(note).toHaveCount(1);

  await sheetButton.click();
  await place('Placer sur le canevas');
  const card = page.locator('affine-edgeless-chart');
  await expect(card).toBeInViewport();
  await card.getByRole('tab', { name: 'Données' }).click();
  const value = card.getByRole('textbox', { name: 'Valeur · B2' });
  await value.fill('23');
  await value.press('Enter');
  await noteButton.click();
  await expect(note.getByRole('img', plot)).toContainText('Janvier · 23');
  await page.reload();
  await expect(note.getByRole('img', plot)).toContainText('Janvier · 23');
  await sheetButton.click();
  await place('Retirer de cette vue');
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
  const sheet = page.getByRole('region', { name: 'Tableur du document' });
  await sheetButton.click();
  const address = sheet.getByLabel('Aller à une cellule');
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
  await page.keyboard.type('graphique');
  await slash.getByTestId('Graphique du tableur').click();
  const chart = page.locator('affine-page-root affine-chart-block');
  await chart.getByRole('button', { name: 'Voir les données' }).click();
  const value = chart.getByRole('textbox', { name: 'Valeur · B2' });
  await value.fill('7');
  await value.press('Enter');
  await chart.getByRole('tab', { name: 'Graphique', exact: true }).click();
  await expect(chart.getByRole('img', { name: 'Graphique' })).toContainText(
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
  await chart.getByRole('tab', { name: 'Données' }).click();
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
  await page.getByText('Graphique du tableur', { exact: true }).click();
  const chart = canvas.locator('affine-edgeless-chart');
  await expect(chart).toBeInViewport();
  await chart.getByRole('button', { name: 'Voir les données' }).click();
  const value = chart.getByRole('textbox', { name: 'Valeur · B2' });
  await value.fill('9');
  await value.press('Enter');
  await chart.getByRole('tab', { name: 'Graphique', exact: true }).click();
  await expect(chart.getByRole('img', { name: 'Graphique' })).toContainText(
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
  const salesPlot = { name: 'Ventes', exact: true };
  const ordersPlot = { name: 'Commandes par canal', exact: true };
  await expect(sales.getByRole('img', salesPlot)).toContainText('Février · 18');
  await expect(orders.getByRole('img', ordersPlot)).toContainText(
    'En ligne · 6'
  );
  const example = new URL(page.url()).pathname;
  expect(example).not.toBe(new URL(original).pathname);
  await sales.getByRole('tab', { name: 'Données' }).click();
  const february = sales.getByRole('textbox', { name: 'Valeur · B3' });
  await february.fill('24');
  await february.press('Enter');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Tableur du document' });
  await expect(sheet.locator('[data-address="B3"]')).toHaveText('24');
  await expect(sheet.getByRole('img', salesPlot)).toContainText('Février · 24');

  const paste = sheet.getByRole('button', { name: 'Coller des données' });
  const dialog = page.getByRole('dialog', { name: 'Coller des données' });
  await paste.click();
  await dialog.getByRole('button', { name: 'Charger l’exemple' }).click();
  await dialog.getByRole('button', { name: 'Annuler' }).click();
  await expect(sheet.locator('[data-address="B4"]')).toHaveText('15');
  await paste.click();
  await dialog.getByRole('button', { name: 'Charger l’exemple' }).click();
  await dialog.getByRole('button', { name: 'Importer en A1' }).click();
  await expect(sheet.getByRole('img', salesPlot)).toContainText('Mars · 21');

  await page.getByTestId('switch-edgeless-mode-button').click();
  const canvas = page.locator('affine-edgeless-root');
  const card = canvas.locator('affine-edgeless-note').filter({
    has: page.locator('affine-table'),
  });
  await expect(canvas.getByRole('img', salesPlot)).toContainText('Mars · 21');
  await card.dblclick();
  await card.getByRole('tab', { name: 'Données' }).click();
  const boutique = card.getByRole('textbox', { name: 'Commandes · 2' });
  await boutique.fill('11');
  await boutique.press('Enter');
  await page.getByTestId('switch-page-mode-button').click();
  await expect(note.locator('affine-table-cell').nth(3)).toContainText('11');
  await expect(orders.getByRole('img', ordersPlot)).toContainText(
    'Boutique · 11'
  );
  await page.reload();
  await expect(sales.getByRole('img', salesPlot)).toContainText('Mars · 21');
  await page.goto(original);
  await expect(note.locator('affine-chart-block')).toHaveCount(0);
  await openExample(page);
  await expect(page).toHaveURL(url => url.pathname === example);
  await expect(orders.getByRole('img', ordersPlot)).toContainText(
    'Boutique · 11'
  );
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
    .filter({ hasText: 'Découvrir les graphiques' })
    .click();
  const note = page.locator('affine-page-root');
  const online = note
    .getByRole('row', { name: 'En ligne 6' })
    .getByRole('cell', { name: '6', exact: true });
  await online.dblclick();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.type('10');
  await note
    .getByText('D’un tableau de note au graphique', { exact: true })
    .click();
  await expect(
    note.getByRole('img', { name: 'Commandes par canal' })
  ).toContainText('En ligne · 10');

  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Tableur du document' });
  await sheet.getByRole('button', { name: 'Coller des données' }).click();
  const dialog = page.getByRole('dialog', { name: 'Coller des données' });
  await dialog
    .getByLabel('Données à importer')
    .fill('Mois\tVentes\nJanvier\t7\nFévrier\t8\nMars\t9');
  await dialog.getByRole('button', { name: 'Importer en A1' }).click();
  await expect(sheet.getByRole('img', { name: 'Ventes' })).toContainText(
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
  await expect(note.getByRole('img', { name: 'Ventes' })).toContainText(
    'Mars · 42'
  );
});

test('duplicating a document preserves both linked sources and edits only the copy', async ({
  page,
}) => {
  await page.goto('/');
  await openExample(page);
  const note = page.locator('affine-page-root');
  const sales = note.getByRole('img', { name: 'Ventes', exact: true });
  const orders = note.getByRole('img', {
    name: 'Commandes par canal',
    exact: true,
  });
  await expect(sales).toContainText('Février · 18');
  await expect(orders).toContainText('En ligne · 6');
  const original = page.url();
  await page.reload();
  await expect(sales).toBeVisible();
  await page.getByTestId('header-dropDownButton').click();
  await page.getByTestId('editor-option-menu-duplicate').press('Enter');
  await expect(page.locator('doc-title .inline-editor').first()).toHaveText(
    /Découvrir les graphiques\(1\)/
  );
  await expect(sales).toContainText('Février · 18');
  await expect(orders).toContainText('En ligne · 6');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Tableur du document' });
  await sheet.locator('[data-address="B3"]').click();
  await sheet.getByLabel('Valeur ou formule').fill('37');
  await sheet.getByLabel('Valeur ou formule').press('Enter');
  await page.getByTestId('switch-page-mode-button').click();
  const cell = note
    .getByRole('row', { name: 'En ligne 6' })
    .getByRole('cell', { name: '6', exact: true });
  await cell.dblclick();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.type('14');
  await note
    .getByText('D’un tableau de note au graphique', { exact: true })
    .click();
  await expect(orders).toContainText('En ligne · 14');
  await page.reload();
  await expect(sales).toContainText('Février · 37');
  await expect(orders).toContainText('En ligne · 14');
  await page.goto(original);
  await expect(sales).toContainText('Février · 18');
  await expect(orders).toContainText('En ligne · 6');
});

test('changing the default mode from the document menu leaves the spreadsheet', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Canevas');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Tableur du document' });
  await expect(sheet).toBeVisible();
  await page.getByTestId('header-dropDownButton').click();
  await page.getByTestId('editor-option-menu-edgeless').press('Enter');
  await expect(sheet).toBeHidden();
  await expect(page.locator('affine-edgeless-root')).toBeVisible();
});

test('the spreadsheet exports and reimports accented text, checkbox values and calculated results', async ({
  page,
}) => {
  await page.goto('/');
  await clickNewPageButton(page, 'Export');
  const openSheet = page.getByTestId('switch-spreadsheet-mode-button');
  const sheet = page.getByRole('region', { name: 'Tableur du document' });
  await openSheet.click();
  const field = sheet.getByLabel('Valeur ou formule');
  await sheet.locator('[data-address="A1"]').click();
  await field.fill('Été; "Nord"');
  await field.press('Enter');
  await sheet.locator('[data-address="B1"]').click();
  await field.fill('=SOMME(4;8)');
  await field.press('Enter');
  await sheet.locator('[data-address="C1"]').click();
  await sheet.getByRole('button', { name: 'Case à cocher' }).click();
  await sheet.locator('[data-address="C1"] input').check();
  await page.getByTestId('header-dropDownButton').click();
  await page.getByTestId('export-menu').hover();
  const download = page.waitForEvent('download');
  await page.getByTestId('export-to-csv').click();
  const csv = await download;
  expect(csv.suggestedFilename()).toBe('Tableur.csv');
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
  const sales = note.getByRole('img', { name: 'Ventes', exact: true });
  const orders = note.getByRole('img', {
    name: 'Commandes par canal',
    exact: true,
  });
  await expect(sales).toContainText('Février · 18');
  const documentId = await note.evaluate(
    root => (root as HTMLElement & { store: { id: string } }).store.id
  );
  await expect(page).toHaveURL(url => url.pathname.endsWith('/' + documentId));
  const original = page.url();
  await page.reload();
  await expect(sales).toContainText('Février · 18');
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
  await expect(sales).toContainText('Février · 18');
  await expect(orders).toContainText('En ligne · 6');
  await page.getByTestId('switch-spreadsheet-mode-button').click();
  const sheet = page.getByRole('region', { name: 'Tableur du document' });
  await sheet.locator('[data-address="B3"]').click();
  await sheet.getByLabel('Valeur ou formule').fill('45');
  await sheet.getByLabel('Valeur ou formule').press('Enter');
  await page.getByTestId('switch-page-mode-button').click();
  await expect(sales).toContainText('Février · 45');
  await page.goto(original);
  await expect(sales).toContainText('Février · 18');
});
