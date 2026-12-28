use std::collections::BTreeMap;

use napi::{Result, bindgen_prelude::Buffer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

use super::{
  BackendRuntime, CurrentDoc, CurrentDocUpdate, InvalidationHintV1, RuntimeError, RuntimeResult, WorkspaceDocState,
  domain_command::{invalidate_workspace_inventory_in, lock_workspace_doc_update},
  is_ordinary_workspace_doc,
  legacy_workspace::{
    QuarantineMode, ROOT_PARSER_VERSION, quarantine_root, quarantined_root, root_revision, root_revision_sql,
  },
  load_workspace_doc_states_in, merge_current_doc,
  permission::PermissionAuthorizer,
  workspace_lifecycle_active_in,
};

#[napi_derive::napi(object)]
pub struct WorkspaceLifecycleStatusV1 {
  pub active: bool,
  pub completed: bool,
}

#[napi_derive::napi(object)]
pub struct WorkspaceLifecycleMigrationSourceV1 {
  pub revision: String,
  pub root_revision: Option<String>,
  pub bin: Option<Buffer>,
  pub completed: bool,
  pub root_status: String,
}

#[napi_derive::napi(object)]
pub struct WorkspaceLegacyDocV1 {
  pub doc_id: String,
  pub trashed: bool,
}

#[napi_derive::napi(object)]
pub struct WorkspaceLifecycleMigrationInputV1 {
  pub workspace_id: String,
  pub source_revision: String,
  pub root_status: String,
  pub docs: Vec<WorkspaceLegacyDocV1>,
}

fn source_revision(snapshot: &Option<CurrentDoc>, updates: &[CurrentDocUpdate]) -> String {
  let mut hash = Sha256::new();
  for (timestamp, bytes) in snapshot
    .iter()
    .map(|record| (record.updated_at, &record.blob))
    .chain(updates.iter().map(|record| (record.created_at, &record.blob)))
  {
    hash.update(timestamp.timestamp_micros().to_le_bytes());
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
  }
  hex::encode(hash.finalize())
}

pub(in crate::runtime) async fn completed(connection: &mut PgConnection, workspace_id: &str) -> RuntimeResult<bool> {
  sqlx::query_scalar(
    "SELECT EXISTS(SELECT 1 FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle' AND scope=$1 \
     AND status='completed')",
  )
  .bind(workspace_id)
  .fetch_one(connection)
  .await
  .map_err(|error| RuntimeError::database("load workspace lifecycle migration", error))
}

async fn workspace_lifecycle_status(
  pool: &sqlx::PgPool,
  workspace_id: &str,
) -> RuntimeResult<WorkspaceLifecycleStatusV1> {
  let (active, completed): (bool, bool) = sqlx::query_as(
    "SELECT EXISTS(SELECT 1 FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' \
     AND scope='global' AND status='active'), EXISTS(SELECT 1 FROM storage_reconciliation_checkpoints WHERE \
     kind='workspace_doc_lifecycle' AND scope=$1 AND status='completed')",
  )
  .bind(workspace_id)
  .fetch_one(pool)
  .await
  .map_err(|error| RuntimeError::database("load workspace lifecycle status", error))?;
  Ok(WorkspaceLifecycleStatusV1 { active, completed })
}

pub(in crate::runtime) async fn ensure_migration_active(connection: &mut PgConnection) -> RuntimeResult<()> {
  if !workspace_lifecycle_active_in(connection).await? {
    return Err(RuntimeError::invalid_state("workspace_lifecycle_not_active"));
  }
  Ok(())
}

#[napi_derive::napi]
impl BackendRuntime {
  #[napi]
  pub async fn get_workspace_lifecycle_active_v1(&self) -> Result<bool> {
    let mut connection = self
      .pool()
      .await?
      .acquire()
      .await
      .map_err(|error| RuntimeError::database("acquire workspace lifecycle connection", error))?;
    Ok(workspace_lifecycle_active_in(&mut connection).await?)
  }

  #[napi]
  pub async fn get_workspace_lifecycle_status_v1(&self, workspace_id: String) -> Result<WorkspaceLifecycleStatusV1> {
    let pool = self.pool().await?;
    Ok(workspace_lifecycle_status(&pool, &workspace_id).await?)
  }

  #[napi]
  pub async fn activate_workspace_lifecycle_v1(&self) -> Result<bool> {
    sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status,metadata,completed_at) \
       VALUES('workspace_doc_lifecycle_activation','global','active','{\"protocolVersion\":2}',clock_timestamp()) ON \
       CONFLICT(kind,scope) DO NOTHING",
    )
    .execute(&self.pool().await?)
    .await
    .map(|result| result.rows_affected() != 0)
    .map_err(|error| RuntimeError::database("activate workspace lifecycle migration", error).into())
  }

  #[napi]
  pub async fn list_workspace_lifecycle_migration_candidates_v1(
    &self,
    after_workspace_id: Option<String>,
  ) -> Result<Vec<String>> {
    sqlx::query_scalar(concat!(
      "SELECT id FROM workspaces workspace WHERE EXISTS(SELECT 1 FROM storage_reconciliation_checkpoints WHERE \
       kind='workspace_doc_lifecycle_activation' AND scope='global' AND status='active') AND NOT EXISTS(SELECT 1 FROM \
       storage_reconciliation_checkpoints checkpoint WHERE checkpoint.kind='workspace_doc_lifecycle' AND \
       checkpoint.scope=workspace.id AND checkpoint.status='completed') AND ($1::text IS NULL OR workspace.id > $1) \
       AND NOT EXISTS(SELECT 1 FROM storage_reconciliation_checkpoints q
         WHERE q.kind='legacy_root_quarantine' AND q.scope=workspace.id AND q.status='failed'
           AND q.metadata->>'errorCode'='lifecycle_resource_limit'
           AND q.metadata->'parserVersion'=to_jsonb($2::integer)
           AND q.metadata->>'rootRevision'=",
      root_revision_sql!("workspace.id"),
      ")
       ORDER BY workspace.id LIMIT 100",
    ))
    .bind(after_workspace_id)
    .bind(ROOT_PARSER_VERSION)
    .fetch_all(&self.pool().await?)
    .await
    .map_err(|error| RuntimeError::database("list workspace lifecycle migrations", error).into())
  }

  #[napi]
  pub async fn prepare_workspace_lifecycle_migration_v1(
    &self,
    workspace_id: String,
  ) -> Result<WorkspaceLifecycleMigrationSourceV1> {
    let pool = self.pool().await?;
    let status = workspace_lifecycle_status(&pool, &workspace_id).await?;
    if !status.active {
      return Err(RuntimeError::invalid_state("workspace_lifecycle_not_active").into());
    }
    if status.completed {
      return Ok(WorkspaceLifecycleMigrationSourceV1 {
        revision: String::new(),
        root_revision: None,
        bin: None,
        completed: true,
        root_status: "completed".into(),
      });
    }

    {
      let mut connection = pool
        .acquire()
        .await
        .map_err(|error| RuntimeError::database("acquire lifecycle quarantine read", error))?;
      let revision = root_revision(&mut connection, &workspace_id).await?;
      if quarantined_root(&mut connection, &workspace_id, &revision, QuarantineMode::Lifecycle)
        .await?
        .is_some()
      {
        return Ok(WorkspaceLifecycleMigrationSourceV1 {
          revision: String::new(),
          root_revision: Some(revision),
          bin: None,
          completed: false,
          root_status: "quarantined".into(),
        });
      }
    }
    let permit = crate::runtime::HEAVY_PARSE_SEMAPHORE
      .acquire()
      .await
      .expect("heavy parse semaphore stays open");
    let mut transaction = pool
      .begin()
      .await
      .map_err(|error| RuntimeError::database("begin workspace lifecycle source", error))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
      .execute(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("set lifecycle source snapshot", error))?;
    ensure_migration_active(&mut transaction).await?;
    let done = completed(&mut transaction, &workspace_id).await?;
    if done {
      transaction
        .commit()
        .await
        .map_err(|error| RuntimeError::database("commit completed lifecycle source", error))?;
      return Ok(WorkspaceLifecycleMigrationSourceV1 {
        revision: String::new(),
        root_revision: None,
        bin: None,
        completed: true,
        root_status: "completed".into(),
      });
    }

    let root_revision = root_revision(&mut transaction, &workspace_id).await?;
    if quarantined_root(
      &mut transaction,
      &workspace_id,
      &root_revision,
      QuarantineMode::Lifecycle,
    )
    .await?
    .is_some()
    {
      return Ok(WorkspaceLifecycleMigrationSourceV1 {
        revision: String::new(),
        root_revision: Some(root_revision),
        bin: None,
        completed: false,
        root_status: "quarantined".into(),
      });
    }
    let parts = crate::runtime::storage_runtime::load_current_doc_bounded_in(
      &mut transaction,
      &workspace_id,
      &workspace_id,
      crate::doc::WORKSPACE_LIFECYCLE_MIGRATION_READ_LIMITS.max_input_bytes as i64,
      affine_doc_loader::blob_refs::MAX_SOURCE_UPDATES,
    )
    .await;
    transaction
      .commit()
      .await
      .map_err(|error| RuntimeError::database("commit lifecycle source snapshot", error))?;
    let (revision, bin, root_status) = match parts {
      Ok((snapshot, updates)) => crate::blocking::spawn(permit, move || {
        let revision = source_revision(&snapshot, &updates);
        match merge_current_doc(snapshot, updates) {
          Ok(Some(doc)) => (revision, Some(doc.blob), "decoded"),
          Ok(None) => (revision, None, "absent"),
          Err(RuntimeError::CurrentDocLimit) => (revision, None, "resource_limit"),
          Err(_) => (revision, None, "invalid_binary"),
        }
      })
      .await
      .map_err(|error| RuntimeError::invalid_state(format!("merge lifecycle source failed: {error}")))?,
      Err(RuntimeError::CurrentDocLimit) => (String::new(), None, "resource_limit"),
      Err(error) => return Err(error.into()),
    };
    Ok(WorkspaceLifecycleMigrationSourceV1 {
      revision,
      root_revision: Some(root_revision),
      bin: bin.map(Into::into),
      completed: done,
      root_status: root_status.into(),
    })
  }

  #[napi]
  pub async fn migrate_workspace_lifecycle_v1(&self, input: WorkspaceLifecycleMigrationInputV1) -> Result<bool> {
    let pool = self.pool().await?;
    let mut transaction = pool
      .begin()
      .await
      .map_err(|error| RuntimeError::database("begin workspace lifecycle migration", error))?;
    loop {
      let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("storage-workspace:{}", input.workspace_id))
        .fetch_one(&mut *transaction)
        .await
        .map_err(|error| RuntimeError::database("lock workspace lifecycle migration", error))?;
      if locked {
        break;
      }
      tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    ensure_migration_active(&mut transaction).await?;
    lock_workspace_doc_update(&mut transaction, &input.workspace_id, &input.workspace_id).await?;
    let workspace = sqlx::query_scalar::<_, String>("SELECT id FROM workspaces WHERE id=$1 FOR KEY SHARE")
      .bind(&input.workspace_id)
      .fetch_optional(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("lock workspace lifecycle identity", error))?;
    if workspace.is_none() {
      return Ok(true);
    }

    if completed(&mut transaction, &input.workspace_id).await? {
      return Ok(true);
    }
    if input.root_status == "resource_limit" {
      let revision = root_revision(&mut transaction, &input.workspace_id).await?;
      if revision != input.source_revision {
        return Ok(false);
      }
      quarantine_root(
        &mut transaction,
        &input.workspace_id,
        &revision,
        "lifecycle_resource_limit",
      )
      .await?;
      transaction
        .commit()
        .await
        .map_err(|error| RuntimeError::database("commit lifecycle quarantine", error))?;
      return Ok(true);
    }
    let (snapshot, updates) = match crate::runtime::storage_runtime::load_current_doc_bounded_in(
      &mut transaction,
      &input.workspace_id,
      &input.workspace_id,
      crate::doc::WORKSPACE_LIFECYCLE_MIGRATION_READ_LIMITS.max_input_bytes as i64,
      affine_doc_loader::blob_refs::MAX_SOURCE_UPDATES,
    )
    .await
    {
      Ok(parts) => parts,
      Err(RuntimeError::CurrentDocLimit) => return Ok(false),
      Err(error) => return Err(error.into()),
    };
    if source_revision(&snapshot, &updates) != input.source_revision {
      return Ok(false);
    }
    let mut unique = BTreeMap::<String, Option<bool>>::new();
    for doc in input.docs {
      if is_ordinary_workspace_doc(&input.workspace_id, &doc.doc_id) {
        unique
          .entry(doc.doc_id)
          .and_modify(|state| *state = None)
          .or_insert(Some(doc.trashed));
      }
    }
    let (doc_ids, trashed): (Vec<_>, Vec<_>) = unique
      .into_iter()
      .filter_map(|(id, state)| state.map(|trash| (id, trash)))
      .unzip();
    sqlx::query(
      "INSERT INTO updates(workspace_id,guid,blob,created_at) SELECT \
       $1,input.doc_id,$3,date_trunc('milliseconds',clock_timestamp()) FROM unnest($2::text[]) input(doc_id) LEFT \
       JOIN workspace_pages page ON page.workspace_id=$1 AND page.page_id=input.doc_id WHERE page.lifecycle_state IS \
       DISTINCT FROM 'deleted' AND NOT EXISTS(SELECT 1 FROM snapshots WHERE workspace_id=$1 AND guid=input.doc_id) \
       AND NOT EXISTS(SELECT 1 FROM updates WHERE workspace_id=$1 AND guid=input.doc_id)",
    )
    .bind(&input.workspace_id)
    .bind(&doc_ids)
    .bind(&[0u8, 0][..])
    .execute(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("retain legacy document identities", error))?;
    sqlx::query(
      "INSERT INTO workspace_pages(workspace_id,page_id,lifecycle_state,lifecycle_changed_at) SELECT \
       $1,input.doc_id,'trashed',date_trunc('milliseconds',clock_timestamp()) FROM unnest($2::text[],$3::bool[]) \
       input(doc_id,trashed) WHERE input.trashed ON CONFLICT(workspace_id,page_id) DO UPDATE SET \
       lifecycle_state='trashed',lifecycle_changed_at=EXCLUDED.lifecycle_changed_at WHERE \
       workspace_pages.lifecycle_changed_at IS NULL AND workspace_pages.lifecycle_state IS DISTINCT FROM 'deleted'",
    )
    .bind(&input.workspace_id)
    .bind(&doc_ids)
    .bind(&trashed)
    .execute(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("migrate legacy document trash", error))?;
    sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status,metadata,completed_at) \
       VALUES('workspace_doc_lifecycle',$1,'completed',$2,clock_timestamp()) ON CONFLICT(kind,scope) DO UPDATE SET \
       status='completed',metadata=EXCLUDED.metadata,completed_at=EXCLUDED.completed_at",
    )
    .bind(&input.workspace_id)
    .bind(json!({"protocolVersion":2,"sourceRevision":input.source_revision,"rootStatus":input.root_status}))
    .execute(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("complete workspace lifecycle migration", error))?;
    if self.embedding_schema_ready()? {
      let active_ids = load_workspace_doc_states_in(&mut transaction, &input.workspace_id)
        .await?
        .into_iter()
        .filter(|doc| doc.lifecycle.is_none() && is_ordinary_workspace_doc(&input.workspace_id, &doc.doc_id))
        .map(|doc| doc.doc_id)
        .collect::<Vec<_>>();
      sqlx::query(
        "UPDATE embedding_sources SET deleted_at=clock_timestamp(),updated_at=clock_timestamp() WHERE workspace_id=$1 \
         AND source_kind='document' AND NOT(source_key=ANY($2))",
      )
      .bind(&input.workspace_id)
      .bind(&active_ids)
      .execute(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("retire inactive legacy document embeddings", error))?;
    }
    invalidate_workspace_inventory_in(&mut transaction, &input.workspace_id).await?;
    transaction
      .commit()
      .await
      .map_err(|error| RuntimeError::database("commit workspace lifecycle migration", error))?;
    self
      .publish_invalidation(InvalidationHintV1::WorkspaceInventoryChanged {
        workspace_id: input.workspace_id,
        doc_id: None,
      })
      .await;
    Ok(true)
  }

  #[napi]
  pub async fn get_workspace_state_v1(&self, workspace_id: String, actor_user_id: String) -> Result<Value> {
    let pool = self.pool().await?;
    let mut transaction = pool
      .begin()
      .await
      .map_err(|error| RuntimeError::database("begin workspace state", error))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
      .execute(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("set workspace state snapshot", error))?;
    let states = load_workspace_doc_states_in(&mut transaction, &workspace_id).await?;
    let candidates = states.iter().map(|doc| doc.doc_id.clone()).collect::<Vec<_>>();
    let authorizer =
      PermissionAuthorizer::with_telemetry(pool, self.config()?.deployment, self.permission_telemetry.clone());
    let readable = authorizer
      .authorize_workspace_sync_docs_in(&mut transaction, &workspace_id, &actor_user_id, &candidates)
      .await?;
    let mut docs = Vec::new();
    let mut clocks = serde_json::Map::new();
    for WorkspaceDocState {
      doc_id,
      timestamp,
      lifecycle,
      lifecycle_changed_at,
    } in states
    {
      if !readable.get(&doc_id).is_some_and(|decision| decision.allowed) {
        continue;
      }
      if is_ordinary_workspace_doc(&workspace_id, &doc_id) {
        docs.push(json!({"docId":doc_id,"timestamp":timestamp.timestamp_millis(),"lifecycle":lifecycle,"lifecycleChangedAt":lifecycle_changed_at.map(|timestamp|timestamp.timestamp_millis())}));
      } else {
        clocks.insert(doc_id, json!(timestamp.timestamp_millis()));
      }
    }
    transaction
      .commit()
      .await
      .map_err(|error| RuntimeError::database("commit workspace state", error))?;
    Ok(json!({"docs":docs,"clocks":clocks}))
  }
}

