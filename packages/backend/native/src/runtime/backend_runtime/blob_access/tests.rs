use std::time::Duration;

use affine_doc_loader::blob_refs::MAX_SOURCE_BINARY_BYTES;
use chrono::Utc;
use sqlx::PgPool;
use y_octo::Doc;

use super::*;
use crate::runtime::object_storage::types::{ObjectKey, ObjectLocator, StorageScope};

static BLOB_ACCESS_TEST_LOCK: &tokio::sync::Mutex<()> = &crate::runtime::migrations::DATABASE_TEST_LOCK;

struct Fixture {
  pool: PgPool,
  workspace_id: String,
  direct_user_id: String,
  member_user_id: String,
  doc_id: String,
  history_timestamp_ms: i64,
}

async fn setup() -> Option<Fixture> {
  let database_url = std::env::var("DATABASE_URL").ok()?;
  let pool = PgPool::connect(&database_url).await.unwrap();
  crate::runtime::migrations::migrate_runtime_tables(&pool).await.unwrap();
  assert!(
    crate::runtime::migrations::migrate_embedding_tables(&pool)
      .await
      .enabled
  );
  let suffix = Uuid::new_v4().simple().to_string();
  let workspace_id = format!("blob-access-workspace-{suffix}");
  let direct_user_id = format!("blob-access-direct-{suffix}");
  let member_user_id = format!("blob-access-member-{suffix}");
  let doc_id = format!("blob-access-doc-{suffix}");
  for (user_id, email) in [
    (&direct_user_id, format!("blob-direct-{suffix}@example.com")),
    (&member_user_id, format!("blob-member-{suffix}@example.com")),
  ] {
    sqlx::query(
      "INSERT INTO users(id,name,email,registered,email_verified,disabled) VALUES($1,'Blob Access \
       User',$2,true,now(),false)",
    )
    .bind(user_id)
    .bind(email)
    .execute(&pool)
    .await
    .unwrap();
  }
  sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query("INSERT INTO workspace_access_policies(workspace_id,member_default_doc_role) VALUES($1,'manager')")
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query("INSERT INTO workspace_members(workspace_id,user_id,role,state) VALUES($1,$2,'member','active')")
    .bind(&workspace_id)
    .bind(&member_user_id)
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO doc_grants(workspace_id,doc_id,principal_type,principal_id,role) VALUES($1,$2,'user',$3,'reader')",
  )
  .bind(&workspace_id)
  .bind(&doc_id)
  .bind(&direct_user_id)
  .execute(&pool)
  .await
  .unwrap();
  let doc = affine_doc_loader::build_full_doc(
    "Blob doc",
    "![completed](blob://completed-key) ![pending](blob://pending-key) ![deleted](blob://deleted-key)",
    &doc_id,
  )
  .unwrap();
  sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,now())")
    .bind(&workspace_id)
    .bind(&doc_id)
    .bind(&doc)
    .execute(&pool)
    .await
    .unwrap();
  let history_timestamp = chrono::DateTime::from_timestamp_millis(Utc::now().timestamp_millis()).unwrap();
  sqlx::query(
    "INSERT INTO snapshot_histories(workspace_id,guid,timestamp,blob,expired_at) VALUES($1,$2,$3,$4,now()+interval '1 \
     day')",
  )
  .bind(&workspace_id)
  .bind(&doc_id)
  .bind(history_timestamp)
  .bind(&doc)
  .execute(&pool)
  .await
  .unwrap();
  for (key, status, deleted) in [
    ("completed-key", "completed", false),
    ("pending-key", "pending", false),
    ("deleted-key", "completed", true),
  ] {
    sqlx::query(
      "INSERT INTO blobs(workspace_id,key,size,mime,status,deleted_at) \
       VALUES($1,$2,7,'image/png',$3::\"BlobStatus\",CASE WHEN $4 THEN now() ELSE NULL END)",
    )
    .bind(&workspace_id)
    .bind(key)
    .bind(status)
    .bind(deleted)
    .execute(&pool)
    .await
    .unwrap();
  }
  Some(Fixture {
    pool,
    workspace_id,
    direct_user_id,
    member_user_id,
    doc_id,
    history_timestamp_ms: history_timestamp.timestamp_millis(),
  })
}

async fn teardown(fixture: &Fixture) {
  for table in [
    "runtime_doc_creators",
    "updates",
    "snapshot_histories",
    "snapshots",
    "blobs",
    "doc_access_policies",
    "workspace_pages",
    "doc_grants",
    "workspace_members",
    "workspace_access_policies",
  ] {
    sqlx::query(&format!("DELETE FROM {table} WHERE workspace_id=$1"))
      .bind(&fixture.workspace_id)
      .execute(&fixture.pool)
      .await
      .unwrap();
  }
  sqlx::query("DELETE FROM workspaces WHERE id=$1")
    .bind(&fixture.workspace_id)
    .execute(&fixture.pool)
    .await
    .unwrap();
  sqlx::query("DELETE FROM users WHERE id=ANY($1)")
    .bind(vec![&fixture.direct_user_id, &fixture.member_user_id])
    .execute(&fixture.pool)
    .await
    .unwrap();
}

fn service(fixture: &Fixture) -> BlobAccessService {
  BlobAccessService::new(
    fixture.pool.clone(),
    Arc::new(ObjectStorageService::from_config_json("{}").unwrap()),
    Deployment::Cloud,
    PermissionTelemetry::default(),
  )
}

fn current(fixture: &Fixture) -> SourceIdentity {
  SourceIdentity::CurrentDoc {
    workspace_id: fixture.workspace_id.clone(),
    doc_id: fixture.doc_id.clone(),
  }
}

