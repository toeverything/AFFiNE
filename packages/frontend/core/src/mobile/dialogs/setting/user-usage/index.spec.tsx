/**
 * @vitest-environment happy-dom
 */

import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import type * as Infra from '@toeverything/infra';
import { LiveData } from '@toeverything/infra';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';

const AuthServiceToken = vi.hoisted(() => class AuthService {});
const ServerServiceToken = vi.hoisted(() => class ServerService {});
const UserQuotaServiceToken = vi.hoisted(() => class UserQuotaService {});
const UserCopilotQuotaServiceToken = vi.hoisted(
  () => class UserCopilotQuotaService {}
);

const serviceState = vi.hoisted(() => ({
  authStatus$: null as LiveData<'authenticated' | 'unauthenticated'> | null,
  serverFeatures$: null as LiveData<{ copilot?: boolean } | null> | null,
  quota: {
    color$: null as LiveData<string | null> | null,
    usedFormatted$: null as LiveData<string | null> | null,
    maxFormatted$: null as LiveData<string | null> | null,
    percent$: null as LiveData<number | null> | null,
    error$: null as LiveData<unknown | null> | null,
    isRevalidating$: null as LiveData<boolean> | null,
    revalidate: vi.fn(),
  },
  copilotQuota: {
    copilotActionLimit$: null as LiveData<number | 'unlimited' | null> | null,
    copilotActionUsed$: null as LiveData<number | null> | null,
    error$: null as LiveData<unknown | null> | null,
    isRevalidating$: null as LiveData<boolean> | null,
    revalidate: vi.fn(),
  },
}));

vi.mock('@affine/component', () => ({
  Skeleton: ({
    height,
    width,
  }: {
    height?: number;
    width?: string | number;
  }) => (
    <div data-testid="usage-skeleton" data-height={height} data-width={width} />
  ),
}));

vi.mock('@affine/core/modules/cloud', () => ({
  AuthService: AuthServiceToken,
  ServerService: ServerServiceToken,
  UserQuotaService: UserQuotaServiceToken,
  UserCopilotQuotaService: UserCopilotQuotaServiceToken,
}));

vi.mock('@affine/i18n', () => ({
  useI18n: () =>
    new Proxy(
      {},
      {
        get: (_, key: string) => () => key,
      }
    ),
}));

vi.mock('@toeverything/infra', async () => {
  const actual = await vi.importActual<typeof Infra>('@toeverything/infra');
  return {
    LiveData: actual.LiveData,
    useLiveData: actual.useLiveData,
    useService: (token: unknown) => {
      if (token === AuthServiceToken) {
        return { session: { status$: serviceState.authStatus$ } };
      }
      if (token === ServerServiceToken) {
        return { server: { features$: serviceState.serverFeatures$ } };
      }
      if (token === UserQuotaServiceToken) {
        return { quota: serviceState.quota };
      }
      if (token === UserCopilotQuotaServiceToken) {
        return { copilotQuota: serviceState.copilotQuota };
      }
      return {};
    },
  };
});

vi.mock('../group', () => ({
  SettingGroup: ({
    title,
    children,
  }: {
    title?: ReactNode;
    children?: ReactNode;
  }) => (
    <section>
      <h2>{title}</h2>
      {children}
    </section>
  ),
}));

vi.mock('./style.css', () => ({
  progressRoot: 'progressRoot',
  progressInfoRow: 'progressInfoRow',
  progressName: 'progressName',
  progressDesc: 'progressDesc',
  progressTrack: 'progressTrack',
  progressBar: 'progressBar',
  errorText: 'errorText',
  retryButton: 'retryButton',
}));

import { UserUsage } from './index';

