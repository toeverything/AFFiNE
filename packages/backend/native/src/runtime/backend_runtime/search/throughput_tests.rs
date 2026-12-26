use std::sync::{
  Arc,
  atomic::{AtomicUsize, Ordering},
};

use anyhow::Result;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
  io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
  net::{TcpListener, TcpStream},
  task::JoinHandle,
};
use uuid::Uuid;

use super::{
  DOCUMENT_PROJECTION_FAILED, RuntimeSearchRequest, SEARCH_TEST_LOCK, SearchRuntime, SearchTable, config_hash,
  projection::truncate_keyword,
  provider::SearchProvider,
  types::{RuntimeSearchQuery, SearchOptions},
};
use crate::runtime::{Deployment, RuntimeError, SearchRuntimeConfig, migrations::migrate_all_tables};

fn doc_query(term: &str) -> RuntimeSearchRequest {
  RuntimeSearchRequest {
    table: SearchTable::Doc,
    queries: vec![RuntimeSearchQuery {
      query_type: "match".into(),
      field: Some("title".into()),
      match_value: Some(term.into()),
      query: None,
      queries: None,
      occur: None,
      boost: None,
    }],
    root_query: 0,
    options: SearchOptions {
      fields: vec!["docId".into(), "title".into()],
      highlights: vec![],
      pagination: Default::default(),
    },
  }
}

fn make_doc_blob(doc_id: &str, title: &str, body: &str) -> Vec<u8> {
  affine_doc_loader::build_full_doc(title, body, doc_id).unwrap()
}

fn make_root_blob(doc_ids: &[&str]) -> Vec<u8> {
  let mut root = y_octo::Doc::new();
  for doc_id in doc_ids {
    let previous = root.encode_update_v1().unwrap();
    let update = affine_doc_loader::add_doc_to_root_doc(previous, doc_id, None).unwrap();
    root.apply_update_from_binary_v1(&update).unwrap();
  }
  root.encode_update_v1().unwrap()
}

async fn setup_workspace_with_user(pool: &PgPool, workspace_id: &str, user_id: &str, role: &str) -> Result<()> {
  sqlx::query("INSERT INTO workspaces(id) VALUES($1) ON CONFLICT DO NOTHING")
    .bind(workspace_id)
    .execute(pool)
    .await?;
  sqlx::query(
    "INSERT INTO users(id,name,email,registered,email_verified,disabled) VALUES($1,$1,$2,true,now(),false) ON \
     CONFLICT DO NOTHING",
  )
  .bind(user_id)
  .bind(format!("{user_id}@example.com"))
  .execute(pool)
  .await?;
  sqlx::query("INSERT INTO workspace_members(workspace_id,user_id,role,state) VALUES($1,$2,$3,'active')")
    .bind(workspace_id)
    .bind(user_id)
    .bind(role)
    .execute(pool)
    .await?;
  Ok(())
}

async fn put_legacy_doc(pool: &PgPool, workspace_id: &str, doc_id: &str, title: &str, body: &str) -> Result<()> {
  let existing_root: Option<Vec<u8>> =
    sqlx::query_scalar("SELECT blob FROM snapshots WHERE workspace_id=$1 AND guid=$1")
      .bind(workspace_id)
      .fetch_optional(pool)
      .await?;
  let mut root = y_octo::Doc::new();
  let previous = existing_root.unwrap_or_default();
  if !previous.is_empty() {
    root.apply_update_from_binary_v1(&previous)?;
  }
  let update = affine_doc_loader::add_doc_to_root_doc(previous, doc_id, None)?;
  root.apply_update_from_binary_v1(&update)?;
  let blob = make_doc_blob(doc_id, title, body);
  sqlx::query(
    "INSERT INTO snapshots(workspace_id,guid,blob,updated_at) \
     VALUES($1,$1,$2,clock_timestamp()),($1,$3,$4,clock_timestamp()) ON CONFLICT (workspace_id,guid) DO UPDATE SET \
     blob=EXCLUDED.blob,updated_at=clock_timestamp()",
  )
  .bind(workspace_id)
  .bind(root.encode_update_v1()?)
  .bind(doc_id)
  .bind(blob)
  .execute(pool)
  .await?;
  Ok(())
}

#[test]
fn truncate_keyword_respects_utf8_boundaries_and_32kb_limit() {
  let ascii = "a".repeat(40_000);
  let truncated = truncate_keyword(&ascii);
  assert_eq!(truncated.len(), 32_000);

  let multi = "中".repeat(15_000); // 45,000 bytes (3 bytes/char)
  let truncated_multi = truncate_keyword(&multi);
  assert!(truncated_multi.len() <= 32_000);
  assert_eq!(truncated_multi.len() % 3, 0);
  assert!(std::str::from_utf8(truncated_multi.as_bytes()).is_ok());
}