fn history(fixture: &Fixture) -> SourceIdentity {
  SourceIdentity::History {
    workspace_id: fixture.workspace_id.clone(),
    doc_id: fixture.doc_id.clone(),
    timestamp_ms: fixture.history_timestamp_ms,
  }
}

fn root_with_avatar(page_doc_id: &str, avatar_key: &str) -> Vec<u8> {
  let root = Doc::default();
  let mut meta = root.get_or_create_map("meta").unwrap();
  meta.insert("avatar".to_string(), avatar_key).unwrap();
  let mut pages = root.create_array().unwrap();
  let mut page = root.create_map().unwrap();
  page.insert("id".to_string(), page_doc_id).unwrap();
  pages.push(page).unwrap();
  meta.insert("pages".to_string(), pages).unwrap();
  let mut image = root.create_map().unwrap();
  image.insert("sys:flavour".into(), "affine:image").unwrap();
  image.insert("prop:sourceId".into(), "arbitrary-completed").unwrap();
  root
    .get_or_create_map("blocks")
    .unwrap()
    .insert("image".into(), image)
    .unwrap();
  root.encode_update_v1().unwrap()
}

#[tokio::test]
async fn source_acl_history_and_live_ledger_are_enforced_together() {
  let _guard = BLOB_ACCESS_TEST_LOCK.lock().await;
  let Some(fixture) = setup().await else {
    return;
  };
  let service = service(&fixture);

  let direct = service
    .manifest(Some(&fixture.direct_user_id), current(&fixture))
    .await
    .unwrap();
  assert_eq!(direct.entries.len(), 1);
  assert_eq!(direct.entries[0].key, "completed-key");
  assert!(service.manifest(None, current(&fixture)).await.is_err());
  assert!(
    service
      .manifest(Some(&fixture.direct_user_id), history(&fixture))
      .await
      .is_err()
  );
  let member_history = service
    .manifest(Some(&fixture.member_user_id), history(&fixture))
    .await
    .unwrap();
  assert_eq!(member_history.entries.len(), 1);

  sqlx::query(
    "INSERT INTO doc_access_policies(workspace_id,doc_id,visibility,public_role) VALUES($1,$2,'public','external')",
  )
  .bind(&fixture.workspace_id)
  .bind(&fixture.doc_id)
  .execute(&fixture.pool)
  .await
  .unwrap();
  assert!(service.manifest(None, current(&fixture)).await.is_err());
  sqlx::query("UPDATE doc_access_policies SET published_at=now() WHERE workspace_id=$1 AND doc_id=$2")
    .bind(&fixture.workspace_id)
    .bind(&fixture.doc_id)
    .execute(&fixture.pool)
    .await
    .unwrap();
  sqlx::query("INSERT INTO workspace_pages(workspace_id,page_id,published_at) VALUES($1,$2,now())")
    .bind(&fixture.workspace_id)
    .bind(&fixture.doc_id)
    .execute(&fixture.pool)
    .await
    .unwrap();
  assert_eq!(
    service.manifest(None, current(&fixture)).await.unwrap().entries.len(),
    1
  );
  sqlx::query("INSERT INTO workspace_members(workspace_id,user_id,role,state) VALUES($1,$2,'member','active')")
    .bind(&fixture.workspace_id)
    .bind(&fixture.direct_user_id)
    .execute(&fixture.pool)
    .await
    .unwrap();
  let userdata_id = affine_core::access_control::userdata_document_id(
    &fixture.member_user_id,
    &fixture.workspace_id,
    affine_core::access_control::UserdataTable::Settings,
  )
  .unwrap();
  let global_id = format!("db${}$folders", fixture.workspace_id);
  let later_id = format!("zz-ordinary-{}", Uuid::new_v4().simple());
  let invalid_id = format!("db${}$invalid00", fixture.workspace_id);
  let mut sources = vec![
    (userdata_id.clone(), "userdata-key"),
    (global_id.clone(), "global-key"),
    (later_id.clone(), "later-ordinary-key"),
  ];
  sources.extend((0..SOURCE_PAGE_LIMIT * 2 + 2).map(|index| {
    (
      format!("db${}$invalid{index:02}", fixture.workspace_id),
      "invalid-reserved-key",
    )
  }));
  let timestamp = chrono::DateTime::from_timestamp_millis(fixture.history_timestamp_ms).unwrap();
  for (doc_id, key) in sources {
    let blob = affine_doc_loader::build_full_doc("Reserved source", &format!("![ref](blob://{key})"), &doc_id).unwrap();
    sqlx::query(
      "WITH snapshot AS (INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,now()) RETURNING \
       workspace_id,guid,blob) INSERT INTO snapshot_histories(workspace_id,guid,blob,timestamp,expired_at) SELECT \
       workspace_id,guid,blob,$4,now()+interval '1 day' FROM snapshot",
    )
    .bind(&fixture.workspace_id)
    .bind(&doc_id)
    .bind(blob)
    .bind(timestamp)
    .execute(&fixture.pool)
    .await
    .unwrap();
  }
  for key in [
    "userdata-key",
    "global-key",
    "later-ordinary-key",
    "invalid-reserved-key",
  ] {
    sqlx::query("INSERT INTO blobs(workspace_id,key,size,mime,status) VALUES($1,$2,7,'image/png','completed')")
      .bind(&fixture.workspace_id)
      .bind(key)
      .execute(&fixture.pool)
      .await
      .unwrap();
  }
  for actor in [&fixture.member_user_id, &fixture.direct_user_id] {
    for (doc_id, key, allowed) in [
      (&userdata_id, "userdata-key", actor == &fixture.member_user_id),
      (&global_id, "global-key", true),
      (&later_id, "later-ordinary-key", true),
      (&invalid_id, "invalid-reserved-key", false),
    ] {
      for source in [
        SourceIdentity::CurrentDoc {
          workspace_id: fixture.workspace_id.clone(),
          doc_id: doc_id.clone(),
        },
        SourceIdentity::History {
          workspace_id: fixture.workspace_id.clone(),
          doc_id: doc_id.clone(),
          timestamp_ms: fixture.history_timestamp_ms,
        },
      ] {
        let result = service.manifest(Some(actor), source).await;
        if allowed {
          assert_eq!(result.unwrap().entries[0].key, key);
        } else {
          assert!(result.is_err(), "reserved source must deny {actor}");
        }
      }
    }
    let entries = tokio::time::timeout(Duration::from_secs(10), async {
      let mut entries = Vec::new();
      let mut cursor = None;
      let mut cursors = HashSet::new();
      loop {
        let page = service
          .workspace_manifest(WorkspaceManifestRequestV1 {
            actor_user_id: actor.clone(),
            workspace_id: fixture.workspace_id.clone(),
            cursor,
            limit: Some(1),
          })
          .await
          .unwrap();
        entries.extend(page.entries);
        let Some(next) = page.next_cursor else {
          break;
        };
        assert!(
          cursors.insert(next.clone()),
          "denied source pages must advance the cursor"
        );
        cursor = Some(next);
      }
      entries
    })
    .await
    .unwrap();
    let keys = entries.iter().map(|entry| entry.key.as_str()).collect::<HashSet<_>>();
    assert!(keys.contains("completed-key"));
    assert!(keys.contains("global-key"));
    assert!(keys.contains("later-ordinary-key"));
    assert!(!keys.contains("invalid-reserved-key"));
    assert_eq!(keys.contains("userdata-key"), actor == &fixture.member_user_id);
    assert_eq!(entries.len(), if actor == &fixture.member_user_id { 4 } else { 3 });
  }
  teardown(&fixture).await;
}

