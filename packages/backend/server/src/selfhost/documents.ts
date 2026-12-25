import { createHash } from 'node:crypto';

import {
  BadRequestException,
  ConflictException,
  Injectable,
  NotFoundException,
} from '@nestjs/common';
import { generateKeyBetween } from 'fractional-indexing';
import { nanoid } from 'nanoid';
import * as Y from 'yjs';

import { EventBus, Mutex } from '../base';
import {
  backendRuntimeErrorCode,
  BackendRuntimeProvider,
  type BlobManifestEntryV1,
} from '../core/backend-runtime';
import {
  DocReader,
  DocWriter,
  PgWorkspaceDocStorageAdapter,
} from '../core/doc';
import { PermissionAccess } from '../core/permission';
import { WorkspaceBlobStorage } from '../core/storage';
import { WorkspaceService } from '../core/workspaces';
import { Models } from '../models';
import { isOrdinaryWorkspaceDoc } from '../native';

type FolderNode = {
  id: string;
  parentId: string | null;
  type: 'folder' | 'doc' | 'tag' | 'collection';
  data: string;
  index: string;
};

export function mcpWriteAvailable() {
  return env.dev || env.namespaces.canary || env.selfhosted;
}

function readNodes(doc: Y.Doc) {
  const nodes = new Map<string, FolderNode>();
  for (const id of doc.share.keys()) {
    const row = doc.getMap(id);
    const { type, parentId, data, index } = row.toJSON();
    if (
      row.get('$$DELETED') ||
      typeof data !== 'string' ||
      typeof index !== 'string'
    )
      continue;
    if (!['folder', 'doc', 'tag', 'collection'].includes(type)) continue;
    nodes.set(id, {
      id,
      parentId: typeof parentId === 'string' ? parentId : null,
      type,
      data,
      index,
    });
  }
  return nodes;
}

function ordered(nodes: Map<string, FolderNode>, parentId: string | null) {
  return [...nodes.values()]
    .filter(node => node.parentId === parentId)
    .sort((a, b) => {
      if (a.index !== b.index) return a.index < b.index ? -1 : 1;
      return a.id.localeCompare(b.id);
    });
}

function requireFolder(nodes: Map<string, FolderNode>, id: string | null) {
  if (id !== null && nodes.get(id)?.type !== 'folder')
    throw new NotFoundException('Folder not found');
}

function writeFolderNode(doc: Y.Doc, node: FolderNode) {
  const row = doc.getMap(node.id);
  for (const [field, value] of Object.entries(node)) row.set(field, value);
  row.delete('$$DELETED');
}

function folderContents(nodes: Map<string, FolderNode>, rootId: string) {
  const root = nodes.get(rootId);
  if (root?.type !== 'folder') throw new NotFoundException('Folder not found');
  const contents = [root];
  const children = Map.groupBy(nodes.values(), node => node.parentId);
  const visited = new Set([root.id]);
  for (const parent of contents) {
    for (const child of children.get(parent.id) ?? []) {
      if (visited.has(child.id))
        throw new ConflictException('The source folder contains a cycle');
      if (child.type !== 'folder' && child.type !== 'doc')
        throw new BadRequestException(
          'Cross-workspace migration supports folders and document links only'
        );
      visited.add(child.id);
      contents.push(child);
    }
  }
  return contents;
}

function materializeUpdate(update: Uint8Array) {
  const doc = new Y.Doc();
  try {
    Y.applyUpdate(doc, update);
    return Buffer.from(Y.encodeStateAsUpdate(doc));
  } finally {
    doc.destroy();
  }
}

function position(
  nodes: Map<string, FolderNode>,
  parentId: string | null,
  before?: string,
  exclude?: string
) {
  const children = ordered(nodes, parentId).filter(node => node.id !== exclude);
  const at =
    before === undefined
      ? children.length
      : children.findIndex(node => node.id === before);
  if (at < 0) throw new NotFoundException('Destination sibling not found');
  let previous: string | null = children[at - 1]?.index ?? null;
  const next = children[at]?.index ?? null;
  if (previous === next)
    previous =
      children.slice(0, at).findLast(node => node.index !== next)?.index ??
      null;
  return generateKeyBetween(previous, next);
}

