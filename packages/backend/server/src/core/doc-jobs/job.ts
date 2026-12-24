import { Injectable, Logger } from '@nestjs/common';
import { Cron, CronExpression } from '@nestjs/schedule';
import { Prisma, PrismaClient } from '@prisma/client';

import { Config, EventBus, metrics } from '../../base';
import { Models } from '../../models';
import {
  BackendRuntimeEmbeddingService,
  backendRuntimeErrorCode,
  BackendRuntimeProvider,
} from '../backend-runtime';
import { DatabaseDocReader, DocStorageOptions } from '../doc';
import { StorageRuntimeProvider } from '../storage-runtime';

const INVALID_ROOT_RETRY_MS = 60 * 60_000;
const DOC_BATCH_SIZE = 100;
const WORKSPACE_BATCH_SIZE = 100;

@Injectable()
export class DocJobRunner {
  private readonly logger = new Logger(DocJobRunner.name);
  private readonly invalidRoots = new Map<
    string,
    { revision: string; retryAt: number }
  >();
  private summaryWorkspaceCursor = 0;

  constructor(
    private readonly docReader: DatabaseDocReader,
    private readonly prisma: PrismaClient,
    private readonly models: Models,
    private readonly runtime: BackendRuntimeProvider,
    private readonly embedding: BackendRuntimeEmbeddingService,
    private readonly storageRuntime: StorageRuntimeProvider,
    private readonly options: DocStorageOptions,
    private readonly event: EventBus,
    private readonly config: Config
  ) {}

  @Cron(CronExpression.EVERY_30_SECONDS, { waitForCompletion: true })
  async run() {
    await Promise.allSettled([
      this.runtime.runWorkspaceLifecycleMigrationsV1(),
      this.compactPendingDocUpdates(),
      this.syncEmbeddingDocuments(),
      this.config.metrics.enabled && this.recordPendingDocUpdatesCount(),
      this.fixEmptySummaries(),
    ]).then(results => {
      for (const result of results) {
        if (result.status === 'rejected') {
          this.logger.error('document maintenance shard failed', result.reason);
        }
      }
    });
  }

  async syncEmbeddingDocuments() {
    if (!(await this.runtime.embeddingHealth()).enabled) {
      return {
        scannedDocuments: 0,
        syncedDocuments: 0,
      };
    }

    const now = Date.now();
    for (const [workspaceId, root] of this.invalidRoots) {
      if (root.retryAt <= now) this.invalidRoots.delete(workspaceId);
    }
    const deferred = JSON.stringify(Object.fromEntries(this.invalidRoots));
    const rootRevision = Prisma.sql`COALESCE(((extract(epoch FROM root.updated_at) * 1000)::bigint)::text, '0')`;
    const documents = await this.prisma.$queryRaw<
      {
        workspaceId: string;
        docId: string;
        revision: string;
        rootRevision: string;
      }[]
    >`
      WITH lifecycle_mode AS (
        SELECT EXISTS (
          SELECT 1 FROM storage_reconciliation_checkpoints
          WHERE kind = 'workspace_doc_lifecycle_activation' AND scope = 'global' AND status = 'active'
        ) AS active
      ), current_sources AS (
        SELECT workspace_id, guid, max(timestamp) AS updated_at
        FROM (
          SELECT workspace_id, guid, updated_at AS timestamp FROM snapshots
          UNION ALL
          SELECT workspace_id, guid, created_at AS timestamp FROM updates
        ) sources GROUP BY workspace_id, guid
      )
      SELECT snapshot.workspace_id AS "workspaceId", snapshot.guid AS "docId",
        ((extract(epoch FROM snapshot.updated_at) * 1000)::bigint)::text AS revision,
        ${rootRevision} AS "rootRevision"
      FROM current_sources snapshot CROSS JOIN lifecycle_mode
      JOIN workspaces workspace ON workspace.id = snapshot.workspace_id
      LEFT JOIN current_sources root ON root.workspace_id = snapshot.workspace_id AND root.guid = snapshot.workspace_id
      LEFT JOIN workspace_pages page ON page.workspace_id = snapshot.workspace_id AND page.page_id = snapshot.guid
      LEFT JOIN embedding_sources source
        ON source.workspace_id = snapshot.workspace_id
        AND source.source_kind = 'document'
        AND source.source_key = snapshot.guid
      WHERE workspace.enable_doc_embedding
        AND (lifecycle_mode.active OR ${deferred}::jsonb -> snapshot.workspace_id ->> 'revision'
          IS DISTINCT FROM ${rootRevision})
        AND (NOT lifecycle_mode.active OR EXISTS (
          SELECT 1 FROM storage_reconciliation_checkpoints checkpoint
          WHERE checkpoint.kind = 'workspace_doc_lifecycle'
            AND checkpoint.scope = snapshot.workspace_id AND checkpoint.status = 'completed'
        ))
        AND (NOT lifecycle_mode.active OR page.lifecycle_state IS NULL)
        AND snapshot.guid <> snapshot.workspace_id
        AND snapshot.guid NOT LIKE 'db$%'
        AND snapshot.guid NOT LIKE 'userdata$%'
        AND NOT EXISTS (
          SELECT 1 FROM ai_workspace_ignored_docs ignored
          WHERE ignored.workspace_id = snapshot.workspace_id
            AND ignored.doc_id = snapshot.guid
        )
        AND (
          source.id IS NULL
          OR source.deleted_at IS NOT NULL
          OR (NOT lifecycle_mode.active AND split_part(source.descriptor_revision, ':', 1) <> ${rootRevision})
          OR source.content_revision <> ((extract(epoch FROM snapshot.updated_at) * 1000)::bigint)::text
        )
      ORDER BY snapshot.updated_at, snapshot.workspace_id, snapshot.guid
      LIMIT ${DOC_BATCH_SIZE}
    `;
    const failedRoots = new Set<string>();
    let syncedDocuments = 0;
    for (const document of documents) {
      if (failedRoots.has(document.workspaceId)) continue;
      try {
        await this.embedding.syncDocument(
          document.workspaceId,
          document.docId,
          document.revision
        );
        this.invalidRoots.delete(document.workspaceId);
        syncedDocuments++;
      } catch (error) {
        if (
          backendRuntimeErrorCode(error) === 'embedding_legacy_root_invalid'
        ) {
          failedRoots.add(document.workspaceId);
          this.invalidRoots.set(document.workspaceId, {
            revision: document.rootRevision,
            retryAt: Date.now() + INVALID_ROOT_RETRY_MS,
          });
        }
        this.logger.error('document embedding sync failed', {
          ...document,
          error,
        });
      }
    }
    return {
      scannedDocuments: documents.length,
      syncedDocuments,
    };
  }