#[tokio::test]
async fn workspace_root_uses_workspace_acl_and_only_exposes_current_avatar_ref() {
  let _guard = BLOB_ACCESS_TEST_LOCK.lock().await;
  let Some(fixture) = setup().await else {
    return;
  };
  let source = SourceIdentity::CurrentDoc {
    workspace_id: fixture.workspace_id.clone(),
    doc_id: fixture.workspace_id.clone(),
  };
  sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,now())")
    .bind(&fixture.workspace_id)
    .bind(root_with_avatar(&fixture.doc_id, "avatar-old"))
    .execute(&fixture.pool)
    .await
    .unwrap();
  for key in ["avatar-old", "avatar-new", "pending-avatar", "arbitrary-completed"] {
    sqlx::query("INSERT INTO blobs(workspace_id,key,size,mime,status) VALUES($1,$2,7,'image/png','completed')")
      .bind(&fixture.workspace_id)
      .bind(key)
      .execute(&fixture.pool)
      .await
      .unwrap();
  }
  let service = service(&fixture);

  sqlx::query(
    "INSERT INTO doc_access_policies(workspace_id,doc_id,visibility,public_role,published_at) \
     VALUES($1,$2,'public','external',now())",
  )
  .bind(&fixture.workspace_id)
  .bind(&fixture.doc_id)
  .execute(&fixture.pool)
  .await
  .unwrap();
  sqlx::query("INSERT INTO workspace_pages(workspace_id,page_id,published_at) VALUES($1,$2,now())")
    .bind(&fixture.workspace_id)
    .bind(&fixture.doc_id)
    .execute(&fixture.pool)
    .await
    .unwrap();
  assert!(service.manifest(None, source.clone()).await.is_err());
  let first = service
    .manifest(Some(&fixture.member_user_id), source.clone())
    .await
    .unwrap();
  assert_eq!(
    first.entries.iter().map(|entry| entry.key.as_str()).collect::<Vec<_>>(),
    ["avatar-old"]
  );

  let peer = Doc::with_client(42);
  let mut peer_meta = peer.get_or_create_map("meta").unwrap();
  peer_meta.insert("name".into(), "missing").unwrap();
  let state = peer.get_state_vector();
  peer_meta.insert("avatar".into(), "pending-avatar").unwrap();
  let delta = peer.encode_state_as_update_v1(&state).unwrap();
  let snapshot = root_with_avatar(&fixture.doc_id, "avatar-new");
  let partial_root = y_octo::merge_updates_v1([snapshot.as_slice(), delta.as_slice()])
    .unwrap()
    .encode_v1()
    .unwrap();
  assert!(Doc::try_from_binary_v1(&partial_root).unwrap().has_pending_updates());
  sqlx::query(
    "UPDATE snapshots SET blob=$2,updated_at=updated_at + interval '1 millisecond' WHERE workspace_id=$1 AND guid=$1",
  )
  .bind(&fixture.workspace_id)
  .bind(partial_root)
  .execute(&fixture.pool)
  .await
  .unwrap();
  let second = service
    .manifest(Some(&fixture.member_user_id), source.clone())
    .await
    .unwrap();
  assert_eq!(
    second
      .entries
      .iter()
      .map(|entry| entry.key.as_str())
      .collect::<Vec<_>>(),
    ["avatar-new"]
  );
  for denied in ["avatar-old", "pending-avatar", "arbitrary-completed"] {
    assert!(matches!(
      service.open_read(Some(&fixture.member_user_id), source.clone(), denied.into()).await,
      Err(RuntimeError::InvalidInput(code)) if code == "blob_not_referenced"
    ));
  }
  teardown(&fixture).await;
}

