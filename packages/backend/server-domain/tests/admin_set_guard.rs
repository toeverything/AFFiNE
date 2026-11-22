//! Writes that remove an administrator serialize on the admin set lock, reject
//! a self revoke, and keep at least one active administrator.

use server_db::{DbConfig, ServerDb};
use server_domain::users::{ADMIN_FEATURE_NAME, UserService};
use server_spi::{CommunityBillingSpi, CommunityQuotaGate};
use server_types::DomainError;
use test_db_harness::{
  migrations::MigrationSet,
  pg::{DEFAULT_LEASE_TTL, PgCluster},
};
use uuid::Uuid;

fn setup_test_db() -> (test_db_harness::pg::DbLease, tokio::runtime::Runtime, ServerDb) {
  let cluster = PgCluster::from_env_or_docker().expect("test postgres cluster");
  let migrations_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../server/migrations");
  let migrations = MigrationSet::load(&migrations_dir).expect("load migrations");
  let template = cluster.ensure_template(&migrations).expect("ensure template");
  let lease = cluster.lease(&template, DEFAULT_LEASE_TTL).expect("lease test db");
  let db_url = lease.url().to_owned();
  let rt = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .enable_all()
    .build()
    .expect("build tokio runtime");
  let db = rt.block_on(async move {
    let db = ServerDb::connect(DbConfig {
      database_url: db_url,
      channel: "canary".into(),
      role: server_types::ServerRole::Allinone,
      selfhosted: true,
      max_connections: 12,
      statement_timeout_ms: 10_000,
      tier_permits: [12, 8, 4, 4],
    })
    .await
    .expect("connect db");
    sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
      .execute(db.pool())
      .await
      .expect("reset schema");
    db.ensure_schema_ready().await.expect("ensure schema");
    db
  });
  (lease, rt, db)
}

/// Inserts an enabled user with an administrator feature in the given state.
async fn seed_user(db: &ServerDb, label: &str, admin: Option<&str>, disabled: bool) -> String {
  let id = Uuid::new_v4().to_string();
  sqlx::query("INSERT INTO users (id, name, email, registered, disabled) VALUES ($1, $2, $3, true, $4)")
    .bind(&id)
    .bind(label)
    .bind(format!("{label}-{id}@affine.test"))
    .bind(disabled)
    .execute(db.pool())
    .await
    .unwrap();
  let expired_at = match admin {
    None => return id,
    Some("active") => None,
    Some("expired") => Some(chrono::Utc::now() - chrono::Duration::days(1)),
    Some(other) => panic!("unknown admin state {other}"),
  };
  sqlx::query(
    "INSERT INTO user_features (user_id, name, type, reason, activated, expired_at) VALUES ($1, $2, 0, 'test', true, $3)",
  )
  .bind(&id)
  .bind(ADMIN_FEATURE_NAME)
  .bind(expired_at)
  .execute(db.pool())
  .await
  .unwrap();
  id
}

async fn active_admin_ids(db: &ServerDb) -> Vec<String> {
  sqlx::query_scalar(
    "SELECT u.id FROM users u WHERE u.disabled = false AND EXISTS (SELECT 1 FROM user_features f
       WHERE f.user_id = u.id AND f.name = $1 AND f.activated = true
         AND (f.expired_at IS NULL OR f.expired_at > now())) ORDER BY u.id",
  )
  .bind(ADMIN_FEATURE_NAME)
  .fetch_all(db.pool())
  .await
  .unwrap()
}