@Injectable()
export class SelfhostDocuments {
  constructor(
    private readonly storage: PgWorkspaceDocStorageAdapter,
    private readonly permissions: PermissionAccess,
    private readonly events: EventBus,
    private readonly runtime: BackendRuntimeProvider,
    private readonly writer: DocWriter,
    private readonly mutex: Mutex,
    private readonly models: Models,
    private readonly reader: DocReader,
    private readonly blobStorage: WorkspaceBlobStorage,
    private readonly workspaces: WorkspaceService
  ) {}

  private folderDocId(workspaceId: string) {
    return `db$${workspaceId}$folders`;
  }

  async listWorkspaces(user: string) {
    const memberships =
      await this.models.workspaceUser.getUserActiveRoles(user);
    const workspaces = await this.models.workspace.findMany(
      memberships.map(member => member.workspaceId)
    );
    return workspaces.map(({ id, name }) => ({ workspaceId: id, name }));
  }

  async createWorkspace(user: string, name: string, signal: AbortSignal) {
    signal.throwIfAborted();
    const workspace = await this.models.workspace.create(user, name);
    const root = new Y.Doc({ guid: workspace.id });
    try {
      const meta = root.getMap('meta');
      meta.set('name', name);
      meta.set('pages', new Y.Array());
      const update = Y.encodeStateAsUpdate(root);
      const { timestamp } = await this.storage.pushDocUpdates(
        workspace.id,
        workspace.id,
        [update],
        user
      );
      this.events.emit('doc.updates.pushed', {
        spaceType: 'workspace',
        spaceId: workspace.id,
        docId: workspace.id,
        updates: [update],
        timestamp,
        editor: user,
      });
      return { workspaceId: workspace.id, name };
    } catch (error) {
      await this.workspaces.delete(workspace.id, user);
      throw error;
    } finally {
      root.destroy();
    }
  }

  private async copyBlob(
    user: string,
    workspaceId: string,
    { key, size, mime, source }: BlobManifestEntryV1,
    signal: AbortSignal
  ) {
    signal.throwIfAborted();
    const input = {
      workspaceId,
      userId: user,
      key,
      size,
      mime,
      kind: 'blob' as const,
    };
    const reservation = await this.runtime.reserveStorageQuotaV1(input);
    if (!reservation.allowed)
      throw new ConflictException(
        'The destination storage quota cannot accept an attachment'
      );
    if (reservation.alreadyUploaded) return;
    if (!reservation.reservationId)
      throw new ConflictException(
        'The destination could not reserve an attachment'
      );
    const change = { ...input, reservationId: reservation.reservationId };
    try {
      const blob = await this.runtime.openBlobV1(user, source, key);
      const chunks: Buffer[] = [];
      let received = 0;
      try {
        for (;;) {
          signal.throwIfAborted();
          const chunk = await this.runtime.readBlobStreamChunkV1(blob.streamId);
          received += chunk.body.length;
          if (received > size)
            throw new ConflictException('The source attachment changed');
          chunks.push(chunk.body);
          if (chunk.done) break;
        }
        if (received !== size)
          throw new ConflictException('The source attachment changed');
      } finally {
        await this.runtime.closeBlobStreamV1(blob.streamId);
      }
      const stored = await this.blobStorage.putReservation(
        workspaceId,
        key,
        change.reservationId,
        Buffer.concat(chunks, received),
        { contentLength: size, contentType: mime }
      );
      const finalized = await this.runtime.finalizeStorageReservationV1({
        ...change,
        size: stored.contentLength,
        mime: stored.contentType,
      });
      if (!finalized)
        throw new ConflictException(
          'The destination attachment reservation changed'
        );
    } catch (error) {
      await this.runtime.abortStorageReservationV1(change).catch(() => {});
      throw error;
    }
  }