describe('UserUsage mobile settings', () => {
  afterEach(() => {
    cleanup();
  });

  beforeEach(() => {
    serviceState.authStatus$ = new LiveData<
      'authenticated' | 'unauthenticated'
    >('authenticated');
    serviceState.serverFeatures$ = new LiveData<{ copilot?: boolean } | null>({
      copilot: true,
    });
    serviceState.quota.color$ = new LiveData<string | null>(null);
    serviceState.quota.usedFormatted$ = new LiveData<string | null>(null);
    serviceState.quota.maxFormatted$ = new LiveData<string | null>(null);
    serviceState.quota.percent$ = new LiveData<number | null>(null);
    serviceState.quota.error$ = new LiveData<unknown | null>(null);
    serviceState.quota.isRevalidating$ = new LiveData<boolean>(false);
    serviceState.quota.revalidate.mockReset();

    serviceState.copilotQuota.copilotActionLimit$ = new LiveData<
      number | 'unlimited' | null
    >(10);
    serviceState.copilotQuota.copilotActionUsed$ = new LiveData<number | null>(
      0
    );
    serviceState.copilotQuota.error$ = new LiveData<unknown | null>(null);
    serviceState.copilotQuota.isRevalidating$ = new LiveData<boolean>(false);
    serviceState.copilotQuota.revalidate.mockReset();
  });

  test('shows error state with retry instead of infinite skeleton when cloud quota fails', () => {
    serviceState.quota.error$!.next(new Error('Realtime request timed out'));

    render(<UserUsage />);

    expect(screen.queryByTestId('usage-skeleton')).toBeNull();
    expect(screen.getByText('Cloud')).toBeTruthy();
    expect(
      screen.getByText('com.affine.mobile.setting.storage.load-failed')
    ).toBeTruthy();
    expect(screen.getByText('AI')).toBeTruthy();
    expect(screen.getByText('0/10')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(serviceState.quota.revalidate).toHaveBeenCalledTimes(2);
  });

  test('shows error state with retry instead of infinite skeleton when AI quota fails', () => {
    serviceState.quota.percent$!.next(12);
    serviceState.quota.usedFormatted$!.next('1.2 GB');
    serviceState.quota.maxFormatted$!.next('10 GB');
    serviceState.copilotQuota.copilotActionLimit$!.next(null);
    serviceState.copilotQuota.copilotActionUsed$!.next(null);
    serviceState.copilotQuota.error$!.next(new Error('GraphQL failed'));

    render(<UserUsage />);

    expect(screen.queryByTestId('usage-skeleton')).toBeNull();
    expect(screen.getByText('1.2 GB/10 GB')).toBeTruthy();
    expect(screen.getByText('AI')).toBeTruthy();
    expect(
      screen.getByText('com.affine.mobile.setting.storage.load-failed')
    ).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(serviceState.copilotQuota.revalidate).toHaveBeenCalledTimes(2);
  });

  test('shows skeleton while revalidating after an error and renders usage once loaded', () => {
    serviceState.quota.error$!.next(new Error('timeout'));
    serviceState.quota.isRevalidating$!.next(true);

    const { rerender } = render(<UserUsage />);
    expect(screen.getAllByTestId('usage-skeleton').length).toBeGreaterThan(0);

    serviceState.quota.error$!.next(null);
    serviceState.quota.isRevalidating$!.next(false);
    serviceState.quota.usedFormatted$!.next('256 MB');
    serviceState.quota.maxFormatted$!.next('10 GB');
    serviceState.quota.percent$!.next(2.5);
    rerender(<UserUsage />);

    expect(screen.queryByTestId('usage-skeleton')).toBeNull();
    expect(screen.getByText('Cloud')).toBeTruthy();
    expect(screen.getByText('256 MB/10 GB')).toBeTruthy();
  });

  test('keeps previously loaded cloud quota visible when a background refresh fails', () => {
    serviceState.quota.usedFormatted$!.next('512 MB');
    serviceState.quota.maxFormatted$!.next('10 GB');
    serviceState.quota.percent$!.next(5);
    serviceState.quota.error$!.next(new Error('transient error'));

    render(<UserUsage />);

    expect(screen.queryByTestId('usage-skeleton')).toBeNull();
    expect(
      screen.queryByText('com.affine.mobile.setting.storage.load-failed')
    ).toBeNull();
    expect(screen.getByText('512 MB/10 GB')).toBeTruthy();
  });
});
