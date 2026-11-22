//! The community server enforces stored document roles on HTTP, sync, and search.
//! It can only revoke a grant or restore the inherited default role.

use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

use axum::{Router, body::Body};
use http::{Request, StatusCode, header};
use serde_json::{Value, json};
use server_db::{DbConfig, ServerDb};
use server_http::{AppState, RuntimeConfig, build_router};
use server_search::{
  SearchConfig, SearchOptions, SearchPagination, SearchQuery, SearchRequest, SearchRuntime, SearchTable,
};
use server_spi::{CommunityExtension, CommunityQuotaGate};
use server_sync::{permissions::DocAction, storage::SyncStorage};
use test_db_harness::{
  migrations::MigrationSet,
  pg::{DEFAULT_LEASE_TTL, PgCluster},
};
use tower::ServiceExt as _;
use uuid::Uuid;

#[path = "../../server-search/tests/support/test_doc.rs"]
mod test_doc;

const WORKSPACE: &str = "ws-acl";
const DOCS: [&str; 4] = ["doc-none", "doc-readonly", "doc-granted", "doc-public"];

struct Fixture {
  db: ServerDb,
  router: Router,
  sync: SyncStorage,
  search: SearchRuntime,
}

impl Fixture {
  async fn new(database_url: String) -> Self {
    let db = ServerDb::connect(DbConfig::new(&database_url))
      .await
      .expect("connect test database");
    sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
      .execute(db.pool())
      .await
      .expect("reset schema");
    db.ensure_schema_ready().await.expect("ensure schema");
    sqlx::raw_sql(
      "INSERT INTO workspaces (id) VALUES ('ws-acl');
       INSERT INTO doc_access_policies (workspace_id, doc_id, visibility, public_role, member_default_role, published_at)
       VALUES ('ws-acl', 'doc-none', 'private', NULL, 'none', NULL),
              ('ws-acl', 'doc-readonly', 'private', NULL, 'reader', NULL),
              ('ws-acl', 'doc-granted', 'private', NULL, 'none', NULL),
              ('ws-acl', 'doc-public', 'public', 'external', 'none', now());
       INSERT INTO storage_reconciliation_checkpoints (kind, scope, status, completed_at)
       VALUES ('workspace_doc_lifecycle_activation', 'global', 'active', now()),
              ('workspace_doc_lifecycle', 'ws-acl', 'completed', now());",
    )
    .execute(db.pool())
    .await
    .expect("seed workspace and policies");
    for doc_id in DOCS {
      sqlx::query("INSERT INTO snapshots (workspace_id, guid, blob, updated_at) VALUES ($1, $2, $3, now())")
        .bind(WORKSPACE)
        .bind(doc_id)
        .bind(test_doc::build_test_doc(doc_id, "keyword nebula", doc_id))
        .execute(db.pool())
        .await
        .expect("insert snapshot");
      sqlx::query(
        "INSERT INTO workspace_pages (workspace_id, page_id, title, mode, published_at) \
         VALUES ($1, $2, $2, 0, CASE WHEN $2 = 'doc-public' THEN now() END)",
      )
      .bind(WORKSPACE)
      .bind(doc_id)
      .execute(db.pool())
      .await
      .expect("insert page");
    }
    let quota_gate = Arc::new(CommunityQuotaGate::new());
    let state = AppState::new(
      db.clone(),
      None,
      RuntimeConfig::default(),
      Arc::new(CommunityExtension::new()),
    );
    let search = SearchRuntime::new(
      db.pool().clone(),
      quota_gate.clone(),
      SearchConfig {
        enabled: true,
        ..SearchConfig::default()
      },
    )
    .expect("search runtime");
    search.initialize().await.expect("initialize search");
    Self {
      router: build_router(state),
      sync: SyncStorage::with_quota_gate(db.clone(), quota_gate),
      search,
      db,
    }
  }

