import { test } from '@affine-test/kit/playwright';
import { clickNewPageButton } from '@affine-test/kit/utils/page-logic';
import { expect, type Locator, type Page } from '@playwright/test';

async function insertChart(page: Page, count: number) {
  const charts = page.locator('affine-page-root affine-chart-block');
  await page.getByTestId('header-dropDownButton').click();
  await page.getByTestId('insert-chart').click();
  await expect(charts).toHaveCount(count);
  return charts.filter({
    hasText: 'Aucune valeur numérique à afficher.',
  });
}

async function settings(page: Page, chart: Locator) {
  await chart.getByRole('button', { name: 'Paramètres du graphique' }).click();
  const dialog = page.getByRole('dialog', { name: 'Modifier le graphique' });
  await expect(dialog.getByRole('tab', { name: 'Données' })).toHaveAttribute(
    'aria-selected',
    'true'
  );
  return dialog;
}

test('a note preserves independent data and two live spreadsheet series', async ({
  page,
}) => {
  test.setTimeout(90_000);
  await page.goto('/');
  await clickNewPageButton(page, 'Sources des graphiques');

  const own = await insertChart(page, 1);
  const ownSettings = await settings(page, own);
  const mode = (dialog: Locator) => dialog.getByLabel('Source des données');
  const save = (dialog: Locator) =>
    dialog.getByRole('button', { name: 'Enregistrer', exact: true }).click();
  await expect(mode(ownSettings)).toHaveValue('own');
  await ownSettings.getByLabel('Titre du graphique').fill('Autonome');
  await ownSettings
    .getByRole('textbox', { name: 'Libellé · ligne 1' })
    .fill('Janvier');
  await ownSettings
    .getByRole('textbox', { name: 'Valeur · ligne 1' })
    .fill('15');
  await ownSettings.getByRole('button', { name: 'Ajouter une ligne' }).click();
  await expect(
    ownSettings.getByRole('textbox', { name: 'Valeur · ligne 4' })
  ).toBeVisible();
  await save(ownSettings);
  const ownPlot = page.getByRole('img', { name: 'Autonome', exact: true });
  const charts = page.locator('affine-page-root affine-chart-block');
  const standalone = charts.first();
  await expect(ownPlot).toContainText('Janvier · 15');
  await expect(
    standalone.getByText('Données propres au graphique', { exact: true })
  ).toBeVisible();
  await standalone.getByRole('tab', { name: 'Données' }).click();
  const firstValue = standalone.getByRole('textbox', {
    name: 'Valeur · 1',
    exact: true,
  });
  await firstValue.fill('17');
  await firstValue.press('Enter');
  await standalone.getByRole('tab', { name: 'Graphique', exact: true }).click();
  await expect(ownPlot).toContainText('Janvier · 17');

  const sheetButton = page.getByTestId('switch-spreadsheet-mode-button');
  const noteButton = page.getByTestId('switch-page-mode-button');
  const sheet = page.getByRole('region', { name: 'Tableur du document' });
  async function setCell(address: string, value: string) {
    await sheet.locator(`[data-address="${address}"]`).click();
    const field = sheet.getByLabel('Valeur ou formule');
    await field.fill(value);
    await field.press('Enter');
  }
  await sheetButton.click();
  await expect(sheet.locator('[data-address="B2"]')).toHaveText('');
  for (const [address, value] of [
    ['A2', 'Janvier'],
    ['A3', 'Février'],
    ['B2', '11'],
    ['B3', '13'],
    ['C2', '21'],
    ['C3', '23'],
    ['D2', '1'],
    ['E2', '2'],
    ['D3', '100'],
    ['E3', '200'],
  ])
    await setCell(address, value);
  await noteButton.click();
  await expect(ownPlot).toContainText('Janvier · 17');

  const second = await insertChart(page, 2);
  const linkedSettings = await settings(page, second);
  await mode(linkedSettings).selectOption('sheet');
  await linkedSettings.getByLabel('Titre du graphique').fill('Comparaison');
  await linkedSettings
    .getByLabel('Plage X (facultative)', { exact: true })
    .fill('A2:A12');
  await linkedSettings.getByLabel('Nom de la série 1').fill('Recettes');
  await linkedSettings.getByLabel('Plage Y de la série 1').fill('B2:B12');
  await linkedSettings
    .getByRole('button', { name: 'Ajouter une série' })
    .click();
  await linkedSettings.getByLabel('Nom de la série 2').fill('Dépenses');
  await linkedSettings.getByLabel('Plage Y de la série 2').fill('C2:C11');
  await save(linkedSettings);
  await expect(linkedSettings.getByRole('status')).toContainText(
    'même longueur'
  );
  await linkedSettings.getByLabel('Plage Y de la série 2').fill('C2:C12');
  await expect(linkedSettings.getByText(/même longueur/)).toHaveCount(0);
  await save(linkedSettings);

  const linkedPlot = page.getByRole('img', {
    name: 'Comparaison',
    exact: true,
  });
  const linked = charts.filter({ has: linkedPlot });
  await expect(linkedPlot).toContainText('Février · Recettes · 13');
  await expect(linkedPlot).toContainText('Février · Dépenses · 23');
  await expect(
    linked.getByText('Lié au tableur', { exact: true })
  ).toBeVisible();
  await sheetButton.click();
  await setCell('B3', '=SOMME(30;7)');
  await noteButton.click();
  await expect(linkedPlot).toContainText('Février · Recettes · 37');
  await expect(linkedPlot).toContainText('Février · Dépenses · 23');
  await expect(ownPlot).toContainText('Janvier · 17');

  const manual = await settings(page, linked);
  await mode(manual).selectOption('own');
  await manual.getByLabel('Libellé · ligne 1').fill('Prévision');
  await manual.getByLabel('Valeur · ligne 1').fill('99');
  await save(manual);
  await expect(linkedPlot).toContainText('Prévision · 99');
  const restored = await settings(page, linked);
  await mode(restored).selectOption('sheet');
  await expect(restored.getByLabel('Nom de la série 2')).toHaveValue(
    'Dépenses'
  );
  await expect(restored.getByLabel('Plage Y de la série 2')).toHaveValue(
    'C2:C12'
  );
  await save(restored);
  await expect(linkedPlot).toContainText('Février · Recettes · 37');
  await expect(linkedPlot).toContainText('Février · Dépenses · 23');

  const first = charts.filter({ has: ownPlot });
  const switchMode = async (target: 'own' | 'sheet') => {
    const dialog = await settings(page, first);
    await mode(dialog).selectOption(target);
    await save(dialog);
  };
  await switchMode('sheet');
  await expect(
    first.getByText('Lié au tableur', { exact: true })
  ).toBeVisible();
  await expect(ownPlot).toContainText('Février · Série 1 · 37');
  await switchMode('own');
  await expect(ownPlot).toContainText('Janvier · 17');
  await switchMode('sheet');
  await expect(ownPlot).toContainText('Février · Série 1 · 37');
  await switchMode('own');
  await page.getByRole('link', { name: 'All docs', exact: true }).click();
  await page
    .getByTestId('doc-list-item')
    .filter({ hasText: 'Sources des graphiques' })
    .click();
  await expect(ownPlot).toContainText('Janvier · 17');
  await page.reload();
  await expect(ownPlot).toContainText('Janvier · 17', { timeout: 30000 });
  await expect(linkedPlot).toContainText('Février · Recettes · 37');
  await expect(linkedPlot).toContainText('Février · Dépenses · 23');

  const scatter = await settings(page, linked);
  await mode(scatter).selectOption('own');
  await expect(scatter.getByLabel('Valeur · ligne 1')).toHaveValue('99');
  await mode(scatter).selectOption('sheet');
  await scatter.getByRole('tab', { name: 'Style' }).click();
  await scatter.getByRole('button', { name: 'Nuage de points (XY)' }).click();
  await scatter.getByRole('tab', { name: 'Données' }).click();
  await scatter.getByLabel('Plage Y de la série 1').fill('B2:B3');
  await scatter.getByLabel('Plage Y de la série 2').fill('C2:C3');
  await scatter.getByLabel('Plage X de la série 1').fill('D2:E2');
  await scatter.getByLabel('Plage X de la série 2').fill('D3:E3');
  await save(scatter);
  await expect(linkedPlot).toContainText('B3 · Recettes · X : 2 · Y : 37');
  await expect(linkedPlot).toContainText('C3 · Dépenses · X : 200 · Y : 23');
  await page.reload();
  await expect(linkedPlot).toContainText('C3 · Dépenses · X : 200 · Y : 23');
});
