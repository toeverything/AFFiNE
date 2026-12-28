import { Injectable, Logger, type OnModuleDestroy } from '@nestjs/common';
import { Cron, CronExpression } from '@nestjs/schedule';

import {
  Config,
  CopilotSelectedSourcesFailed,
  CopilotSelectedSourcesLimitExceeded,
  CopilotSelectedSourcesProcessing,
  CopilotSelectedSourcesUnavailable,
  DocUpdateInvalid,
  DocUpdateTooLarge,
  metrics,
} from '../../base';
import { Models } from '../../models';
import type {
  DocumentEmbeddingProjectionInput,
  RuntimeEmbeddingWorkerMetrics,
} from '../../native';
import { projectDocSearch } from '../utils/blocksuite';
import { BackendRuntimeProvider } from './provider';

const HOUSEKEEPING_BATCH_SIZE = 1000;
const HOUSEKEEPING_MAX_BATCHES = 100;

const SELECTED_DOCUMENT_LIMIT = 64;
const SELECTED_DOCUMENT_UNIT_LIMIT = 20_000;
const SELECTED_DOCUMENT_TEXT_BYTE_LIMIT = 16 * 1024 * 1024;
const SELECTED_DOCUMENT_PRIORITY = 1000;
const SELECTED_DOCUMENT_WAIT_MS = 90_000;

@Injectable()
export class BackendRuntimeEmbeddingService {
  private readonly logger = new Logger(BackendRuntimeEmbeddingService.name);
  constructor(
    private readonly rt: BackendRuntimeProvider,
    private readonly models: Models
  ) {}

  async syncDocument(workspaceId: string, docId: string, revision: string) {
    await this.syncDocumentIds(
      workspaceId,
      [docId],
      false,
      undefined,
      new Map([[docId, revision]])
    );
  }

  async syncDocuments(
    workspaceId: string,
    documents: { docId: string; revision: string }[]
  ) {
    const revisions = new Map(documents.map(doc => [doc.docId, doc.revision]));
    return await this.syncDocumentIds(
      workspaceId,
      [...revisions.keys()],
      true,
      undefined,
      revisions
    );
  }

  async prepareSelectedDocuments(workspaceId: string, docIds: string[]) {
    const selectedDocIds = [...new Set(docIds)];
    if (selectedDocIds.length > SELECTED_DOCUMENT_LIMIT) {
      throw new CopilotSelectedSourcesLimitExceeded();
    }
    try {
      await this.syncDocumentIds(workspaceId, selectedDocIds, false, {
        priority: SELECTED_DOCUMENT_PRIORITY,
        waitForReadyMs: SELECTED_DOCUMENT_WAIT_MS,
      });
    } catch (error) {
      throw this.mapSelectedSourceError(error);
    }
  }

  private mapSelectedSourceError(error: unknown) {
    if (error instanceof DocUpdateTooLarge)
      return new CopilotSelectedSourcesLimitExceeded();
    if (error instanceof DocUpdateInvalid)
      return new CopilotSelectedSourcesFailed();
    const message = error instanceof Error ? error.message : String(error);
    if (message.includes('embedding_selected_sources_processing')) {
      return new CopilotSelectedSourcesProcessing();
    }
    if (message.includes('embedding_selected_sources_failed')) {
      return new CopilotSelectedSourcesFailed();
    }
    if (message.includes('embedding_selected_sources_unavailable')) {
      return new CopilotSelectedSourcesUnavailable();
    }
    return error;
  }

