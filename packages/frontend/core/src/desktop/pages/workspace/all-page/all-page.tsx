import { Button, usePromptModal } from '@affine/component';
import {
  createDocExplorerContext,
  DocExplorerContext,
} from '@affine/core/components/explorer/context';
import { useExplorerDisplayPreference } from '@affine/core/components/explorer/display-preference';
import { DocsExplorer } from '@affine/core/components/explorer/docs-view/docs-list';
import type { ExplorerDisplayPreference } from '@affine/core/components/explorer/types';
import { Filters } from '@affine/core/components/filter';
import {
  CollectionService,
  PinnedCollectionService,
} from '@affine/core/modules/collection';
import { CollectionRulesService } from '@affine/core/modules/collection-rules';
import type { FilterParams } from '@affine/core/modules/collection-rules/types';
import { DocsService } from '@affine/core/modules/doc';
import {
  WorkspaceLocalState,
  WorkspaceService,
} from '@affine/core/modules/workspace';
import {
  byLastModified,
  groupByLastModified,
} from '@affine/core/selfhost/document-discovery';
import { useI18n } from '@affine/i18n';
import { useLiveData, useService } from '@toeverything/infra';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { combineLatest, map } from 'rxjs';

import {
  ViewBody,
  ViewHeader,
  ViewIcon,
  ViewTitle,
} from '../../../../modules/workbench';
import { AllDocSidebarTabs } from '../layouts/all-doc-sidebar-tabs';
import * as styles from './all-page.css';
import { AllDocsHeader } from './all-page-header';
import { MigrationAllDocsDataNotification } from './migration-data';
import { PinnedCollections } from './pinned-collections';