#[tokio::test]
async fn building_early_read_boost_blue_green_and_revocation_guard() -> Result<()> {
  let _guard = SEARCH_TEST_LOCK.lock().await;
  let Ok(database_url) = std::env::var("DATABASE_URL") else {
    return Ok(());
  };
  let pool = PgPool::connect(&database_url).await?;
  migrate_all_tables(&pool).await?;
  sqlx::query("DELETE FROM search_projection.generations")
    .execute(&pool)
    .await?;

  let suffix = Uuid::new_v4().simple().to_string();
  let ws_cold = format!("early-cold-{suffix}");
  let ws_hot = format!("early-hot-{suffix}");
  let user_id = format!("early-owner-{suffix}");
  let member_id = format!("early-member-{suffix}");
  setup_workspace_with_user(&pool, &ws_cold, &user_id, "owner").await?;
  setup_workspace_with_user(&pool, &ws_hot, &user_id, "owner").await?;
  setup_workspace_with_user(&pool, &ws_hot, &member_id, "member").await?;
  sqlx::query("INSERT INTO workspace_access_policies(workspace_id) VALUES($1) ON CONFLICT DO NOTHING")
    .bind(&ws_hot)
    .execute(&pool)
    .await?;
  sqlx::query(
    "INSERT INTO entitlements(id,target_type,target_id,source,plan,status,validated_at) \
     VALUES($1,'workspace',$2,'admin_grant','team','active',now())",
  )
  .bind(format!("ent-{suffix}"))
  .bind(&ws_hot)
  .execute(&pool)
  .await?;
  sqlx::query(
    "INSERT INTO doc_access_policies(workspace_id,doc_id,visibility,member_default_role) \
     VALUES($1,'doc-hot','private','none')",
  )
  .bind(&ws_hot)
  .execute(&pool)
  .await?;
  sqlx::query(
    "INSERT INTO doc_grants(workspace_id,doc_id,principal_type,principal_id,role) \
     VALUES($1,'doc-hot','user',$2,'reader')",
  )
  .bind(&ws_hot)
  .bind(&member_id)
  .execute(&pool)
  .await?;
  put_legacy_doc(&pool, &ws_cold, "doc-cold", "ColdNeedle", "Cold content").await?;
  put_legacy_doc(&pool, &ws_hot, "doc-hot", "HotNeedle", "Hot content").await?;

  let config = SearchRuntimeConfig::default();
  let runtime = SearchRuntime::new(pool.clone(), config.clone(), Deployment::Cloud)?;
  let gen_id = Uuid::new_v4();
  let high_water: i32 = sqlx::query_scalar("SELECT COALESCE(MAX(sid),0) FROM workspaces")
    .fetch_one(&pool)
    .await?;
  sqlx::query(
    r#"INSERT INTO search_projection.generations(
         id,provider,state,config_hash,schema_version,manifest,scan_high_water_sid,scan_cursor_sid
       ) VALUES($1,'embedded','building',$2,1,'{"doc":"doc","block":"block"}',$3,$3)"#,
  )
  .bind(gen_id)
  .bind(config_hash(&config))
  .bind(high_water)
  .execute(&pool)
  .await?;
  runtime.embedded.prepare_generation(gen_id).await;
  sqlx::query(
    r#"INSERT INTO search_projection.workspace_states(generation_id,workspace_id,covered,pending_scope)
       SELECT $1, id, true, 'none' FROM workspaces WHERE id <> ALL($2)
       ON CONFLICT (generation_id, workspace_id) DO UPDATE SET covered=true, pending_scope='none'"#,
  )
  .bind(gen_id)
  .bind([&ws_cold, &ws_hot])
  .execute(&pool)
  .await?;
  sqlx::query(
    r#"INSERT INTO search_projection.workspace_states(generation_id,workspace_id,available_at)
       VALUES($1,$2,now()-interval '2 hours'),($1,$3,now()-interval '1 hour')
       ON CONFLICT (generation_id, workspace_id) DO UPDATE SET available_at=EXCLUDED.available_at"#,
  )
  .bind(gen_id)
  .bind(&ws_cold)
  .bind(&ws_hot)
  .execute(&pool)
  .await?;

  // 1. Before covered: querying ws_hot returns SearchIndexNotReady and boosts
  //    it into P0.
  assert!(matches!(
    runtime
      .search_authorized(&user_id, &ws_hot, doc_query("HotNeedle"))
      .await,
    Err(RuntimeError::SearchIndexNotReady)
  ));
  let boosted: bool = sqlx::query_scalar(
    "SELECT available_at < '1970-01-02 00:00:00+00'::timestamptz FROM search_projection.workspace_states WHERE \
     generation_id=$1 AND workspace_id=$2",
  )
  .bind(gen_id)
  .bind(&ws_hot)
  .fetch_one(&pool)
  .await?;
  assert!(boosted, "on-demand search should boost uncovered workspace to P0");

  // 2. Reconcile 1 workspace -> picks boosted ws_hot ahead of older ws_cold,
  //    completes in 1 claim!
  assert_eq!(runtime.reconcile_pending(1).await?, 1);
  let state: String = sqlx::query_scalar("SELECT state FROM search_projection.generations WHERE id=$1")
    .bind(gen_id)
    .fetch_one(&pool)
    .await?;
  assert_eq!(
    state, "building",
    "generation must stay building while ws_cold is uncovered"
  );

  // 3. Early read while `building`: ws_hot is searchable by owner & granted
  //    member, ws_cold still NotReady!
  let owner_hits = runtime
    .search_authorized(&user_id, &ws_hot, doc_query("HotNeedle"))
    .await?;
  assert_eq!(owner_hits["total"], 1);
  let member_hits = runtime
    .search_authorized(&member_id, &ws_hot, doc_query("HotNeedle"))
    .await?;
  assert_eq!(member_hits["total"], 1);
  assert!(matches!(
    runtime
      .search_authorized(&user_id, &ws_cold, doc_query("ColdNeedle"))
      .await,
    Err(RuntimeError::SearchIndexNotReady)
  ));

  // 4. Revoke member grant -> TOCTOU guard blocks immediately with
  //    SearchPermissionSyncing, and after reconcile returns 0 hits (zero
  //    unauthorized reads).
  sqlx::query("DELETE FROM doc_grants WHERE workspace_id=$1 AND doc_id='doc-hot' AND principal_id=$2")
    .bind(&ws_hot)
    .bind(&member_id)
    .execute(&pool)
    .await?;
  assert!(matches!(
    runtime
      .search_authorized(&member_id, &ws_hot, doc_query("HotNeedle"))
      .await,
    Err(RuntimeError::SearchPermissionSyncing)
  ));
  assert!(
    !runtime.query_snapshot_is_current(&ws_hot, gen_id, 1).await?,
    "stale permission snapshot must be rejected"
  );
  // Reconcile syncs the revoked permission (P0 priority over cold backfill!).
  assert_eq!(runtime.reconcile_pending(1).await?, 1);
  let revoked_hits = runtime
    .search_authorized(&member_id, &ws_hot, doc_query("HotNeedle"))
    .await?;
  assert_eq!(revoked_hits["total"], 0);

  // 5. Natural promotion + blue-green isolation: reconcile remaining ws_cold so
  //    gen_id promotes to `active`, then create a new `building` generation
  //    where ws_hot is covered while marking ws_hot uncovered in `active`.
  //    Queries MUST serve strictly from `active`, never falling back to
  //    `building`.
  assert_eq!(runtime.reconcile_pending(1).await?, 1);
  let promoted_state: String = sqlx::query_scalar("SELECT state FROM search_projection.generations WHERE id=$1")
    .bind(gen_id)
    .fetch_one(&pool)
    .await?;
  assert_eq!(
    promoted_state, "active",
    "generation should promote once all workspaces are covered"
  );

  let building_gen_id = Uuid::new_v4();
  sqlx::query(
    r#"INSERT INTO search_projection.generations(
         id,provider,state,config_hash,schema_version,manifest,scan_high_water_sid,scan_cursor_sid
       ) VALUES($1,'embedded','building',$2,1,'{"doc":"doc","block":"block"}',$3,$3)"#,
  )
  .bind(building_gen_id)
  .bind(config_hash(&config))
  .bind(high_water)
  .execute(&pool)
  .await?;
  runtime.embedded.prepare_generation(building_gen_id).await;
  sqlx::query(
    "INSERT INTO search_projection.workspace_states(generation_id,workspace_id,covered,pending_scope) \
     VALUES($1,$2,true,'none')",
  )
  .bind(building_gen_id)
  .bind(&ws_hot)
  .execute(&pool)
  .await?;
  sqlx::query("UPDATE search_projection.workspace_states SET covered=false WHERE generation_id=$1 AND workspace_id=$2")
    .bind(gen_id)
    .bind(&ws_hot)
    .execute(&pool)
    .await?;

  let (resolved, is_building) = runtime.queryable_generation().await?;
  assert_eq!(resolved.id, gen_id);
  assert!(!is_building);
  assert!(
    matches!(
      runtime
        .search_authorized(&user_id, &ws_hot, doc_query("HotNeedle"))
        .await,
      Err(RuntimeError::SearchIndexNotReady)
    ),
    "with active generation present, query must not fall back to building generation"
  );
  sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
    .bind(building_gen_id)
    .execute(&pool)
    .await?;

  // 6. Clean up remaining test fixtures.
  sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
    .bind(gen_id)
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM workspaces WHERE id=ANY($1)")
    .bind([&ws_cold, &ws_hot])
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM users WHERE id=ANY($1)")
    .bind([&user_id, &member_id])
    .execute(&pool)
    .await?;
  Ok(())
}

#[tokio::test]
async fn complete_workspace_refuses_covered_when_unpublished_docs_remain() -> Result<()> {
  let _guard = SEARCH_TEST_LOCK.lock().await;
  let Ok(database_url) = std::env::var("DATABASE_URL") else {
    return Ok(());
  };
  let pool = PgPool::connect(&database_url).await?;
  migrate_all_tables(&pool).await?;
  sqlx::query("DELETE FROM search_projection.generations")
    .execute(&pool)
    .await?;
  let suffix = Uuid::new_v4().simple().to_string();
  let ws_id = format!("complete-guard-{suffix}");
  let gen_id = Uuid::new_v4();
  sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
    .bind(&ws_id)
    .execute(&pool)
    .await?;
  sqlx::query(
    r#"INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version,manifest)
       VALUES($1,'embedded','building',$2,1,'{"doc":"doc","block":"block"}')"#,
  )
  .bind(gen_id)
  .bind(config_hash(&SearchRuntimeConfig::default()))
  .execute(&pool)
  .await?;
  sqlx::query(
    r#"INSERT INTO search_projection.workspace_states(
         generation_id,workspace_id,target_root_revision,required_permission_version,claim_fence,covered,pending_scope
       ) VALUES($1,$2,5,1,42,false,'workspace')"#,
  )
  .bind(gen_id)
  .bind(&ws_id)
  .execute(&pool)
  .await?;
  sqlx::query(
    r#"INSERT INTO search_projection.document_states(
         generation_id,workspace_id,doc_id,target_source_version,target_source_exists,
         published_source_version,published_source_exists,last_error
       ) VALUES($1,$2,'pending-doc',2,true,0,false,NULL)"#,
  )
  .bind(gen_id)
  .bind(&ws_id)
  .execute(&pool)
  .await?;

  super::worker::complete_workspaces_batch(&pool, gen_id, &[(ws_id.clone(), 5, 1, 42)]).await?;
  let (covered, pending_scope): (bool, String) = sqlx::query_as(
    "SELECT covered, pending_scope FROM search_projection.workspace_states WHERE generation_id=$1 AND workspace_id=$2",
  )
  .bind(gen_id)
  .bind(&ws_id)
  .fetch_one(&pool)
  .await?;
  assert!(
    !covered,
    "workspace with pending document_states must NOT become covered=true"
  );
  assert_eq!(pending_scope, "workspace");

  sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
    .bind(gen_id)
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM workspaces WHERE id=$1")
    .bind(&ws_id)
    .execute(&pool)
    .await?;
  Ok(())
}