  private async syncDocumentIds(
    workspaceId: string,
    docIds: string[],
    isolateErrors: boolean,
    scheduling?: { priority: number; waitForReadyMs: number },
    revisions?: Map<string, string>
  ) {
    if (!(await this.rt.embeddingHealth()).enabled) {
      if (scheduling) throw new CopilotSelectedSourcesUnavailable();
      return 0;
    }
    const enabled = await this.models.workspace.allowEmbedding(workspaceId);
    if (!enabled) {
      if (scheduling) throw new CopilotSelectedSourcesUnavailable();
      return 0;
    }
    if (scheduling) await this.rt.ensureWorkspaceLifecycleV1(workspaceId);
    const documents: DocumentEmbeddingProjectionInput[] = [];
    let unitCount = 0;
    let textBytes = 0;
    for (const docId of docIds) {
      let snapshot;
      try {
        snapshot = await this.rt.getCurrentWorkspaceDocV1(workspaceId, docId);
      } catch (error) {
        if (scheduling) throw error;
        const revision = revisions?.get(docId);
        if (
          revision !== undefined &&
          (error instanceof DocUpdateInvalid ||
            error instanceof DocUpdateTooLarge)
        ) {
          documents.push({
            docId,
            revision,
            sourceHash: revision,
            units: [],
            skipReason:
              error instanceof DocUpdateTooLarge
                ? 'document_projection_too_large'
                : 'invalid_document',
          });
        } else {
          if (!isolateErrors) throw error;
          this.logger.warn('failed to load document for embedding', {
            workspaceId,
            docId,
            error,
          });
        }
        continue;
      }
      if (!snapshot) {
        if (scheduling) throw new CopilotSelectedSourcesUnavailable();
        continue;
      }
      const revision = snapshot.timestamp.toString();
      const skipped: DocumentEmbeddingProjectionInput = {
        docId,
        revision,
        sourceHash: revision,
        units: [],
      };
      if (
        !snapshot.bin.length ||
        (snapshot.bin.length === 2 &&
          snapshot.bin[0] === 0 &&
          snapshot.bin[1] === 0)
      ) {
        if (scheduling) throw new CopilotSelectedSourcesUnavailable();
        documents.push({ ...skipped, skipReason: 'empty_document' });
        continue;
      }
      let projection;
      try {
        projection = projectDocSearch(snapshot.bin, docId, revision);
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        if (scheduling) throw error;
        switch (message) {
          case 'invalid_binary':
          case 'parser_error: cyclic block parent chain':
            documents.push({ ...skipped, skipReason: 'invalid_document' });
            break;
          case 'parser_error: blocks map not found':
            documents.push({
              ...skipped,
              skipReason: 'document_blocks_missing',
            });
            break;
          default:
            if (!isolateErrors) throw error;
            this.logger.warn('failed to project document for embedding', {
              workspaceId,
              docId,
              error,
            });
        }
        continue;
      }
      if (
        projection.units.some(unit =>
          Object.values(unit).some(
            value => typeof value === 'string' && value.includes('\0')
          )
        )
      ) {
        if (scheduling) throw new CopilotSelectedSourcesFailed();
        documents.push({ ...skipped, skipReason: 'document_contains_nul' });
        continue;
      }
      const documentUnits = projection.units.length;
      const documentBytes = projection.units.reduce(
        (total, unit) => total + Buffer.byteLength(unit.text),
        0
      );
      if (
        documentUnits > SELECTED_DOCUMENT_UNIT_LIMIT ||
        documentBytes > SELECTED_DOCUMENT_TEXT_BYTE_LIMIT
      ) {
        if (scheduling) throw new CopilotSelectedSourcesLimitExceeded();
        documents.push({
          ...skipped,
          skipReason: 'document_projection_too_large',
        });
        continue;
      }
      if (
        unitCount + documentUnits > SELECTED_DOCUMENT_UNIT_LIMIT ||
        textBytes + documentBytes > SELECTED_DOCUMENT_TEXT_BYTE_LIMIT
      ) {
        if (scheduling) throw new CopilotSelectedSourcesLimitExceeded();
        break;
      }
      unitCount += documentUnits;
      textBytes += documentBytes;
      documents.push({
        docId,
        revision,
        sourceHash: projection.sourceHash,
        units: projection.units.map(unit => ({
          unitId: unit.unitId,
          visibility: unit.visibility,
          text: unit.text,
          blockId: unit.blockId,
          elementId: unit.elementId,
          frameId: unit.frameId,
        })),
      });
    }
    if (!documents.length) return 0;
    await this.rt.syncEmbeddingState({
      workspaceId,
      enabled,
      documents,
      ...scheduling,
    });
    return documents.length;
  }
}

@Injectable()
export class BackendRuntimeHousekeepingJob {
  private readonly logger = new Logger(BackendRuntimeHousekeepingJob.name);

  constructor(private readonly rt: BackendRuntimeProvider) {}

  @Cron(CronExpression.EVERY_DAY_AT_MIDNIGHT)
  async cleanExpiredRuntimeHousekeeping() {
    const states = await this.cleanBatches(() =>
      this.rt.cleanupExpiredRuntimeStates(HOUSEKEEPING_BATCH_SIZE)
    );
    const gates = await this.cleanBatches(() =>
      this.rt.cleanupExpiredRuntimeGates(HOUSEKEEPING_BATCH_SIZE)
    );
    const rollingQuota = await this.cleanBatches(() =>
      this.rt.cleanupExpiredRollingQuota(HOUSEKEEPING_BATCH_SIZE)
    );
    const artifacts = await this.cleanBatches(() =>
      this.rt.cleanupUnreferencedArtifacts(HOUSEKEEPING_BATCH_SIZE)
    );

    this.logger.log(
      `cleaned runtime housekeeping states=${states} gates=${gates} rollingQuota=${rollingQuota} artifacts=${artifacts}`
    );
  }

