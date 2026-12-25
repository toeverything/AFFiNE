import { getStoreManager } from '@affine/core/blocksuite/manager/store';
import type { DocsService } from '@affine/core/modules/doc';
import type { GuardService } from '@affine/core/modules/permissions';
import { getAFFiNEWorkspaceSchema } from '@affine/core/modules/workspace';
import { WorkspaceImpl } from '@affine/core/modules/workspace/impls/workspace';
import type { RootBlockModel } from '@blocksuite/affine/model';
import { type Store, Text, Transformer } from '@blocksuite/affine/store';
import {
  DocxTransformer,
  HtmlTransformer,
  MarkdownTransformer,
} from '@blocksuite/affine/widgets/linked-doc';
import { applyUpdate, Doc, encodeStateAsUpdate, encodeStateVector } from 'yjs';

export type ReplacementFormat = 'markdown' | 'html' | 'docx';

export function isReplacementFormat(type: string): type is ReplacementFormat {
  return type === 'markdown' || type === 'html' || type === 'docx';
}

export async function replaceDocument(options: {
  docs: DocsService;
  permissions: GuardService;
  targetId: string;
  source: File;
  format: ReplacementFormat;
  signal: AbortSignal;
}) {
  const { docs, permissions, targetId, source, format, signal } = options;
  const { doc, release } = docs.open(targetId);
  const canEdit = () =>
    doc.draft
      ? permissions.can('Workspace_CreateDoc')
      : permissions.can('Doc_Update', targetId);
  const removePriority = doc.addPriorityLoad(50);
  const root = new Doc();
  const collection = new WorkspaceImpl({
    id: doc.blockSuiteDoc.workspace.id,
    rootDoc: root,
  });
  collection.meta.initialize();
  const schema = getAFFiNEWorkspaceSchema();
  const extensions = getStoreManager().config.init().value.get('store');
  const getStore = (id: string) =>
    collection.getDoc(id)?.getStore({ id }) ?? null;
  const transformer = new Transformer({
    schema,
    blobCRUD: collection.blobSync,
    docCRUD: {
      create: id => getStore(id) ?? collection.createDoc(id).getStore({ id }),
      get: getStore,
      delete: id => collection.removeDoc(id),
    },
  });

  try {
    if (!(await canEdit())) throw new Error('This document is read-only.');
    await Promise.race([
      doc.waitForSyncReady(),
      new Promise<never>((_, reject) => {
        signal.addEventListener('abort', () => reject(signal.reason), {
          once: true,
        });
      }),
    ]);
    signal.throwIfAborted();
    const original = encodeStateAsUpdate(doc.yDoc);
    const vector = encodeStateVector(doc.yDoc);
    const target = collection.createDoc(targetId).getStore({ id: targetId });
    applyUpdate(target.spaceDoc, original);
    target.load();
    const oldTitle =
      (target.root as RootBlockModel | null)?.props.title.toString() ||
      doc.title$.value;
    const args = {
      collection,
      schema,
      extensions,
      fileName: source.name.replace(/\.[^.]+$/, ''),
    };
    const importedId =
      format === 'markdown'
        ? await MarkdownTransformer.importMarkdownToDoc({
            ...args,
            markdown: await source.text(),
          })
        : format === 'html'
          ? await HtmlTransformer.importHTMLToDoc({
              ...args,
              html: await source.text(),
            })
          : await DocxTransformer.importDocx({ ...args, imported: source });
    const imported = importedId ? getStore(importedId) : null;
    const snapshot = imported && transformer.docToSnapshot(imported);
    if (!snapshot) throw new Error('This file could not be imported.');
    const targetRoot = target.root;
    if (!targetRoot)
      throw new Error('The target document is missing its root block.');
    for (const block of targetRoot.children.slice()) target.deleteBlock(block);
    for (const block of snapshot.blocks.children) {
      if (!(await transformer.snapshotToBlock(block, target, targetRoot.id))) {
        throw new Error('The replacement could not be prepared.');
      }
    }
    const newTitle =
      oldTitle ||
      (imported.root as RootBlockModel | null)?.props.title.toString();
    if (!oldTitle && newTitle)
      target.updateBlock(targetRoot, { title: new Text(newTitle) });

    const live: Store = doc.blockSuiteDoc;
    for (const key of await collection.blobSync.list()) {
      signal.throwIfAborted();
      const blob = await collection.blobSync.get(key);
      if (!blob) throw new Error('An attachment could not be read.');
      await live.blobSync.set(key, blob);
    }
    if (!(await canEdit())) throw new Error('This document is read-only.');
    signal.throwIfAborted();
    const current = encodeStateAsUpdate(doc.yDoc);
    if (
      current.length !== original.length ||
      current.some((byte, index) => byte !== original[index])
    ) {
      throw new Error(
        'The document changed during import. Open the import again to retry.'
      );
    }
    live.captureSync();
    live.transact(() =>
      applyUpdate(
        doc.yDoc,
        encodeStateAsUpdate(target.spaceDoc, vector),
        doc.yDoc.clientID
      )
    );
    if (!oldTitle && newTitle) doc.record.setMeta({ title: newTitle });
    live.captureSync();
    return { docIds: [targetId] };
  } finally {
    transformer.reset();
    collection.dispose();
    root.destroy();
    removePriority();
    release();
  }
}