export const AllPage = () => {
  const t = useI18n();

  const collectionService = useService(CollectionService);
  const pinnedCollectionService = useService(PinnedCollectionService);
  const {
    viewMode,
    setViewMode,
    selectedCollectionId,
    setSelectedCollectionId,
    displayPreference: savedDisplayPreference,
    setDisplayPreference,
  } = useAllDocsOptions();

  const isCollectionDataReady = useLiveData(
    collectionService.collectionDataReady$
  );

  const isPinnedCollectionDataReady = useLiveData(
    pinnedCollectionService.pinnedCollectionDataReady$
  );

  const pinnedCollections = useLiveData(
    pinnedCollectionService.pinnedCollections$
  );

  const selectedCollection = useLiveData(
    selectedCollectionId
      ? collectionService.collection$(selectedCollectionId)
      : null
  );

  useEffect(() => {
    // if selected collection is not in pinned collections, set selected collection id to null
    if (
      isPinnedCollectionDataReady &&
      selectedCollectionId &&
      !pinnedCollections.some(c => c.collectionId === selectedCollectionId)
    ) {
      setSelectedCollectionId(null);
    }
  }, [
    isPinnedCollectionDataReady,
    pinnedCollections,
    selectedCollectionId,
    setSelectedCollectionId,
  ]);

  useEffect(() => {
    // if selected collection is not found, set selected collection id to null
    if (!selectedCollection && selectedCollectionId && isCollectionDataReady) {
      setSelectedCollectionId(null);
    }
  }, [
    isCollectionDataReady,
    selectedCollection,
    selectedCollectionId,
    setSelectedCollectionId,
  ]);

  const selectedCollectionInfo = useLiveData(
    selectedCollection ? selectedCollection.info$ : null
  );
  const fixedOrder = !selectedCollectionId && !BUILD_CONFIG.isElectron;
  const displayPreference = useMemo<ExplorerDisplayPreference>(
    () =>
      fixedOrder
        ? {
            ...savedDisplayPreference,
            orderBy: { type: 'system', key: 'updatedAt', desc: true },
            groupBy:
              viewMode === 'list'
                ? { type: 'system', key: 'updatedAt' }
                : undefined,
          }
        : savedDisplayPreference,
    [fixedOrder, savedDisplayPreference, viewMode]
  );

  const [tempFilters, setTempFilters] = useState<FilterParams[] | null>(null);
  const [tempFiltersInitial, setTempFiltersInitial] =
    useState<FilterParams | null>(null);

  const [explorerContextValue] = useState(() =>
    createDocExplorerContext(displayPreference)
  );

  useEffect(() => {
    explorerContextValue.displayPreference$.next(displayPreference);
  }, [displayPreference, explorerContextValue]);

  const groupBy = displayPreference.groupBy;
  const orderBy = displayPreference.orderBy;

  const { openPromptModal } = usePromptModal();

  const collectionRulesService = useService(CollectionRulesService);
  const docsService = useService(DocsService);
  const engine = useService(WorkspaceService).workspace.engine;
  useEffect(() => {
    const results = collectionRulesService.watch(
      selectedCollectionInfo
        ? {
            filters: selectedCollectionInfo.rules.filters,
            groupBy: fixedOrder ? undefined : groupBy,
            orderBy: fixedOrder ? undefined : orderBy,
            extraAllowList: selectedCollectionInfo.allowList,
            extraFilters: [
              {
                type: 'system',
                key: 'empty-journal',
                method: 'is',
                value: 'false',
              },
              {
                type: 'system',
                key: 'trash',
                method: 'is',
                value: 'false',
              },
            ],
          }
        : {
            filters:
              tempFilters && tempFilters.length > 0
                ? tempFilters
                : [
                    // if no filters are present, match all non-trash documents
                    {
                      type: 'system',
                      key: 'trash',
                      method: 'is',
                      value: 'false',
                    },
                  ],
            groupBy: fixedOrder ? undefined : groupBy,
            orderBy: fixedOrder ? undefined : orderBy,
            extraFilters: [
              {
                type: 'system',
                key: 'empty-journal',
                method: 'is',
                value: 'false',
              },
              {
                type: 'system',
                key: 'trash',
                method: 'is',
                value: 'false',
              },
            ],
          }
    );
    const subscription = (
      fixedOrder
        ? combineLatest([
            results,
            byLastModified(
              docsService,
              engine.usesWorkspaceState ? engine.doc.workspaceState$ : undefined
            ),
          ]).pipe(
            map(([result, modified]) => ({
              ...result,
              groups: groupByLastModified(
                result.groups.flatMap(group => group.items),
                modified,
                !!groupBy
              ),
            }))
          )
        : results
    ).subscribe({
      next: result => {
        explorerContextValue.groups$.next(result.groups);
      },
      error: error => {
        console.error(error);
      },
    });
    return () => {
      subscription.unsubscribe();
    };
  }, [
    collectionRulesService,
    docsService,
    engine,
    explorerContextValue,
    fixedOrder,
    groupBy,
    orderBy,
    selectedCollection,
    selectedCollectionInfo,
    tempFilters,
  ]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        explorerContextValue.selectMode$.next(false);
        explorerContextValue.selectedDocIds$.next([]);
        explorerContextValue.prevCheckAnchorId$.next(null);
      }
    };
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [explorerContextValue]);

  const handleFilterChange = useCallback((filters: FilterParams[]) => {
    setTempFilters(filters);
  }, []);

  const handleSelectCollection = useCallback(
    (collectionId: string) => {
      setSelectedCollectionId(collectionId);
      setTempFilters(null);
    },
    [setSelectedCollectionId]
  );

  const handleSelectAll = useCallback(() => {
    setSelectedCollectionId(null);
    setTempFilters(null);
  }, [setSelectedCollectionId]);

  const handleSaveFilters = useCallback(() => {
    if (selectedCollectionId) {
      collectionService.updateCollection(selectedCollectionId, {
        rules: {
          filters: tempFilters ?? [],
        },
      });
      setTempFilters(null);
    } else {
      openPromptModal({
        title: t['com.affine.editCollection.saveCollection'](),
        label: t['com.affine.editCollectionName.name'](),
        inputOptions: {
          placeholder: t['com.affine.editCollectionName.name.placeholder'](),
        },
        children: t['com.affine.editCollectionName.createTips'](),
        confirmText: t['com.affine.editCollection.save'](),
        cancelText: t['com.affine.editCollection.button.cancel'](),
        confirmButtonOptions: {
          variant: 'primary',
        },
        onConfirm(name) {
          const id = collectionService.createCollection({
            name,
            rules: {
              filters: tempFilters ?? [],
            },
          });
          pinnedCollectionService.addPinnedCollection({
            collectionId: id,
            index: pinnedCollectionService.indexAt('after'),
          });
          setTempFilters(null);
          setSelectedCollectionId(id);
        },
      });
    }
  }, [
    collectionService,
    openPromptModal,
    pinnedCollectionService,
    selectedCollectionId,
    setSelectedCollectionId,
    t,
    tempFilters,
  ]);

  const handleNewTempFilter = useCallback(
    (params: FilterParams) => {
      setSelectedCollectionId(null);
      setTempFilters([]);
      setTempFiltersInitial(params);
    },
    [setSelectedCollectionId]
  );

  const handleDisplayPreferenceChange = useCallback(
    (displayPreference: ExplorerDisplayPreference) => {
      setDisplayPreference(displayPreference);
    },
    [setDisplayPreference]
  );

  return (
    <DocExplorerContext.Provider value={explorerContextValue}>
      <ViewTitle title={t['All pages']()} />
      <ViewIcon icon="allDocs" />
      <ViewHeader>
        <AllDocsHeader
          fixedOrder={fixedOrder}
          displayPreference={displayPreference}
          onDisplayPreferenceChange={handleDisplayPreferenceChange}
          view={viewMode}
          onViewChange={setViewMode}
        />
      </ViewHeader>
      <ViewBody>
        <div className={styles.body}>
          <MigrationAllDocsDataNotification />
          <div className={styles.pinnedCollection}>
            <PinnedCollections
              activeCollectionId={selectedCollectionId}
              onActiveAll={handleSelectAll}
              onActiveCollection={handleSelectCollection}
              onAddFilter={handleNewTempFilter}
              hiddenAdd={tempFilters !== null}
            />
          </div>
          <div className={styles.filterArea}>
            {tempFilters !== null && (
              <div className={styles.filterInnerArea}>
                <Filters
                  // When the selected collection changes, the filters internal state should be reset
                  key={selectedCollectionId ?? 'all'}
                  className={styles.filters}
                  filters={tempFilters}
                  onChange={handleFilterChange}
                  defaultDraftFilter={tempFiltersInitial}
                />
                <Button
                  variant="plain"
                  onClick={() => {
                    setTempFilters(null);
                  }}
                >
                  {t['Cancel']()}
                </Button>
                <Button onClick={handleSaveFilters}>{t['save']()}</Button>
              </div>
            )}
          </div>
          <div className={styles.scrollArea}>
            <DocsExplorer />
          </div>
        </div>
      </ViewBody>
      <AllDocSidebarTabs />
    </DocExplorerContext.Provider>
  );
};

export const Component = () => {
  return <AllPage />;
};

const useAllDocsOptions = () => {
  const workspaceLocalState = useService(WorkspaceLocalState);

  const { viewMode, setViewMode, displayPreference, setDisplayPreference } =
    useExplorerDisplayPreference({
      viewModeKey: 'allDocsMode',
      displayPreferenceKeyPrefix: 'allDocsDisplayPreference:',
    });
  const [selectedCollectionId, setSelectedCollectionId] = useState(
    () =>
      workspaceLocalState.get<string | null>('allDocsSelectedCollectionId') ??
      null
  );

  const handleSelectedCollectionIdChange = useCallback(
    (collectionId: string | null) => {
      workspaceLocalState.set('allDocsSelectedCollectionId', collectionId);
      setSelectedCollectionId(collectionId);
    },
    [workspaceLocalState]
  );

  return {
    viewMode,
    setViewMode,
    displayPreference,
    setDisplayPreference,
    selectedCollectionId,
    setSelectedCollectionId: handleSelectedCollectionIdChange,
  };
};
