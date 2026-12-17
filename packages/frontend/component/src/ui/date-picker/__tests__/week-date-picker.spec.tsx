/**
 * @vitest-environment happy-dom
 */
import { getOrCreateI18n } from '@affine/i18n';
import { act, render } from '@testing-library/react';
import { afterEach, beforeAll, expect, test } from 'vitest';

import { WeekDatePicker } from '../week-date-picker';

const i18n = getOrCreateI18n();

beforeAll(async () => {
  await i18n.changeLanguage('en');
});

afterEach(async () => {
  await i18n.changeLanguage('en');
});

test('week day labels follow the current language', async () => {
  const { findAllByTestId } = render(<WeekDatePicker value="2026-12-06" />);
  const labels = async () =>
    (await findAllByTestId('week-picker-day')).map(
      cell => cell.firstElementChild?.textContent
    );

  expect(await labels()).toEqual(['Su', 'Mo', 'Tu', 'We', 'Th', 'Fr', 'Sa']);

  await act(async () => {
    await i18n.changeLanguage('fr');
  });

  expect(await labels()).toEqual(['Di', 'Lu', 'Ma', 'Me', 'Je', 'Ve', 'Sa']);
});