#[tokio::test]
async fn dirty_data_self_heal_stuck_checkpoints_and_future_snapshot_wakeup() -> Result<()> {
  let _guard = SEARCH_TEST_LOCK.lock().await;
  let Ok(database_url) = std::env::var("DATABASE_URL") else {
    return Ok(());
  };
  let pool = PgPool::connect(&database_url).await?;
  migrate_all_tables(&pool).await?;
  sqlx::query("DELETE FROM search_projection.generations")
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM storage_reconciliation_checkpoints WHERE kind='search_projection_failed_self_heal'")
    .execute(&pool)
    .await?;

  let suffix = Uuid::new_v4().simple().to_string();
  let user_id = format!("dirty-owner-{suffix}");
  let ws_dirty = format!("dirty-ws-{suffix}");
  let ws_stuck_source = format!("stuck-source-{suffix}");
  let ws_stuck_stale = format!("stuck-stale-{suffix}");
  let ws_crashed = format!("crashed-lease-{suffix}");

  for ws in [&ws_dirty, &ws_stuck_source, &ws_stuck_stale, &ws_crashed] {
    setup_workspace_with_user(&pool, ws, &user_id, "owner").await?;
  }

  // ws_dirty contains:
  // - healthy doc
  // - ghost doc (in root meta.pages, NO snapshots/updates!)
  // - empty doc ([0, 0])
  // - view-only doc (no blocks map)
  // - genuinely corrupt Yjs doc ([0xff])
  // - system doc (userdata$...)
  let root_dirty = make_root_blob(&["doc-ok", "doc-ghost", "doc-empty", "doc-no-blocks", "doc-corrupt"]);
  let view_only = y_octo::Doc::new();
  view_only
    .get_or_create_map("view")
    .unwrap()
    .insert("mode".into(), y_octo::Any::String("page".into()))
    .unwrap();
  sqlx::query(
    r#"INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES
       ($1,$1,$2,now()),
       ($1,'doc-ok',$3,now()),
       ($1,'doc-empty',$4,now()),
       ($1,'doc-no-blocks',$5,now()),
       ($1,'doc-corrupt',$6,now()),
       ($1,$7,$3,now())"#,
  )
  .bind(&ws_dirty)
  .bind(root_dirty)
  .bind(make_doc_blob("doc-ok", "HealthyTitle", "Healthy body"))
  .bind(vec![0u8, 0u8])
  .bind(view_only.encode_update_v1().unwrap())
  .bind(vec![0xffu8])
  .bind(format!("userdata$user${ws_dirty}$settings"))
  .execute(&pool)
  .await?;

  put_legacy_doc(&pool, &ws_stuck_source, "src-doc", "SourceDoc", "body").await?;
  put_legacy_doc(&pool, &ws_stuck_stale, "stale-doc", "StaleDoc", "body").await?;
  put_legacy_doc(&pool, &ws_crashed, "crash-doc", "CrashDoc", "body").await?;

  let config = SearchRuntimeConfig::default();
  let runtime = SearchRuntime::new(pool.clone(), config.clone(), Deployment::Cloud)?;
  let gen_id = Uuid::new_v4();
  let high_water: i32 = sqlx::query_scalar("SELECT COALESCE(MAX(sid),0) FROM workspaces")
    .fetch_one(&pool)
    .await?;
  sqlx::query(
    r#"INSERT INTO search_projection.generations(
         id,provider,state,config_hash,schema_version,manifest,scan_high_water_sid,scan_cursor_sid
       ) VALUES($1,'embedded','building',$2,1,'{"doc":"doc","block":"block"}',$3,$3)"#,
  )
  .bind(gen_id)
  .bind(config_hash(&config))
  .bind(high_water)
  .execute(&pool)
  .await?;
  runtime.embedded.prepare_generation(gen_id).await;

  // Seed all existing workspaces so promotion can succeed cleanly.
  sqlx::query(
    r#"INSERT INTO search_projection.workspace_states(generation_id,workspace_id,covered,pending_scope)
       SELECT $1, id, true, 'none' FROM workspaces WHERE id <> ALL($2)
       ON CONFLICT DO NOTHING"#,
  )
  .bind(gen_id)
  .bind([&ws_dirty, &ws_stuck_source, &ws_stuck_stale, &ws_crashed])
  .execute(&pool)
  .await?;

  sqlx::query(
    r#"INSERT INTO search_projection.workspace_states(
         generation_id,workspace_id,covered,pending_scope,progress,lease_owner,lease_expires_at
       ) VALUES
       ($1,$2,false,'workspace',NULL,NULL,NULL),
       ($1,$3,false,'workspace','{"version":1,"captured_root_revision":1,"captured_permission_version":1,"kind":"source","after_doc_id":null}'::jsonb,NULL,NULL),
       ($1,$4,false,'workspace','{"version":1,"captured_root_revision":1,"captured_permission_version":1,"kind":"stale","table":"doc","cursor":null}'::jsonb,NULL,NULL),
       ($1,$5,false,'workspace',NULL,'crashed-worker',now()-interval '2 minutes')"#,
  )
  .bind(gen_id)
  .bind(&ws_dirty)
  .bind(&ws_stuck_source)
  .bind(&ws_stuck_stale)
  .bind(&ws_crashed)
  .execute(&pool)
  .await?;

  // Pre-seed old beta.10 false-positive `search_document_projection_failed`
  // rows to test one-time self-heal!
  sqlx::query(
    r#"INSERT INTO search_projection.document_states(
         generation_id,workspace_id,doc_id,target_source_version,target_source_exists,last_error,available_at
       ) VALUES
       ($1,$2,'doc-ghost',1,true,$3,'infinity'::timestamptz),
       ($1,$2,'doc-empty',1,true,$3,'infinity'::timestamptz),
       ($1,$2,'doc-corrupt',1,true,$3,'infinity'::timestamptz)"#,
  )
  .bind(gen_id)
  .bind(&ws_dirty)
  .bind(DOCUMENT_PROJECTION_FAILED)
  .execute(&pool)
  .await?;

  for _ in 0..8 {
    let n = runtime.reconcile_pending(50).await?;
    let state: String = sqlx::query_scalar("SELECT state FROM search_projection.generations WHERE id=$1")
      .bind(gen_id)
      .fetch_one(&pool)
      .await?;
    if state == "active" && n == 0 {
      break;
    }
  }

  // Verify generation promoted naturally to active and all 4 workspaces are
  // covered!
  let gen_state: String = sqlx::query_scalar("SELECT state FROM search_projection.generations WHERE id=$1")
    .bind(gen_id)
    .fetch_one(&pool)
    .await?;
  assert_eq!(gen_state, "active");

  let covered_count: i64 = sqlx::query_scalar(
    "SELECT count(*) FROM search_projection.workspace_states WHERE generation_id=$1 AND workspace_id=ANY($2) AND \
     covered=true",
  )
  .bind(gen_id)
  .bind([&ws_dirty, &ws_stuck_source, &ws_stuck_stale, &ws_crashed])
  .fetch_one(&pool)
  .await?;
  assert_eq!(covered_count, 4);

  // Verify doc-ghost was deleted (not failed!), doc-empty & doc-no-blocks
  // succeeded (last_error IS NULL), and ONLY doc-corrupt stayed permanently
  // failed.
  let failed_docs: Vec<String> = sqlx::query_scalar(
    "SELECT doc_id FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2 AND last_error \
     IS NOT NULL ORDER BY doc_id",
  )
  .bind(gen_id)
  .bind(&ws_dirty)
  .fetch_all(&pool)
  .await?;
  assert_eq!(failed_docs, vec!["doc-corrupt".to_string()]);

  let ghost_row_exists: bool = sqlx::query_scalar(
    "SELECT EXISTS(SELECT 1 FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2 AND \
     doc_id='doc-ghost')",
  )
  .bind(gen_id)
  .bind(&ws_dirty)
  .fetch_one(&pool)
  .await?;
  assert!(
    !ghost_row_exists,
    "ghost doc without source row should be deleted so future snapshots insert cleanly"
  );

  // Verify observability counters recorded the breakdown.
  let status = runtime.status().await?;
  assert!(status["metrics"]["documentsEmptyProjected"].as_u64().unwrap() >= 2);
  assert!(
    status["metrics"]["failureBreakdown"]["invalid_yjs_binary"]
      .as_u64()
      .unwrap()
      >= 1
  );

  // Verify future snapshot upload for previously ghost `doc-ghost` wakes up via
  // trigger and becomes searchable!
  sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,'doc-ghost',$2,clock_timestamp())")
    .bind(&ws_dirty)
    .bind(make_doc_blob("doc-ghost", "GhostResurrected", "Now has real content"))
    .execute(&pool)
    .await?;
  runtime.reconcile_pending(50).await?;
  let resurrected = runtime
    .search_authorized(&user_id, &ws_dirty, doc_query("GhostResurrected"))
    .await?;
  assert_eq!(resurrected["total"], 1);

  // Verify one-time self-heal does NOT loop doc-corrupt on a new runtime
  // instance.
  let runtime2 = SearchRuntime::new(pool.clone(), config, Deployment::Cloud)?;
  runtime2.embedded.prepare_generation(gen_id).await;
  let corrupt_attempts_before: i32 = sqlx::query_scalar(
    "SELECT attempt_count FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2 AND \
     doc_id='doc-corrupt'",
  )
  .bind(gen_id)
  .bind(&ws_dirty)
  .fetch_one(&pool)
  .await?;
  runtime2.reconcile_pending(50).await?;
  let corrupt_attempts_after: i32 = sqlx::query_scalar(
    "SELECT attempt_count FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2 AND \
     doc_id='doc-corrupt'",
  )
  .bind(gen_id)
  .bind(&ws_dirty)
  .fetch_one(&pool)
  .await?;
  assert_eq!(corrupt_attempts_before, corrupt_attempts_after);

  // Clean up.
  sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
    .bind(gen_id)
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM storage_reconciliation_checkpoints WHERE kind='search_projection_failed_self_heal'")
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM workspaces WHERE id=ANY($1)")
    .bind([&ws_dirty, &ws_stuck_source, &ws_stuck_stale, &ws_crashed])
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM users WHERE id=$1")
    .bind(&user_id)
    .execute(&pool)
    .await?;
  Ok(())
}