  async migrateFolder(
    user: string,
    workspace: string,
    folder: string,
    destination: string,
    parent: string | null,
    signal: AbortSignal
  ) {
    if (workspace === destination)
      throw new BadRequestException('Use move_node within the same workspace');
    const actor = this.permissions.user(user);
    const sourceAccess = actor.workspace(workspace);
    const destinationAccess = actor.workspace(destination);
    await sourceAccess.assert('Workspace.Organize.Read');
    await sourceAccess.assert('Workspace.Properties.Update');
    await destinationAccess.assert('Workspace.Organize.Read');
    await destinationAccess.assert('Workspace.Properties.Update');
    await destinationAccess.assert('Workspace.CreateDoc');
    await using lock = await this.mutex.acquire(
      `selfhost:migrate-folder:${workspace}:${folder}`
    );
    if (!lock)
      throw new ConflictException('This folder is already being migrated');

    if (parent) await this.assertFolder(user, destination, parent);
    const sourceTree = await this.snapshot(workspace);
    const targetId = (id: string) =>
      createHash('sha256')
        .update(JSON.stringify([workspace, folder, id]))
        .digest('base64url')
        .slice(0, 28);
    const destinationFolderId = targetId(folder);
    let contents: FolderNode[];
    try {
      contents = folderContents(sourceTree.nodes, folder);
    } finally {
      sourceTree.doc.destroy();
    }

    const ids = [
      ...new Set(
        contents.filter(node => node.type === 'doc').map(node => node.data)
      ),
    ];
    const titles = await this.activeDocumentTitles(user, workspace, ids);
    const sourceLinks = new Set(contents.map(node => node.id));
    const linkedElsewhere = (nodes: Map<string, FolderNode>) =>
      new Set(
        [...nodes.values()]
          .filter(node => node.type === 'doc' && !sourceLinks.has(node.id))
          .map(node => node.data)
      );
    const elsewhere = linkedElsewhere(sourceTree.nodes);
    for (const docId of titles.keys()) {
      if (elsewhere.has(docId)) continue;
      const storageId = await this.reader.resolveStorageDocId(workspace, docId);
      await sourceAccess.doc(storageId).assert('Doc.Trash');
    }
    const documents = await this.copyDocuments(
      user,
      workspace,
      destination,
      [...titles.keys()],
      titles,
      signal
    );

    await this.mutate(user, destination, signal, (doc, nodes) => {
      requireFolder(nodes, parent);
      const rootIndex =
        nodes.get(destinationFolderId)?.index ?? position(nodes, parent);
      for (const node of contents) {
        if (node.type === 'doc' && !titles.has(node.data)) continue;
        const copy = {
          ...node,
          id: targetId(node.id),
          parentId:
            node.id === folder ? parent : targetId(node.parentId ?? folder),
          index: node.id === folder ? rootIndex : node.index,
        };
        const previous = nodes.get(copy.id);
        if (previous && JSON.stringify(previous) !== JSON.stringify(copy))
          throw new ConflictException(
            'An existing migrated folder has been edited'
          );
        if (!previous) writeFolderNode(doc, copy);
        else if (doc.getMap(copy.id).get('id') === undefined)
          doc.getMap(copy.id).set('id', copy.id);
      }
    });

    const expected = new Map(
      contents.map(node => [node.id, JSON.stringify(node)])
    );
    let retainedDocumentCount = 0;
    await this.mutate(user, workspace, signal, async (doc, nodes) => {
      const current = folderContents(nodes, folder);
      if (
        current.length !== expected.size ||
        current.some(node => expected.get(node.id) !== JSON.stringify(node))
      )
        throw new ConflictException(
          'The source folder changed during migration'
        );
      const outsideLinks = linkedElsewhere(nodes);
      retainedDocumentCount = 0;
      for (const { docId, storageId, revision } of documents) {
        signal.throwIfAborted();
        await sourceAccess.doc(storageId).assert('Doc.Update');
        if (
          (await this.storage.getDoc(workspace, storageId))?.timestamp !==
          revision
        )
          throw new ConflictException(
            'A source document changed during migration'
          );
        if (outsideLinks.has(docId)) {
          retainedDocumentCount++;
        } else {
          await this.trashMovedDocument(
            user,
            workspace,
            docId,
            storageId,
            revision
          );
        }
      }
      for (const node of current) doc.getMap(node.id).set('$$DELETED', true);
    });
    return {
      workspaceId: destination,
      folderId: destinationFolderId,
      documentCount: documents.length,
      retainedDocumentCount,
    };
  }

