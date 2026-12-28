/**
 * @vitest-environment happy-dom
 */

import {
  type License,
  LicenseActivationMode,
  LicenseScopeKind,
  SelfhostedEditionFeature,
  ServerDeploymentType,
  type ServerFeatureLike,
  SubscriptionRecurring,
  SubscriptionVariant,
} from '@affine/graphql';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { type ReactNode, useSyncExternalStore } from 'react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';

const tokens = vi.hoisted(() => ({
  AuthService: class {},
  WorkspaceService: class {},
  ServerService: class {},
  WorkspaceQuotaService: class {},
  WorkspaceSubscriptionService: class {},
  WorkspacePermissionService: class {},
  SelfhostLicenseService: class {},
  UrlService: class {},
}));

class SimpleLive<T> {
  private readonly listeners = new Set<() => void>();
  constructor(public value: T) {}
  next(value: T) {
    this.value = value;
    this.listeners.forEach(fn => fn());
  }
  subscribe(listener: () => void) {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
  map<U>(fn: (v: T) => U): SimpleLive<U> {
    return new SimpleLive(fn(this.value));
  }
  selector<U>(fn: (v: T) => U): SimpleLive<U> {
    return new SimpleLive(fn(this.value));
  }
}

const state = vi.hoisted(() => ({
  serverConfig: {
    type: 'Selfhosted' as ServerDeploymentType,
    features: [] as ServerFeatureLike[],
  },
  quota: {
    memberCount: 2,
    memberLimit: 10,
    humanReadable: { memberLimit: '10' },
  } as {
    memberCount: number;
    memberLimit: number;
    humanReadable: { memberLimit: string };
  } | null,
  account: {
    id: 'user-1',
    email: 'lin@example.com',
    info: { name: 'Lin' },
  } as { id: string; email: string; info?: { name?: string } } | null,
  isTeam: false,
  license: null as License | null,
  hasLoaded: true,
  isRevalidating: false,
  licenseError: null as unknown,
  liveLicenseService: null as {
    license$: SimpleLive<License | null>;
    hasLoaded$: SimpleLive<boolean>;
    isRevalidating$: SimpleLive<boolean>;
    error$: SimpleLive<unknown>;
    revalidate: ReturnType<typeof vi.fn>;
    activateLicense: ReturnType<typeof vi.fn>;
    deactivateLicense: ReturnType<typeof vi.fn>;
    installLicense: ReturnType<typeof vi.fn>;
  } | null,
  revalidateLicense: vi.fn(),
  openExternal: vi.fn(),
}));

vi.mock('@toeverything/infra', () => {
  type Live = {
    value: unknown;
    subscribe?: (listener: () => void) => () => void;
    map: (fn: (v: unknown) => unknown) => Live;
    selector: (fn: (v: unknown) => unknown) => Live;
  };
  const live = (value: unknown): Live => ({
    value,
    map: fn => live(fn(value)),
    selector: fn => live(fn(value)),
  });
  const stableQuotaService = {
    quota: {
      get quota$() {
        return live(state.quota);
      },
      revalidate: vi.fn(),
    },
  };
  const stableSubscriptionService = {
    subscription: {
      subscription$: live(null),
      revalidate: vi.fn(),
    },
  };
  const stablePermissionService = {
    permission: {
      get isTeam$() {
        return live(state.isTeam);
      },
      revalidate: vi.fn(),
    },
  };
  const stableWorkspaceService = {
    workspace: { id: 'ws-1', flavour: 'affine-cloud', scope: {} },
  };
  const stableServerService = {
    server: {
      get config$() {
        return live(state.serverConfig);
      },
    },
  };
  const stableAuthService = {
    session: {
      get account$() {
        return live(state.account);
      },
    },
  };
  const stableUrlService = {
    openExternal: (...args: unknown[]) => state.openExternal(...args),
  };
  const stableDefaultLicenseService = {
    get license$() {
      return live(state.license);
    },
    get hasLoaded$() {
      return live(state.hasLoaded);
    },
    get isRevalidating$() {
      return live(state.isRevalidating);
    },
    get error$() {
      return live(state.licenseError);
    },
    revalidate: (...args: unknown[]) => state.revalidateLicense(...args),
    activateLicense: vi.fn(),
    deactivateLicense: vi.fn(),
    installLicense: vi.fn(),
  };
  return {
    FrameworkScope: ({ children }: { children: ReactNode }) => children,
    useService: (token: unknown) => {
      if (token === tokens.AuthService) {
        return stableAuthService;
      }
      if (token === tokens.WorkspaceService) {
        return stableWorkspaceService;
      }
      if (token === tokens.ServerService) {
        return stableServerService;
      }
      if (token === tokens.WorkspaceQuotaService) {
        return stableQuotaService;
      }
      if (token === tokens.WorkspaceSubscriptionService) {
        return stableSubscriptionService;
      }
      if (token === tokens.WorkspacePermissionService) {
        return stablePermissionService;
      }
      if (token === tokens.SelfhostLicenseService) {
        return state.liveLicenseService ?? stableDefaultLicenseService;
      }
      if (token === tokens.UrlService) {
        return stableUrlService;
      }
      return undefined;
    },
    useLiveData: (data: Live | undefined) =>
      useSyncExternalStore(
        onStoreChange =>
          data?.subscribe ? data.subscribe(onStoreChange) : () => {},
        () => data?.value
      ),
  };
});

vi.mock('@affine/core/modules/workspace', () => ({
  WorkspaceService: tokens.WorkspaceService,
}));
vi.mock('@affine/core/modules/cloud', () => ({
  AuthService: tokens.AuthService,
  ServerService: tokens.ServerService,
  WorkspaceSubscriptionService: tokens.WorkspaceSubscriptionService,
  SelfhostLicenseService: tokens.SelfhostLicenseService,
}));
vi.mock('@affine/core/modules/quota', () => ({
  WorkspaceQuotaService: tokens.WorkspaceQuotaService,
}));
vi.mock('@affine/core/modules/permissions', () => ({
  WorkspacePermissionService: tokens.WorkspacePermissionService,
}));
vi.mock('@affine/core/modules/url', () => ({
  UrlService: tokens.UrlService,
}));
vi.mock('@affine/core/components/hooks/affine/use-enable-cloud', () => ({
  useEnableCloud: () => vi.fn(),
}));
vi.mock('@affine/core/components/hooks/affine-async-hooks', () => ({
  useAsyncCallback: (fn: (...args: unknown[]) => unknown) => fn,
}));
vi.mock('@affine/core/components/hooks/use-mutation', () => ({
  useMutation: () => ({ isMutating: false, trigger: vi.fn() }),
}));
vi.mock('@affine/core/components/hooks/affine/use-subscription-notify', () => ({
  getUpgradeQuestionnaireLink: () =>
    'https://typeform.example.com/upgrade?email=lin@example.com',
}));
vi.mock('@affine/core/components/pure/file-upload', () => ({
  Upload: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));
vi.mock('@affine/core/utils/clipboard', () => ({
  copyTextToClipboard: vi.fn().mockResolvedValue(true),
}));
vi.mock('../preference/enable-cloud', () => ({
  EnableCloudPanel: () => null,
}));
vi.mock('@affine/i18n', () => ({
  Trans: ({
    i18nKey,
    components,
  }: {
    i18nKey: string;
    components?: Record<string, ReactNode>;
  }) => (
    <span>
      {i18nKey}
      {components ? Object.values(components) : null}
    </span>
  ),
  useI18n: () =>
    new Proxy(
      {},
      {
        get: (_, key) => (params?: Record<string, string>) =>
          params ? `${String(key)}:${JSON.stringify(params)}` : String(key),
      }
    ),
}));
vi.mock('@affine/component', () => ({
  Button: ({
    children,
    onClick,
  }: {
    children: ReactNode;
    onClick?: () => void;
  }) => (
    <button type="button" onClick={onClick}>
      {children}
    </button>
  ),
  ConfirmModal: ({
    open,
    title,
    children,
  }: {
    open?: boolean;
    title?: ReactNode;
    children?: ReactNode;
  }) =>
    open ? (
      <div data-testid="confirm-modal">
        <div>{title}</div>
        {children}
      </div>
    ) : null,
  Input: () => null,
  Modal: ({
    open,
    title,
    children,
  }: {
    open?: boolean;
    title?: ReactNode;
    children?: ReactNode;
  }) =>
    open ? (
      <div data-testid="action-modal">
        <div>{title}</div>
        {children}
      </div>
    ) : null,
  notify: { success: vi.fn(), error: vi.fn() },
  useConfirmModal: () => ({ openConfirmModal: vi.fn() }),
}));
vi.mock('@affine/component/setting-components', () => ({
  SettingHeader: ({
    title,
    subtitle,
  }: {
    title: ReactNode;
    subtitle: ReactNode;
  }) => (
    <div>
      <div>{title}</div>
      <div>{subtitle}</div>
    </div>
  ),
  SettingRow: ({
    name,
    desc,
    children,
  }: {
    name: ReactNode;
    desc: ReactNode;
    children?: ReactNode;
  }) => (
    <div>
      <div>{name}</div>
      <div>{desc}</div>
      {children}
    </div>
  ),
}));

import { WorkspaceSettingLicense } from '../index';
import { SelfHostTeamCard } from '../self-host-team-card';

const buildConfig = globalThis as unknown as {
  BUILD_CONFIG: {
    isWeb?: boolean;
    isMobileWeb?: boolean;
    pricingUrl?: string;
    requestLicenseUrl?: string;
  };
};

describe('SelfHostTeamCard & WorkspaceSettingLicense 0.28 gating', () => {
  const originalBuildConfig = buildConfig.BUILD_CONFIG;

  beforeEach(() => {
    buildConfig.BUILD_CONFIG = {
      ...originalBuildConfig,
      isWeb: true,
      isMobileWeb: false,
      pricingUrl: 'https://affine.pro/pricing',
      requestLicenseUrl: 'https://example.com/request-license',
    };
    state.serverConfig = {
      type: ServerDeploymentType.Selfhosted,
      features: [],
    };
    state.quota = {
      memberCount: 2,
      memberLimit: 10,
      humanReadable: { memberLimit: '10' },
    };
    state.account = {
      id: 'user-1',
      email: 'lin@example.com',
      info: { name: 'Lin' },
    };
    state.isTeam = false;
    state.license = null;
    state.hasLoaded = true;
    state.isRevalidating = false;
    state.licenseError = null;
    state.liveLicenseService = null;
    state.revalidateLicense.mockReset();
    state.openExternal.mockReset();
  });

  afterEach(() => {
    cleanup();
    buildConfig.BUILD_CONFIG = originalBuildConfig;
  });

  test('Free OSS page shows standalone purchase CTA without nested button, TypeForm, pricing plan, or license fetch', () => {
    state.serverConfig = {
      type: ServerDeploymentType.Selfhosted,
      features: [SelfhostedEditionFeature.SelfhostedOss],
    };
    const { container } = render(
      <WorkspaceSettingLicense onCloseSetting={vi.fn()} />
    );

    expect(screen.getByTestId('self-host-oss-pro-notice')).toBeTruthy();
    expect(state.revalidateLicense).not.toHaveBeenCalled();

    const cta = screen.getByTestId(
      'self-host-oss-upgrade-cta'
    ) as HTMLAnchorElement;
    expect(cta.tagName).toBe('A');
    expect(cta.querySelector('button')).toBeNull();
    expect(cta.getAttribute('href')).toBe(
      'https://app.affine.pro/subscribe?plan=selfhost-team&from_selfhost=1'
    );
    expect(cta.getAttribute('target')).toBe('_blank');
    expect(cta.getAttribute('rel')).toBe('noopener noreferrer');

    // On Web, native anchor navigation is preserved without calling openExternal.
    fireEvent.click(cta);
    expect(state.openExternal).not.toHaveBeenCalled();

    // No TypeForm (email leak), no pricing plan, no payment method, no replace modal.
    expect(container.innerHTML).not.toContain('lin@example.com');
    expect(container.innerHTML).not.toContain('typeform.example.com');
    expect(
      screen.queryByText(
        'com.affine.settings.workspace.license.benefit.team.title'
      )
    ).toBeNull();
    expect(
      screen.queryByText('com.affine.payment.billing-type-form.go')
    ).toBeNull();
    expect(
      screen.queryByText('com.affine.payment.billing-setting.payment-method.go')
    ).toBeNull();
  });

  test('Free OSS CTA intercepts click and calls UrlService.openExternal on desktop host', () => {
    buildConfig.BUILD_CONFIG = {
      ...buildConfig.BUILD_CONFIG,
      isWeb: false,
      isMobileWeb: false,
    };
    state.serverConfig = {
      type: ServerDeploymentType.Selfhosted,
      features: [SelfhostedEditionFeature.SelfhostedOss],
    };
    render(<SelfHostTeamCard />);

    const cta = screen.getByTestId('self-host-oss-upgrade-cta');
    fireEvent.click(cta);
    expect(state.openExternal).toHaveBeenCalledWith(
      'https://app.affine.pro/subscribe?plan=selfhost-team&from_selfhost=1'
    );
  });

  test('Embedded Instance license (isTeam=false) hides all write buttons, pricing card, TypeForm, and external links', () => {
    state.serverConfig = {
      type: ServerDeploymentType.Selfhosted,
      features: [SelfhostedEditionFeature.SelfhostedPro],
    };
    state.isTeam = false;
    state.license = {
      activationMode: LicenseActivationMode.Embedded,
      expiredAt: '2028-01-01T00:00:00.000Z',
      installedAt: '2026-12-28T00:00:00.000Z',
      organization: 'Acme Corp',
      quantity: 100,
      readOnly: true,
      recurring: SubscriptionRecurring.Yearly,
      scope: LicenseScopeKind.Instance,
      validatedAt: '2026-12-28T00:00:00.000Z',
      variant: SubscriptionVariant.Onetime,
    };

    const { container } = render(
      <WorkspaceSettingLicense onCloseSetting={vi.fn()} />
    );
    expect(screen.getByTestId('self-host-license-meta')).toBeTruthy();
    expect(screen.getByTestId('self-host-license-readonly-hint')).toBeTruthy();
    expect(container.textContent).toContain(
      'com.affine.settings.workspace.license.mode.embedded'
    );
    expect(container.textContent).toContain(
      'com.affine.settings.workspace.license.scope.instance'
    );
    expect(container.textContent).toContain('Acme Corp');
    expect(container.querySelectorAll('button').length).toBe(0);
    expect(container.querySelectorAll('a').length).toBe(0);
    expect(
      screen.queryByText(
        'com.affine.settings.workspace.license.benefit.team.title'
      )
    ).toBeNull();
  });

  test('Offline editable Instance license (isTeam=false) allows replace upload without workspaceId external link, keeps Deactivate, hides pricing/Customer Portal/TypeForm', () => {
    state.serverConfig = {
      type: ServerDeploymentType.Selfhosted,
      features: [SelfhostedEditionFeature.SelfhostedPro],
    };
    state.isTeam = false;
    state.license = {
      activationMode: LicenseActivationMode.Offline,
      expiredAt: null,
      installedAt: '2026-12-28T00:00:00.000Z',
      organization: 'Airgap Lab',
      quantity: 25,
      readOnly: false,
      recurring: SubscriptionRecurring.Lifetime,
      scope: LicenseScopeKind.Instance,
      validatedAt: '2026-12-28T00:00:00.000Z',
      variant: SubscriptionVariant.Onetime,
    };

    const { container } = render(
      <WorkspaceSettingLicense onCloseSetting={vi.fn()} />
    );
    expect(container.textContent).toContain(
      'com.affine.settings.workspace.license.mode.offline'
    );
    expect(container.textContent).toContain('Airgap Lab');
    expect(
      screen.queryByText(
        'com.affine.settings.workspace.license.benefit.team.title'
      )
    ).toBeNull();
    expect(
      screen.queryByText('com.affine.payment.billing-type-form.go')
    ).toBeNull();
    expect(
      screen.queryByText('com.affine.payment.billing-setting.payment-method.go')
    ).toBeNull();
    expect(container.querySelectorAll('a').length).toBe(0);

    // Replace upload button is enabled even when isTeam=false for Offline editable Instance licenses.
    const replaceBtn = screen.getByText(
      'com.affine.settings.workspace.license.self-host-team.replace-license.upload'
    );
    fireEvent.click(replaceBtn);
    const modal = screen.getByTestId('action-modal');
    expect(modal.innerHTML).not.toContain('request-license');
    expect(modal.querySelectorAll('a').length).toBe(0);

    // Deactivate modal stays available without Customer Portal link.
    const deactivateBtn = screen.getByText(
      'com.affine.settings.workspace.license.self-host-team.deactivate-license'
    );
    fireEvent.click(deactivateBtn);
    expect(
      screen.queryByText(
        'com.affine.settings.workspace.license.deactivate-modal.manage-payment'
      )
    ).toBeNull();
  });

  test('Online license keeps Manage Payment, Customer Portal, and TypeForm', () => {
    state.serverConfig = {
      type: ServerDeploymentType.Selfhosted,
      features: [SelfhostedEditionFeature.SelfhostedPro],
    };
    state.isTeam = true;
    state.license = {
      activationMode: LicenseActivationMode.Online,
      expiredAt: '2028-01-01T00:00:00.000Z',
      installedAt: '2026-12-28T00:00:00.000Z',
      organization: 'Cloud Co',
      quantity: 10,
      readOnly: false,
      recurring: SubscriptionRecurring.Yearly,
      scope: LicenseScopeKind.Workspace,
      validatedAt: '2026-12-28T00:00:00.000Z',
      variant: null,
    };

    const { container } = render(
      <WorkspaceSettingLicense onCloseSetting={vi.fn()} />
    );
    expect(container.textContent).toContain(
      'com.affine.settings.workspace.license.mode.online'
    );
    expect(
      screen.getByText('com.affine.payment.billing-type-form.go')
    ).toBeTruthy();
    expect(
      screen.getByText('com.affine.payment.billing-setting.payment-method.go')
    ).toBeTruthy();

    fireEvent.click(
      screen.getByText(
        'com.affine.settings.workspace.license.self-host-team.deactivate-license'
      )
    );
    expect(
      screen.getByText(
        'com.affine.settings.workspace.license.deactivate-modal.manage-payment'
      )
    ).toBeTruthy();
  });

  test('unconfirmed loading or error license states expose 0 write controls and 0 external links', () => {
    state.serverConfig = {
      type: ServerDeploymentType.Selfhosted,
      features: [SelfhostedEditionFeature.SelfhostedPro],
    };
    state.isTeam = false;
    state.license = null;

    // 1. Loading / idle (not yet loaded).
    state.hasLoaded = false;
    state.isRevalidating = true;
    const { container: loadingContainer, unmount } = render(
      <WorkspaceSettingLicense onCloseSetting={vi.fn()} />
    );
    expect(loadingContainer.querySelectorAll('button').length).toBe(0);
    expect(loadingContainer.querySelectorAll('a').length).toBe(0);
    unmount();

    // 2. Query failed: must not fall back to writable controls.
    state.hasLoaded = false;
    state.isRevalidating = false;
    state.licenseError = new Error('network error');
    const { container: errContainer } = render(
      <WorkspaceSettingLicense onCloseSetting={vi.fn()} />
    );
    expect(errContainer.querySelectorAll('button').length).toBe(0);
    expect(errContainer.querySelectorAll('a').length).toBe(0);
  });

  test('opening Upload (no license) and Replace (Offline Instance) keeps modal mounted without re-fetching license', async () => {
    state.serverConfig = {
      type: ServerDeploymentType.Selfhosted,
      features: [SelfhostedEditionFeature.SelfhostedPro],
    };
    state.isTeam = false;

    const createReactiveLicenseService = (initial: License | null) => {
      const license$ = new SimpleLive<License | null>(null);
      const hasLoaded$ = new SimpleLive(false);
      const isRevalidating$ = new SimpleLive(false);
      const error$ = new SimpleLive<unknown>(null);
      let resolveFetch: ((v: License | null) => void) | null = null;
      const revalidate = vi.fn(() => {
        isRevalidating$.next(true);
        new Promise<License | null>(resolve => {
          resolveFetch = resolve;
        })
          .then(data => {
            license$.next(data);
            hasLoaded$.next(true);
            isRevalidating$.next(false);
          })
          .catch(() => {});
      });
      return {
        service: {
          license$,
          hasLoaded$,
          isRevalidating$,
          error$,
          revalidate,
          activateLicense: vi.fn(),
          deactivateLicense: vi.fn(),
          installLicense: vi.fn(),
        },
        finishFetch: async (value: License | null = initial) => {
          await act(async () => {
            resolveFetch?.(value);
            await Promise.resolve();
          });
        },
      };
    };

    // Case 1: No license -> click Upload license file.
    const emptyFlow = createReactiveLicenseService(null);
    state.liveLicenseService = emptyFlow.service;
    const first = render(<WorkspaceSettingLicense onCloseSetting={vi.fn()} />);
    expect(first.container.querySelectorAll('button').length).toBe(0);
    await emptyFlow.finishFetch(null);

    const callsBeforeOpen = emptyFlow.service.revalidate.mock.calls.length;
    fireEvent.click(
      screen.getByText(
        'com.affine.settings.workspace.license.self-host-team.upload-license-file'
      )
    );
    expect(screen.getByTestId('action-modal')).toBeTruthy();
    expect(emptyFlow.service.revalidate.mock.calls.length).toBe(
      callsBeforeOpen
    );

    // Background revalidation must not unmount the open modal.
    act(() => {
      emptyFlow.service.isRevalidating$.next(true);
    });
    expect(screen.getByTestId('action-modal')).toBeTruthy();
    first.unmount();

    // Case 2: Editable Offline Instance (isTeam=false) -> click Replace.
    const offlineLicense: License = {
      activationMode: LicenseActivationMode.Offline,
      expiredAt: null,
      installedAt: '2026-12-28T00:00:00.000Z',
      organization: 'Airgap Lab',
      quantity: 25,
      readOnly: false,
      recurring: SubscriptionRecurring.Lifetime,
      scope: LicenseScopeKind.Instance,
      validatedAt: '2026-12-28T00:00:00.000Z',
      variant: SubscriptionVariant.Onetime,
    };
    const offlineFlow = createReactiveLicenseService(offlineLicense);
    state.liveLicenseService = offlineFlow.service;
    render(<WorkspaceSettingLicense onCloseSetting={vi.fn()} />);
    await offlineFlow.finishFetch(offlineLicense);

    const callsBeforeReplace = offlineFlow.service.revalidate.mock.calls.length;
    fireEvent.click(
      screen.getByText(
        'com.affine.settings.workspace.license.self-host-team.replace-license.upload'
      )
    );
    const modal = screen.getByTestId('action-modal');
    expect(modal).toBeTruthy();
    expect(modal.querySelectorAll('a').length).toBe(0);
    expect(offlineFlow.service.revalidate.mock.calls.length).toBe(
      callsBeforeReplace
    );
  });
});