  /// Adds a user and returns its id and its session cookie.
  async fn user(&self, name: &str, workspace_role: Option<&str>) -> (String, String) {
    let user_id = Uuid::new_v4().to_string();
    let session_id = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO users (id, name, email, registered) VALUES ($1, $2, $2 || '@example.com', true)")
      .bind(&user_id)
      .bind(name)
      .execute(self.db.pool())
      .await
      .expect("insert user");
    sqlx::query("INSERT INTO multiple_users_sessions (id) VALUES ($1)")
      .bind(&session_id)
      .execute(self.db.pool())
      .await
      .expect("insert session");
    sqlx::query(
      "INSERT INTO user_sessions (id, session_id, user_id, expires_at) VALUES ($1, $2, $3, now() + interval '1 day')",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&session_id)
    .bind(&user_id)
    .execute(self.db.pool())
    .await
    .expect("insert user session");
    if let Some(role) = workspace_role {
      sqlx::query(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role, state, source) \
         VALUES ($1, $2, $3, $4, 'active', 'legacy')",
      )
      .bind(Uuid::new_v4().to_string())
      .bind(WORKSPACE)
      .bind(&user_id)
      .bind(role)
      .execute(self.db.pool())
      .await
      .expect("insert member");
    }
    let cookie = format!("affine_session={session_id}; affine_user_id={user_id}");
    (user_id, cookie)
  }

  async fn http_reads(&self, cookie: Option<&str>) -> BTreeSet<&'static str> {
    let mut readable = BTreeSet::new();
    for doc_id in DOCS {
      let route = if cookie.is_some() { "docs" } else { "public-docs" };
      let mut request = Request::get(format!("/api/workspaces/{WORKSPACE}/{route}/{doc_id}"));
      if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
      }
      let response = self
        .router
        .clone()
        .oneshot(request.body(Body::empty()).expect("request"))
        .await
        .expect("response");
      if response.status() == StatusCode::OK {
        readable.insert(doc_id);
      } else {
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{route}/{doc_id}");
      }
    }
    readable
  }

  async fn sync_allows(&self, user_id: &str, action: DocAction) -> BTreeSet<&'static str> {
    let doc_ids = DOCS.map(str::to_owned);
    let allowed = self
      .sync
      .resolve_workspace_doc_permissions(WORKSPACE, user_id, &doc_ids)
      .await
      .expect("sync permissions");
    DOCS
      .into_iter()
      .filter(|doc_id| allowed.get(*doc_id).is_some_and(|actions| actions.contains(&action)))
      .collect()
  }

  async fn search_hits(&self, user_id: &str) -> BTreeSet<String> {
    for _ in 0..12 {
      self.search.reconcile_pending(50).await.expect("reconcile search");
    }
    let request = SearchRequest {
      table: SearchTable::Block,
      query: SearchQuery {
        query_type: "match".to_owned(),
        field: Some("content".to_owned()),
        match_value: Some("nebula".to_owned()),
        query: None,
        queries: None,
        occur: None,
        boost: None,
      },
      options: SearchOptions {
        fields: vec!["docId".to_owned()],
        highlights: vec![],
        pagination: SearchPagination {
          limit: Some(10),
          skip: None,
          cursor: None,
        },
      },
    };
    let result = self
      .search
      .search_authorized(user_id, WORKSPACE, request)
      .await
      .expect("authorized search");
    result["nodes"]
      .as_array()
      .expect("search nodes")
      .iter()
      .map(|node| node["fields"]["doc_id"][0].as_str().expect("doc id").to_owned())
      .collect()
  }

  /// Checks the readable documents. Search leaves out `link_only`: the
  /// documents that a member can read only through their public link.
  async fn assert_member_reads(
    &self,
    case: &str,
    member: &(String, String),
    expected: &[&'static str],
    link_only: &[&'static str],
  ) {
    let (user_id, cookie) = member;
    let expected: BTreeSet<&str> = expected.iter().copied().collect();
    assert_eq!(self.http_reads(Some(cookie)).await, expected, "{case}: HTTP");
    assert_eq!(
      self.sync_allows(user_id, DocAction::Read).await,
      expected,
      "{case}: sync"
    );
    let hits = self.search_hits(user_id).await;
    let searchable: BTreeSet<&str> = expected
      .iter()
      .copied()
      .filter(|doc_id| !link_only.contains(doc_id))
      .collect();
    assert_eq!(
      hits.iter().map(String::as_str).collect::<BTreeSet<_>>(),
      searchable,
      "{case}: search"
    );
  }

  async fn mutate(&self, cookie: &str, mutation: &str, input_type: &str, input: Value) -> Value {
    let query = format!("mutation ($input: {input_type}!) {{ {mutation}(input: $input) }}");
    let response = self
      .router
      .clone()
      .oneshot(
        Request::post("/graphql")
          .header(header::CONTENT_TYPE, "application/json")
          .header(header::COOKIE, cookie)
          .body(Body::from(
            json!({ "query": query, "variables": { "input": input } }).to_string(),
          ))
          .expect("graphql request"),
      )
      .await
      .expect("graphql response");
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
      .await
      .expect("graphql body");
    serde_json::from_slice(&bytes).expect("graphql json")
  }
}

#[test]
fn stored_doc_roles_limit_reads_and_revoke_or_restore_changes_them_on_all_paths() {
  let cluster = PgCluster::from_env_or_docker().expect("test postgres cluster");
  let migrations_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../server/migrations");
  let migrations = MigrationSet::load(&migrations_dir).expect("load migrations");
  let template = cluster.ensure_template(&migrations).expect("migrated template");
  let lease = cluster
    .lease(&template, DEFAULT_LEASE_TTL)
    .expect("lease test database");
  let runtime = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(2)
    .enable_all()
    .build()
    .expect("tokio runtime");
  runtime.block_on(async {
    let fixture = Fixture::new(lease.url().to_owned()).await;
    let owner = fixture.user("owner", Some("owner")).await;
    let member = fixture.user("member", Some("member")).await;
    let granted = fixture.user("granted", Some("member")).await;
    let outsider = fixture.user("outsider", None).await;
    sqlx::query(
      "INSERT INTO doc_grants (workspace_id, doc_id, principal_type, principal_id, role, granted_by) \
       VALUES ($1, 'doc-granted', 'user', $2, 'reader', $3)",
    )
    .bind(WORKSPACE)
    .bind(&granted.0)
    .bind(&owner.0)
    .execute(fixture.db.pool())
    .await
    .expect("insert grant");

    for (case, user, expected, link_only) in [
      ("owner", &owner, &DOCS[..], &[][..]),
      (
        "member",
        &member,
        &["doc-readonly", "doc-public"][..],
        &["doc-public"][..],
      ),
      (
        "granted member",
        &granted,
        &["doc-readonly", "doc-granted", "doc-public"][..],
        &["doc-public"][..],
      ),
    ] {
      fixture.assert_member_reads(case, user, expected, link_only).await;
    }
    for user in [&member, &granted] {
      assert!(
        fixture.sync_allows(&user.0, DocAction::Update).await.is_empty(),
        "a reader must not write"
      );
    }
    let public_only = BTreeSet::from(["doc-public"]);
    assert_eq!(fixture.http_reads(None).await, public_only);
    assert_eq!(fixture.http_reads(Some(&outsider.1)).await, public_only);

    // The owner revokes the grant and restores the inherited default role of two documents.
    let revoked = fixture
      .mutate(
        &owner.1,
        "revokeDocUserRoles",
        "RevokeDocUserRoleInput",
        json!({ "workspaceId": WORKSPACE, "docId": "doc-granted", "userId": granted.0 }),
      )
      .await;
    assert_eq!(revoked["data"]["revokeDocUserRoles"], true, "{revoked}");
    fixture
      .assert_member_reads(
        "revoked member",
        &granted,
        &["doc-readonly", "doc-public"],
        &["doc-public"],
      )
      .await;
    for doc_id in ["doc-none", "doc-public"] {
      let restored = fixture
        .mutate(
          &owner.1,
          "updateDocDefaultRole",
          "UpdateDocDefaultRoleInput",
          json!({ "workspaceId": WORKSPACE, "docId": doc_id, "role": "Manager" }),
        )
        .await;
      assert_eq!(restored["data"]["updateDocDefaultRole"], true, "{doc_id}: {restored}");
    }
    fixture
      .assert_member_reads(
        "restored default",
        &member,
        &["doc-none", "doc-readonly", "doc-public"],
        &[],
      )
      .await;
    assert_eq!(fixture.http_reads(None).await, public_only, "the public link must stay");

    fixture.db.pool().close().await;
  });
}