  private async cleanBatches(fn: () => Promise<number>) {
    let total = 0;
    for (let batch = 0; batch < HOUSEKEEPING_MAX_BATCHES; batch++) {
      const count = Number(await fn());
      total += count;
      if (count < HOUSEKEEPING_BATCH_SIZE) {
        break;
      }
    }
    return total;
  }
}

type SearchProjectionStatus = {
  ready?: boolean;
  retrying?: boolean;
  state?: string;
  metrics?: {
    scanCursor?: number;
    scanHighWater?: number;
    pendingWorkspaces?: number;
    pendingPublications?: number;
    gcBacklog?: number;
    providerRequests?: number;
    providerLatencyMicrosAvg?: number;
    bulkRequests?: number;
    bulk413Splits?: number;
    generationGcFailures?: number;
    throughput?: {
      workspacesPerHour?: number;
      documentsPerSecond?: number;
      etaSeconds?: number | null;
    };
    filterDrops?: {
      missingPublished?: number;
      projectionMismatch?: number;
      canonicalPermission?: number;
    };
  };
};

const SEARCH_DRAIN_YIELD_MS = 50;
const SEARCH_DRAIN_BUDGET_CONTINUE_MS = 15_000;
const SEARCH_DRAIN_STATUS_INTERVAL_MS = 30_000;

@Injectable()
export class BackendRuntimeSearchJob implements OnModuleDestroy {
  private readonly logger = new Logger(BackendRuntimeSearchJob.name);
  private lastFailure?: string;
  private stopped = false;

  constructor(
    private readonly rt: BackendRuntimeProvider,
    private readonly config: Config
  ) {}

  onModuleDestroy() {
    this.stopped = true;
  }

  @Cron(CronExpression.EVERY_30_SECONDS, { waitForCompletion: true })
  async reconcileProjection(limit = 100) {
    if (!this.rt.searchEnabled() || this.stopped) return 0;
    let totalReconciled = 0;
    let lastStatusAt: number | undefined;

    while (!this.stopped) {
      const waveStartedAt = performance.now();
      let reconciled: number;
      try {
        reconciled = await this.rt.reconcileSearchProjection(limit);
      } catch (error) {
        metrics.search.counter('reconcile_failures').add(1);
        const message = (
          error instanceof Error ? error.message : String(error)
        ).replace(/\s+/g, ' ');
        if (this.lastFailure !== message) {
          this.logger.warn(
            `Search projection reconciliation failed: ${message}`
          );
          this.lastFailure = message;
        }
        if (this.config.metrics.enabled) {
          this.recordReadiness(await this.sampleStatus());
        }
        return totalReconciled;
      }

      totalReconciled += reconciled;
      const waveElapsedMs = performance.now() - waveStartedAt;
      const shouldContinue =
        !this.stopped &&
        reconciled > 0 &&
        (reconciled >= limit ||
          waveElapsedMs >= SEARCH_DRAIN_BUDGET_CONTINUE_MS);

      const metricsEnabled = this.config.metrics.enabled;
      const now = performance.now();
      const shouldSampleStatus =
        (metricsEnabled || this.lastFailure !== undefined) &&
        (!shouldContinue ||
          lastStatusAt === undefined ||
          now - lastStatusAt >= SEARCH_DRAIN_STATUS_INTERVAL_MS);
      const status = shouldSampleStatus ? await this.sampleStatus() : undefined;
      if (shouldSampleStatus) {
        lastStatusAt = now;
      }
      if (this.lastFailure !== undefined && status?.ready && !status.retrying) {
        this.logger.log('Backend runtime search projection recovered');
        this.lastFailure = undefined;
      }
      if (metricsEnabled) {
        metrics.search.counter('reconcile_runs').add(1);
        metrics.search.gauge('reconciled_workspaces').record(reconciled);
        metrics.search.histogram('reconcile_latency_ms').record(waveElapsedMs);
        if (status) {
          this.recordReadiness(status);
          this.recordProjectionMetrics(status);
        }
      }
      if (!shouldContinue) {
        break;
      }
      await new Promise(resolve => setTimeout(resolve, SEARCH_DRAIN_YIELD_MS));
    }

    return totalReconciled;
  }