  private async copyDocuments(
    user: string,
    workspace: string,
    destination: string,
    ids: string[],
    titles: Map<string, string>,
    signal: AbortSignal
  ) {
    const actor = this.permissions.user(user);
    const sourceAccess = actor.workspace(workspace);
    const destinationAccess = actor.workspace(destination);
    const documents: {
      docId: string;
      storageId: string;
      revision: number;
      exists: boolean;
      title: string;
    }[] = [];
    const attachments = new Map<string, BlobManifestEntryV1>();
    for (const docId of ids) {
      signal.throwIfAborted();
      const title = titles.get(docId);
      if (title === undefined)
        throw new ConflictException(
          'The folder links to an unavailable document'
        );
      const storageId = await this.reader.resolveStorageDocId(workspace, docId);
      await sourceAccess.doc(storageId).assert('Doc.Read');
      await sourceAccess.doc(storageId).assert('Doc.Update');
      const record = await this.storage.getDoc(workspace, storageId);
      if (!record || this.storage.isEmptyBin(record.bin))
        throw new ConflictException(
          'A source document has not finished syncing'
        );
      const existing = await this.storage.getDoc(destination, docId);
      if (existing) {
        await destinationAccess.doc(docId).assert('Doc.Update');
        if (
          !materializeUpdate(existing.bin).equals(materializeUpdate(record.bin))
        )
          throw new ConflictException(
            `A different document with ID ${docId} already exists in the destination`
          );
      }
      documents.push({
        docId,
        storageId,
        revision: record.timestamp,
        exists: !!existing,
        title,
      });
      const manifest = await this.runtime.getDocBlobManifestV1(user, {
        type: 'currentDoc',
        workspaceId: workspace,
        docId: storageId,
      });
      for (const entry of manifest.entries) attachments.set(entry.key, entry);
    }
    if (attachments.size) {
      await destinationAccess.assert('Workspace.Blobs.Upload');
      for (const entry of attachments.values())
        await this.copyBlob(user, destination, entry, signal);
    }

    for (const { docId, storageId, revision, exists, title } of documents) {
      signal.throwIfAborted();
      const record = await this.storage.getDoc(workspace, storageId);
      if (record?.timestamp !== revision)
        throw new ConflictException(
          'A source document changed during migration'
        );
      if (!exists) {
        const { timestamp } = await this.storage.pushDocUpdates(
          destination,
          docId,
          [record.bin],
          user,
          undefined,
          'create_doc',
          undefined,
          0
        );
        this.events.emit('doc.updates.pushed', {
          spaceType: 'workspace',
          spaceId: destination,
          docId,
          updates: [record.bin],
          timestamp,
          editor: user,
        });
      }
      await this.writer.recoverDocCreation(destination, docId, title, user);
      await this.assertRegistered(destination, docId, user);
    }

    return documents;
  }

  async moveDocumentToWorkspace(
    user: string,
    workspace: string,
    docId: string,
    destination: string,
    parent: string | null,
    signal: AbortSignal
  ) {
    if (workspace === destination)
      throw new BadRequestException('Use move_node within the same workspace');
    if (
      !isOrdinaryWorkspaceDoc(workspace, docId) ||
      !isOrdinaryWorkspaceDoc(destination, docId)
    )
      throw new BadRequestException('Invalid document ID');
    const source = this.permissions.user(user).workspace(workspace);
    const target = this.permissions.user(user).workspace(destination);
    await source.assert('Workspace.Read');
    await target.assert('Workspace.CreateDoc');
    if (parent) await this.assertFolder(user, destination, parent);
    const storageId = await this.reader.resolveStorageDocId(workspace, docId);
    await source.doc(storageId).assert('Doc.Read');
    await source.doc(storageId).assert('Doc.Trash');
    await using lock = await this.mutex.acquire(
      `selfhost:move-document:${workspace}:${docId}`
    );
    if (!lock)
      throw new ConflictException('This document is already being moved');

    const titles = await this.activeDocumentTitles(user, workspace, [docId]);
    const title = titles.get(docId);
    if (title === undefined)
      throw new NotFoundException('Active document not found');
    const record = await this.storage.getDoc(workspace, storageId);
    if (!record || this.storage.isEmptyBin(record.bin))
      throw new ConflictException(
        'The source document has not finished syncing'
      );
    await this.copyDocuments(
      user,
      workspace,
      destination,
      [docId],
      titles,
      signal
    );
    if (parent) await this.link(user, destination, docId, parent, signal);
    signal.throwIfAborted();
    await this.trashMovedDocument(
      user,
      workspace,
      docId,
      storageId,
      record.timestamp
    );
    return { workspaceId: destination, docId, title, sourceTrashed: true };
  }