#[cfg(test)]
mod source_limit_tests {
  use super::*;
  use crate::runtime::{
    backend_runtime::{compact_doc, search::project_current_doc, tests::runtime_from_database_url},
    migrations::DATABASE_TEST_LOCK,
  };

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a freshly migrated PostgreSQL database"]
  async fn oversized_sources_are_rejected_before_loading() -> anyhow::Result<()> {
    let _guard = DATABASE_TEST_LOCK.lock().await;
    let runtime = runtime_from_database_url().await?.expect("configured test database");
    let pool = runtime.pool().await?;
    let workspace = format!("bounded-root-{}", uuid::Uuid::new_v4());
    let max_bytes = crate::doc::WORKSPACE_LIFECYCLE_MIGRATION_READ_LIMITS.max_input_bytes as i32;
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    runtime.activate_workspace_lifecycle_v1().await?;
    sqlx::query(
      "INSERT INTO snapshots(workspace_id,guid,updated_at,blob)
      VALUES($1,$1,to_timestamp(1),convert_to(repeat('x',$2),'UTF8'))",
    )
    .bind(&workspace)
    .bind(max_bytes + 1)
    .execute(&pool)
    .await?;
    assert!(
      matches!(project_current_doc(&pool, &workspace, &workspace, |_| Ok(())).await,
      Err(RuntimeError::SearchSourceInvalid(reason)) if reason == "document source exceeds size limit")
    );
    assert!(
      !runtime
        .migrate_workspace_lifecycle_v1(WorkspaceLifecycleMigrationInputV1 {
          workspace_id: workspace.clone(),
          source_revision: "previous-revision".into(),
          root_status: "decoded".into(),
          docs: Vec::new(),
        })
        .await?
    );
    assert!(matches!(
      compact_doc(pool.clone(), &workspace, &workspace, 1, 0, 0, false).await,
      Err(RuntimeError::CurrentDocLimit)
    ));

    sqlx::query("UPDATE snapshots SET blob=decode('0000','hex') WHERE workspace_id=$1 AND guid=$1")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    sqlx::query(
      "INSERT INTO updates(workspace_id,guid,created_at,blob)
      VALUES($1,$1,to_timestamp(2),convert_to(repeat('x',$2),'UTF8'))",
    )
    .bind(&workspace)
    .bind(max_bytes - 1)
    .execute(&pool)
    .await?;
    assert!(matches!(
      compact_doc(pool.clone(), &workspace, &workspace, 1, 0, 0, false).await,
      Err(RuntimeError::CurrentDocLimit)
    ));
    assert_eq!(
      sqlx::query_scalar::<_, i64>("SELECT count(*) FROM updates WHERE workspace_id=$1")
        .bind(&workspace)
        .fetch_one(&pool)
        .await?,
      1
    );

    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await?;
    for table in ["updates", "snapshots"] {
      sqlx::query(&format!("DELETE FROM {table} WHERE workspace_id=$1"))
        .bind(&workspace)
        .execute(&pool)
        .await?;
    }
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    Ok(())
  }
}
