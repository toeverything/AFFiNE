/**
 * @vitest-environment happy-dom
 */

import {
  SelfhostedEditionFeature,
  ServerDeploymentType,
  type ServerFeatureLike,
} from '@affine/graphql';
import { cleanup, render, screen } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';

const tokens = vi.hoisted(() => ({
  WorkspaceService: class {},
  ServerService: class {},
  WorkspaceQuotaService: class {},
  WorkspaceSubscriptionService: class {},
  WorkspacePermissionService: class {},
  SelfhostLicenseService: class {},
  UrlService: class {},
}));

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
  revalidateLicense: vi.fn(),
}));

vi.mock('@toeverything/infra', () => {
  type Live = {
    value: unknown;
    map: (fn: (v: unknown) => unknown) => Live;
    selector: (fn: (v: unknown) => unknown) => Live;
  };
  const live = (value: unknown): Live => ({
    value,
    map: fn => live(fn(value)),
    selector: fn => live(fn(value)),
  });
  return {
    useService: (token: unknown) => {
      if (token === tokens.WorkspaceService) {
        return { workspace: { id: 'ws-1', flavour: 'affine-cloud' } };
      }
      if (token === tokens.ServerService) {
        return { server: { config$: live(state.serverConfig) } };
      }
      if (token === tokens.WorkspaceQuotaService) {
        return {
          quota: {
            quota$: live(state.quota),
            revalidate: vi.fn(),
          },
        };
      }
      if (token === tokens.WorkspaceSubscriptionService) {
        return { subscription: { revalidate: vi.fn() } };
      }
      if (token === tokens.WorkspacePermissionService) {
        return {
          permission: {
            isTeam$: live(false),
            revalidate: vi.fn(),
          },
        };
      }
      if (token === tokens.SelfhostLicenseService) {
        return {
          license$: live(null),
          revalidate: state.revalidateLicense,
          activateLicense: vi.fn(),
          deactivateLicense: vi.fn(),
        };
      }
      if (token === tokens.UrlService) {
        return { openExternal: vi.fn() };
      }
      return undefined;
    },
    useLiveData: (data: Live | undefined) => data?.value,
  };
});

vi.mock('@affine/core/modules/workspace', () => ({
  WorkspaceService: tokens.WorkspaceService,
}));
vi.mock('@affine/core/modules/cloud', () => ({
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
vi.mock('@affine/i18n', () => ({
  Trans: ({ i18nKey }: { i18nKey: string }) => <span>{i18nKey}</span>,
  useI18n: () =>
    new Proxy(
      {},
      {
        get: (_, key) => () => String(key),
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
  ConfirmModal: () => null,
  Input: () => null,
  Modal: () => null,
  notify: { success: vi.fn(), error: vi.fn() },
}));
vi.mock('@affine/component/setting-components', () => ({
  SettingRow: ({ name, desc }: { name: ReactNode; desc: ReactNode }) => (
    <div>
      <div>{name}</div>
      <div>{desc}</div>
    </div>
  ),
}));
vi.mock('../upload-license-modal', () => ({
  UploadLicenseModal: () => <div data-testid="upload-license-modal" />,
}));

import { SelfHostTeamCard } from '../self-host-team-card';

describe('SelfHostTeamCard SelfhostedOss gating', () => {
  beforeEach(() => {
    state.serverConfig = {
      type: ServerDeploymentType.Selfhosted,
      features: [],
    };
    state.quota = {
      memberCount: 2,
      memberLimit: 10,
      humanReadable: { memberLimit: '10' },
    };
    state.revalidateLicense.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  const cases = [
    {
      name: 'SelfhostedOss hides activation controls and renders Pro contact notice',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [SelfhostedEditionFeature.SelfhostedOss],
      },
      expectOssNotice: true,
    },
    {
      name: 'SelfhostedPro renders license activation and upload buttons',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [SelfhostedEditionFeature.SelfhostedPro],
      },
      expectOssNotice: false,
    },
    {
      name: 'legacy 0.27.5 Selfhosted without edition flags keeps activation controls',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [],
      },
      expectOssNotice: false,
    },
    {
      name: 'Cloud keeps activation controls when SelfhostedOss appears',
      config: {
        type: ServerDeploymentType.Affine,
        features: [SelfhostedEditionFeature.SelfhostedOss],
      },
      expectOssNotice: false,
    },
  ];

  for (const { name, config, expectOssNotice } of cases) {
    test(name, () => {
      state.serverConfig = config;
      render(<SelfHostTeamCard />);

      if (expectOssNotice) {
        expect(screen.getByTestId('self-host-oss-pro-notice')).toBeTruthy();
        expect(state.revalidateLicense).not.toHaveBeenCalled();
        expect(
          screen.getByText(
            'com.affine.settings.workspace.license.self-host-oss.contact-pro'
          )
        ).toBeTruthy();
        expect(
          screen.queryByText(
            'com.affine.settings.workspace.license.self-host-team.use-purchased-key'
          )
        ).toBeNull();
        expect(
          screen.queryByText(
            'com.affine.settings.workspace.license.self-host-team.upload-license-file'
          )
        ).toBeNull();
        expect(screen.queryByTestId('upload-license-modal')).toBeNull();
      } else {
        expect(screen.queryByTestId('self-host-oss-pro-notice')).toBeNull();
        expect(state.revalidateLicense).toHaveBeenCalledTimes(1);
        expect(
          screen.getByText(
            'com.affine.settings.workspace.license.self-host-team.use-purchased-key'
          )
        ).toBeTruthy();
        expect(
          screen.getByText(
            'com.affine.settings.workspace.license.self-host-team.upload-license-file'
          )
        ).toBeTruthy();
      }
    });
  }

  test('SelfhostedOss omits seat fraction when workspaceQuota is not loaded yet', () => {
    state.serverConfig = {
      type: ServerDeploymentType.Selfhosted,
      features: [SelfhostedEditionFeature.SelfhostedOss],
    };
    state.quota = null;

    const { container } = render(<SelfHostTeamCard />);
    expect(container.textContent).not.toContain('undefined/undefined');
  });
});
