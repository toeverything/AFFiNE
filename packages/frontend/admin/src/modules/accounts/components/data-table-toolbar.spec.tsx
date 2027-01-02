/**
 * @vitest-environment happy-dom
 */

import {
  SelfhostedEditionFeature,
  ServerDeploymentType,
} from '@affine/graphql';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';

const useServerConfigMock = vi.fn();

vi.mock('../../common', () => ({
  useServerConfig: () => useServerConfigMock(),
}));

vi.mock('../../panel/context', () => ({
  useRightPanel: () => ({
    setPanelContent: vi.fn(),
    openPanel: vi.fn(),
    closePanel: vi.fn(),
    isOpen: false,
    hasDirtyChanges: false,
    setHasDirtyChanges: vi.fn(),
  }),
}));

vi.mock('../../../components/shared/discard-changes', () => ({
  DiscardChanges: () => null,
}));

vi.mock('../../../components/shared/feature-filter-popover', () => ({
  FeatureFilterPopover: () => <div data-testid="feature-filter-popover" />,
}));

vi.mock('./export-users-dialog', () => ({
  ExportUsersDialog: () => null,
}));

vi.mock('./import-users', () => ({
  ImportUsersDialog: () => <div data-testid="import-users-dialog" />,
}));

vi.mock('./payment-review', () => ({
  PaymentReviewPanel: () => null,
}));

vi.mock('./user-form', () => ({
  CreateUserForm: () => null,
}));

import { DataTableToolbar } from './data-table-toolbar';

describe('DataTableToolbar SelfhostedOss gating', () => {
  beforeEach(() => {
    (globalThis as any).environment = { isSelfHosted: true };
    useServerConfigMock.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  const cases = [
    {
      name: 'hides Import button and dialog on SelfhostedOss while keeping Export and Add User',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [SelfhostedEditionFeature.SelfhostedOss],
        availableUserFeatures: [],
      },
      expectImportVisible: false,
    },
    {
      name: 'shows Import button and dialog on SelfhostedPro',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [SelfhostedEditionFeature.SelfhostedPro],
        availableUserFeatures: [],
      },
      expectImportVisible: true,
    },
    {
      name: 'shows Import button and dialog on legacy 0.27.5 Selfhosted without edition flags',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [],
        availableUserFeatures: [],
      },
      expectImportVisible: true,
    },
    {
      name: 'shows Import button and dialog on Cloud',
      config: {
        type: ServerDeploymentType.Affine,
        features: [SelfhostedEditionFeature.SelfhostedOss],
        availableUserFeatures: [],
      },
      expectImportVisible: true,
    },
  ];

  for (const { name, config, expectImportVisible } of cases) {
    test(name, () => {
      useServerConfigMock.mockReturnValue(config);
      render(
        <DataTableToolbar
          selectedUsers={[]}
          keyword=""
          onKeywordChange={vi.fn()}
          selectedFeatures={[]}
          onFeaturesChange={vi.fn()}
        />
      );

      if (expectImportVisible) {
        expect(screen.getByText('Import')).toBeTruthy();
        expect(screen.getByTestId('import-users-dialog')).toBeTruthy();
      } else {
        expect(screen.queryByText('Import')).toBeNull();
        expect(screen.queryByTestId('import-users-dialog')).toBeNull();
      }
      expect(screen.getByText('Export')).toBeTruthy();
      expect(screen.getByText('Add User')).toBeTruthy();
    });
  }
});
