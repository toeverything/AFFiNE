import { initDocFromProps } from '@affine/core/blocksuite/initialization';
import { DocsService } from '@affine/core/modules/doc';
import { EditorsService } from '@affine/core/modules/editor';
import { ExplorerIconService } from '@affine/core/modules/explorer-icon/services/explorer-icon';
import { CompatibleFavoriteItemsAdapter } from '@affine/core/modules/favorite';
import { OrganizeService } from '@affine/core/modules/organize';
import { GuardService } from '@affine/core/modules/permissions';
import { ViewService } from '@affine/core/modules/workbench';
import { WorkspaceService } from '@affine/core/modules/workspace';
import { WorkspaceImpl } from '@affine/core/modules/workspace/impls/workspace';
import type { DocMode, RootBlockModel } from '@blocksuite/affine/model';
import type { Store } from '@blocksuite/affine/store';
import { FrameworkScope, useServices } from '@toeverything/infra';
import { type ReactNode, useEffect, useState } from 'react';
import { skip } from 'rxjs';
import { Doc, encodeStateAsUpdate } from 'yjs';

function titleOf(store: Store) {
  return (
    (store.root as RootBlockModel | null)?.props.title.toString().trim() ?? ''
  );
}

function hasContent(store: Store) {
  if (titleOf(store)) return true;
  return store.getAllModels().some(block => {
    switch (block.flavour) {
      case 'affine:page':
      case 'affine:note':
        return false;
      case 'affine:paragraph': {
        const { text } = block.props as {
          text?: { toDelta(): { insert?: unknown; attributes?: object }[] };
        };
        return !!text
          ?.toDelta()
          .some(
            part =>
              typeof part.insert !== 'string' ||
              !!part.insert.trim() ||
              !!part.attributes
          );
      }
      case 'affine:surface':
        return !!(block.props as { elements?: { size?: number } }).elements
          ?.size;
      default:
        return true;
    }
  });
}

export type DraftControls = {
  error: string;
  retry: () => void;
  onCompositionStart: () => void;
  onCompositionEnd: () => void;
};

type DraftView = Omit<DraftControls, 'error'> & {
  scope: ReturnType<EditorsService['createEditor']>['scope'];
};