  private async trashMovedDocument(
    user: string,
    workspaceId: string,
    docId: string,
    storageId: string,
    revision: number
  ) {
    if (
      (await this.storage.getDoc(workspaceId, storageId))?.timestamp !==
      revision
    )
      throw new ConflictException(
        'The source document changed during the move'
      );
    await this.permissions
      .user(user)
      .workspace(workspaceId)
      .doc(storageId)
      .assert('Doc.Trash');
    if (await this.runtime.getWorkspaceLifecycleActiveV1()) {
      await this.runtime.executeDomainCommandV1({
        command: 'apply_doc_lifecycle',
        actorUserId: user,
        workspaceId,
        docId: storageId,
        lifecycle: 'trash',
      });
      return;
    }
    const root = await this.storage.getDoc(workspaceId, workspaceId);
    if (!root)
      throw new ConflictException('The source workspace index is unavailable');
    const doc = new Y.Doc();
    try {
      Y.applyUpdate(doc, root.bin);
      const pages = doc.getMap('meta').get('pages');
      if (!(pages instanceof Y.Array))
        throw new ConflictException(
          'The source workspace index uses an unsupported legacy format'
        );
      const page = pages
        .toArray()
        .find(entry => entry instanceof Y.Map && entry.get('id') === docId);
      if (!(page instanceof Y.Map))
        throw new NotFoundException('Source document not found');
      const vector = Y.encodeStateVector(doc);
      doc.transact(() => {
        page.set('trash', true);
        page.set('trashDate', Date.now());
      });
      const update = Y.encodeStateAsUpdate(doc, vector);
      const { timestamp } = await this.storage.pushDocUpdates(
        workspaceId,
        workspaceId,
        [update],
        user,
        undefined,
        'update_doc',
        undefined,
        root.timestamp
      );
      this.events.emit('doc.updates.pushed', {
        spaceType: 'workspace',
        spaceId: workspaceId,
        docId: workspaceId,
        updates: [update],
        timestamp,
        editor: user,
      });
    } finally {
      doc.destroy();
    }
  }

  private async activeDocumentTitles(
    user: string,
    workspace: string,
    selectedIds?: string[]
  ) {
    const titles = new Map<string, string>();
    if (selectedIds?.length === 0) return titles;
    const allowedIds = selectedIds && new Set(selectedIds);
    const include = (id: string) =>
      isOrdinaryWorkspaceDoc(workspace, id) &&
      (!allowedIds || allowedIds.has(id));
    if (await this.runtime.getWorkspaceLifecycleActiveV1()) {
      const { docs } = await this.runtime.getWorkspaceStateV1(workspace, user);
      const ids = docs
        .filter(doc => doc.lifecycle === null && include(doc.docId))
        .map(doc => ({ workspaceId: workspace, docId: doc.docId }));
      const metas = await this.models.doc.findMetas(ids, {
        select: { title: true },
      });
      for (const [index, { docId }] of ids.entries()) {
        titles.set(docId, metas[index]?.title ?? '');
      }
    } else {
      const root = await this.storage.getDoc(workspace, workspace);
      if (!root) return titles;
      const doc = new Y.Doc();
      try {
        Y.applyUpdate(doc, root.bin);
        const pages = doc.getMap('meta').get('pages');
        const entries = pages instanceof Y.Array ? pages.toJSON() : pages;
        if (Array.isArray(entries)) {
          for (const page of entries) {
            if (typeof page?.id === 'string' && !page.trash && include(page.id))
              titles.set(
                page.id,
                typeof page.title === 'string' ? page.title : ''
              );
          }
        }
      } finally {
        doc.destroy();
      }
    }
    return titles;
  }

