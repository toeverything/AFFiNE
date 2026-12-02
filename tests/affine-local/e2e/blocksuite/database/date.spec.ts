import { test } from '@affine-test/kit/playwright';
import { expect, type Page } from '@playwright/test';

import { addColumn, initDatabaseByOneStep } from './utils';

const closeAnimationTimeout = 500;

async function openDatePickerInExpandedRow(page: Page) {
  await initDatabaseByOneStep(page);
  await addColumn(page, 'Date');

  await page.locator('dv-table-view-cell-container').first().hover();
  await page.locator('.row-op').first().click();
  const detail = page.locator('affine-data-view-record-detail');
  await expect(detail).toBeVisible();
  await page.waitForTimeout(closeAnimationTimeout);

  const dateCell = detail.locator('.date');
  await dateCell.click();
  const picker = page.locator('date-picker');
  await expect(picker).toBeVisible();
  return { detail, dateCell, picker };
}

test('expanded row stays open while the date picker is used', async ({
  page,
}) => {
  const { detail, dateCell, picker } = await openDatePickerInExpandedRow(page);

  await picker.locator('.date-picker-header__date').first().click();
  await page.waitForTimeout(closeAnimationTimeout);
  await expect(detail).toBeVisible();
  await picker.getByRole('button', { name: 'Mar' }).click();

  await picker.locator('.date-picker-header__date').last().click();
  await page.waitForTimeout(closeAnimationTimeout);
  await expect(detail).toBeVisible();
  await picker.getByRole('button', { name: '2024' }).click();

  await picker.locator('[data-date^="2024-3-15("]').click();
  await page.waitForTimeout(closeAnimationTimeout);
  await expect(detail).toBeVisible();
  await expect(dateCell).toHaveText('2024/03/15');
});

test('expanded row closes on an outside click after the date picker is used', async ({
  page,
}) => {
  const { detail, picker } = await openDatePickerInExpandedRow(page);

  await picker.locator('.date-cell--today').click();
  await page.waitForTimeout(closeAnimationTimeout);
  await expect(detail).toBeVisible();

  await page.mouse.click(5, 5);
  await expect(detail).toBeHidden();
  await expect(picker).toBeHidden();
});