export function DraftDocument({
  id,
  mode,
  folderId,
  children,
}: {
  id: string;
  mode: DocMode;
  folderId: string | null;
  children: (controls: DraftControls) => ReactNode;
}) {
  const {
    docsService,
    explorerIconService,
    compatibleFavoriteItemsAdapter,
    organizeService,
    guardService,
    workspaceService,
    viewService,
  } = useServices({
    DocsService,
    ExplorerIconService,
    CompatibleFavoriteItemsAdapter,
    OrganizeService,
    GuardService,
    WorkspaceService,
    ViewService,
  });
  const workspace = workspaceService.workspace;
  const view = viewService.view;
  const [draftView, setDraftView] = useState<DraftView>();
  const [error, setError] = useState('');

  useEffect(() => {
    if (docsService.list.doc$(id).value) {
      view.history.replace('/' + id);
      return;
    }
    const collection = new WorkspaceImpl({
      id: workspace.id,
      rootDoc: new Doc(),
    });
    collection.meta.initialize();
    const store = collection.createDoc(id).getStore({ id });
    initDocFromProps(store);
    const draft = docsService.openDraft(store, mode);
    const { doc } = draft;
    const editor = doc.scope.get(EditorsService).createEditor();
    const unbind = editor.bindWorkbenchView(view);
    let mounted = true;
    let saving = false;
    let composing = false;
    let revision = 0;
    let saved = false;
    let timer: ReturnType<typeof setTimeout> | undefined;

    const hasDraftContent = () =>
      hasContent(store) ||
      !!doc.draft?.icon$.value ||
      Object.keys(doc.record.getProperties()).some(
        key => key !== 'id' && key !== 'primaryMode'
      );

    const dispose = () => {
      draft.dispose();
      collection.dispose();
      collection.doc.destroy();
    };

    const save = async () => {
      if (saving || saved || composing || !hasDraftContent()) return;
      saving = true;
      if (mounted) setError('');
      try {
        if (!(await guardService.can('Workspace_CreateDoc')))
          throw new Error('You cannot create documents in this workspace.');
        const copied = new Set<string>();
        const engine = workspace.engine;
        let record = docsService.list.doc$(id).value;
        let writtenRevision: number;
        do {
          writtenRevision = revision;
          const update = encodeStateAsUpdate(store.spaceDoc);
          const title = titleOf(store);
          for (const key of await collection.blobSync.list()) {
            if (copied.has(key)) continue;
            const blob = await collection.blobSync.get(key);
            if (!blob) throw new Error('A draft attachment is unavailable.');
            await workspace.docCollection.blobSync.set(key, blob);
            copied.add(key);
          }
          if (!record && revision !== writtenRevision) continue;
          if (!record && !hasDraftContent()) return;
          record ??= docsService.createDoc({
            id,
            skipInit: true,
            primaryMode: editor.mode$.value,
            initialUpdate: engine.usesWorkspaceState ? update : undefined,
          });
          await engine.doc.storage.pushDocUpdate({ docId: id, bin: update });
          record.setMeta({ title, updatedDate: Date.now() });
        } while (revision !== writtenRevision);

        if (!record) return;
        record.updateProperties({
          ...doc.record.getProperties(),
          primaryMode: editor.mode$.value,
        });
        if (doc.draft?.icon$.value)
          explorerIconService.setIcon({
            where: 'doc',
            id,
            icon: doc.draft.icon$.value,
          });
        if (
          doc.draft?.favorite$.value &&
          !compatibleFavoriteItemsAdapter.isFavorite(id, 'doc')
        )
          compatibleFavoriteItemsAdapter.toggle(id, 'doc');
        const folder = folderId
          ? organizeService.folderTree.folderNode$(folderId).value
          : null;
        if (
          folder?.type$.value === 'folder' &&
          !folder.children$.value.some(
            child => child.type$.value === 'doc' && child.data$.value === id
          )
        ) {
          folder.createLink('doc', id, folder.indexAt('before'));
        }
        saved = true;
        if (mounted) view.history.replace('/' + id);
      } catch (cause) {
        if (mounted)
          setError(cause instanceof Error ? cause.message : String(cause));
        else console.error('Failed to save draft', cause);
      } finally {
        saving = false;
        if (!mounted) dispose();
      }
    };

    const scheduleSave = () => {
      revision++;
      clearTimeout(timer);
      timer = setTimeout(() => void save(), 350);
    };
    const onUpdate = () => {
      doc.record.setMeta({ title: titleOf(store) });
      scheduleSave();
    };
    const warn = (event: BeforeUnloadEvent) => {
      if (!saved && (saving || hasDraftContent())) event.preventDefault();
    };
    store.spaceDoc.on('update', onUpdate);
    const propertySubscription = doc.properties$
      .pipe(skip(1))
      .subscribe(scheduleSave);
    const iconSubscription = doc.draft?.icon$
      .pipe(skip(1))
      .subscribe(scheduleSave);
    window.addEventListener('beforeunload', warn);
    setDraftView({
      scope: editor.scope,
      retry: () => void save(),
      onCompositionStart: () => {
        composing = true;
      },
      onCompositionEnd: () => {
        composing = false;
        scheduleSave();
      },
    });
    return () => {
      mounted = false;
      composing = false;
      clearTimeout(timer);
      store.spaceDoc.off('update', onUpdate);
      propertySubscription.unsubscribe();
      iconSubscription?.unsubscribe();
      window.removeEventListener('beforeunload', warn);
      unbind();
      editor.dispose();
      if (!saving) {
        if (!saved && hasDraftContent()) {
          save().catch(cause =>
            console.error('Failed to finalize draft', cause)
          );
        } else dispose();
      }
    };
  }, [
    compatibleFavoriteItemsAdapter,
    docsService,
    explorerIconService,
    folderId,
    guardService,
    id,
    mode,
    organizeService,
    view,
    workspace,
  ]);

  if (!draftView) return null;
  return (
    <FrameworkScope scope={draftView.scope}>
      {children({ ...draftView, error })}
    </FrameworkScope>
  );
}