#[tokio::test]
async fn doc_append_invalidation_fences_inflight_refresh_and_stamp_covers_redis_loss() {
  use crate::runtime::backend_runtime::{
    RedisRuntimeConfig,
    doc_writer::append_updates,
    invalidation::{InvalidationRuntime, NoopInvalidationTarget},
  };

  let Ok(redis_url) = std::env::var("INVALIDATION_REDIS_URL") else {
    return;
  };
  let _guard = BLOB_ACCESS_TEST_LOCK.lock().await;
  let Some(fixture) = setup().await else {
    return;
  };
  for key in ["redis-key", "loss-key"] {
    sqlx::query("INSERT INTO blobs(workspace_id,key,size,mime,status) VALUES($1,$2,7,'image/png','completed')")
      .bind(&fixture.workspace_id)
      .bind(key)
      .execute(&fixture.pool)
      .await
      .unwrap();
  }
  let pod_b = Arc::new(service(&fixture));
  let mut transaction = pod_b.store.begin_snapshot().await.unwrap();
  let loaded = BlobAccessStore::load_source(&mut transaction, &current(&fixture))
    .await
    .unwrap();
  transaction.commit().await.unwrap();
  let initial_blob = loaded.blob.clone();
  let confirmation_started = Arc::new(tokio::sync::Notify::new());
  let release_confirmation = Arc::new(tokio::sync::Notify::new());
  let inflight = {
    let pod_b = Arc::clone(&pod_b);
    let actor_user_id = fixture.member_user_id.clone();
    let confirmation_started = Arc::clone(&confirmation_started);
    let release_confirmation = Arc::clone(&release_confirmation);
    tokio::spawn(async move {
      let confirmer = Arc::clone(&pod_b);
      let identity = loaded.identity.clone();
      let stamp = loaded.stamp.clone();
      pod_b
        .cache
        .parse_and_confirm(loaded, |refs| async move {
          confirmation_started.notify_one();
          release_confirmation.notified().await;
          confirmer
            .verify_and_metadata(Some(&actor_user_id), &identity, &stamp, &refs, None, None)
            .await
        })
        .await
    })
  };
  confirmation_started.notified().await;
  let config = RedisRuntimeConfig { url: Some(redis_url) };
  let subscriber = InvalidationRuntime::start(&config, true, pod_b.clone()).await;
  let publisher = InvalidationRuntime::start(&config, false, Arc::new(NoopInvalidationTarget)).await;
  tokio::time::sleep(std::time::Duration::from_millis(100)).await;

  let initial_markdown = affine_doc_loader::export_markdown_source(&initial_blob, &fixture.doc_id, None)
    .unwrap()
    .markdown;
  let redis_update = affine_doc_loader::update_doc(
    &initial_blob,
    &format!("{initial_markdown}\n![redis](blob://redis-key)"),
    &fixture.doc_id,
  )
  .unwrap();
  append_updates(
    &fixture.pool,
    Some(publisher.clone()),
    true,
    fixture.workspace_id.clone(),
    fixture.doc_id.clone(),
    vec![redis_update.into()],
    None,
    None,
  )
  .await
  .unwrap();
  tokio::time::timeout(std::time::Duration::from_secs(3), async {
    while subscriber.health().received == 0 {
      tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
  })
  .await
  .unwrap();
  release_confirmation.notify_one();
  assert_eq!(inflight.await.unwrap().unwrap_err().to_string(), "blob_source_changed");
  let after_hint = pod_b
    .manifest(Some(&fixture.member_user_id), current(&fixture))
    .await
    .unwrap();
  assert!(after_hint.entries.iter().any(|entry| entry.key == "redis-key"));

  subscriber.stop().await;
  let mut transaction = pod_b.store.begin_snapshot().await.unwrap();
  let current_source = BlobAccessStore::load_source(&mut transaction, &current(&fixture))
    .await
    .unwrap();
  transaction.commit().await.unwrap();
  let current_markdown = affine_doc_loader::export_markdown_source(&current_source.blob, &fixture.doc_id, None)
    .unwrap()
    .markdown;
  let loss_update = affine_doc_loader::update_doc(
    &current_source.blob,
    &format!("{current_markdown}\n![loss](blob://loss-key)"),
    &fixture.doc_id,
  )
  .unwrap();
  append_updates(
    &fixture.pool,
    None,
    true,
    fixture.workspace_id.clone(),
    fixture.doc_id.clone(),
    vec![loss_update.into()],
    None,
    None,
  )
  .await
  .unwrap();
  let after_loss = pod_b
    .manifest(Some(&fixture.member_user_id), current(&fixture))
    .await
    .unwrap();
  assert!(after_loss.entries.iter().any(|entry| entry.key == "loss-key"));
  publisher.stop().await;
  teardown(&fixture).await;
}

#[tokio::test]
async fn workspace_page_uses_body_identity_independently_of_root_directory() {
  let _guard = BLOB_ACCESS_TEST_LOCK.lock().await;
  let Some(fixture) = setup().await else {
    return;
  };
  let live_doc_id = fixture.doc_id.clone();
  let second_doc_id = format!("second-{}", Uuid::new_v4().simple());
  let root = affine_doc_loader::add_doc_to_root_doc(Vec::new(), &live_doc_id, None).unwrap();
  let second_root_update = affine_doc_loader::add_doc_to_root_doc(root.clone(), &second_doc_id, None).unwrap();
  sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,now())")
    .bind(&fixture.workspace_id)
    .bind(root.clone())
    .execute(&fixture.pool)
    .await
    .unwrap();
  sqlx::query("INSERT INTO updates(workspace_id,guid,blob,created_at) VALUES($1,$1,$2,now())")
    .bind(&fixture.workspace_id)
    .bind(second_root_update.clone())
    .execute(&fixture.pool)
    .await
    .unwrap();
  let second = affine_doc_loader::build_full_doc("Second", "![same](blob://completed-key)", &second_doc_id).unwrap();
  sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,now())")
    .bind(&fixture.workspace_id)
    .bind(&second_doc_id)
    .bind(second)
    .execute(&fixture.pool)
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO doc_grants(workspace_id,doc_id,principal_type,principal_id,role) VALUES($1,$2,'user',$3,'reader')",
  )
  .bind(&fixture.workspace_id)
  .bind(&second_doc_id)
  .bind(&fixture.direct_user_id)
  .execute(&fixture.pool)
  .await
  .unwrap();
  let orphan_id = format!("orphan-{}", Uuid::new_v4().simple());
  let orphan = affine_doc_loader::build_full_doc("Orphan", "![orphan](blob://orphan-key)", &orphan_id).unwrap();
  sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,now())")
    .bind(&fixture.workspace_id)
    .bind(&orphan_id)
    .bind(orphan)
    .execute(&fixture.pool)
    .await
    .unwrap();
  sqlx::query("INSERT INTO blobs(workspace_id,key,size,mime,status) VALUES($1,'orphan-key',7,'image/png','completed')")
    .bind(&fixture.workspace_id)
    .execute(&fixture.pool)
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO workspace_pages(workspace_id,page_id,lifecycle_state,lifecycle_changed_at) \
     VALUES($1,$2,'trashed',now())",
  )
  .bind(&fixture.workspace_id)
  .bind(&orphan_id)
  .execute(&fixture.pool)
  .await
  .unwrap();
  let output = service(&fixture)
    .workspace_manifest(WorkspaceManifestRequestV1 {
      actor_user_id: fixture.member_user_id.clone(),
      workspace_id: fixture.workspace_id.clone(),
      cursor: None,
      limit: Some(100),
    })
    .await
    .unwrap();
  assert!(
    service(&fixture)
      .workspace_manifest(WorkspaceManifestRequestV1 {
        actor_user_id: fixture.direct_user_id.clone(),
        workspace_id: fixture.workspace_id.clone(),
        cursor: None,
        limit: Some(100),
      })
      .await
      .is_err(),
    "a direct document grant must not bypass the workspace member-only manifest gate"
  );
  assert!(output.entries.iter().any(|entry| entry.key == "orphan-key"));
  let same_key_sources = output
    .entries
    .iter()
    .filter(|entry| entry.key == "completed-key")
    .map(|entry| entry.source.doc_id())
    .collect::<Vec<_>>();
  assert_eq!(same_key_sources, vec![live_doc_id.as_str(), second_doc_id.as_str()]);

  let many_refs = affine_doc_loader::build_full_doc(
    "Many",
    "![same](blob://completed-key) ![a](blob://page-a) ![b](blob://page-b) ![c](blob://page-c)",
    &live_doc_id,
  )
  .unwrap();
  sqlx::query(
    "UPDATE snapshots SET blob=$3,updated_at=updated_at + interval '1 millisecond' WHERE workspace_id=$1 AND guid=$2",
  )
  .bind(&fixture.workspace_id)
  .bind(&live_doc_id)
  .bind(many_refs)
  .execute(&fixture.pool)
  .await
  .unwrap();
  for key in ["page-a", "page-b", "page-c"] {
    sqlx::query("INSERT INTO blobs(workspace_id,key,size,mime,status) VALUES($1,$2,7,'image/png','completed')")
      .bind(&fixture.workspace_id)
      .bind(key)
      .execute(&fixture.pool)
      .await
      .unwrap();
  }
  let paging_service = service(&fixture);
  let mut cursor = None;
  let mut paged = Vec::new();
  loop {
    let page = paging_service
      .workspace_manifest(WorkspaceManifestRequestV1 {
        actor_user_id: fixture.member_user_id.clone(),
        workspace_id: fixture.workspace_id.clone(),
        cursor,
        limit: Some(2),
      })
      .await
      .unwrap();
    assert!(page.entries.len() <= 2);
    paged.extend(
      page
        .entries
        .iter()
        .map(|entry| (entry.source.doc_id().to_string(), entry.key.clone())),
    );
    let Some(next) = page.next_cursor else { break };
    cursor = Some(next);
  }
  assert_eq!(paged.len(), 6);
  assert_eq!(paged.iter().filter(|(_, key)| key == "completed-key").count(), 2);

  let mut complete_root = Doc::default();
  complete_root.apply_update_from_binary_v1(&root).unwrap();
  complete_root.apply_update_from_binary_v1(&second_root_update).unwrap();
  let source_count = usize::try_from(SOURCE_PAGE_LIMIT).unwrap() + 2;
  let large_source_padding = "x".repeat(512 * 1024);
  for index in 0..source_count {
    let doc_id = format!("bounded-{index:02}");
    let current = complete_root.encode_update_v1().unwrap();
    let update = affine_doc_loader::add_doc_to_root_doc(current, &doc_id, None).unwrap();
    complete_root.apply_update_from_binary_v1(&update).unwrap();
    let key = format!("bounded-key-{index:02}");
    let doc = affine_doc_loader::build_full_doc(
      "Bounded",
      &format!("{large_source_padding} ![bounded](blob://{key})"),
      &doc_id,
    )
    .unwrap();
    assert!(doc.len() < MAX_SOURCE_BINARY_BYTES);
    sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,now())")
      .bind(&fixture.workspace_id)
      .bind(&doc_id)
      .bind(doc)
      .execute(&fixture.pool)
      .await
      .unwrap();
    sqlx::query("INSERT INTO blobs(workspace_id,key,size,mime,status) VALUES($1,$2,7,'image/png','completed')")
      .bind(&fixture.workspace_id)
      .bind(key)
      .execute(&fixture.pool)
      .await
      .unwrap();
  }
  sqlx::query("DELETE FROM updates WHERE workspace_id=$1 AND guid=$1")
    .bind(&fixture.workspace_id)
    .execute(&fixture.pool)
    .await
    .unwrap();
  sqlx::query(
    "UPDATE snapshots SET blob=$2,updated_at=updated_at + interval '1 millisecond' WHERE workspace_id=$1 AND guid=$1",
  )
  .bind(&fixture.workspace_id)
  .bind(complete_root.encode_update_v1().unwrap())
  .execute(&fixture.pool)
  .await
  .unwrap();
  let bounded = service(&fixture)
    .workspace_manifest(WorkspaceManifestRequestV1 {
      actor_user_id: fixture.member_user_id.clone(),
      workspace_id: fixture.workspace_id.clone(),
      cursor: None,
      limit: Some(100),
    })
    .await
    .unwrap();
  assert_eq!(bounded.entries.len(), source_count + 6);
  assert!(bounded.next_cursor.is_none());

  sqlx::query("DELETE FROM doc_grants WHERE workspace_id=$1 AND doc_id=$2 AND principal_id=$3")
    .bind(&fixture.workspace_id)
    .bind(&live_doc_id)
    .bind(&fixture.direct_user_id)
    .execute(&fixture.pool)
    .await
    .unwrap();
  assert!(
    service(&fixture)
      .manifest(
        Some(&fixture.direct_user_id),
        SourceIdentity::CurrentDoc {
          workspace_id: fixture.workspace_id.clone(),
          doc_id: live_doc_id.clone(),
        },
      )
      .await
      .is_err()
  );
  assert_eq!(
    service(&fixture)
      .manifest(
        Some(&fixture.direct_user_id),
        SourceIdentity::CurrentDoc {
          workspace_id: fixture.workspace_id.clone(),
          doc_id: second_doc_id,
        },
      )
      .await
      .unwrap()
      .entries[0]
      .key,
    "completed-key"
  );

  let full_root = affine_doc_loader::add_doc_to_root_doc(Vec::new(), "base", None).unwrap();
  let incomplete_delta = affine_doc_loader::add_doc_to_root_doc(full_root, "delta-only", None).unwrap();
  sqlx::query("DELETE FROM updates WHERE workspace_id=$1 AND guid=$1")
    .bind(&fixture.workspace_id)
    .execute(&fixture.pool)
    .await
    .unwrap();
  sqlx::query(
    "UPDATE snapshots SET blob=$2,updated_at=updated_at + interval '1 millisecond' WHERE workspace_id=$1 AND guid=$1",
  )
  .bind(&fixture.workspace_id)
  .bind(incomplete_delta)
  .execute(&fixture.pool)
  .await
  .unwrap();
  let mut transaction = fixture.pool.begin().await.unwrap();
  let ids = BlobAccessStore::page_doc_ids(&mut transaction, &fixture.workspace_id, None, false, 100)
    .await
    .unwrap();
  assert!(ids.contains(&orphan_id));
  assert!(ids.contains(&live_doc_id));
  let full = crate::runtime::document_state::load_workspace_doc_states_in(&mut transaction, &fixture.workspace_id)
    .await
    .unwrap();
  assert_eq!(ids, full.into_iter().map(|state| state.doc_id).collect::<Vec<_>>());
  let mut cursor = None;
  let mut paged_ids = Vec::new();
  loop {
    let page = BlobAccessStore::page_doc_ids(&mut transaction, &fixture.workspace_id, cursor.as_deref(), false, 2)
      .await
      .unwrap();
    if page.is_empty() {
      break;
    }
    cursor = page.last().cloned();
    paged_ids.extend(page);
  }
  assert_eq!(paged_ids, ids);
  transaction.commit().await.unwrap();
  let manifest = service(&fixture)
    .workspace_manifest(WorkspaceManifestRequestV1 {
      actor_user_id: fixture.member_user_id.clone(),
      workspace_id: fixture.workspace_id.clone(),
      cursor: None,
      limit: Some(100),
    })
    .await
    .unwrap();
  assert_eq!(manifest.entries.len(), bounded.entries.len());
  assert!(
    manifest
      .entries
      .iter()
      .all(|entry| entry.source.doc_id() != fixture.workspace_id)
  );
  teardown(&fixture).await;
}

