-- Drop 25 duplicate, strict-left-prefix-redundant, or zero-query secondary indexes.
-- On AFFiNE Cloud these are dropped via DROP INDEX CONCURRENTLY before deploy,
-- making every statement below a zero-lock catalog no-op during prisma migrate deploy.
DROP INDEX IF EXISTS "doc_access_policies_workspace_id_doc_id_idx";
DROP INDEX IF EXISTS "users_email_idx";
DROP INDEX IF EXISTS "workspaces_last_check_embeddings_idx";
DROP INDEX IF EXISTS "blobs_workspace_id_status_deleted_at_idx";
DROP INDEX IF EXISTS "ai_sessions_messages_session_id_idx";
DROP INDEX IF EXISTS "ai_sessions_metadata_user_id_idx";
DROP INDEX IF EXISTS "ai_sessions_metadata_prompt_name_idx";
DROP INDEX IF EXISTS "ai_workspace_byok_configs_workspace_id_idx";
DROP INDEX IF EXISTS "ai_usage_events_workspace_id_created_at_idx";
DROP INDEX IF EXISTS "ai_usage_events_feature_kind_created_at_idx";
DROP INDEX IF EXISTS "ai_action_runs_action_id_action_version_idx";
DROP INDEX IF EXISTS "ai_action_runs_retry_of_idx";
DROP INDEX IF EXISTS "ai_transcript_tasks_action_run_id_idx";
DROP INDEX IF EXISTS "calendar_accounts_user_id_idx";
DROP INDEX IF EXISTS "calendar_subscriptions_account_id_idx";
DROP INDEX IF EXISTS "calendar_subscriptions_enabled_next_sync_at_idx";
DROP INDEX IF EXISTS "workspace_invitations_workspace_id_status_idx";
DROP INDEX IF EXISTS "workspace_invitations_workspace_inviter_created_at_idx";
DROP INDEX IF EXISTS "workspace_members_active_user_key";
DROP INDEX IF EXISTS "idx_workspace_features_activated";
DROP INDEX IF EXISTS "workspace_features_name_idx";
DROP INDEX IF EXISTS "workspace_features_workspace_id_name_activated_idx";
DROP INDEX IF EXISTS "mail_deliveries_recipient_domain_created_at_idx";
DROP INDEX IF EXISTS "mail_deliveries_mail_class_status_created_at_idx";
DROP INDEX IF EXISTS "mail_deliveries_settled_at_idx";

-- Guard DROP TRIGGER and DROP COLUMN behind catalog checks so Cloud deploy
-- acquires ZERO AccessExclusiveLock on live tables after pre-deploy cleanup,
-- while Self-Hosted upgrades and fresh CI databases converge identically.
-- Keep function workspace_admin_stats_mark_dirty() (still used by 4 active triggers).
DO $$
BEGIN
  IF EXISTS (
    SELECT 1
    FROM pg_trigger t
    JOIN pg_class c ON c.oid = t.tgrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname = current_schema()
      AND c.relname = 'workspace_pages'
      AND t.tgname = 'workspace_admin_stats_dirty_pages'
      AND NOT t.tgisinternal
  ) THEN
    DROP TRIGGER "workspace_admin_stats_dirty_pages" ON "workspace_pages";
  END IF;

  IF EXISTS (
    SELECT 1
    FROM pg_trigger t
    JOIN pg_class c ON c.oid = t.tgrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname = current_schema()
      AND c.relname = 'workspace_features'
      AND t.tgname = 'workspace_admin_stats_dirty_features'
      AND NOT t.tgisinternal
  ) THEN
    DROP TRIGGER "workspace_admin_stats_dirty_features" ON "workspace_features";
  END IF;

  IF EXISTS (
    SELECT 1
    FROM pg_attribute a
    JOIN pg_class c ON c.oid = a.attrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname = current_schema()
      AND c.relname = 'ai_sessions_metadata'
      AND a.attname = 'tokenCost'
      AND a.attnum > 0
      AND NOT a.attisdropped
  ) THEN
    ALTER TABLE "ai_sessions_metadata" DROP COLUMN "tokenCost";
  END IF;

  IF EXISTS (
    SELECT 1
    FROM pg_attribute a
    JOIN pg_class c ON c.oid = a.attrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname = current_schema()
      AND c.relname = 'ai_transcript_tasks'
      AND a.attname = 'strategy'
      AND a.attnum > 0
      AND NOT a.attisdropped
  ) THEN
    ALTER TABLE "ai_transcript_tasks" DROP COLUMN "strategy";
  END IF;
END $$;

-- Drop 6 unreferenced dead/legacy tables in strict child -> parent dependency order.
DROP TABLE IF EXISTS "pending_license_deactivations";
DROP TABLE IF EXISTS "ai_prompts_messages";
DROP TABLE IF EXISTS "ai_prompts_metadata";
DROP TABLE IF EXISTS "ai_workspace_file_embeddings";
DROP TABLE IF EXISTS "ai_workspace_blob_embeddings";
DROP TABLE IF EXISTS "ai_workspace_files";