/// Starts a lightweight mock Elasticsearch `_bulk` server to deterministically
/// test:
/// - HTTP 413 recursive binary split along document boundaries
/// - Per-item mixed success + permanent 400 + retryable 429 isolation
/// - Every `_bulk` request includes `refresh=wait_for` (and zero explicit
///   `_refresh` calls)
async fn start_mock_es_bulk_server(
  max_body_bytes: usize,
) -> Result<(
  String,
  Arc<AtomicUsize>,
  Arc<tokio::sync::Mutex<Vec<String>>>,
  JoinHandle<()>,
)> {
  let listener = TcpListener::bind("127.0.0.1:0").await?;
  let endpoint = format!("http://{}", listener.local_addr()?);
  let calls = Arc::new(AtomicUsize::new(0));
  let request_lines = Arc::new(tokio::sync::Mutex::new(Vec::new()));
  let calls_clone = calls.clone();
  let lines_clone = request_lines.clone();
  let handle = tokio::spawn(async move {
    loop {
      let Ok((stream, _)) = listener.accept().await else {
        break;
      };
      let calls = calls_clone.clone();
      let req_lines = lines_clone.clone();
      tokio::spawn(async move {
        let _ = handle_mock_es_connection(stream, max_body_bytes, calls, req_lines).await;
      });
    }
  });
  Ok((endpoint, calls, request_lines, handle))
}

async fn handle_mock_es_connection(
  mut stream: TcpStream,
  max_body_bytes: usize,
  calls: Arc<AtomicUsize>,
  request_lines: Arc<tokio::sync::Mutex<Vec<String>>>,
) -> Result<()> {
  let mut reader = BufReader::new(&mut stream);
  let mut request_line = String::new();
  if reader.read_line(&mut request_line).await? == 0 {
    return Ok(());
  }
  request_lines.lock().await.push(request_line.trim().to_string());
  let mut content_length = 0usize;
  loop {
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    if line == "\r\n" || line.is_empty() {
      break;
    }
    if let Some((k, v)) = line.split_once(':')
      && k.eq_ignore_ascii_case("content-length")
    {
      content_length = v.trim().parse().unwrap_or(0);
    }
  }
  let mut body = vec![0u8; content_length];
  reader.read_exact(&mut body).await?;
  calls.fetch_add(1, Ordering::Relaxed);

  if request_line.contains("/_refresh") {
    let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
    stream.write_all(resp.as_bytes()).await?;
    return Ok(());
  }

  if body.len() > max_body_bytes {
    let resp = "HTTP/1.1 413 Payload Too Large\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: \
                close\r\n\r\n{}";
    stream.write_all(resp.as_bytes()).await?;
    return Ok(());
  }

  let text = String::from_utf8_lossy(&body);
  let lines: Vec<&str> = text.lines().collect();
  let mut items = Vec::new();
  let mut has_errors = false;
  for pair in lines.chunks_exact(2) {
    let doc: Value = serde_json::from_str(pair[1]).unwrap_or_default();
    let doc_id = doc.get("doc_id").and_then(Value::as_str).unwrap_or("");
    if doc_id == "doc-bad-400" {
      has_errors = true;
      items.push(json!({"index":{"status":400,"error":{"type":"mapper_parsing_exception","reason":"bad field"}}}));
    } else if doc_id == "doc-retry-429" {
      has_errors = true;
      items.push(json!({"index":{"status":429,"error":{"type":"es_rejected_execution_exception","reason":"busy"}}}));
    } else {
      items.push(json!({"index":{"status":200}}));
    }
  }
  let payload = serde_json::to_vec(&json!({"errors": has_errors, "items": items}))?;
  let header = format!(
    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
    payload.len()
  );
  stream.write_all(header.as_bytes()).await?;
  stream.write_all(&payload).await?;
  Ok(())
}

#[tokio::test]
async fn remote_bulk_413_binary_split_and_partial_item_isolation() -> Result<()> {
  // Choose a tight max_body_bytes so 4 docs together trigger 413, while 1-2
  // docs succeed, and 1 genuinely huge doc still triggers 413 alone -> marked
  // permanent provider_payload_too_large.
  let (endpoint, calls, request_lines, handle) = start_mock_es_bulk_server(900).await?;
  let config = SearchRuntimeConfig {
    enabled: true,
    provider: "elasticsearch".into(),
    endpoint,
    ..Default::default()
  };
  let provider = SearchProvider::new(&config)?;
  let make_change = |doc_id: &str, title: String| -> super::SearchChange {
    let external_id = super::projection_external_id(SearchTable::Doc, "gen-1", "ws-1", doc_id, None, 1, 1).unwrap();
    super::SearchChange {
      table: SearchTable::Doc,
      external_id,
      workspace_id: "ws-1".into(),
      doc_id: doc_id.into(),
      source_version: 1,
      permission_version: 1,
      payload: json!({
        "generation_id": "gen-1",
        "workspace_id": "ws-1",
        "doc_id": doc_id,
        "source_version": 1,
        "permission_version": 1,
        "title": title,
      }),
    }
  };

  let changes = vec![
    make_change("doc-ok-1", "a".repeat(120)),
    make_change("doc-ok-2", "b".repeat(120)),
    make_change("doc-bad-400", "c".repeat(120)),
    make_change("doc-retry-429", "d".repeat(120)),
    make_change("doc-huge-413", "z".repeat(1200)),
  ];
  let result = provider.apply_multi("idx_doc", "idx_block", &changes).await?;
  handle.abort();

  assert!(result.bulk_413_splits > 0, "expected 413 binary splits");
  assert!(calls.load(Ordering::Relaxed) >= 3);
  let recorded = request_lines.lock().await;
  assert!(!recorded.is_empty());
  assert!(
    recorded.iter().all(|line| line.contains("/_bulk?refresh=wait_for")),
    "every ES bulk chunk and split sub-chunk must pass refresh=wait_for: {recorded:?}"
  );
  assert!(result.succeeded.contains(&("ws-1".into(), "doc-ok-1".into())));
  assert!(result.succeeded.contains(&("ws-1".into(), "doc-ok-2".into())));
  assert_eq!(
    result
      .permanent_failures
      .get(&("ws-1".into(), "doc-bad-400".into()))
      .map(|(code, _)| code.as_str()),
    Some("provider_rejected_400")
  );
  assert_eq!(
    result
      .permanent_failures
      .get(&("ws-1".into(), "doc-huge-413".into()))
      .map(|(code, _)| code.as_str()),
    Some("provider_payload_too_large")
  );
  assert!(
    result
      .retryable_failures
      .contains(&("ws-1".into(), "doc-retry-429".into()))
  );
  assert!(!result.provider_unavailable);
  Ok(())
}

/// Starts a configurable mock bulk server that succeeds on the first
/// `fail_on_call - 1` requests and returns `fail_status` on `fail_on_call`
/// onwards.
async fn start_mock_chunk_failure_server(
  is_manticore: bool,
  fail_on_call: usize,
  fail_status: &'static str,
  mixed_block: bool,
) -> Result<(
  String,
  Arc<AtomicUsize>,
  Arc<tokio::sync::Mutex<Vec<String>>>,
  JoinHandle<()>,
)> {
  let listener = TcpListener::bind("127.0.0.1:0").await?;
  let endpoint = format!("http://{}", listener.local_addr()?);
  let calls = Arc::new(AtomicUsize::new(0));
  let request_lines = Arc::new(tokio::sync::Mutex::new(Vec::new()));
  let calls_clone = calls.clone();
  let lines_clone = request_lines.clone();
  let handle = tokio::spawn(async move {
    loop {
      let Ok((mut stream, _)) = listener.accept().await else {
        break;
      };
      let calls = calls_clone.clone();
      let req_lines = lines_clone.clone();
      tokio::spawn(async move {
        let mut reader = BufReader::new(&mut stream);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).await.unwrap_or(0) == 0 {
          return;
        }
        req_lines.lock().await.push(request_line.trim().to_string());
        let mut content_length = 0usize;
        loop {
          let mut line = String::new();
          if reader.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
            break;
          }
          if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
          {
            content_length = v.trim().parse().unwrap_or(0);
          }
        }
        let mut body = vec![0u8; content_length];
        if reader.read_exact(&mut body).await.is_err() {
          return;
        }
        let call_num = calls.fetch_add(1, Ordering::Relaxed) + 1;
        if call_num >= fail_on_call && !mixed_block {
          let resp = format!(
            "HTTP/1.1 {fail_status}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: \
             close\r\n\r\n{{}}"
          );
          let _ = stream.write_all(resp.as_bytes()).await;
          return;
        }
        let text = String::from_utf8_lossy(&body);
        let mut items = if is_manticore {
          text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|_| json!({"replace":{"status":200,"result":"created"}}))
            .collect::<Vec<_>>()
        } else {
          text
            .lines()
            .collect::<Vec<_>>()
            .chunks_exact(2)
            .map(|_| json!({"index":{"status":200}}))
            .collect::<Vec<_>>()
        };
        let blocked = mixed_block && call_num == fail_on_call;
        if blocked {
          items[0] = json!({"index":{
            "status": 403,
            "error": {"type":"cluster_block_exception","reason":"read_only_allow_delete"}
          }});
        }
        let payload = serde_json::to_vec(&json!({"errors": blocked, "items": items})).unwrap();
        let header = format!(
          "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
          payload.len()
        );
        let _ = stream.write_all(header.as_bytes()).await;
        let _ = stream.write_all(&payload).await;
      });
    }
  });
  Ok((endpoint, calls, request_lines, handle))
}

