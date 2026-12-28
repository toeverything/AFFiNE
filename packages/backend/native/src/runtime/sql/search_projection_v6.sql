DO $$
DECLARE
  existing_oid oid := to_regclass('search_projection.workspace_states_dirty_schedule');
  expected_table_oid oid := 'search_projection.workspace_states'::regclass;
BEGIN
  IF existing_oid IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM pg_index WHERE indexrelid = existing_oid AND indrelid = expected_table_oid
  ) THEN
    RAISE EXCEPTION 'Index name workspace_states_dirty_schedule is occupied by an object outside the expected table workspace_states';
  END IF;
  IF existing_oid IS NULL OR EXISTS (
    SELECT 1 FROM pg_index
    WHERE indexrelid = existing_oid AND indrelid = expected_table_oid AND NOT indisvalid
  ) THEN
    IF existing_oid IS NOT NULL THEN
      DROP INDEX search_projection.workspace_states_dirty_schedule;
    END IF;
    CREATE INDEX workspace_states_dirty_schedule
      ON search_projection.workspace_states (generation_id, available_at, workspace_id)
      WHERE pending_scope <> 'none';
  END IF;
END $$;
