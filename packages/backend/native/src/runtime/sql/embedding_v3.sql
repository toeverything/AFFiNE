CREATE INDEX IF NOT EXISTS embedding_projections_running_idx
  ON embedding_projections (index_id, lease_until)
  WHERE status = 'running';

CREATE INDEX IF NOT EXISTS embedding_projection_index_claim_idx
  ON embedding_projections (priority DESC, index_id, next_attempt_at NULLS FIRST, updated_at)
  WHERE status IN ('pending', 'retry_wait', 'running');

DROP INDEX IF EXISTS embedding_projection_claim_idx;