#[tokio::test]
async fn multi_chunk_503_marks_unsent_chunks_retryable_and_non_503_propagates() -> Result<()> {
  let make_changes = |count: usize| -> Vec<super::SearchChange> {
    (0..count)
      .map(|i| {
        let doc_id = format!("doc-{i:04}");
        let external_id =
          super::projection_external_id(SearchTable::Doc, "gen-1", "ws-1", &doc_id, None, 1, 1).unwrap();
        super::SearchChange {
          table: SearchTable::Doc,
          external_id,
          workspace_id: "ws-1".into(),
          doc_id: doc_id.clone(),
          source_version: 1,
          permission_version: 1,
          payload: json!({
            "generation_id": "gen-1",
            "workspace_id": "ws-1",
            "doc_id": doc_id,
            "source_version": 1,
            "permission_version": 1,
            "title": "t",
          }),
        }
      })
      .collect()
  };

  // 1. Manticore 2,100 docs -> 3 chunks (1000, 1000, 100). Chunk 1 succeeds,
  //    chunk 2 returns 503. Chunks 2 + unsent chunk 3 (1,100 docs) MUST be
  //    retryable and NEVER silently succeeded.
  let (mc_ep, mc_calls, _, mc_handle) =
    start_mock_chunk_failure_server(true, 2, "503 Service Unavailable", false).await?;
  let mc_provider = SearchProvider::new(&SearchRuntimeConfig {
    enabled: true,
    provider: "manticoresearch".into(),
    endpoint: mc_ep,
    ..Default::default()
  })?;
  let mc_res = mc_provider
    .apply_multi("idx_doc", "idx_block", &make_changes(2100))
    .await?;
  mc_handle.abort();
  assert!(mc_res.provider_unavailable);
  assert_eq!(mc_calls.load(Ordering::Relaxed), 2);
  assert_eq!(mc_res.succeeded.len(), 1000);
  assert_eq!(mc_res.retryable_failures.len(), 1100);
  assert!(mc_res.retryable_failures.contains(&("ws-1".into(), "doc-1000".into())));
  assert!(mc_res.retryable_failures.contains(&("ws-1".into(), "doc-2099".into())));
  assert!(!mc_res.succeeded.contains(&("ws-1".into(), "doc-2099".into())));

  // 2. Manticore non-503 unexpected HTTP status (e.g. 418) MUST propagate Err
  //    instead of being swallowed.
  let (mc_err_ep, _, _, mc_err_handle) = start_mock_chunk_failure_server(true, 2, "418 I'm a teapot", false).await?;
  let mc_err_provider = SearchProvider::new(&SearchRuntimeConfig {
    enabled: true,
    provider: "manticoresearch".into(),
    endpoint: mc_err_ep,
    ..Default::default()
  })?;
  let err = mc_err_provider
    .apply_multi("idx_doc", "idx_block", &make_changes(2100))
    .await
    .expect_err("non-503 Manticore error must propagate");
  mc_err_handle.abort();
  assert!(!matches!(err, RuntimeError::SearchProviderUnavailable));

  // 3. Elasticsearch 2,100 docs -> 3 chunks (1000, 1000, 100). Chunk 1
  //    succeeds, chunk 2 returns 503. Chunks 2 + unsent chunk 3 (1,100 docs)
  //    MUST be retryable and every request must include refresh=wait_for.
  let (es_ep, es_calls, es_lines, es_handle) =
    start_mock_chunk_failure_server(false, 2, "503 Service Unavailable", false).await?;
  let es_provider = SearchProvider::new(&SearchRuntimeConfig {
    enabled: true,
    provider: "elasticsearch".into(),
    endpoint: es_ep,
    ..Default::default()
  })?;
  let es_res = es_provider
    .apply_multi("idx_doc", "idx_block", &make_changes(2100))
    .await?;
  es_handle.abort();
  assert!(es_res.provider_unavailable);
  assert_eq!(es_calls.load(Ordering::Relaxed), 2);
  assert_eq!(es_res.succeeded.len(), 1000);
  assert_eq!(es_res.retryable_failures.len(), 1100);
  assert!(es_res.retryable_failures.contains(&("ws-1".into(), "doc-1000".into())));
  assert!(es_res.retryable_failures.contains(&("ws-1".into(), "doc-2099".into())));
  assert!(!es_res.succeeded.contains(&("ws-1".into(), "doc-2099".into())));
  let lines = es_lines.lock().await;
  assert!(lines.iter().all(|l| l.contains("/_bulk?refresh=wait_for")));
  let (blocked_ep, blocked_calls, blocked_lines, blocked_handle) =
    start_mock_chunk_failure_server(false, 1, "200 OK", true).await?;
  let blocked_provider = SearchProvider::new(&SearchRuntimeConfig {
    enabled: true,
    provider: "elasticsearch".into(),
    endpoint: blocked_ep,
    ..Default::default()
  })?;
  let blocked = blocked_provider
    .apply_multi("idx_doc", "idx_block", &make_changes(2100))
    .await?;
  blocked_handle.abort();
  assert!(blocked.provider_unavailable);
  assert_eq!(blocked_calls.load(Ordering::Relaxed), 1);
  assert_eq!(blocked.succeeded.len(), 999);
  assert_eq!(blocked.retryable_failures.len(), 1101);
  assert!(blocked.retryable_failures.contains(&("ws-1".into(), "doc-0000".into())));
  assert!(blocked.retryable_failures.contains(&("ws-1".into(), "doc-2099".into())));
  assert_eq!(&*blocked_lines.lock().await, &["POST /_bulk?refresh=wait_for HTTP/1.1"]);
  Ok(())
}

#[tokio::test]
async fn oversized_identifiers_are_rejected_without_truncation() {
  let long_id = "w".repeat(32_001);
  let blob = make_doc_blob("short-doc", "title", "body");
  let now = chrono::Utc::now();
  let outcomes = super::projection::project_prefetched_batch(vec![
    super::projection::PrefetchedDocSource {
      workspace_id: long_id.clone(),
      doc_id: "short-doc".into(),
      snapshot: Some(crate::runtime::storage_runtime::CurrentDoc {
        blob: blob.clone(),
        updated_at: now,
        updated_by: None,
      }),
      updates: Vec::new(),
      created_at: now,
      updated_at: now,
      created_by: None,
      updated_by: None,
      acl: Ok(super::projection::AclFields::default()),
    },
    super::projection::PrefetchedDocSource {
      workspace_id: "short-ws".into(),
      doc_id: long_id,
      snapshot: Some(crate::runtime::storage_runtime::CurrentDoc {
        blob,
        updated_at: now,
        updated_by: None,
      }),
      updates: Vec::new(),
      created_at: now,
      updated_at: now,
      created_by: None,
      updated_by: None,
      acl: Ok(super::projection::AclFields::default()),
    },
  ])
  .await;
  assert_eq!(outcomes.len(), 2);
  for outcome in outcomes {
    assert!(
      matches!(outcome, super::BatchProjectionOutcome::PermanentFailure { .. }),
      "workspace_id or doc_id > 32KB must fail permanently rather than truncate"
    );
  }

  // Long external IDs (>512B) must be deterministically shortened <= 512B.
  let long_doc = "d".repeat(320);
  let long_block = "b".repeat(320);
  let id_a = super::projection_external_id(
    SearchTable::Block,
    "00000000-0000-0000-0000-000000000001",
    "ws-1",
    &long_doc,
    Some(&long_block),
    1,
    1,
  )
  .unwrap();
  assert!(id_a.len() <= 512);
  assert_eq!(
    id_a,
    super::projection_external_id(
      SearchTable::Block,
      "00000000-0000-0000-0000-000000000001",
      "ws-1",
      &long_doc,
      Some(&long_block),
      1,
      1,
    )
    .unwrap()
  );
}

