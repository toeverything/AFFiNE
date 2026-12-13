import { readFile } from 'node:fs/promises';

import { test } from '@affine-test/kit/playwright';
import { expect } from '@playwright/test';

test('editing a sheet cell updates the chart in the mobile note and canvas', async ({
  page,
}) => {
  await page.goto('/');
  await page.locator('#app-tabs').getByRole('tab', { name: 'all' }).tap();
  await page.getByTestId('doc-list-item').first().tap();
  const menu = page.getByTestId('detail-page-header-more-button');
  await menu.tap();
  await page.getByTestId('open-chart-example').tap();
  const sales = { name: 'Sales', exact: true };
  const note = page.locator('affine-page-root');
  await expect(note.getByRole('img', sales)).toContainText('February · 18');
  await menu.tap();
  await page.getByTestId('switch-spreadsheet-mode-button').tap();
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  // The closing mobile menu briefly captures touches over the virtualized grid.
  await menu.tap({ trial: true });
  await sheet.locator('[data-address="B3"]').tap();
  const field = sheet.getByLabel('Value or formula');
  await field.fill('31');
  await field.press('Enter');
  await sheet
    .getByRole('button', { name: 'Insert into page', exact: true })
    .tap();
  await expect(note.getByRole('img', sales)).toContainText('February · 31');
  await page.reload();
  await expect(note.getByRole('img', sales)).toContainText('February · 31', {
    timeout: 30000,
  });
  await menu.tap();
  await page.getByTestId('switch-edgeless-mode-button').tap();
  await expect(
    page.locator('affine-edgeless-root').getByRole('img', sales)
  ).toContainText('February · 31');
});

test('the mobile document menu imports and exports CSV in spreadsheet mode', async ({
  page,
}) => {
  await page.goto('/');
  await page.locator('#app-tabs').getByRole('tab', { name: 'all' }).tap();
  await page.getByTestId('doc-list-item').first().tap();
  const menu = page.getByTestId('detail-page-header-more-button');
  await menu.tap();
  await page.getByTestId('switch-spreadsheet-mode-button').tap();
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  await expect(sheet).toBeVisible();
  await menu.tap();
  const picker = page.waitForEvent('filechooser');
  await page.getByTestId('import-csv').tap();
  await (
    await picker
  ).setFiles({
    name: 'mobile.csv',
    mimeType: 'text/csv',
    buffer: Buffer.from('Mois;Ventes\nFévrier;18'),
  });
  await expect(sheet.locator('[data-address="B2"]')).toHaveText('18');
  await menu.tap();
  const downloaded = page.waitForEvent('download');
  await page.getByTestId('export-to-csv').tap();
  const file = await downloaded;
  expect(file.suggestedFilename()).toBe('Spreadsheet.csv');
  expect(await readFile((await file.path())!, 'utf8')).toContain(
    '"Février";"18"'
  );
});

test('the mobile example and canvas use the selected French language', async ({
  page,
}) => {
  await page.addInitScript(() =>
    localStorage.setItem('global-cache:i18n_lng', JSON.stringify('fr'))
  );
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('lang', 'fr');
  await page.locator('#app-tabs').getByRole('tab', { name: 'all' }).tap();
  await page.getByTestId('doc-list-item').first().tap();
  const menu = page.getByTestId('detail-page-header-more-button');
  await menu.tap();
  const example = page.getByTestId('open-chart-example');
  await expect(example).toContainText('Découvrir les graphiques');
  await example.tap();
  const plot = { name: 'Ventes', exact: true };
  await expect(
    page.locator('affine-page-root').getByRole('img', plot)
  ).toContainText('Février · 18');
  await menu.tap();
  await page.getByTestId('switch-edgeless-mode-button').tap();
  await expect(
    page.locator('affine-edgeless-root').getByRole('img', plot)
  ).toContainText('Février · 18');
});
