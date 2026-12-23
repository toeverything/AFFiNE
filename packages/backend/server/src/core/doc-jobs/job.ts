import { Injectable, Logger } from '@nestjs/common';
import { Cron, CronExpression } from '@nestjs/schedule';
import { PrismaClient } from '@prisma/client';

import { Config, EventBus, metrics } from '../../base';
import { Models } from '../../models';
import {
  BackendRuntimeEmbeddingService,
  BackendRuntimeProvider,
} from '../backend-runtime';
import { DatabaseDocReader, DocStorageOptions } from '../doc';

const DOC_BATCH_SIZE = 100;
const WORKSPACE_BATCH_SIZE = 100;

@Injectable()
export class DocJobRunner {
  private readonly logger = new Logger(DocJobRunner.name);
  private compactCursor: { workspaceId: string; id: string } | undefined;
  private summaryWorkspaceCursor = 0;
  private summaryDocCursor: { workspaceId: string; docId: string } | undefined;

  constructor(
    private readonly docReader: DatabaseDocReader,
    private readonly prisma: PrismaClient,
    private readonly models: Models,
    private readonly runtime: BackendRuntimeProvider,
    private readonly embedding: BackendRuntimeEmbeddingService,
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

    const documents = await this.prisma.$queryRaw<
      {
        workspaceId: string;
        docId: string;
        revision: string;
      }[]
    >`
      WITH lifecycle_mode AS (
        SELECT EXISTS (
          SELECT 1 FROM storage_reconciliation_checkpoints
          WHERE kind = 'workspace_doc_lifecycle_activation' AND scope = 'global' AND status = 'active'
        ) AS active
      ), current_sources AS (
        SELECT workspace_id, guid, max(timestamp) AS updated_at,
          concat_ws(':',
            COALESCE(((extract(epoch FROM max(timestamp) FILTER (WHERE is_snapshot))*1000000)::bigint)::text,'0'),
            COALESCE(max(snapshot_bytes)::text,'0'),
            (count(*) FILTER (WHERE NOT is_snapshot))::text,
            COALESCE(((extract(epoch FROM max(timestamp) FILTER (WHERE NOT is_snapshot))*1000000)::bigint)::text,'0')
          ) AS root_revision
        FROM (
          SELECT workspace_id, guid, updated_at AS timestamp, true AS is_snapshot,
            CASE WHEN workspace_id = guid THEN octet_length(blob) END AS snapshot_bytes
          FROM snapshots
          UNION ALL
          SELECT workspace_id, guid, created_at AS timestamp, false, NULL FROM updates
        ) sources GROUP BY workspace_id, guid
      )
      SELECT snapshot.workspace_id AS "workspaceId", snapshot.guid AS "docId",
        ((extract(epoch FROM snapshot.updated_at) * 1000)::bigint)::text AS revision
      FROM current_sources snapshot CROSS JOIN lifecycle_mode
      JOIN workspaces workspace ON workspace.id = snapshot.workspace_id
      LEFT JOIN current_sources root ON root.workspace_id = snapshot.workspace_id AND root.guid = snapshot.workspace_id
      LEFT JOIN workspace_pages page ON page.workspace_id = snapshot.workspace_id AND page.page_id = snapshot.guid
      LEFT JOIN embedding_sources source
        ON source.workspace_id = snapshot.workspace_id
        AND source.source_kind = 'document'
        AND source.source_key = snapshot.guid
      WHERE workspace.enable_doc_embedding
        AND (lifecycle_mode.active OR NOT EXISTS (
          SELECT 1 FROM storage_reconciliation_checkpoints quarantine
          WHERE quarantine.kind = 'legacy_root_quarantine'
            AND quarantine.scope = snapshot.workspace_id AND quarantine.status = 'failed'
            AND quarantine.metadata->'parserVersion' = '1'::jsonb
            AND quarantine.metadata->>'errorCode' NOT IN ('lifecycle_resource_limit', 'scope_resource_limit')
            AND quarantine.metadata->>'rootRevision' = COALESCE(root.root_revision, '0:0:0:0')
        ))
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
          OR (NOT lifecycle_mode.active AND split_part(source.descriptor_revision, ':', 1) <>
            COALESCE(((extract(epoch FROM root.updated_at) * 1000)::bigint)::text, '0'))
          OR source.content_revision <> ((extract(epoch FROM snapshot.updated_at) * 1000)::bigint)::text
        )
      ORDER BY snapshot.updated_at, snapshot.workspace_id, snapshot.guid
      LIMIT ${DOC_BATCH_SIZE}
    `;
    const byWorkspace = new Map<string, typeof documents>();
    for (const document of documents) {
      const docs = byWorkspace.get(document.workspaceId);
      if (docs) docs.push(document);
      else byWorkspace.set(document.workspaceId, [document]);
    }
    let syncedDocuments = 0;
    for (const [workspaceId, workspaceDocs] of byWorkspace) {
      try {
        syncedDocuments += await this.embedding.syncDocuments(
          workspaceId,
          workspaceDocs
        );
      } catch (error) {
        this.logger.error('document embedding sync failed', {
          workspaceId,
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
    const groups = await this.models.doc.groupedUpdatesCount(
      DOC_BATCH_SIZE,
      this.compactCursor
    );
    this.compactCursor =
      groups.length === DOC_BATCH_SIZE ? groups.at(-1) : undefined;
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
          { select: { blob: true } }
        );
        if (snapshot) {
          await this.event.emitAsync('doc.snapshot.updated', {
            workspaceId: group.workspaceId,
            docId: group.id,
            blob: snapshot.blob,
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
      this.summaryDocCursor = undefined;
      workspaces = await this.models.workspace.list(
        { sid: { gt: 0 } },
        { id: true, sid: true },
        WORKSPACE_BATCH_SIZE
      );
    }
    const docs = await this.models.doc.findEmptySummaryDocs(
      workspaces.map(({ id }) => id),
      DOC_BATCH_SIZE,
      this.summaryDocCursor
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
    this.summaryDocCursor =
      docs.length === DOC_BATCH_SIZE ? docs.at(-1) : undefined;
    if (!this.summaryDocCursor) {
      this.summaryWorkspaceCursor =
        workspaces.length < WORKSPACE_BATCH_SIZE
          ? 0
          : (workspaces.at(-1)?.sid ?? this.summaryWorkspaceCursor);
    }
    return { scanned: workspaces.length, fixed };
  }
}
