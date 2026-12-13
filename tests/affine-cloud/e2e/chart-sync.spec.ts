import { skipOnboarding, test } from '@affine-test/kit/playwright';
import { clickNewPageButton } from '@affine-test/kit/utils/page-logic';
import { createLocalWorkspace } from '@affine-test/kit/utils/workspace';
import { expect } from '@playwright/test';

test('a linked chart follows spreadsheet edits across two signed-in browsers', async ({
  browser,
  context,
  page,
  storageState,
}) => {
  if (!storageState) {
    const { createRandomUser, loginUser } =
      await import('@affine-test/kit/utils/cloud');
    await loginUser(page, await createRandomUser());
  }
  await page.goto('/');
  await createLocalWorkspace(
    { name: 'Graphiques partagés' },
    page,
    false,
    'affine-cloud'
  );
  await clickNewPageButton(page, 'Budget partagé');

  const sheetButton = page.getByTestId('switch-spreadsheet-mode-button');
  const sheet = page.getByRole('region', { name: 'Document spreadsheet' });
  await sheetButton.click();
  await sheet.getByRole('button', { name: 'Paste data' }).click();
  const paste = page.getByRole('dialog', { name: 'Paste data' });
  await paste
    .getByLabel('Data to import')
    .fill('Mois;Ventes\nJanvier;12\nFévrier;18');
  await paste.getByRole('button', { name: 'Import at A1' }).click();
  await sheet.getByRole('button', { name: 'Insert chart' }).click();
  await sheet
    .getByRole('button', { name: 'Insert into page', exact: true })
    .click();
  const series = { name: 'Ventes', exact: true };
  await expect(
    page.locator('affine-page-root').getByRole('img', series)
  ).toContainText('Février · 18');

  const peer = await browser.newContext();
  try {
    await skipOnboarding(peer);
    await peer.addCookies(await context.cookies());
    const reader = await peer.newPage();
    await reader.goto(page.url());
    const chart = reader.locator('affine-page-root affine-chart-block');
    const plot = chart.getByRole('img', series);
    await expect(plot).toContainText('Février · 18', { timeout: 30000 });

    await sheetButton.click();
    const cell = sheet.locator('[data-address="B3"]');
    await cell.click();
    const formula = sheet.getByLabel('Value or formula');
    await formula.fill('=SOMME(30;7)');
    await formula.press('Enter');
    await expect(plot).toContainText('Février · 37', { timeout: 30000 });

    await chart.getByRole('tab', { name: 'Data' }).click();
    const value = chart.getByRole('textbox', { name: 'Value · B3' });
    await value.fill('41');
    await value.press('Enter');
    await expect(cell).toHaveText('41', { timeout: 30000 });
    await reader.reload();
    await expect(plot).toContainText('Février · 41');
  } finally {
    await peer.close();
  }
});