  async compactPendingDocUpdates() {
    const groups = await this.models.doc.groupedUpdatesCount(DOC_BATCH_SIZE);
    let merged = 0;
    for (const group of groups) {
      try {
        const historyMaxAgeMs = await this.options.historyMaxAge(
          group.workspaceId
        );
        const result = await this.runtime.compactPendingDocUpdates(
          group.workspaceId,
          group.id,
          DOC_BATCH_SIZE,
          this.options.historyMinInterval(group.workspaceId),
          Math.floor(historyMaxAgeMs / 1000)
        );
        if (!result.merged) continue;
        merged += Number(result.updatesMerged);
        const snapshot = await this.models.doc.getSnapshot(
          group.workspaceId,
          group.id,
          { select: { blob: true, updatedAt: true } }
        );
        if (snapshot) {
          await this.storageRuntime.rebuildDocBlobRefs(
            group.workspaceId,
            group.id,
            snapshot.updatedAt.getTime()
          );
          await this.event.emitAsync('doc.snapshot.updated', {
            workspaceId: group.workspaceId,
            docId: group.id,
            blob: Buffer.from(snapshot.blob),
          });
        }
      } catch (error) {
        this.logger.error('document compaction failed', {
          workspaceId: group.workspaceId,
          docId: group.id,
          error,
        });
      }
    }
    return { scanned: groups.length, merged };
  }

  async recordPendingDocUpdatesCount() {
    const count = await this.prisma.update.count();
    metrics.doc.gauge('pending_updates').record(count);
    return count;
  }

  async fixEmptySummaries() {
    let workspaces = await this.models.workspace.list(
      { sid: { gt: this.summaryWorkspaceCursor } },
      { id: true, sid: true },
      WORKSPACE_BATCH_SIZE
    );
    if (!workspaces.length && this.summaryWorkspaceCursor !== 0) {
      this.summaryWorkspaceCursor = 0;
      workspaces = await this.models.workspace.list(
        { sid: { gt: 0 } },
        { id: true, sid: true },
        WORKSPACE_BATCH_SIZE
      );
    }
    const docs = await this.models.doc.findEmptySummaryDocs(
      workspaces.map(({ id }) => id)
    );
    const docsByWorkspace = new Map<string, typeof docs>();
    for (const doc of docs) {
      const workspaceDocs = docsByWorkspace.get(doc.workspaceId);
      if (workspaceDocs) workspaceDocs.push(doc);
      else docsByWorkspace.set(doc.workspaceId, [doc]);
    }

    let fixed = 0;
    for (const workspace of workspaces) {
      for (const doc of docsByWorkspace.get(workspace.id) ?? []) {
        const { docId } = doc;
        try {
          const content = await this.docReader.getDocContent(
            workspace.id,
            docId
          );
          if (!content) continue;
          if (await this.models.doc.fillEmptySummary(doc, content)) {
            fixed++;
          }
        } catch (error) {
          this.logger.error('document summary repair failed', {
            workspaceId: workspace.id,
            docId,
            error,
          });
        }
      }
    }
    this.summaryWorkspaceCursor =
      workspaces.length < WORKSPACE_BATCH_SIZE
        ? 0
        : (workspaces.at(-1)?.sid ?? this.summaryWorkspaceCursor);
    return { scanned: workspaces.length, fixed };
  }
}
