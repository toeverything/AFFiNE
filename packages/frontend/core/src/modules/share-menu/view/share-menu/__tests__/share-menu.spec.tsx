/**
 * @vitest-environment happy-dom
 */

import {
  DocRole,
  SelfhostedEditionFeature,
  ServerDeploymentType,
  type ServerFeatureLike,
  SubscriptionPlan,
} from '@affine/graphql';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';

const tokens = vi.hoisted(() => ({
  ServerService: class {},
  WorkspaceQuotaService: class {},
  WorkspacePermissionService: class {},
  WorkspaceDialogService: class {},
  ShareInfoService: class {},
  DocService: class {},
  DocGrantedUsersService: class {},
}));

const state = vi.hoisted(() => ({
  serverConfig: {
    type: 'Selfhosted' as ServerDeploymentType,
    features: [] as ServerFeatureLike[],
  },
  quota: {
    name: 'Free',
  } as { name: string } | null,
  docDefaultRole: 'None' as DocRole,
  grantedUsers: [
    {
      role: 'Owner' as DocRole,
      user: { id: 'owner-1', name: 'Owner', email: 'owner@example.com' },
    },
    {
      role: 'Editor' as DocRole,
      user: { id: 'member-1', name: 'Alex', email: 'alex@example.com' },
    },
  ],
  openConfirmModal: vi.fn(),
  openDialog: vi.fn(),
  updateDocDefaultRole: vi.fn().mockResolvedValue(undefined),
  revokeUsersRole: vi.fn().mockResolvedValue(undefined),
  grantUsersRole: vi.fn().mockResolvedValue(undefined),
  updateUserRole: vi.fn().mockResolvedValue(true),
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
      if (token === tokens.ServerService) {
        return {
          server: {
            baseUrl: 'https://example.com',
            config$: live(state.serverConfig),
          },
        };
      }
      if (token === tokens.WorkspaceQuotaService) {
        return {
          quota: {
            quota$: live(state.quota),
            revalidate: vi.fn(),
          },
        };
      }
      if (token === tokens.WorkspacePermissionService) {
        return {
          permission: {
            isOwner$: live(true),
          },
        };
      }
      if (token === tokens.WorkspaceDialogService) {
        return {
          open: state.openDialog,
        };
      }
      if (token === tokens.ShareInfoService) {
        return {
          shareInfo: {
            isShared$: live(false),
            sharedMode$: live('page'),
            info$: live({ defaultRole: state.docDefaultRole }),
            revalidate: vi.fn(),
          },
        };
      }
      if (token === tokens.DocService) {
        return {
          doc: { id: 'doc-1' },
        };
      }
      if (token === tokens.DocGrantedUsersService) {
        return {
          grantedUsers$: live(state.grantedUsers),
          grantedUserCount$: live(state.grantedUsers.length),
          isLoading$: live(false),
          reset: vi.fn(),
          loadMore: vi.fn(),
          updateDocDefaultRole: state.updateDocDefaultRole,
          revokeUsersRole: state.revokeUsersRole,
          grantUsersRole: state.grantUsersRole,
          updateUserRole: state.updateUserRole,
        };
      }
      return undefined;
    },
    useLiveData: (data: Live | undefined) => data?.value,
  };
});

