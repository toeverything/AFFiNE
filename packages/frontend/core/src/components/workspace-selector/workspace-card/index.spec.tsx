// @vitest-environment happy-dom

import type * as Component from '@affine/component';
import type * as I18n from '@affine/i18n';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import type * as Infra from '@toeverything/infra';
import { BehaviorSubject } from 'rxjs';
import { afterEach, expect, test, vi } from 'vitest';

import { WorkspaceCard } from './index';

type MockWorkspaceInfo = {
  name?: string;
  isOwner?: boolean;
  isTeam?: boolean;
  isEmpty?: boolean;
} | null;

const mocks = vi.hoisted(() => ({
  copy: vi.fn().mockResolvedValue(true),
  navigate: vi.fn(),
  workspace: undefined as unknown,
  workspaceInfo: { name: 'Test workspace' } as MockWorkspaceInfo,
}));

vi.mock('@affine/i18n', async importOriginal => ({
  ...(await importOriginal<typeof I18n>()),
  useI18n: () => new Proxy({}, { get: (_target, key) => () => String(key) }),
}));

vi.mock('@affine/core/components/hooks/use-workspace', () => ({
  useWorkspace: () => mocks.workspace,
}));
vi.mock('@affine/core/components/hooks/use-workspace-info', () => ({
  useWorkspaceInfo: () => mocks.workspaceInfo,
}));
vi.mock('@affine/core/components/hooks/use-system-online', () => ({
  useSystemOnline: () => true,
}));
vi.mock('@affine/core/utils/clipboard', () => ({
  copyTextToClipboard: mocks.copy,
}));
vi.mock('../../hooks/use-navigate-helper', () => ({
  useNavigateHelper: () => ({ jumpToWorkspaceSettings: mocks.navigate }),
}));
vi.mock('../../workspace-avatar', () => ({ WorkspaceAvatar: () => <span /> }));
vi.mock('@toeverything/infra', async importOriginal => ({
  ...(await importOriginal<typeof Infra>()),
  useService: () => ({ server$: () => undefined }),
}));
vi.mock('@affine/component', async importOriginal => ({
  ...(await importOriginal<typeof Component>()),
  Tooltip: ({
    content,
    children,
  }: {
    content: React.ReactNode;
    children: React.ReactNode;
  }) => (
    <>
      {children}
      {content}
    </>
  ),
}));

afterEach(() => {
  mocks.copy.mockClear();
  mocks.navigate.mockClear();
  mocks.workspaceInfo = { name: 'Test workspace' };
  vi.unstubAllGlobals();
});

test.each([undefined, 'server-revision'])(
  'root pause displays diagnostics with revision %s',
  async sourceRevision => {
    vi.stubGlobal('BUILD_CONFIG', {
      ...BUILD_CONFIG,
      isElectron: !!sourceRevision,
    });
    mocks.workspace = {
      id: 'workspace-source',
      flavour: 'cloud',
      engine: {
        doc: {
          state$: new BehaviorSubject({
            total: 2,
            syncing: 0,
            synced: false,
            syncRetrying: false,
            syncErrorMessage: 'root is invalid',
            syncError: {
              docId: 'workspace-source',
              name: 'DOC_ROOT_SOURCE_INVALID',
              data: { sourceRevision },
            },
          }),
        },
      },
    };
    const view = render(
      <WorkspaceCard
        workspaceMetadata={{ id: 'workspace-source', flavour: 'cloud' }}
        showSyncStatus
      />
    );
    try {
      expect(await screen.findByText('Upload paused')).toBeTruthy();
      const status = screen.getByRole('button', { name: 'Sync status' });
      expect(Object.hasOwn(status.dataset, 'noHover')).toBe(true);
      status.focus();
      expect(document.activeElement).toBe(status);
      fireEvent.click(status);
      expect(
        await screen.findByText(/workspace index needs attention/)
      ).toBeTruthy();
      expect(screen.queryByText(/Synced with/)).toBeNull();
      fireEvent.click(screen.getByText('Copy diagnostics'));
      await waitFor(() => expect(mocks.copy).toHaveBeenCalledTimes(1));
      const diagnostics = JSON.parse(mocks.copy.mock.calls[0][0]);
      expect(diagnostics).toEqual({
        workspaceId: 'workspace-source',
        docId: 'workspace-source',
        code: 'DOC_ROOT_SOURCE_INVALID',
        ...(sourceRevision ? { sourceRevision } : {}),
      });
      if (sourceRevision) {
        fireEvent.click(screen.getByText('Open Quick Export'));
        await waitFor(() =>
          expect(mocks.navigate).toHaveBeenCalledWith('workspace-source', {
            tab: 'workspace:storage',
          })
        );
      } else {
        expect(screen.queryByText('Open Quick Export')).toBeNull();
      }
    } finally {
      view.unmount();
    }
  }
);

test('syncing status shows progress tooltip without nested hover button', async () => {
  const onCardClick = vi.fn();
  mocks.workspace = {
    id: 'workspace-syncing',
    flavour: 'affine-cloud',
    engine: {
      doc: {
        state$: new BehaviorSubject({
          total: 10,
          syncing: 4,
          synced: false,
          syncRetrying: false,
          syncErrorMessage: null,
        }),
      },
    },
  };
  const view = render(
    <WorkspaceCard
      workspaceMetadata={{ id: 'workspace-syncing', flavour: 'affine-cloud' }}
      showSyncStatus
      onClick={onCardClick}
    />
  );
  try {
    const syncing = await screen.findByText('Syncing...');
    expect(screen.getByText('Syncing with AFFiNE Cloud (60%)')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Sync status' })).toBeNull();
    fireEvent.click(syncing);
    expect(onCardClick).toHaveBeenCalledTimes(1);
  } finally {
    view.unmount();
  }
});

test.each([
  { label: 'loading profile', info: null, expectJoined: false },
  {
    label: 'unknown ownership',
    info: { name: 'My workspace' },
    expectJoined: false,
  },
  {
    label: 'owned workspace',
    info: { name: 'My workspace', isOwner: true },
    expectJoined: false,
  },
  {
    label: 'joined workspace',
    info: { name: 'Shared workspace', isOwner: false },
    expectJoined: true,
  },
])(
  'shows joined workspace icon only when isOwner is false ($label)',
  ({ info, expectJoined }) => {
    mocks.workspaceInfo = info;
    const view = render(
      <WorkspaceCard
        workspaceMetadata={{ id: 'workspace-owner', flavour: 'affine-cloud' }}
      />
    );
    try {
      const joinedTooltip = screen.queryByText(
        'com.affine.settings.workspace.state.joined'
      );
      if (expectJoined) {
        expect(joinedTooltip).not.toBeNull();
      } else {
        expect(joinedTooltip).toBeNull();
      }
    } finally {
      view.unmount();
    }
  }
);
