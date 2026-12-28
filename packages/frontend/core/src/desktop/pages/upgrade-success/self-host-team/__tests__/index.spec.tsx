/**
 * @vitest-environment happy-dom
 */

import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import type * as Infra from '@toeverything/infra';
import { cloneElement, type ReactElement, type ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';

import enResources from '../../../../../../../i18n/src/resources/en.json';

const tokens = vi.hoisted(() => ({
  SelfhostGenerateLicenseService: class {},
  OpenInAppService: class {},
}));

const searchParamsState = vi.hoisted(() => ({
  value: new URLSearchParams(),
}));

const serviceState = vi.hoisted(() => ({
  isLoading$: { value: false },
  licenseKey$: { value: null as string | null },
  error$: { value: null as { message: string } | null },
  generateLicenseKey: vi.fn(),
  showOpenInAppPage: vi.fn(),
}));

const clipboardMock = vi.hoisted(() => ({
  copyTextToClipboard: vi.fn<(text: string) => Promise<boolean>>(),
}));

const notifyMock = vi.hoisted(() => ({
  success: vi.fn(),
  error: vi.fn(),
}));

vi.mock('react-router-dom', () => ({
  useSearchParams: () => [searchParamsState.value],
}));

vi.mock('@affine/core/modules/cloud', () => ({
  SelfhostGenerateLicenseService: tokens.SelfhostGenerateLicenseService,
}));

vi.mock('@affine/core/modules/open-in-app', () => ({
  OpenInAppService: tokens.OpenInAppService,
}));

vi.mock('@affine/core/utils/clipboard', () => ({
  copyTextToClipboard: clipboardMock.copyTextToClipboard,
}));

vi.mock('@toeverything/infra', async importOriginal => {
  const actual = await importOriginal<typeof Infra>();
  return {
    ...actual,
    useService: (token: unknown) => {
      if (token === tokens.SelfhostGenerateLicenseService) {
        return {
          isLoading$: serviceState.isLoading$,
          licenseKey$: serviceState.licenseKey$,
          error$: serviceState.error$,
          generateLicenseKey: serviceState.generateLicenseKey,
        };
      }
      if (token === tokens.OpenInAppService) {
        return {
          showOpenInAppPage: serviceState.showOpenInAppPage,
        };
      }
      return {};
    },
    useLiveData: <T,>(liveData: { value: T }) => liveData.value,
  };
});

vi.mock('../../../404', () => ({
  PageNotFound: () => <div data-testid="page-not-found">404</div>,
}));

vi.mock('@affine/component/auth-components', () => ({
  AuthPageContainer: ({
    title,
    subtitle,
    children,
  }: {
    title?: ReactNode;
    subtitle?: ReactNode;
    children?: ReactNode;
  }) => (
    <div data-testid="auth-page-container">
      <h1>{title}</h1>
      <div data-testid="auth-page-subtitle">{subtitle}</div>
      {children}
    </div>
  ),
}));

vi.mock('@affine/component', () => ({
  Button: ({
    children,
    onClick,
  }: {
    children?: ReactNode;
    onClick?: () => void;
  }) => (
    <button type="button" onClick={onClick}>
      {children}
    </button>
  ),
  IconButton: ({
    onClick,
    disabled,
    tooltip,
    'aria-label': ariaLabel,
  }: {
    onClick?: () => void;
    disabled?: boolean;
    tooltip?: string;
    'aria-label'?: string;
  }) => (
    <button
      type="button"
      disabled={disabled}
      aria-label={ariaLabel ?? tooltip}
      onClick={onClick}
    >
      {tooltip}
    </button>
  ),
  Loading: () => <div data-testid="license-loading">Loading</div>,
  notify: notifyMock,
}));

vi.mock('@blocksuite/icons/rc', () => ({
  CopyIcon: () => <span data-testid="copy-icon" />,
}));

vi.mock('@affine/i18n', () => {
  const dict = enResources as Record<string, string>;
  const i18nProxy = new Proxy(
    {},
    {
      get: (_target, key: string) => () => dict[key] ?? key,
    }
  );
  const Trans = ({
    i18nKey,
    components,
  }: {
    i18nKey: string;
    components?: Record<string, ReactElement<{ children?: ReactNode }>>;
  }) => {
    const raw = dict[i18nKey] ?? i18nKey;
    const match = /^(.*)<1>(.*)<\/1>(.*)$/.exec(raw);
    if (!match || !components?.[1]) {
      return <span>{raw}</span>;
    }
    return (
      <>
        {match[1]}
        {cloneElement(components[1], {}, match[2])}
        {match[3]}
      </>
    );
  };
  return {
    useI18n: () => i18nProxy,
    Trans,
  };
});

import { Component, PRO_IMAGE_REF } from '../index';

describe('self-host-team upgrade success page', () => {
  beforeEach(() => {
    searchParamsState.value = new URLSearchParams();
    serviceState.isLoading$ = { value: false };
    serviceState.licenseKey$ = { value: null };
    serviceState.error$ = { value: null };
    serviceState.generateLicenseKey.mockReset();
    serviceState.showOpenInAppPage.mockReset();
    clipboardMock.copyTextToClipboard.mockReset();
    clipboardMock.copyTextToClipboard.mockResolvedValue(true);
    notifyMock.success.mockReset();
    notifyMock.error.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  test('renders 404 when session_id is missing', () => {
    render(<Component />);

    expect(screen.getByTestId('page-not-found')).toBeTruthy();
    expect(serviceState.generateLicenseKey).not.toHaveBeenCalled();
  });

  test('triggers license key generation on initial mount with session_id', () => {
    searchParamsState.value = new URLSearchParams({
      session_id: 'cs_test_init',
    });

    render(<Component />);

    expect(serviceState.generateLicenseKey).toHaveBeenCalledWith(
      'cs_test_init'
    );
  });

  test('renders loading state while license key generation is in progress', () => {
    searchParamsState.value = new URLSearchParams({
      session_id: 'cs_test_123',
    });
    serviceState.isLoading$ = { value: true };

    render(<Component />);

    expect(screen.getByTestId('license-loading')).toBeTruthy();
    const copyKeyBtn = screen.getByRole('button', { name: 'Copy' });
    expect((copyKeyBtn as HTMLButtonElement).disabled).toBe(true);
    expect(serviceState.generateLicenseKey).not.toHaveBeenCalled();
  });

  test('renders error state when license generation fails', () => {
    searchParamsState.value = new URLSearchParams({
      session_id: 'cs_test_err',
    });
    serviceState.error$ = { value: { message: 'Checkout session expired' } };

    render(<Component />);

    expect(screen.getByText('Failed to generate license key')).toBeTruthy();
    expect(screen.getByText('Checkout session expired')).toBeTruthy();
    expect(serviceState.generateLicenseKey).not.toHaveBeenCalled();
  });

  test('renders license key, copy actions, Path A online activation, and Path B offline image guidance', async () => {
    const sampleKey = 'AFFINE-SELFHOST-KEY-028-TEST';
    searchParamsState.value = new URLSearchParams({
      session_id: 'cs_test_ok',
    });
    serviceState.licenseKey$ = { value: sampleKey };

    render(<Component />);

    // License key & copy action
    expect(screen.getByText(sampleKey)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    await waitFor(() => {
      expect(clipboardMock.copyTextToClipboard).toHaveBeenCalledWith(sampleKey);
      expect(notifyMock.success).toHaveBeenCalledWith({
        title: 'Copied key to clipboard',
      });
    });

    // Path A: Public Pro Image + Online Activation
    expect(screen.getByText(PRO_IMAGE_REF)).toBeTruthy();
    expect(PRO_IMAGE_REF).toBe('ghcr.io/toeverything/affine-pro:stable');
    expect(
      screen.getByText(/existing PostgreSQL database and storage volumes/i)
    ).toBeTruthy();
    expect(screen.getByText(/zero data migration/i)).toBeTruthy();
    expect(
      screen.getByText(/Settings > Workspace > License > Use purchased key/i)
    ).toBeTruthy();
    expect(screen.queryByText(/Admin panel/i)).toBeNull();

    fireEvent.click(
      screen.getByRole('button', { name: 'Copy Pro image reference' })
    );
    await waitFor(() => {
      expect(clipboardMock.copyTextToClipboard).toHaveBeenCalledWith(
        'ghcr.io/toeverything/affine-pro:stable'
      );
      expect(notifyMock.success).toHaveBeenCalledWith({
        title: 'Copied Pro image reference to clipboard',
      });
    });

    // Path B: Air-gapped / Built-in Offline Pro Image
    const pathBSection = screen.getByRole('region', {
      name: /Path B: Air-gapped \/ Built-in Offline Pro Image/i,
    });
    const pathBSupportLink = within(pathBSection).getByRole('link', {
      name: /support@toeverything\.info/i,
    });
    expect(pathBSupportLink.getAttribute('href')).toBe(
      'mailto:support@toeverything.info'
    );
    expect(within(pathBSection).getByText('Order ID')).toBeTruthy();
    expect(
      within(pathBSection).queryByText('Order ID / License Key')
    ).toBeNull();
    expect(within(pathBSection).getByText('Organization Name')).toBeTruthy();
    expect(
      within(pathBSection).getByText('Target AFFiNE Version')
    ).toBeTruthy();
    expect(
      within(pathBSection).getByText('CPU Architecture (amd64 / arm64)')
    ).toBeTruthy();
    expect(
      within(pathBSection).getByText(
        /mutually exclusive within the same billing cycle/i
      )
    ).toBeTruthy();

    // Open AFFiNE action
    fireEvent.click(screen.getByRole('button', { name: 'Open AFFiNE' }));
    expect(serviceState.showOpenInAppPage).toHaveBeenCalledTimes(1);
  });
});