vi.mock('@affine/core/modules/cloud', () => ({
  ServerService: tokens.ServerService,
}));
vi.mock('@affine/core/modules/quota', () => ({
  WorkspaceQuotaService: tokens.WorkspaceQuotaService,
}));
vi.mock('@affine/core/modules/permissions', () => ({
  WorkspacePermissionService: tokens.WorkspacePermissionService,
  DocGrantedUsersService: tokens.DocGrantedUsersService,
  MemberSearchService: class {},
}));
vi.mock('@affine/core/modules/dialogs', () => ({
  WorkspaceDialogService: tokens.WorkspaceDialogService,
}));
vi.mock('@affine/core/modules/share-doc', () => ({
  ShareInfoService: tokens.ShareInfoService,
}));
vi.mock('@affine/core/modules/doc', () => ({
  DocService: tokens.DocService,
}));
vi.mock('@affine/core/components/guard', () => ({
  useGuard: () => true,
}));
vi.mock('@affine/core/components/hooks/affine-async-hooks', () => ({
  useAsyncCallback: (fn: (...args: unknown[]) => unknown) => fn,
}));
vi.mock('@affine/i18n', () => ({
  useI18n: () =>
    new Proxy(
      {},
      {
        get: (_, key) => () => String(key),
      }
    ),
}));
vi.mock('@affine/track', () => ({
  default: {
    $: {
      sharePanel: {
        $: {
          modifyDocDefaultRole: vi.fn(),
          modifyUserDocRole: vi.fn(),
          inviteUserDocRole: vi.fn(),
        },
      },
    },
  },
  track: {
    $: {
      sharePanel: {
        $: {
          modifyDocDefaultRole: vi.fn(),
          modifyUserDocRole: vi.fn(),
          inviteUserDocRole: vi.fn(),
        },
      },
    },
  },
}));
vi.mock('@affine/component', () => ({
  Avatar: () => <div />,
  Divider: () => <hr />,
  Menu: ({ items, children }: { items: ReactNode; children: ReactNode }) => (
    <div>
      {children}
      <div>{items}</div>
    </div>
  ),
  MenuItem: ({
    children,
    onSelect,
    disabled,
  }: {
    children: ReactNode;
    onSelect?: () => void;
    disabled?: boolean;
  }) => (
    <button type="button" disabled={disabled} onClick={onSelect}>
      {children}
    </button>
  ),
  MenuSeparator: () => <hr />,
  MenuTrigger: ({ children }: { children: ReactNode }) => <div>{children}</div>,
  Skeleton: () => <div />,
  Tabs: {
    Root: ({ children }: { children: ReactNode }) => <div>{children}</div>,
    List: ({ children }: { children: ReactNode }) => <div>{children}</div>,
    Trigger: ({ children }: { children: ReactNode }) => (
      <button type="button">{children}</button>
    ),
    Content: ({ value, children }: { value: string; children: ReactNode }) =>
      value === 'share' ? <div>{children}</div> : null,
  },
  Tooltip: ({ children }: { children: ReactNode }) => <div>{children}</div>,
  notify: { error: vi.fn(), success: vi.fn() },
  useConfirmModal: () => ({ openConfirmModal: state.openConfirmModal }),
}));
vi.mock('@affine/component/ui/button', () => ({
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
}));
vi.mock('../copy-link-button', () => ({
  CopyLinkButton: () => <div />,
}));
vi.mock('../general-access', async () => {
  const actual = await vi.importActual<{ MembersPermission: unknown }>(
    '../general-access/members-permission'
  );
  return {
    MembersPermission: actual.MembersPermission,
    PublicDoc: () => <div />,
  };
});
vi.mock('../invite-member-editor', () => ({
  InviteInput: ({ onFocus }: { onFocus: () => void }) => (
    <button type="button" data-testid="invite-input" onClick={onFocus}>
      Invite
    </button>
  ),
}));
vi.mock('../invite-member-editor/invite-member-editor', () => ({
  InviteMemberEditor: () => <div data-testid="invite-member-editor" />,
}));
vi.mock('../share-export', () => ({
  ShareExport: () => <div />,
}));

import { ShareMenuContent } from '../share-menu';

const baseProps = {
  workspaceMetadata: { id: 'ws-1', flavour: 'affine-cloud' } as any,
  currentPage: {} as any,
  onEnableAffineCloud: vi.fn(),
};

