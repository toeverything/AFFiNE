import { AnimatedFolderIcon } from '@affine/component';
import { DocsService } from '@affine/core/modules/doc';
import { NavigationPanelService } from '@affine/core/modules/navigation-panel';
import { OrganizeService } from '@affine/core/modules/organize';
import { useI18n } from '@affine/i18n';
import { useLiveData, useServices } from '@toeverything/infra';
import { useMemo } from 'react';

import { EmptyNodeChildren } from '../../layouts/empty-node-children';
import { NavigationPanelDocNode } from '../../nodes/doc';
import { NavigationPanelTreeNode } from '../../tree';
import type { NavigationPanelTreeNodeIcon } from '../../tree/node';

const path = ['organize', 'uncategorized'];

const FolderIcon: NavigationPanelTreeNodeIcon = ({ className, collapsed }) => (
  <AnimatedFolderIcon className={className} open={!collapsed} />
);

export function UncategorizedFolder() {
  const t = useI18n();
  const { docsService, navigationPanelService, organizeService } = useServices({
    DocsService,
    NavigationPanelService,
    OrganizeService,
  });
  const collapsed = useLiveData(navigationPanelService.collapsed$(path));
  const { categorizedDocIds$, isLoading$ } = organizeService.folderTree;
  const categorizedIds = useLiveData(categorizedDocIds$);
  const activeIds = useLiveData(docsService.list.nonTrashDocsIds$);
  const foldersLoading = useLiveData(isLoading$);
  const docsReady = useLiveData(docsService.list.isReady$);
  const ready = !foldersLoading && docsReady;
  const docIds = useMemo(
    () =>
      ready && !collapsed
        ? activeIds.filter(id => !categorizedIds.has(id))
        : [],
    [activeIds, categorizedIds, collapsed, ready]
  );

  return (
    <NavigationPanelTreeNode
      data-testid="navigation-panel-uncategorized-folder"
      name={t['com.affine.rootAppSidebar.organize.uncategorized']()}
      icon={FolderIcon}
      collapsed={collapsed}
      setCollapsed={value => navigationPanelService.setCollapsed(path, value)}
      canDrop={false}
      reorderable={false}
      childrenPlaceholder={
        ready ? (
          <EmptyNodeChildren>
            {t['com.affine.rootAppSidebar.tags.no-doc']()}
          </EmptyNodeChildren>
        ) : null
      }
    >
      {docIds.map(docId => (
        <NavigationPanelDocNode
          key={docId}
          docId={docId}
          parentPath={path}
          reorderable={false}
        />
      ))}
    </NavigationPanelTreeNode>
  );
}