#[tokio::test]
async fn blob_stream_is_chunked_and_rechecks_acl_before_first_response_bytes() {
  use crate::runtime::object_storage::types::ObjectPutMetadata;

  let _guard = BLOB_ACCESS_TEST_LOCK.lock().await;
  let Some(fixture) = setup().await else {
    return;
  };
  let temp = tempfile::tempdir().unwrap();
  let config = serde_json::json!({
    "storages": {
      "blob.storage": {
        "provider": "fs",
        "bucket": "blobs",
        "config": { "path": temp.path() }
      }
    }
  });
  let storage = Arc::new(ObjectStorageService::from_config_json(&config.to_string()).unwrap());
  let body = vec![7_u8; STREAM_CHUNK_BYTES * 2 + 17];
  let locator = ObjectLocator::new(
    StorageScope::Blob,
    ObjectKey::new(format!("{}/completed-key", fixture.workspace_id)).unwrap(),
  );
  storage
    .put(
      &locator,
      body.clone(),
      ObjectPutMetadata {
        content_type: Some("image/png".to_string()),
        content_length: Some(body.len() as i64),
        checksum_crc32: None,
      },
    )
    .await
    .unwrap();
  sqlx::query("UPDATE blobs SET size=$3 WHERE workspace_id=$1 AND key=$2")
    .bind(&fixture.workspace_id)
    .bind("completed-key")
    .bind(body.len() as i32)
    .execute(&fixture.pool)
    .await
    .unwrap();
  let service = Arc::new(BlobAccessService::new(
    fixture.pool.clone(),
    storage.clone(),
    Deployment::Cloud,
    PermissionTelemetry::default(),
  ));
  let opened = service
    .open_read(
      Some(&fixture.direct_user_id),
      current(&fixture),
      "completed-key".to_string(),
    )
    .await
    .unwrap();
  let stream_id = Uuid::parse_str(&opened.stream_id).unwrap();
  sqlx::query("DELETE FROM doc_grants WHERE workspace_id=$1 AND doc_id=$2 AND principal_id=$3")
    .bind(&fixture.workspace_id)
    .bind(&fixture.doc_id)
    .bind(&fixture.direct_user_id)
    .execute(&fixture.pool)
    .await
    .unwrap();
  assert!(service.read_chunk(stream_id).await.is_err());

  let opened = service
    .open_read(
      Some(&fixture.member_user_id),
      current(&fixture),
      "completed-key".to_string(),
    )
    .await
    .unwrap();
  let stream_id = Uuid::parse_str(&opened.stream_id).unwrap();
  let first = service.read_chunk(stream_id).await.unwrap();
  assert!(!first.done);
  sqlx::query("UPDATE blobs SET deleted_at=now() WHERE workspace_id=$1 AND key=$2")
    .bind(&fixture.workspace_id)
    .bind("completed-key")
    .execute(&fixture.pool)
    .await
    .unwrap();
  service.age_stream_verification(stream_id, Duration::from_secs(6)).await;
  storage.delete(&locator).await.unwrap();
  let error = match service.read_chunk(stream_id).await {
    Ok(_) => panic!("deleted blob stream must fail before object storage"),
    Err(error) => error,
  };
  assert_eq!(error.to_string(), "blob_not_completed");
  sqlx::query("UPDATE blobs SET deleted_at=NULL WHERE workspace_id=$1 AND key=$2")
    .bind(&fixture.workspace_id)
    .bind("completed-key")
    .execute(&fixture.pool)
    .await
    .unwrap();
  storage
    .put(
      &locator,
      body.clone(),
      ObjectPutMetadata {
        content_type: Some("image/png".to_string()),
        content_length: Some(body.len() as i64),
        checksum_crc32: None,
      },
    )
    .await
    .unwrap();

  let opened = service
    .open_read(
      Some(&fixture.member_user_id),
      current(&fixture),
      "completed-key".to_string(),
    )
    .await
    .unwrap();
  let stream_id = Uuid::parse_str(&opened.stream_id).unwrap();
  let mut streamed = Vec::new();
  let mut chunk_index = 0_usize;
  loop {
    if chunk_index == 1 {
      let collaborative_update = Doc::default().encode_update_v1().unwrap();
      sqlx::query("INSERT INTO updates(workspace_id,guid,blob,created_at) VALUES($1,$2,$3,now())")
        .bind(&fixture.workspace_id)
        .bind(&fixture.doc_id)
        .bind(collaborative_update)
        .execute(&fixture.pool)
        .await
        .unwrap();
      service.age_stream_verification(stream_id, Duration::from_secs(6)).await;
    }
    let chunk = service.read_chunk(stream_id).await.unwrap();
    assert!(chunk.body.len() <= STREAM_CHUNK_BYTES);
    streamed.extend_from_slice(&chunk.body);
    chunk_index += 1;
    if chunk.done {
      break;
    }
  }
  assert_eq!(streamed, body);

  let opened = service
    .open_read(
      Some(&fixture.member_user_id),
      current(&fixture),
      "completed-key".to_string(),
    )
    .await
    .unwrap();
  let stream_id = Uuid::parse_str(&opened.stream_id).unwrap();
  service.age_stream(stream_id, Duration::from_secs(61)).await;
  service.start_stream_cleanup();
  tokio::time::sleep(Duration::from_millis(50)).await;
  let Err(error) = service.read_chunk(stream_id).await else {
    panic!("expired stream remained readable");
  };
  assert_eq!(error.to_string(), "blob_stream_not_found");
  teardown(&fixture).await;
}