  private recordProjectionMetrics(status: SearchProjectionStatus) {
    const projection = status.metrics;
    if (!projection) return;
    metrics.search.gauge('scan_cursor').record(projection.scanCursor ?? 0);
    metrics.search
      .gauge('scan_high_water')
      .record(projection.scanHighWater ?? 0);
    metrics.search
      .gauge('pending_workspaces')
      .record(projection.pendingWorkspaces ?? 0);
    metrics.search
      .gauge('pending_publications')
      .record(projection.pendingPublications ?? 0);
    metrics.search.gauge('gc_backlog').record(projection.gcBacklog ?? 0);
    metrics.search
      .gauge('provider_requests')
      .record(projection.providerRequests ?? 0);
    metrics.search
      .gauge('provider_latency_micros_avg')
      .record(projection.providerLatencyMicrosAvg ?? 0);
    metrics.search.gauge('bulk_requests').record(projection.bulkRequests ?? 0);
    metrics.search
      .gauge('bulk_413_splits')
      .record(projection.bulk413Splits ?? 0);
    metrics.search
      .gauge('throughput_workspaces_per_hour')
      .record(projection.throughput?.workspacesPerHour ?? 0);
    metrics.search
      .gauge('throughput_documents_per_second')
      .record(projection.throughput?.documentsPerSecond ?? 0);
    if (
      typeof projection.throughput?.etaSeconds === 'number' &&
      Number.isFinite(projection.throughput.etaSeconds)
    ) {
      metrics.search
        .gauge('throughput_eta_seconds')
        .record(projection.throughput.etaSeconds);
    }
    metrics.search
      .gauge('generation_gc_failures')
      .record(projection.generationGcFailures ?? 0);
    metrics.search
      .gauge('filter_drops')
      .record(projection.filterDrops?.missingPublished ?? 0, {
        reason: 'missing_published',
      });
    metrics.search
      .gauge('filter_drops')
      .record(projection.filterDrops?.projectionMismatch ?? 0, {
        reason: 'projection_mismatch',
      });
    metrics.search
      .gauge('filter_drops')
      .record(projection.filterDrops?.canonicalPermission ?? 0, {
        reason: 'canonical_permission',
      });
  }

  private async sampleStatus(): Promise<SearchProjectionStatus | undefined> {
    try {
      return (await this.rt.searchStatus()) as SearchProjectionStatus;
    } catch {
      return undefined;
    }
  }

  private recordReadiness(status: SearchProjectionStatus | undefined) {
    if (status) {
      metrics.search.gauge('generation_ready').record(status.ready ? 1 : 0, {
        state: status.state ?? 'unknown',
      });
    }
  }
}

@Injectable()
export class BackendRuntimeEmbeddingJob {
  private lastMetrics?: RuntimeEmbeddingWorkerMetrics;

  constructor(
    private readonly config: Config,
    private readonly rt: BackendRuntimeProvider
  ) {}

  @Cron(CronExpression.EVERY_30_SECONDS, { waitForCompletion: true })
  async sampleQueue() {
    if (!this.rt.embeddingEnabled()) return;
    const enabled = this.config.metrics.enabled;
    this.rt.setEmbeddingMetricsEnabled(enabled);
    if (!enabled) return;

    this.reportWorkerMetrics(this.rt.embeddingWorkerMetrics());
    if (
      !(await this.rt.putRuntimeGateIfAbsent(
        'embedding:metrics:queue_counts',
        25_000
      ))
    ) {
      return;
    }
    const counts = await this.rt.embeddingQueueSample();
    metrics.embedding
      .gauge('oldest_pending_seconds')
      .record(Number(counts.oldestPendingSeconds));
    metrics.embedding
      .gauge('expired_leases')
      .record(Number(counts.expiredLeases));
  }

  private reportWorkerMetrics(snap: RuntimeEmbeddingWorkerMetrics) {
    const previous = this.lastMetrics;
    this.lastMetrics = snap;
    const delta = (value: number, before = 0) => Math.max(0, value - before);
    metrics.embedding.gauge('worker_paused').record(snap.paused ? 1 : 0);
    metrics.embedding.gauge('worker_active_slots').record(snap.activeSlots);

    for (const [name, key, kind] of [
      ['documents_processed', 'documents'],
      ['chunks_committed', 'chunks'],
      ['worker_errors', 'errors'],
      ['worker_timeouts', 'timeouts'],
      ['worker_backpressure', 'backpressure'],
      ['failures', 'projectionFailures', 'projection'],
      ['failures', 'indexFailures', 'index'],
      ['failures', 'terminalFailures', 'terminal'],
    ] as const) {
      metrics.embedding
        .counter(name)
        .add(delta(snap[key], previous?.[key]), kind ? { kind } : undefined);
    }
    for (const stage of Object.keys(
      snap.stages
    ) as (keyof typeof snap.stages)[]) {
      const current = snap.stages[stage];
      const last = previous?.stages[stage];
      const runs = delta(current.count, last?.count);
      const durationMs = delta(current.micros, last?.micros) / 1000;
      metrics.embedding.counter('stage_runs').add(runs, { stage });
      metrics.embedding.counter('stage_duration_ms').add(durationMs, { stage });
      if (runs > 0) {
        metrics.embedding
          .gauge('stage_latency_avg_ms')
          .record(durationMs / runs, { stage });
      }
    }
  }
}
