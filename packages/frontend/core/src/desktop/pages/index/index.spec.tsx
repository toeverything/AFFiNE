/**
 * @vitest-environment happy-dom
 */

import { render } from '@testing-library/react';
import type * as ReactRouterDom from 'react-router-dom';
import { beforeEach, describe, expect, test, vi } from 'vitest';

const openPage = vi.hoisted(() => vi.fn());
const createFirstAppData = vi.hoisted(() => vi.fn());
const state = vi.hoisted(() => ({
  features: [] as string[],
  list: [] as { id: string; flavour: string }[],
  listIsLoading: false,
  searchParams: new URLSearchParams(),
}));
const tokens = vi.hoisted(() => ({
  AuthService: class AuthService {},
  DefaultServerService: class DefaultServerService {},
  WorkspacesService: class WorkspacesService {},
}));

vi.mock('@affine/core/modules/cloud', () => ({
  AuthService: tokens.AuthService,
  DefaultServerService: tokens.DefaultServerService,
}));

vi.mock('@affine/core/modules/desktop-api', () => ({
  DesktopApiService: class DesktopApiService {},
}));

vi.mock('@affine/core/modules/workspace', () => ({
  WorkspacesService: tokens.WorkspacesService,
}));

vi.mock('@affine/core/utils/first-app-data', () => ({
  buildShowcaseWorkspace: vi.fn(),
  createFirstAppData,
}));

vi.mock('@affine/graphql', () => ({
  ServerFeature: { LocalWorkspace: 'local_workspace' },
}));

vi.mock('@toeverything/infra', () => ({
  useLiveData: (data?: { value: unknown }) => data?.value,
  useServiceOptional: () => null,
  useService: (token: unknown) => {
    if (token === tokens.AuthService) {
      return {
        session: {
          status$: {
            map: (fn: (status: string) => boolean) => ({
              value: fn('authenticated'),
            }),
          },
        },
      };
    }
    if (token === tokens.DefaultServerService) {
      return {
        server: {
          config$: {
            selector: (fn: (config: { features: string[] }) => boolean) => ({
              value: fn({ features: state.features }),
            }),
          },
        },
      };
    }
    if (token === tokens.WorkspacesService) {
      return {
        list: {
          get workspaces$() {
            return { value: state.list };
          },
          get isRevalidating$() {
            return { value: state.listIsLoading };
          },
        },
      };
    }
    return {};
  },
}));

vi.mock('react-router-dom', async () => {
  const actual =
    await vi.importActual<typeof ReactRouterDom>('react-router-dom');
  return {
    ...actual,
    useSearchParams: () => [state.searchParams],
  };
});

vi.mock('../../../components/hooks/use-navigate-helper', () => ({
  RouteLogic: { REPLACE: 'replace', PUSH: 'push' },
  useNavigateHelper: () => ({
    openPage,
    jumpToPage: vi.fn(),
    jumpToSignIn: vi.fn(),
  }),
}));

vi.mock('../../../components/workspace-selector', () => ({
  WorkspaceNavigator: () => null,
}));

vi.mock('../../components/app-container', () => ({
  AppContainer: () => null,
}));

import { Component } from './index';

const cloud = (id: string) => ({ id, flavour: 'affine-cloud' });

describe('index page', () => {
  beforeEach(() => {
    openPage.mockReset();
    createFirstAppData.mockReset();
    localStorage.setItem('last_workspace_id', 'ws-2');
    state.features = [];
    state.list = [cloud('ws-1'), cloud('ws-2')];
    state.listIsLoading = true;
    state.searchParams = new URLSearchParams();
  });

  test('opens the cached last workspace while the list reloads', () => {
    render(<Component />);

    expect(openPage).toHaveBeenCalledWith('ws-2', 'all', 'replace');
  });

  test('waits for the list when the cache does not have the last workspace', () => {
    state.list = [cloud('ws-1')];
    const { rerender } = render(<Component />);
    expect(openPage).not.toHaveBeenCalled();

    state.listIsLoading = false;
    rerender(<Component />);
    expect(openPage).toHaveBeenCalledWith('ws-1', 'all', 'replace');
  });

  test('waits for the list when initCloud is set', () => {
    state.searchParams = new URLSearchParams({ initCloud: 'true' });
    render(<Component />);

    expect(openPage).not.toHaveBeenCalled();
  });

  test('does not navigate again when the reloaded list drops the cached workspace', () => {
    const { rerender } = render(<Component />);

    state.list = [cloud('ws-1')];
    state.listIsLoading = false;
    rerender(<Component />);

    expect(openPage).toHaveBeenCalledTimes(1);
    expect(openPage).toHaveBeenCalledWith('ws-2', 'all', 'replace');
  });

  test('does not create a first workspace after it opened the cached workspace', () => {
    state.features = ['local_workspace'];
    const { rerender } = render(<Component />);

    state.list = [];
    state.listIsLoading = false;
    rerender(<Component />);

    expect(createFirstAppData).not.toHaveBeenCalled();
    expect(openPage).toHaveBeenCalledTimes(1);
  });

  test('creates a first workspace when the loaded list is empty', () => {
    state.features = ['local_workspace'];
    state.list = [];
    state.listIsLoading = false;
    render(<Component />);

    expect(createFirstAppData).toHaveBeenCalled();
    expect(openPage).not.toHaveBeenCalled();
  });
});
