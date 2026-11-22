CREATE TABLE IF NOT EXISTS admin_audit_logs (
  id            BIGSERIAL PRIMARY KEY,
  actor_user_id TEXT NOT NULL,
  action        TEXT NOT NULL,
  target_id     TEXT,
  detail        JSONB NOT NULL DEFAULT '{}'::jsonb,
  created_at    TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