describe('ShareMenuContent permission paywall', () => {
  beforeEach(() => {
    (globalThis as any).BUILD_CONFIG = { isMobileEdition: false };
    state.docDefaultRole = DocRole.None;
    state.quota = { name: SubscriptionPlan.Free };
    state.openConfirmModal.mockReset();
    state.openDialog.mockReset();
    state.updateDocDefaultRole.mockReset().mockResolvedValue(undefined);
    state.revokeUsersRole.mockReset().mockResolvedValue(undefined);
    state.grantUsersRole.mockReset().mockResolvedValue(undefined);
    state.updateUserRole.mockReset().mockResolvedValue(true);
  });

  afterEach(() => {
    cleanup();
  });

  const branchCases = [
    {
      name: 'SelfhostedOss enables paywall and blocks new per-doc grants',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [SelfhostedEditionFeature.SelfhostedOss],
      },
      expectPaywall: true,
      expectInviteBlocked: true,
    },
    {
      name: 'SelfhostedPro without a Team quota enables the paywall',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [SelfhostedEditionFeature.SelfhostedPro],
      },
      plan: SubscriptionPlan.Pro,
      expectPaywall: true,
      expectInviteBlocked: true,
    },
    {
      name: 'SelfhostedPro with a Team quota keeps the paywall disabled',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [SelfhostedEditionFeature.SelfhostedPro],
      },
      plan: SubscriptionPlan.Team,
      expectPaywall: false,
      expectInviteBlocked: false,
    },
    {
      name: 'legacy 0.27.5 Selfhosted without edition flags keeps paywall disabled',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [],
      },
      expectPaywall: false,
      expectInviteBlocked: false,
    },
    {
      name: 'Cloud Free keeps existing quota paywall without blocking Manager invite tab',
      config: {
        type: ServerDeploymentType.Affine,
        features: [SelfhostedEditionFeature.SelfhostedOss],
      },
      expectPaywall: true,
      expectInviteBlocked: false,
    },
  ];

  for (const {
    name,
    config,
    plan = SubscriptionPlan.Free,
    expectPaywall,
    expectInviteBlocked,
  } of branchCases) {
    test(name, () => {
      state.serverConfig = config;
      state.quota = { name: plan };
      render(<ShareMenuContent {...baseProps} />);

      const isSelfhosted = config.type === ServerDeploymentType.Selfhosted;
      const label = isSelfhosted ? 'Self-Hosted Team' : 'Pro';
      expect(screen.queryAllByText(label).length > 0).toBe(expectPaywall);
      if (isSelfhosted) {
        expect(screen.queryByText('Pro')).toBeNull();
      }

      fireEvent.click(screen.getByTestId('invite-input'));
      if (expectInviteBlocked) {
        expect(state.openConfirmModal).toHaveBeenCalledWith(
          expect.objectContaining({
            description:
              'com.affine.share-menu.paywall.owner.self-hosted-description',
          })
        );
        expect(screen.queryByTestId('invite-member-editor')).toBeNull();
      } else {
        expect(screen.getByTestId('invite-member-editor')).toBeTruthy();
      }
    });
  }

  test('SelfhostedOss preserves escape hatches to restore default role and revoke existing grants', () => {
    state.serverConfig = {
      type: ServerDeploymentType.Selfhosted,
      features: [SelfhostedEditionFeature.SelfhostedOss],
    };
    state.docDefaultRole = DocRole.None;

    render(<ShareMenuContent {...baseProps} />);

    // Restore workspace default permission (DocRole.Manager) from DocRole.None
    fireEvent.click(
      screen.getByRole('button', {
        name: /com\.affine\.share-menu\.option\.permission\.can-manage/,
      })
    );
    expect(state.updateDocDefaultRole).toHaveBeenCalledWith(DocRole.Manager);

    // Restricted role triggers paywall instead of updating
    fireEvent.click(
      screen.getByRole('button', {
        name: /com\.affine\.share-menu\.option\.permission\.no-access/,
      })
    );
    expect(state.openConfirmModal).toHaveBeenCalledTimes(1);

    // Open member management: OSS hides role change / owner transfer and allows only Remove
    fireEvent.click(
      screen.getByText('com.affine.share-menu.member-management.member-count-2')
    );
    expect(
      screen.queryByRole('button', {
        name: /com\.affine\.share-menu\.option\.permission\.can-manage/,
      })
    ).toBeNull();
    expect(
      screen.queryByRole('button', {
        name: /com\.affine\.share-menu\.member-management\.set-as-owner/,
      })
    ).toBeNull();
    expect(state.updateUserRole).not.toHaveBeenCalled();

    fireEvent.click(
      screen.getByRole('button', {
        name: /com\.affine\.share-menu\.member-management\.remove/,
      })
    );
    expect(state.revokeUsersRole).toHaveBeenCalledWith('member-1');
  });

  const nonOssMemberRoleCases = [
    {
      name: 'SelfhostedPro with a Team quota allows promoting an existing member to Manager',
      plan: SubscriptionPlan.Team,
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [SelfhostedEditionFeature.SelfhostedPro],
      },
    },
    {
      name: 'legacy 0.27.5 Selfhosted allows promoting existing member to Manager',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [],
      },
    },
    {
      name: 'Cloud Free keeps Manager promotion available in member management',
      config: {
        type: ServerDeploymentType.Affine,
        features: [SelfhostedEditionFeature.SelfhostedOss],
      },
    },
  ];

  for (const {
    name,
    config,
    plan = SubscriptionPlan.Free,
  } of nonOssMemberRoleCases) {
    test(name, () => {
      state.serverConfig = config;
      state.quota = { name: plan };
      render(<ShareMenuContent {...baseProps} />);

      fireEvent.click(
        screen.getByText(
          'com.affine.share-menu.member-management.member-count-2'
        )
      );
      fireEvent.click(
        screen.getByRole('button', {
          name: /com\.affine\.share-menu\.option\.permission\.can-manage/,
        })
      );
      expect(state.updateUserRole).toHaveBeenCalledWith(
        'member-1',
        DocRole.Manager
      );
      expect(
        screen.getByRole('button', {
          name: /com\.affine\.share-menu\.member-management\.set-as-owner/,
        })
      ).toBeTruthy();
    });
  }
});