#[tokio::test]
async fn v5_trigger_previously_published_delete_and_reupload_recovers() -> Result<()> {
  let _guard = SEARCH_TEST_LOCK.lock().await;
  let Ok(database_url) = std::env::var("DATABASE_URL") else {
    return Ok(());
  };
  let pool = PgPool::connect(&database_url).await?;
  migrate_all_tables(&pool).await?;
  sqlx::query("DELETE FROM search_projection.generations")
    .execute(&pool)
    .await?;

  let suffix = Uuid::new_v4().simple().to_string();
  let ws = format!("v5-resurrect-{suffix}");
  let user_id = format!("v5-owner-{suffix}");
  setup_workspace_with_user(&pool, &ws, &user_id, "owner").await?;
  put_legacy_doc(&pool, &ws, "doc-life", "OriginalLifeTitle", "body").await?;

  let runtime = SearchRuntime::new(pool.clone(), SearchRuntimeConfig::default(), Deployment::Cloud)?;
  let gen_id = Uuid::new_v4();
  let high_water: i32 = sqlx::query_scalar("SELECT COALESCE(MAX(sid),0) FROM workspaces")
    .fetch_one(&pool)
    .await?;
  sqlx::query(
    r#"INSERT INTO search_projection.generations(
         id,provider,state,config_hash,schema_version,manifest,scan_high_water_sid,scan_cursor_sid
       ) VALUES($1,'embedded','building',$2,1,'{"doc":"doc","block":"block"}',$3,$3)"#,
  )
  .bind(gen_id)
  .bind(config_hash(&SearchRuntimeConfig::default()))
  .bind(high_water)
  .execute(&pool)
  .await?;
  runtime.embedded.prepare_generation(gen_id).await;
  sqlx::query(
    r#"INSERT INTO search_projection.workspace_states(generation_id,workspace_id,covered,pending_scope)
       SELECT $1, id, (id <> $2), CASE WHEN id = $2 THEN 'workspace' ELSE 'none' END FROM workspaces
       ON CONFLICT DO NOTHING"#,
  )
  .bind(gen_id)
  .bind(&ws)
  .execute(&pool)
  .await?;

  runtime.reconcile_pending(50).await?;
  assert_eq!(
    runtime
      .search_authorized(&user_id, &ws, doc_query("OriginalLifeTitle"))
      .await?["total"],
    1
  );

  // 1. Delete snapshot source (leaving or removing meta.pages) -> trigger flips
  //    target_source_exists = false. Reconcile MUST delete the document_states
  //    row completely so a later INSERT re-creates it with target_source_exists
  //    = true.
  sqlx::query("DELETE FROM snapshots WHERE workspace_id=$1 AND guid='doc-life'")
    .bind(&ws)
    .execute(&pool)
    .await?;
  runtime.reconcile_pending(50).await?;
  assert_eq!(
    runtime
      .search_authorized(&user_id, &ws, doc_query("OriginalLifeTitle"))
      .await?["total"],
    0
  );
  let row_exists: bool = sqlx::query_scalar(
    "SELECT EXISTS(SELECT 1 FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2 AND \
     doc_id='doc-life')",
  )
  .bind(gen_id)
  .bind(&ws)
  .fetch_one(&pool)
  .await?;
  assert!(
    !row_exists,
    "missing-source previously published doc row must be deleted to avoid v5 trigger deadlock"
  );

  // 2. Re-upload snapshot -> trigger inserts fresh row with
  //    target_source_exists = true -> searchable again!
  sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,'doc-life',$2,clock_timestamp())")
    .bind(&ws)
    .bind(make_doc_blob("doc-life", "ResurrectedLifeTitle", "body"))
    .execute(&pool)
    .await?;
  runtime.reconcile_pending(50).await?;
  assert_eq!(
    runtime
      .search_authorized(&user_id, &ws, doc_query("ResurrectedLifeTitle"))
      .await?["total"],
    1
  );

  // 3. Direct concurrent race via real v5 triggers: DELETE + immediate INSERT
  //    before reconcile_pending. workspace_states stays covered=true,
  //    pending_scope='none', progress=NULL while document_states keeps
  //    target_source_exists=false. Worker must enter
  //    Publications{scan_workspace:false}, hit repopulated_ws (advancing
  //    claim_fence & target_root_revision so same-wave
  //    complete_workspaces_batch no-ops), re-scan Documents to restore
  //    target_source_exists=true, publish the new title, and converge without
  //    livelock.
  let (ws_covered_before, ws_scope_before, ws_progress_null_before): (bool, String, bool) = sqlx::query_as(
    "SELECT covered, pending_scope, progress IS NULL FROM search_projection.workspace_states WHERE generation_id=$1 \
     AND workspace_id=$2",
  )
  .bind(gen_id)
  .bind(&ws)
  .fetch_one(&pool)
  .await?;
  assert_eq!(
    (ws_covered_before, ws_scope_before.as_str(), ws_progress_null_before),
    (true, "none", true)
  );

  sqlx::query("DELETE FROM snapshots WHERE workspace_id=$1 AND guid='doc-life'")
    .bind(&ws)
    .execute(&pool)
    .await?;
  sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,'doc-life',$2,clock_timestamp())")
    .bind(&ws)
    .bind(make_doc_blob("doc-life", "CobaltZebra", "body"))
    .execute(&pool)
    .await?;

  let target_exists_after_race: bool = sqlx::query_scalar(
    "SELECT target_source_exists FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2 \
     AND doc_id='doc-life'",
  )
  .bind(gen_id)
  .bind(&ws)
  .fetch_one(&pool)
  .await?;
  assert!(
    !target_exists_after_race,
    "v5 trigger race must leave target_source_exists=false after DELETE+INSERT before reconcile"
  );
  let (ws_covered_race, ws_scope_race, ws_progress_null_race): (bool, String, bool) = sqlx::query_as(
    "SELECT covered, pending_scope, progress IS NULL FROM search_projection.workspace_states WHERE generation_id=$1 \
     AND workspace_id=$2",
  )
  .bind(gen_id)
  .bind(&ws)
  .fetch_one(&pool)
  .await?;
  assert_eq!(
    (ws_covered_race, ws_scope_race.as_str(), ws_progress_null_race),
    (true, "none", true)
  );

  for _ in 0..3 {
    runtime.reconcile_pending(50).await?;
  }
  assert_eq!(
    runtime
      .search_authorized(&user_id, &ws, doc_query("CobaltZebra"))
      .await?["total"],
    1
  );
  assert_eq!(
    runtime
      .search_authorized(&user_id, &ws, doc_query("ResurrectedLifeTitle"))
      .await?["total"],
    0
  );
  let (doc_target_exists, doc_published_exists): (bool, bool) = sqlx::query_as(
    "SELECT target_source_exists, published_source_exists FROM search_projection.document_states WHERE \
     generation_id=$1 AND workspace_id=$2 AND doc_id='doc-life'",
  )
  .bind(gen_id)
  .bind(&ws)
  .fetch_one(&pool)
  .await?;
  assert_eq!((doc_target_exists, doc_published_exists), (true, true));
  let (ws_covered_after, ws_scope_after, ws_progress_null_after): (bool, String, bool) = sqlx::query_as(
    "SELECT covered, pending_scope, progress IS NULL FROM search_projection.workspace_states WHERE generation_id=$1 \
     AND workspace_id=$2",
  )
  .bind(gen_id)
  .bind(&ws)
  .fetch_one(&pool)
  .await?;
  assert_eq!(
    (ws_covered_after, ws_scope_after.as_str(), ws_progress_null_after),
    (true, "none", true)
  );

  sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
    .bind(gen_id)
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM workspaces WHERE id=$1")
    .bind(&ws)
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM users WHERE id=$1")
    .bind(&user_id)
    .execute(&pool)
    .await?;
  Ok(())
}