  async searchTitles(
    user: string,
    workspace: string,
    query: string,
    selectedIds: string[] | undefined,
    limit: number,
    signal: AbortSignal
  ) {
    signal.throwIfAborted();
    const titles = await this.activeDocumentTitles(
      user,
      workspace,
      selectedIds
    );
    const term = query.normalize('NFKC').toLowerCase();
    const ranked = [...titles].flatMap(([docId, title]) => {
      const key = title.normalize('NFKC').toLowerCase();
      if (!key.includes(term)) return [];
      return [
        { docId, title, rank: key === term ? 0 : key.startsWith(term) ? 1 : 2 },
      ];
    });
    ranked.sort((a, b) => a.rank - b.rank || a.title.localeCompare(b.title));

    const ws = this.permissions.user(user).workspace(workspace);
    const hits: { doc_id: string; title: string }[] = [];
    for (
      let offset = 0;
      offset < ranked.length && hits.length < limit;
      offset += 50
    ) {
      signal.throwIfAborted();
      const readable = await ws.docs(
        ranked.slice(offset, offset + 50),
        'Doc.Read'
      );
      for (const { docId, title } of readable.slice(0, limit - hits.length)) {
        hits.push({ doc_id: docId, title });
      }
    }
    signal.throwIfAborted();
    return hits;
  }

  private async snapshot(workspaceId: string) {
    const doc = new Y.Doc();
    try {
      const record = await this.storage.getDoc(
        workspaceId,
        this.folderDocId(workspaceId)
      );
      if (record && !this.storage.isEmptyBin(record.bin))
        Y.applyUpdate(doc, record.bin);
      return { doc, timestamp: record?.timestamp ?? 0, nodes: readNodes(doc) };
    } catch (error) {
      doc.destroy();
      throw error;
    }
  }

  private async mutate<T>(
    user: string,
    workspace: string,
    signal: AbortSignal,
    change: (doc: Y.Doc, nodes: Map<string, FolderNode>) => T | Promise<T>
  ) {
    const ws = this.permissions.user(user).workspace(workspace);
    await ws.assert('Workspace.Organize.Read');
    await ws.assert('Workspace.Properties.Update');
    for (let attempt = 0; attempt < 12; attempt++) {
      signal.throwIfAborted();
      const { doc, nodes, timestamp } = await this.snapshot(workspace);
      try {
        const original = Y.encodeStateVector(doc);
        const result = await change(doc, nodes);
        const update = Y.encodeStateAsUpdate(doc, original);
        if (!this.storage.isEmptyBin(update)) {
          signal.throwIfAborted();
          const docId = this.folderDocId(workspace);
          const pushed = await this.storage.pushDocUpdates(
            workspace,
            docId,
            [update],
            user,
            undefined,
            'update_doc',
            undefined,
            timestamp
          );
          this.events.emit('doc.updates.pushed', {
            spaceType: 'workspace',
            spaceId: workspace,
            docId,
            updates: [update],
            timestamp: pushed.timestamp,
            editor: user,
          });
        }
        return result;
      } catch (error) {
        if (
          backendRuntimeErrorCode(error) !== 'doc_revision_conflict' &&
          !(
            error instanceof Error &&
            error.message.includes('doc_revision_conflict')
          )
        )
          throw error;
      } finally {
        doc.destroy();
      }
    }
    throw new ConflictException(
      'Folder tree changed concurrently. Retry the operation.'
    );
  }

