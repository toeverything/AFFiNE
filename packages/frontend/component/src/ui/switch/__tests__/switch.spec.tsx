/**
 * @vitest-environment happy-dom
 */
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test } from 'vitest';

import { Switch } from '../switch';

beforeEach(() => {
  (globalThis as any).BUILD_CONFIG = { isMobileEdition: false };
});

afterEach(cleanup);

test('names the checkbox with aria-label', () => {
  render(<Switch aria-label="Enable telemetry" checked onChange={() => {}} />);

  const checkbox = screen.getByRole('checkbox', { name: 'Enable telemetry' });
  expect(checkbox.tagName).toBe('INPUT');
});