#[tokio::test]
async fn manifest_and_open_read_cache_hit_and_current_doc_retry_on_conflict() {
  use crate::runtime::object_storage::types::ObjectPutMetadata;

  let _guard = BLOB_ACCESS_TEST_LOCK.lock().await;
  let Some(fixture) = setup().await else {
    return;
  };
  let temp = tempfile::tempdir().unwrap();
  let storage_config = serde_json::json!({
    "storages": {
      "blob.storage": {
        "provider": "fs",
        "bucket": "blobs",
        "config": { "path": temp.path() }
      }
    }
  });
  let storage = Arc::new(ObjectStorageService::from_config_json(&storage_config.to_string()).unwrap());
  for key in ["completed-key", "retry-key", "open-retry-key"] {
    let body = b"1234567".to_vec();
    let locator = ObjectLocator::new(
      StorageScope::Blob,
      ObjectKey::new(format!("{}/{key}", fixture.workspace_id)).unwrap(),
    );
    storage
      .put(
        &locator,
        body,
        ObjectPutMetadata {
          content_type: Some("image/png".to_string()),
          content_length: Some(7),
          checksum_crc32: None,
        },
      )
      .await
      .unwrap();
  }
  let service = BlobAccessService::new(
    fixture.pool.clone(),
    storage,
    Deployment::Cloud,
    PermissionTelemetry::default(),
  );
  let source = current(&fixture);

  let first = service
    .manifest(Some(&fixture.member_user_id), source.clone())
    .await
    .unwrap();
  assert_eq!(first.entries.len(), 1);
  assert_eq!(first.entries[0].key, "completed-key");
  assert_eq!(service.source_loads(), 1);

  let second = service
    .manifest(Some(&fixture.member_user_id), source.clone())
    .await
    .unwrap();
  assert_eq!(second.entries.len(), 1);
  assert_eq!(second.entries[0].key, "completed-key");
  assert_eq!(service.source_loads(), 1);

  let opened_hit = service
    .open_read(
      Some(&fixture.member_user_id),
      source.clone(),
      "completed-key".to_string(),
    )
    .await
    .unwrap();
  assert_eq!(opened_hit.size, 7);
  assert_eq!(service.source_loads(), 1);

  service.cache.invalidate(&source).await;
  for key in ["retry-key", "open-retry-key"] {
    sqlx::query(
      "INSERT INTO blobs(workspace_id,key,size,mime,status) VALUES($1,$2,7,'image/png','completed'::\"BlobStatus\")",
    )
    .bind(&fixture.workspace_id)
    .bind(key)
    .execute(&fixture.pool)
    .await
    .unwrap();
  }
  let updated_doc = affine_doc_loader::build_full_doc(
    "Blob doc",
    "![completed](blob://completed-key) ![retry](blob://retry-key)",
    &fixture.doc_id,
  )
  .unwrap();
  {
    let pool = fixture.pool.clone();
    let workspace_id = fixture.workspace_id.clone();
    let doc_id = fixture.doc_id.clone();
    let updated_doc = updated_doc.clone();
    service
      .set_before_confirm_hook(Some(Box::new(move |attempt| {
        let pool = pool.clone();
        let workspace_id = workspace_id.clone();
        let doc_id = doc_id.clone();
        let updated_doc = updated_doc.clone();
        Box::pin(async move {
          if attempt == 0 {
            sqlx::query(
              "UPDATE snapshots SET blob=$3, updated_at=updated_at + interval '10 milliseconds' WHERE workspace_id=$1 \
               AND guid=$2",
            )
            .bind(&workspace_id)
            .bind(&doc_id)
            .bind(&updated_doc)
            .execute(&pool)
            .await
            .unwrap();
          }
        })
      })))
      .await;
  }
  let manifest_after_retry = service
    .manifest(Some(&fixture.member_user_id), source.clone())
    .await
    .unwrap();
  let keys: Vec<&str> = manifest_after_retry
    .entries
    .iter()
    .map(|entry| entry.key.as_str())
    .collect();
  assert_eq!(keys, vec!["completed-key", "retry-key"]);

  service.cache.invalidate(&source).await;
  let open_updated_doc = affine_doc_loader::build_full_doc(
    "Blob doc",
    "![completed](blob://completed-key) ![open](blob://open-retry-key)",
    &fixture.doc_id,
  )
  .unwrap();
  {
    let pool = fixture.pool.clone();
    let workspace_id = fixture.workspace_id.clone();
    let doc_id = fixture.doc_id.clone();
    let open_updated_doc = open_updated_doc.clone();
    service
      .set_before_confirm_hook(Some(Box::new(move |attempt| {
        let pool = pool.clone();
        let workspace_id = workspace_id.clone();
        let doc_id = doc_id.clone();
        let open_updated_doc = open_updated_doc.clone();
        Box::pin(async move {
          if attempt == 0 {
            sqlx::query(
              "UPDATE snapshots SET blob=$3, updated_at=updated_at + interval '10 milliseconds' WHERE workspace_id=$1 \
               AND guid=$2",
            )
            .bind(&workspace_id)
            .bind(&doc_id)
            .bind(&open_updated_doc)
            .execute(&pool)
            .await
            .unwrap();
          }
        })
      })))
      .await;
  }
  let opened_after_retry = service
    .open_read(
      Some(&fixture.member_user_id),
      source.clone(),
      "open-retry-key".to_string(),
    )
    .await
    .unwrap();
  assert_eq!(opened_after_retry.size, 7);

  service.cache.invalidate(&source).await;
  {
    let pool = fixture.pool.clone();
    let workspace_id = fixture.workspace_id.clone();
    let doc_id = fixture.doc_id.clone();
    service
      .set_before_confirm_hook(Some(Box::new(move |_attempt| {
        let pool = pool.clone();
        let workspace_id = workspace_id.clone();
        let doc_id = doc_id.clone();
        Box::pin(async move {
          sqlx::query(
            "UPDATE snapshots SET updated_at=updated_at + interval '10 milliseconds' WHERE workspace_id=$1 AND guid=$2",
          )
          .bind(&workspace_id)
          .bind(&doc_id)
          .execute(&pool)
          .await
          .unwrap();
        })
      })))
      .await;
  }
  let manifest_error = match service.manifest(Some(&fixture.member_user_id), source.clone()).await {
    Ok(_) => panic!("exhausted manifest retries must return blob_source_changed"),
    Err(error) => error,
  };
  assert_eq!(manifest_error.to_string(), "blob_source_changed");

  let open_error = match service
    .open_read(
      Some(&fixture.member_user_id),
      source.clone(),
      "open-retry-key".to_string(),
    )
    .await
  {
    Ok(_) => panic!("exhausted open_read retries must return blob_source_changed"),
    Err(error) => error,
  };
  assert_eq!(open_error.to_string(), "blob_source_changed");

  service.set_before_confirm_hook(None).await;
  teardown(&fixture).await;
}
