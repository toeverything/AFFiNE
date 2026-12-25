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
} from '../core/backend-runtime';
import {
  DocReader,
  DocWriter,
  PgWorkspaceDocStorageAdapter,
} from '../core/doc';
import { PermissionAccess } from '../core/permission';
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
    private readonly reader: DocReader,
    private readonly events: EventBus,
    private readonly runtime: BackendRuntimeProvider,
    private readonly writer: DocWriter,
    private readonly mutex: Mutex,
    private readonly models: Models
  ) {}

  private folderDocId(workspaceId: string) {
    return `db$${workspaceId}$folders`;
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
    const allowedIds = selectedIds && new Set(selectedIds);
    const include = (id: string) =>
      isOrdinaryWorkspaceDoc(workspace, id) &&
      (!allowedIds || allowedIds.has(id));
    let titles: { docId: string; title: string }[];
    if (await this.runtime.getWorkspaceLifecycleActiveV1()) {
      const { docs } = await this.runtime.getWorkspaceStateV1(workspace, user);
      const ids = docs
        .filter(doc => doc.lifecycle === null && include(doc.docId))
        .map(doc => ({ workspaceId: workspace, docId: doc.docId }));
      const metas = await this.models.doc.findMetas(ids, {
        select: { title: true },
      });
      titles = metas.flatMap(meta =>
        meta?.title ? [{ docId: meta.docId, title: meta.title }] : []
      );
    } else {
      const root = await this.storage.getDoc(workspace, workspace);
      if (!root) return [];
      const doc = new Y.Doc();
      try {
        Y.applyUpdate(doc, root.bin);
        const pages = doc.getMap('meta').get('pages');
        const entries = pages instanceof Y.Array ? pages.toJSON() : pages;
        titles = Array.isArray(entries)
          ? entries.flatMap(page =>
              typeof page?.id === 'string' &&
              typeof page.title === 'string' &&
              !page.trash &&
              include(page.id)
                ? [{ docId: page.id, title: page.title }]
                : []
            )
          : [];
      } finally {
        doc.destroy();
      }
    }

    const term = query.normalize('NFKC').toLowerCase();
    const ranked = titles.flatMap(({ docId, title }) => {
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
      const items: Array<{
        nodeId: string;
        parentId: string | null;
        type: 'folder' | 'doc';
        docId?: string;
        name: string;
      }> = [];
      let cursor: string | undefined;
      for (const node of children.slice(from)) {
        signal.throwIfAborted();
        if (node.type === 'folder') {
          items.push({
            nodeId: node.id,
            parentId,
            type: 'folder',
            name: node.data,
          });
        } else if (
          node.type === 'doc' &&
          isOrdinaryWorkspaceDoc(workspace, node.data) &&
          (await ws.doc(node.data).can('Doc.Read'))
        ) {
          const content = await this.reader.getDocMarkdown(
            workspace,
            node.data,
            false
          );
          if (content)
            items.push({
              nodeId: node.id,
              parentId,
              type: 'doc',
              docId: node.data,
              name: content.title ?? '',
            });
        }
        if (items.length === limit) {
          cursor = node === children.at(-1) ? undefined : node.id;
          break;
        }
      }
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
        const row = doc.getMap(nodeId);
        row.set('id', nodeId);
        row.set('type', 'folder');
        row.set('data', name);
        row.set('parentId', parentId);
        row.set('index', index);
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
        const row = doc.getMap(nodeId);
        row.set('id', nodeId);
        row.set('type', 'doc');
        row.set('data', docId);
        row.set('parentId', parentId);
        row.set('index', index);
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
