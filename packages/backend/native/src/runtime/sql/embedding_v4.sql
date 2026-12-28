DO $$
DECLARE
  definition record;
  existing_oid oid;
  expected_table_oid oid;
BEGIN
  FOR definition IN
    SELECT * FROM (VALUES
      ('embedding_indexes_probe_idx', 'embedding_indexes',
        'CREATE INDEX embedding_indexes_probe_idx ON embedding_indexes
         (next_probe_at NULLS FIRST, updated_at, id)
         INCLUDE (workspace_id, fingerprint, route_source, health_status, probe_lease_until)
         WHERE (route_source = ''byok'' AND health_status = ''pending'') OR health_status = ''retry_wait'''),
      ('embedding_workspace_states_active_index_idx', 'embedding_workspace_states',
        'CREATE INDEX embedding_workspace_states_active_index_idx
         ON embedding_workspace_states (active_index_id) WHERE active_index_id IS NOT NULL'),
      ('embedding_projections_index_id_idx', 'embedding_projections',
        'CREATE INDEX embedding_projections_index_id_idx ON embedding_projections (index_id, source_id)'),
      ('embedding_projections_active_updated_idx', 'embedding_projections',
        'CREATE INDEX embedding_projections_active_updated_idx ON embedding_projections (updated_at)
         WHERE status IN (''pending'', ''retry_wait'', ''running'')'),
      ('embedding_indexes_inactive_idx', 'embedding_indexes',
        'CREATE INDEX embedding_indexes_inactive_idx ON embedding_indexes (inactive_at)
         WHERE inactive_at IS NOT NULL'),
      ('embedding_sources_artifact_active_idx', 'embedding_sources',
        'CREATE INDEX embedding_sources_artifact_active_idx ON embedding_sources (workspace_id, source_key)
         WHERE source_kind = ''artifact'' AND deleted_at IS NULL')
    ) AS indexes(name, relation, ddl)
  LOOP
    existing_oid := to_regclass(format('%I.%I', current_schema(), definition.name));
    expected_table_oid := to_regclass(format('%I.%I', current_schema(), definition.relation));
    IF existing_oid IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM pg_index WHERE indexrelid = existing_oid AND indrelid = expected_table_oid
    ) THEN
      RAISE EXCEPTION 'Index name % is occupied by an object outside the expected table %',
        definition.name, definition.relation;
    END IF;
    IF existing_oid IS NULL OR EXISTS (
      SELECT 1 FROM pg_index
      WHERE indexrelid = existing_oid AND indrelid = expected_table_oid AND NOT indisvalid
    ) THEN
      IF existing_oid IS NOT NULL THEN
        EXECUTE format('DROP INDEX %I.%I', current_schema(), definition.name);
      END IF;
      EXECUTE definition.ddl;
    END IF;
  END LOOP;
END $$;