  async assertFolder(user: string, workspace: string, folder: string) {
    const ws = this.permissions.user(user).workspace(workspace);
    await ws.assert('Workspace.Organize.Read');
    await ws.assert('Workspace.Properties.Update');
    const { doc, nodes } = await this.snapshot(workspace);
    try {
      requireFolder(nodes, folder);
    } finally {
      doc.destroy();
    }
  }

  async list(
    user: string,
    workspace: string,
    parentId: string | null,
    limit: number,
    after: string | undefined,
    signal: AbortSignal
  ) {
    const ws = this.permissions.user(user).workspace(workspace);
    await ws.assert('Workspace.Organize.Read');
    const { doc, nodes } = await this.snapshot(workspace);
    try {
      requireFolder(nodes, parentId);
      const children = ordered(nodes, parentId);
      const from = after
        ? children.findIndex(node => node.id === after) + 1
        : 0;
      if (after && !from)
        throw new BadRequestException('Cursor no longer exists');
      const remaining = children.slice(from);
      const titles = await this.activeDocumentTitles(
        user,
        workspace,
        remaining.filter(node => node.type === 'doc').map(node => node.data)
      );
      const items: Array<{
        nodeId: string;
        parentId: string | null;
        type: 'folder' | 'doc';
        docId?: string;
        name: string;
      }> = [];
      for (const node of remaining) {
        signal.throwIfAborted();
        if (node.type === 'folder') {
          items.push({
            nodeId: node.id,
            parentId,
            type: 'folder',
            name: node.data,
          });
        } else if (node.type === 'doc') {
          const title = titles.get(node.data);
          if (title !== undefined && (await ws.doc(node.data).can('Doc.Read')))
            items.push({
              nodeId: node.id,
              parentId,
              type: 'doc',
              docId: node.data,
              name: title,
            });
        }
        if (items.length > limit) break;
      }
      const cursor = items.length > limit ? items[limit - 1].nodeId : undefined;
      if (cursor) items.pop();
      return { items, cursor };
    } finally {
      doc.destroy();
    }
  }

  createFolder(
    user: string,
    workspace: string,
    parentId: string | null,
    name: string,
    signal: AbortSignal
  ) {
    return this.mutate(user, workspace, signal, (doc, nodes) => {
      requireFolder(nodes, parentId);
      const nodeId = nanoid();
      const index = position(nodes, parentId);
      doc.transact(() => {
        writeFolderNode(doc, {
          id: nodeId,
          type: 'folder',
          data: name,
          parentId,
          index,
        });
      });
      return { nodeId };
    });
  }

  link(
    user: string,
    workspace: string,
    docId: string,
    parentId: string,
    signal: AbortSignal
  ) {
    return this.mutate(user, workspace, signal, async (doc, nodes) => {
      if (!isOrdinaryWorkspaceDoc(workspace, docId))
        throw new NotFoundException('Document not found');
      await this.permissions
        .user(user)
        .workspace(workspace)
        .doc(docId)
        .assert('Doc.Update');
      requireFolder(nodes, parentId);
      const existing = ordered(nodes, parentId).find(
        node => node.type === 'doc' && node.data === docId
      );
      if (existing) return { nodeId: existing.id, docId };
      const nodeId = nanoid();
      const index = position(nodes, parentId);
      doc.transact(() => {
        writeFolderNode(doc, {
          id: nodeId,
          type: 'doc',
          data: docId,
          parentId,
          index,
        });
      });
      return { nodeId, docId };
    });
  }

  move(
    user: string,
    workspace: string,
    nodeId: string,
    parentId: string | null,
    before: string | undefined,
    signal: AbortSignal
  ) {
    return this.mutate(user, workspace, signal, async (doc, nodes) => {
      const node = nodes.get(nodeId);
      if (!node || (node.type !== 'folder' && node.type !== 'doc'))
        throw new NotFoundException('Node not found');
      requireFolder(nodes, parentId);
      if (node.type === 'doc') {
        if (parentId === null)
          throw new BadRequestException(
            'Use unlink_document to remove a document from a folder'
          );
        await this.permissions
          .user(user)
          .workspace(workspace)
          .doc(node.data)
          .assert('Doc.Update');
        if (
          ordered(nodes, parentId).some(
            other =>
              other.id !== nodeId &&
              other.type === 'doc' &&
              other.data === node.data
          )
        ) {
          throw new ConflictException(
            'The destination already contains this document'
          );
        }
      }
      const seen = new Set([nodeId]);
      for (
        let id = parentId;
        id !== null;
        id = nodes.get(id)?.parentId ?? null
      ) {
        if (seen.has(id))
          throw new BadRequestException(
            'Cannot move a node into its descendants'
          );
        seen.add(id);
      }
      const index = position(nodes, parentId, before, nodeId);
      doc.transact(() => {
        const row = doc.getMap(nodeId);
        row.set('parentId', parentId);
        row.set('index', index);
      });
      return { nodeId, parentId };
    });
  }