#[tokio::test]
async fn permission_change_on_missing_and_failed_docs_advances_workspace_permission() -> Result<()> {
  let _guard = SEARCH_TEST_LOCK.lock().await;
  let Ok(database_url) = std::env::var("DATABASE_URL") else {
    return Ok(());
  };
  let pool = PgPool::connect(&database_url).await?;
  migrate_all_tables(&pool).await?;
  sqlx::query("DELETE FROM search_projection.generations")
    .execute(&pool)
    .await?;

  let suffix = Uuid::new_v4().simple().to_string();
  let ws = format!("perm-deadlock-{suffix}");
  let owner = format!("perm-owner-{suffix}");
  let member = format!("perm-member-{suffix}");
  setup_workspace_with_user(&pool, &ws, &owner, "owner").await?;
  setup_workspace_with_user(&pool, &ws, &member, "member").await?;
  sqlx::query("INSERT INTO workspace_access_policies(workspace_id) VALUES($1) ON CONFLICT DO NOTHING")
    .bind(&ws)
    .execute(&pool)
    .await?;
  sqlx::query(
    "INSERT INTO entitlements(id,target_type,target_id,source,plan,status,validated_at) \
     VALUES($1,'workspace',$2,'admin_grant','team','active',now())",
  )
  .bind(format!("ent-perm-{suffix}"))
  .bind(&ws)
  .execute(&pool)
  .await?;

  let root = make_root_blob(&["doc-good", "doc-corrupt", "doc-ghost"]);
  sqlx::query(
    "INSERT INTO snapshots(workspace_id,guid,blob,updated_at) \
     VALUES($1,$1,$2,now()),($1,'doc-good',$3,now()),($1,'doc-corrupt',$4,now())",
  )
  .bind(&ws)
  .bind(root)
  .bind(make_doc_blob("doc-good", "PermGoodNeedle", "good body"))
  .bind(vec![0xffu8])
  .execute(&pool)
  .await?;

  let runtime = SearchRuntime::new(pool.clone(), SearchRuntimeConfig::default(), Deployment::Cloud)?;
  let gen_id = Uuid::new_v4();
  let high_water: i32 = sqlx::query_scalar("SELECT COALESCE(MAX(sid),0) FROM workspaces")
    .fetch_one(&pool)
    .await?;
  sqlx::query(
    r#"INSERT INTO search_projection.generations(
         id,provider,state,config_hash,schema_version,manifest,scan_high_water_sid,scan_cursor_sid
       ) VALUES($1,'embedded','building',$2,1,'{"doc":"doc","block":"block"}',$3,$3)"#,
  )
  .bind(gen_id)
  .bind(config_hash(&SearchRuntimeConfig::default()))
  .bind(high_water)
  .execute(&pool)
  .await?;
  runtime.embedded.prepare_generation(gen_id).await;
  sqlx::query(
    r#"INSERT INTO search_projection.workspace_states(generation_id,workspace_id,covered,pending_scope)
       SELECT $1, id, (id <> $2), CASE WHEN id = $2 THEN 'workspace' ELSE 'none' END FROM workspaces
       ON CONFLICT DO NOTHING"#,
  )
  .bind(gen_id)
  .bind(&ws)
  .execute(&pool)
  .await?;

  // Seed doc-ghost as an existing pending document_states row without
  // snapshots/updates.
  sqlx::query(
    "INSERT INTO \
     search_projection.document_states(generation_id,workspace_id,doc_id,target_source_version,target_source_exists) \
     VALUES($1,$2,'doc-ghost',1,true)",
  )
  .bind(gen_id)
  .bind(&ws)
  .execute(&pool)
  .await?;

  for _ in 0..4 {
    runtime.reconcile_pending(50).await?;
  }
  let state: String = sqlx::query_scalar("SELECT state FROM search_projection.generations WHERE id=$1")
    .bind(gen_id)
    .fetch_one(&pool)
    .await?;
  assert_eq!(state, "active");

  // Trigger permission changes targeting BOTH doc-corrupt (permanently failed)
  // and doc-ghost (missing source).
  sqlx::query(
    "INSERT INTO doc_access_policies(workspace_id,doc_id,visibility,member_default_role) \
     VALUES($1,'doc-corrupt','private','none'),($1,'doc-ghost','private','none')",
  )
  .bind(&ws)
  .execute(&pool)
  .await?;
  for _ in 0..4 {
    runtime.reconcile_pending(50).await?;
  }

  let (req_perm, app_perm): (i64, i64) = sqlx::query_as(
    "SELECT required_permission_version, applied_permission_version FROM search_projection.workspace_states WHERE \
     generation_id=$1 AND workspace_id=$2",
  )
  .bind(gen_id)
  .bind(&ws)
  .fetch_one(&pool)
  .await?;
  assert!(
    app_perm >= req_perm,
    "applied_permission_version ({app_perm}) must catch up to required_permission_version ({req_perm})"
  );
  let hits = runtime
    .search_authorized(&member, &ws, doc_query("PermGoodNeedle"))
    .await?;
  assert_eq!(hits["total"], 1);

  sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
    .bind(gen_id)
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM workspaces WHERE id=$1")
    .bind(&ws)
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM users WHERE id=ANY($1)")
    .bind([&owner, &member])
    .execute(&pool)
    .await?;
  Ok(())
}

#[tokio::test]
async fn continuous_wave_drain_20_workspaces_by_20_docs_single_call() -> Result<()> {
  let _guard = SEARCH_TEST_LOCK.lock().await;
  let Ok(database_url) = std::env::var("DATABASE_URL") else {
    return Ok(());
  };
  let pool = PgPool::connect(&database_url).await?;
  migrate_all_tables(&pool).await?;
  sqlx::query("DELETE FROM search_projection.generations")
    .execute(&pool)
    .await?;

  let suffix = Uuid::new_v4().simple().to_string();
  let mut ws_ids = Vec::with_capacity(20);
  let doc_names: Vec<String> = (0..20).map(|d| format!("doc-{d:02}")).collect();
  let doc_refs: Vec<&str> = doc_names.iter().map(String::as_str).collect();
  let root_blob = make_root_blob(&doc_refs);

  for w in 0..20 {
    let ws = format!("wave20-{w:02}-{suffix}");
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&ws)
      .execute(&pool)
      .await?;
    sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,now())")
      .bind(&ws)
      .bind(&root_blob)
      .execute(&pool)
      .await?;
    for doc_id in &doc_names {
      sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,now())")
        .bind(&ws)
        .bind(doc_id)
        .bind(make_doc_blob(doc_id, &format!("Title {w} {doc_id}"), "body text"))
        .execute(&pool)
        .await?;
    }
    ws_ids.push(ws);
  }

  let runtime = SearchRuntime::new(pool.clone(), SearchRuntimeConfig::default(), Deployment::Cloud)?;
  let gen_id = Uuid::new_v4();
  let high_water: i32 = sqlx::query_scalar("SELECT COALESCE(MAX(sid),0) FROM workspaces")
    .fetch_one(&pool)
    .await?;
  sqlx::query(
    r#"INSERT INTO search_projection.generations(
         id,provider,state,config_hash,schema_version,manifest,scan_high_water_sid,scan_cursor_sid
       ) VALUES($1,'embedded','building',$2,1,'{"doc":"doc","block":"block"}',$3,$3)"#,
  )
  .bind(gen_id)
  .bind(config_hash(&SearchRuntimeConfig::default()))
  .bind(high_water)
  .execute(&pool)
  .await?;
  runtime.embedded.prepare_generation(gen_id).await;
  sqlx::query(
    r#"INSERT INTO search_projection.workspace_states(generation_id,workspace_id,covered,pending_scope)
       SELECT $1, id, (id <> ALL($2)), CASE WHEN id = ANY($2) THEN 'workspace' ELSE 'none' END FROM workspaces
       ON CONFLICT DO NOTHING"#,
  )
  .bind(gen_id)
  .bind(&ws_ids)
  .execute(&pool)
  .await?;

  // 20 workspaces * 20 docs = 400 docs (> WAVE_MAX_DOCS = 128).
  // A single reconcile_pending(100) call must drain ALL 20 workspaces without
  // dropping claims.
  let reconciled = runtime.reconcile_pending(100).await?;
  assert_eq!(reconciled, 20);
  let covered: i64 = sqlx::query_scalar(
    "SELECT count(*) FROM search_projection.workspace_states WHERE generation_id=$1 AND workspace_id=ANY($2) AND \
     covered=true",
  )
  .bind(gen_id)
  .bind(&ws_ids)
  .fetch_one(&pool)
  .await?;
  assert_eq!(covered, 20);
  let published_docs: i64 = sqlx::query_scalar(
    "SELECT count(*) FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=ANY($2) AND \
     published_source_exists=true",
  )
  .bind(gen_id)
  .bind(&ws_ids)
  .fetch_one(&pool)
  .await?;
  assert_eq!(published_docs, 400);
  let gen_state: String = sqlx::query_scalar("SELECT state FROM search_projection.generations WHERE id=$1")
    .bind(gen_id)
    .fetch_one(&pool)
    .await?;
  assert_eq!(gen_state, "active");

  sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
    .bind(gen_id)
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM workspaces WHERE id=ANY($1)")
    .bind(&ws_ids)
    .execute(&pool)
    .await?;
  Ok(())
}

