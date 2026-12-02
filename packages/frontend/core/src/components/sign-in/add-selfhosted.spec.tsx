// @vitest-environment happy-dom

import type * as I18n from '@affine/i18n';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import type * as Infra from '@toeverything/infra';
import { LiveData, useService } from '@toeverything/infra';
import { afterEach, expect, test, vi } from 'vitest';

import { AddSelfhostedStep } from './add-selfhosted';

vi.mock('@affine/core/modules/cloud', () => ({ ServersService: class {} }));
vi.mock('@toeverything/infra', async importOriginal => ({
  ...(await importOriginal<typeof Infra>()),
  useService: vi.fn(),
}));
vi.mock('@affine/i18n', async importOriginal => ({
  ...(await importOriginal<typeof I18n>()),
  Trans: () => null,
  useI18n: () => new Proxy({}, { get: (_, key) => () => String(key) }),
}));

const cloud = { id: 'affine-cloud', baseUrl: 'https://app.affine.pro' };
const saved = { id: 'server-1', baseUrl: 'https://notes.example.com' };
const pickerName = 'com.affine.auth.sign.add-selfhosted.saved-servers';

function renderForm(servers: { id: string; baseUrl: string }[]) {
  const connect = vi.fn(async (baseUrl: string) => ({ baseUrl }));
  vi.mocked(useService).mockReturnValue({
    servers$: new LiveData(servers),
    addOrGetServerByBaseUrl: connect,
  });
  render(
    <AddSelfhostedStep
      state={{ step: 'addSelfhosted' }}
      changeState={vi.fn()}
    />
  );
  return connect;
}

afterEach(cleanup);

test('a signed-out user can select a saved server and then connect', async () => {
  const connect = renderForm([cloud, saved]);
  fireEvent.pointerDown(screen.getByRole('button', { name: pickerName }));
  const items = screen.getAllByRole('menuitem');
  expect(items.map(item => item.textContent)).toEqual([saved.baseUrl]);
  fireEvent.click(items[0]);
  expect(screen.getByDisplayValue(saved.baseUrl)).toBeTruthy();
  expect(connect).not.toHaveBeenCalled();

  fireEvent.click(screen.getByTestId('connect-selfhosted-button'));
  await waitFor(() => expect(connect).toHaveBeenCalledWith(saved.baseUrl));
});

test('a user with no saved server can still enter a new address', async () => {
  const connect = renderForm([cloud]);
  expect(screen.queryByRole('button', { name: pickerName })).toBeNull();
  fireEvent.change(screen.getByRole('textbox'), {
    target: { value: 'https://new.example.com/' },
  });
  fireEvent.click(screen.getByTestId('connect-selfhosted-button'));
  await waitFor(() =>
    expect(connect).toHaveBeenCalledWith('https://new.example.com')
  );
});