  unlink(user: string, workspace: string, nodeId: string, signal: AbortSignal) {
    return this.mutate(user, workspace, signal, async (doc, nodes) => {
      const node = nodes.get(nodeId);
      if (!node || node.type !== 'doc')
        throw new NotFoundException('Document link not found');
      await this.permissions
        .user(user)
        .workspace(workspace)
        .doc(node.data)
        .assert('Doc.Update');
      doc.getMap(nodeId).set('$$DELETED', true);
      return { nodeId, docId: node.data };
    });
  }

  async create(
    user: string,
    workspace: string,
    title: string,
    content: string,
    requestId: string
  ) {
    const docId = createHash('sha256')
      .update(JSON.stringify([workspace, user, requestId]))
      .digest('base64url')
      .slice(0, 28);
    await using lock = await this.mutex.acquire(`mcp:document:${docId}`);
    if (!lock)
      throw new ConflictException(
        'This creation request is already being processed'
      );
    if (await this.storage.getDoc(workspace, docId)) {
      await this.permissions
        .user(user)
        .workspace(workspace)
        .doc(docId)
        .assert('Doc.Update');
      return await this.writer.recoverDocCreation(
        workspace,
        docId,
        title,
        user
      );
    }
    return await this.writer.createDoc(workspace, title, content, user, docId);
  }

  async assertRegistered(workspace: string, docId: string, user: string) {
    if (await this.runtime.getWorkspaceLifecycleActiveV1()) {
      const state = await this.runtime.getWorkspaceStateV1(workspace, user);
      if (state.docs.some(doc => doc.docId === docId && doc.lifecycle === null))
        return;
      throw new ConflictException(
        'Document is missing from the workspace inventory'
      );
    }
    const saved = await this.storage.getDoc(workspace, docId);
    for (let attempt = 0; attempt < 12; attempt++) {
      const root = await this.storage.getDoc(workspace, workspace);
      const doc = new Y.Doc();
      try {
        if (root) Y.applyUpdate(doc, root.bin);
        const pages = doc.getMap('meta').get('pages');
        const items = pages instanceof Y.Array ? pages.toArray() : pages;
        const page =
          Array.isArray(items) &&
          items.find(
            item =>
              (item instanceof Y.Map ? item.get('id') : item?.id) === docId
          );
        if (!page)
          throw new ConflictException(
            'Document is missing from the workspace inventory'
          );
        if (
          !(page instanceof Y.Map) ||
          !saved ||
          Number(page.get('updatedDate')) >= saved.timestamp
        )
          return;
        const vector = Y.encodeStateVector(doc);
        page.set('updatedDate', saved.timestamp);
        const update = Y.encodeStateAsUpdate(doc, vector);
        const { timestamp } = await this.storage.pushDocUpdates(
          workspace,
          workspace,
          [update],
          user,
          undefined,
          'update_doc',
          undefined,
          root?.timestamp ?? 0
        );
        this.events.emit('doc.updates.pushed', {
          spaceType: 'workspace',
          spaceId: workspace,
          docId: workspace,
          updates: [update],
          timestamp,
          editor: user,
        });
        return;
      } catch (error) {
        if (backendRuntimeErrorCode(error) !== 'doc_revision_conflict')
          throw error;
      } finally {
        doc.destroy();
      }
    }
    throw new ConflictException('Workspace inventory changed concurrently');
  }
}