async fn deactivate_all_admins(db: &ServerDb) {
  sqlx::query("UPDATE user_features SET activated = false WHERE name = $1")
    .bind(ADMIN_FEATURE_NAME)
    .execute(db.pool())
    .await
    .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum Removal {
  Revoke,
  Ban,
  Delete,
}

async fn remove(users: &UserService, removal: Removal, actor: Option<&str>, target: &str) -> Result<(), DomainError> {
  let gate = CommunityQuotaGate::default();
  let billing = CommunityBillingSpi;
  match removal {
    Removal::Revoke => users
      .update_user_features(actor.expect("revoke needs an actor"), target, &[])
      .await
      .map(drop),
    Removal::Ban => users
      .ban_user(actor, target, &gate, &billing)
      .await
      .map(drop)
      .map_err(|e| e.error),
    Removal::Delete => users
      .delete_user(actor, target, &gate, &billing)
      .await
      .map(drop)
      .map_err(|e| e.error),
  }
}

fn debug(result: &Result<(), DomainError>) -> String {
  format!("{result:?}")
}

fn forbidden(code: &str) -> DomainError {
  DomainError::Forbidden(code.to_owned())
}

#[test]
fn admin_removal_rejects_a_self_revoke_and_the_last_active_admin() {
  let (_lease, rt, db) = setup_test_db();
  rt.block_on(async {
    let users = UserService::new(db.clone());
    deactivate_all_admins(&db).await;
    let last = seed_user(&db, "last", Some("active"), false).await;
    let other = seed_user(&db, "other", Some("active"), false).await;
    seed_user(&db, "disabled-admin", Some("active"), true).await;
    seed_user(&db, "expired-admin", Some("expired"), false).await;
    assert_eq!(
      debug(&remove(&users, Removal::Revoke, Some(&last), &last).await),
      debug(&Err(forbidden("cannot_revoke_own_admin")))
    );
    remove(&users, Removal::Revoke, Some(&last), &other).await.unwrap();
    for (removal, actor) in [
      (Removal::Revoke, Some(other.as_str())),
      (Removal::Ban, None),
      (Removal::Delete, None),
    ] {
      let result = remove(&users, removal, actor, &last).await;
      assert_eq!(
        debug(&result),
        debug(&Err(forbidden("cannot_remove_last_admin"))),
        "{removal:?} by {actor:?}"
      );
      assert_eq!(
        active_admin_ids(&db).await,
        vec![last.clone()],
        "{removal:?} by {actor:?}"
      );
    }
  });
}

/// Two administrators remove each other at the same time. A blocker holds both
/// user rows until both writes wait on a lock, so both pass the unlocked early
/// check. Exactly one write wins, and the other finds the last administrator
/// under the admin set lock.
#[test]
fn concurrent_mutual_admin_removals_keep_exactly_one_active_admin() {
  let (_lease, rt, db) = setup_test_db();
  rt.block_on(async {
    let users = UserService::new(db.clone());
    for removal in [Removal::Revoke, Removal::Ban, Removal::Delete] {
      deactivate_all_admins(&db).await;
      let a = seed_user(&db, "a", Some("active"), false).await;
      let b = seed_user(&db, "b", Some("active"), false).await;
      let mut blocker = db.pool().begin().await.unwrap();
      sqlx::query("SELECT id FROM users WHERE id = $1 OR id = $2 FOR UPDATE")
        .bind(&a)
        .bind(&b)
        .fetch_all(&mut *blocker)
        .await
        .unwrap();
      let spawn = |actor: String, target: String| {
        let users = users.clone();
        tokio::spawn(async move { remove(&users, removal, Some(&actor), &target).await })
      };
      let first = spawn(a.clone(), b.clone());
      let second = spawn(b.clone(), a.clone());
      let mut waiting = 0_i64;
      for _ in 0..100_000 {
        waiting = sqlx::query_scalar(
          "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        if waiting >= 2 {
          break;
        }
      }
      assert_eq!(waiting, 2, "{removal:?}: both writes must wait on a lock");
      blocker.commit().await.unwrap();
      let outcomes = [first.await.unwrap(), second.await.unwrap()];
      let wins = outcomes.iter().filter(|r| r.is_ok()).count();
      assert_eq!(wins, 1, "{removal:?}: {outcomes:?}");
      let last_admin = debug(&Err(forbidden("cannot_remove_last_admin")));
      assert!(
        outcomes.iter().any(|r| debug(r) == last_admin),
        "{removal:?}: {outcomes:?}"
      );
      assert_eq!(active_admin_ids(&db).await.len(), 1, "{removal:?}");
    }
  });
}