#[tokio::test]
async fn multi_provider_end_to_end_elasticsearch_and_manticore() -> Result<()> {
  let _guard = SEARCH_TEST_LOCK.lock().await;
  let Ok(database_url) = std::env::var("DATABASE_URL") else {
    return Ok(());
  };
  let mut targets = Vec::new();
  if let Ok(es_url) = std::env::var("AFFINE_TEST_ELASTICSEARCH_URL").or_else(|_| std::env::var("ELASTICSEARCH_URL")) {
    targets.push(("elasticsearch", es_url));
  }
  if let Ok(mc_url) = std::env::var("AFFINE_TEST_MANTICORE_URL").or_else(|_| std::env::var("MANTICORE_URL")) {
    targets.push(("manticoresearch", mc_url));
  }
  if targets.is_empty() {
    return Ok(());
  }

  let pool = PgPool::connect(&database_url).await?;
  migrate_all_tables(&pool).await?;

  for (provider_name, endpoint) in targets {
    sqlx::query("DELETE FROM search_projection.generations")
      .execute(&pool)
      .await?;
    let suffix = Uuid::new_v4().simple().to_string();
    let user_id = format!("mp-owner-{suffix}");
    let ws_a = format!("mp-a-{suffix}");
    let ws_b = format!("mp-b-{suffix}");
    let ws_stale = format!("mp-stale-{suffix}");
    setup_workspace_with_user(&pool, &ws_a, &user_id, "owner").await?;
    setup_workspace_with_user(&pool, &ws_b, &user_id, "owner").await?;
    setup_workspace_with_user(&pool, &ws_stale, &user_id, "owner").await?;

    // Include a >32KB keyword field (title > 32KB), a long doc_id (>512B raw
    // external_id), an empty doc, and a stuck-Stale workspace with no
    // document_states.
    let alpha_token = format!("AlphaToken{suffix}");
    let long_token = format!("LongIdToken{suffix}");
    let beta_token = format!("BetaToken{suffix}");
    let stale_token = format!("StaleToken{suffix}");
    put_legacy_doc(&pool, &ws_a, "doc-a1", &alpha_token, "Alpha block body").await?;
    put_legacy_doc(&pool, &ws_a, "doc-a2", "AlphaEmpty", "").await?;
    let long_doc_id = format!("long-{suffix}-{}", "x".repeat(480));
    put_legacy_doc(
      &pool,
      &ws_a,
      &long_doc_id,
      &format!("{long_token} {}", "k".repeat(33_000)),
      "Long id body",
    )
    .await?;
    put_legacy_doc(&pool, &ws_b, "doc-b1", &beta_token, "Beta block body").await?;
    put_legacy_doc(&pool, &ws_stale, "doc-s1", &stale_token, "Stale body").await?;

    let config = SearchRuntimeConfig {
      enabled: true,
      provider: provider_name.into(),
      endpoint: endpoint.clone(),
      ..Default::default()
    };
    let runtime = SearchRuntime::new(pool.clone(), config.clone(), Deployment::Cloud)?;

    // Create building generation via reconcile_pending(0)? No, seed pending
    // states cleanly so only ws_a, ws_b, ws_stale are uncovered while unrelated
    // workspaces are already covered.
    let gen_id = super::generation::ensure(&pool, &config, runtime.remote.as_ref(), false, None, None)
      .await?
      .id;
    let high_water: i32 = sqlx::query_scalar("SELECT COALESCE(MAX(sid),0) FROM workspaces")
      .fetch_one(&pool)
      .await?;
    sqlx::query("UPDATE search_projection.generations SET scan_high_water_sid=$2, scan_cursor_sid=$2 WHERE id=$1")
      .bind(gen_id)
      .bind(high_water)
      .execute(&pool)
      .await?;
    sqlx::query(
      r#"INSERT INTO search_projection.workspace_states(generation_id,workspace_id,covered,pending_scope)
         SELECT $1, id, true, 'none' FROM workspaces WHERE id <> ALL($2)
         ON CONFLICT (generation_id, workspace_id) DO UPDATE SET covered=true, pending_scope='none'"#,
    )
    .bind(gen_id)
    .bind([&ws_a, &ws_b, &ws_stale])
    .execute(&pool)
    .await?;
    sqlx::query(
      r#"INSERT INTO search_projection.workspace_states(generation_id,workspace_id,covered,pending_scope,progress,available_at)
         VALUES
         ($1,$2,false,'workspace',NULL,now()-interval '1 hour'),
         ($1,$3,false,'workspace',NULL,now()-interval '2 hours'),
         ($1,$4,false,'workspace','{"version":1,"captured_root_revision":1,"captured_permission_version":1,"kind":"stale","table":"doc","cursor":null}'::jsonb,now()-interval '3 hours')
         ON CONFLICT (generation_id, workspace_id) DO UPDATE
           SET covered=false, pending_scope='workspace', progress=EXCLUDED.progress, available_at=EXCLUDED.available_at"#,
    )
    .bind(gen_id)
    .bind(&ws_a)
    .bind(&ws_b)
    .bind(&ws_stale)
    .execute(&pool)
    .await?;

    // 1. Boost ws_a via early search -> SearchIndexNotReady, then reconcile(1)
    //    finishes ws_a first.
    assert!(matches!(
      runtime
        .search_authorized(&user_id, &ws_a, doc_query(&alpha_token))
        .await,
      Err(RuntimeError::SearchIndexNotReady)
    ));
    assert_eq!(runtime.reconcile_pending(1).await?, 1);
    let mid_status = runtime.status().await?;
    assert_eq!(
      mid_status["state"], "building",
      "{provider_name}: must remain building while ws_b/ws_stale are pending"
    );

    // 2. Early read on `building` generation: ws_a (including >512B external_id
    //    & >32KB title) is searchable, while ws_b still returns
    //    SearchIndexNotReady!
    let early_hit_a = runtime
      .search_authorized(&user_id, &ws_a, doc_query(&alpha_token))
      .await?;
    assert_eq!(early_hit_a["total"], 1, "{provider_name}: expected early ws_a match");
    let early_hit_long = runtime
      .search_authorized(&user_id, &ws_a, doc_query(&long_token))
      .await?;
    assert_eq!(
      early_hit_long["total"], 1,
      "{provider_name}: expected long-id & >32KB-keyword doc match"
    );
    assert!(matches!(
      runtime.search_authorized(&user_id, &ws_b, doc_query(&beta_token)).await,
      Err(RuntimeError::SearchIndexNotReady)
    ));

    // 3. Reconcile remaining workspaces (ws_b and stuck-Stale ws_stale with no
    //    document_states) -> promotes to active!
    let mut active = false;
    for _ in 0..16 {
      runtime.reconcile_pending(50).await?;
      let status = runtime.status().await?;
      if status["state"] == "active" {
        active = true;
        break;
      }
    }
    assert!(active, "{provider_name}: generation should promote to active");

    let hit_b = runtime
      .search_authorized(&user_id, &ws_b, doc_query(&beta_token))
      .await?;
    assert_eq!(hit_b["total"], 1, "{provider_name}: expected ws_b match");
    let hit_stale = runtime
      .search_authorized(&user_id, &ws_stale, doc_query(&stale_token))
      .await?;
    assert_eq!(
      hit_stale["total"], 1,
      "{provider_name}: expected stuck-Stale workspace with no document_states to recover and index docs"
    );

    // 4. For Elasticsearch, also verify multi-shard (3 shards) multi-chunk bulk
    //    (2,100 docs -> 3 chunks) is immediately searchable across all shards
    //    without any extra _refresh call!
    if provider_name == "elasticsearch"
      && let Some(remote) = &runtime.remote
    {
      let ms_index = format!("affine_ms_test_{suffix}");
      let client = reqwest::Client::new();
      let create_resp = client
        .put(format!("{}/{}", endpoint.trim_end_matches('/'), ms_index))
        .json(&json!({
          "settings": { "number_of_shards": 3, "number_of_replicas": 0 }
        }))
        .send()
        .await?;
      assert!(create_resp.status().is_success());

      let changes: Vec<super::SearchChange> = (0..2100)
        .map(|i| {
          let doc_id = format!("ms-doc-{i:04}");
          let external_id =
            super::projection_external_id(SearchTable::Doc, "gen-ms", "ws-ms", &doc_id, None, 1, 1).unwrap();
          super::SearchChange {
            table: SearchTable::Doc,
            external_id,
            workspace_id: "ws-ms".into(),
            doc_id: doc_id.clone(),
            source_version: 1,
            permission_version: 1,
            payload: json!({
              "generation_id": "gen-ms",
              "workspace_id": "ws-ms",
              "doc_id": doc_id,
              "source_version": 1,
              "permission_version": 1,
              "title": format!("MultiShard {i}"),
            }),
          }
        })
        .collect();
      let bulk_res = remote.apply_multi(&ms_index, &ms_index, &changes).await?;
      assert_eq!(bulk_res.succeeded.len(), 2100);
      assert!(bulk_res.bulk_requests >= 3);
      // Immediately query _count with ZERO _refresh or sleep!
      let count_resp: Value = client
        .get(format!("{}/{}/_count", endpoint.trim_end_matches('/'), ms_index))
        .send()
        .await?
        .json()
        .await?;
      assert_eq!(
        count_resp["count"].as_u64(),
        Some(2100),
        "all 3 shards across 3 bulk chunks must be immediately searchable via refresh=wait_for"
      );
      let _ = remote.drop_generation_asset(&ms_index).await;
    }

    // Clean up provider assets and PG fixtures.
    let manifest: Value = sqlx::query_scalar("SELECT manifest FROM search_projection.generations WHERE id=$1")
      .bind(gen_id)
      .fetch_one(&pool)
      .await?;
    if let Some(remote) = &runtime.remote {
      for key in ["doc", "block"] {
        if let Some(asset) = manifest.get(key).and_then(Value::as_str) {
          let _ = remote.drop_generation_asset(asset).await;
        }
      }
    }
    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(gen_id)
      .execute(&pool)
      .await?;
    sqlx::query("DELETE FROM workspaces WHERE id=ANY($1)")
      .bind([&ws_a, &ws_b, &ws_stale])
      .execute(&pool)
      .await?;
    sqlx::query("DELETE FROM users WHERE id=$1")
      .bind(&user_id)
      .execute(&pool)
      .await?;
  }
  Ok(())
}
