//! Single-pool PostgreSQL layer with 4-tier bounded semaphore admission,
//! per-connection timeouts, task-local query counters, and dual-track `v0.27.5`
//! schema readiness.

pub mod error;
pub mod metrics;
pub mod phase_a_compat;
pub mod schema;
pub mod sessions;

use std::{
  future::Future,
  marker::PhantomData,
  ops::{Deref, DerefMut},
  pin::Pin,
  str::FromStr,
  sync::Arc,
};

use futures_util::{future::BoxFuture, stream::BoxStream};
use server_types::ServerRole;
use sqlx::{
  Connection as _, Describe, Either, Execute, Executor as _, PgConnection, PgPool, Postgres, Transaction,
  pool::PoolConnection,
  postgres::{PgConnectOptions, PgPoolOptions, PgQueryResult, PgRow, PgStatement, PgTypeInfo},
};
pub use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::Semaphore;

pub use crate::{
  error::DbError,
  metrics::{QueryCountersSnapshot, current_query_counters, record_query, with_query_scope},
  schema::{SchemaReadiness, bundled_0275_migration_manifest},
};

pub const DEFAULT_STATEMENT_TIMEOUT_MS: u64 = 5_000;
pub const IDLE_IN_TRANSACTION_SESSION_TIMEOUT: &str = "10s";

const MAX_AUTH_SESSION_PERMITS: usize = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum WorkloadTier {
  InteractiveRead,
  InteractiveWrite,
  WebhookReceipt,
  LongQuery,
  AuthSession,
}

impl WorkloadTier {
  const fn general_index(self) -> Option<usize> {
    match self {
      Self::InteractiveRead => Some(0),
      Self::InteractiveWrite => Some(1),
      Self::WebhookReceipt => Some(2),
      Self::LongQuery => Some(3),
      Self::AuthSession => None,
    }
  }
}

#[derive(Clone, Debug)]
pub struct DbConfig {
  pub database_url: String,
  pub channel: String,
  pub role: ServerRole,
  pub selfhosted: bool,
  pub max_connections: u32,
  pub statement_timeout_ms: u64,
  pub tier_permits: [usize; 4],
}

impl DbConfig {
  pub fn new(database_url: impl Into<String>) -> Self {
    Self {
      database_url: database_url.into(),
      channel: "stable".to_owned(),
      role: ServerRole::Allinone,
      selfhosted: true,
      max_connections: 20,
      statement_timeout_ms: DEFAULT_STATEMENT_TIMEOUT_MS,
      tier_permits: [12, 8, 4, 2],
    }
  }

  /// Computes the dedicated `WorkloadTier::AuthSession` semaphore size for a
  /// given pool `max_connections`.
  pub fn auth_session_permits(max_connections: u32) -> usize {
    (max_connections as usize).clamp(1, MAX_AUTH_SESSION_PERMITS)
  }

  pub fn application_name(&self) -> String {
    format!("affine:{}:{}:v2", self.channel, self.role.as_str())
  }
}

struct ServerDbInner {
  pool: PgPool,
  connect_options: PgConnectOptions,
  statement_timeout_ms: u64,
  tier_semaphores: [Arc<Semaphore>; 4],
  auth_semaphore: Arc<Semaphore>,
  role: ServerRole,
  selfhosted: bool,
}

#[derive(Clone)]
pub struct ServerDb {
  inner: Arc<ServerDbInner>,
}

/// Pooled connection paired with its workload-tier admission permit.
///
/// Field order ensures the connection returns to the pool before the semaphore
/// permit is released.
#[derive(Debug)]
pub struct TieredConn {
  conn: PoolConnection<Postgres>,
  _permit: OwnedSemaphorePermit,
}

impl TieredConn {
  pub fn as_conn(&mut self) -> &mut PgConnection {
    &mut self.conn
  }
}

impl Deref for TieredConn {
  type Target = PgConnection;

  fn deref(&self) -> &Self::Target {
    &self.conn
  }
}

impl DerefMut for TieredConn {
  fn deref_mut(&mut self) -> &mut Self::Target {
    &mut self.conn
  }
}

impl<'c> sqlx::Executor<'c> for &'c mut TieredConn {
  type Database = Postgres;

  fn fetch_many<'e, 'q: 'e, E>(self, query: E) -> BoxStream<'e, Result<Either<PgQueryResult, PgRow>, sqlx::Error>>
  where
    'c: 'e,
    E: 'q + Execute<'q, Self::Database>,
  {
    metrics::record_query();
    (&mut *self.conn).fetch_many(query)
  }

  fn fetch_optional<'e, 'q: 'e, E>(self, query: E) -> BoxFuture<'e, Result<Option<PgRow>, sqlx::Error>>
  where
    'c: 'e,
    E: 'q + Execute<'q, Self::Database>,
  {
    metrics::record_query();
    (&mut *self.conn).fetch_optional(query)
  }

  fn prepare_with<'e, 'q: 'e>(
    self,
    sql: &'q str,
    parameters: &'e [PgTypeInfo],
  ) -> BoxFuture<'e, Result<PgStatement<'q>, sqlx::Error>>
  where
    'c: 'e,
  {
    (&mut *self.conn).prepare_with(sql, parameters)
  }

  fn describe<'e, 'q: 'e>(self, sql: &'q str) -> BoxFuture<'e, Result<Describe<Self::Database>, sqlx::Error>>
  where
    'c: 'e,
  {
    (&mut *self.conn).describe(sql)
  }
}

/// Starts a pooled PostgreSQL transaction that stays cancel-safe after
/// `BEGIN` leaves the socket.
///
/// Pool checkout stays on the caller task so cancellation stops queue waits.
/// A spawned task runs `BEGIN` so a dropped caller triggers a clean `ROLLBACK`.
pub async fn begin_pool_tx(pool: &PgPool) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
  let conn = pool.acquire().await?;
  tokio::spawn(async move { Transaction::begin(conn, None).await })
    .await
    .map_err(|err| sqlx::Error::Protocol(format!("transaction begin task failed: {err}")))?
}

/// Commits a pooled transaction in a spawned task.
///
/// Caller cancellation does not queue a second `ROLLBACK` on drop.
pub async fn commit_pool_tx(tx: Transaction<'static, Postgres>) -> Result<(), sqlx::Error> {
  tokio::spawn(async move { tx.commit().await })
    .await
    .map_err(|err| sqlx::Error::Protocol(format!("transaction commit task failed: {err}")))?
}

/// Rolls back a pooled transaction in a spawned task.
///
/// Caller cancellation does not queue a second `ROLLBACK` on drop.
pub async fn rollback_pool_tx(tx: Transaction<'static, Postgres>) -> Result<(), sqlx::Error> {
  tokio::spawn(async move { tx.rollback().await })
    .await
    .map_err(|err| sqlx::Error::Protocol(format!("transaction rollback task failed: {err}")))?
}

/// Holds a started transaction and its admission permit until handoff.
///
/// If the caller drops before taking ownership, `Drop` runs `ROLLBACK` before
/// releasing the permit.
struct PendingTieredTx(Option<(Transaction<'static, Postgres>, OwnedSemaphorePermit)>);

impl PendingTieredTx {
  fn into_tiered_tx<'a>(mut self) -> TieredTx<'a> {
    let (tx, permit) = self.0.take().expect("pending tiered transaction already taken");
    TieredTx {
      tx,
      _permit: permit,
      _lifetime: PhantomData,
    }
  }
}

impl Drop for PendingTieredTx {
  fn drop(&mut self) {
    if let Some((tx, permit)) = self.0.take()
      && let Ok(handle) = tokio::runtime::Handle::try_current()
    {
      handle.spawn(async move {
        let _ = tx.rollback().await;
        drop(permit);
      });
    }
  }
}

/// Active transaction paired with its workload-tier admission permit.
///
/// Field order drops the transaction before the semaphore permit.
#[derive(Debug)]
pub struct TieredTx<'a> {
  tx: Transaction<'static, Postgres>,
  _permit: OwnedSemaphorePermit,
  _lifetime: PhantomData<&'a ()>,
}

impl TieredTx<'_> {
  pub fn tx_mut(&mut self) -> &mut Transaction<'static, Postgres> {
    &mut self.tx
  }

  pub async fn commit(self) -> Result<(), DbError> {
    let Self { tx, _permit, .. } = self;
    tokio::spawn(async move {
      let result = tx.commit().await;
      drop(_permit);
      result
    })
    .await
    .map_err(|err| sqlx::Error::Protocol(format!("transaction commit task failed: {err}")))??;
    Ok(())
  }

  pub async fn rollback(self) -> Result<(), DbError> {
    let Self { tx, _permit, .. } = self;
    tokio::spawn(async move {
      let result = tx.rollback().await;
      drop(_permit);
      result
    })
    .await
    .map_err(|err| sqlx::Error::Protocol(format!("transaction rollback task failed: {err}")))??;
    Ok(())
  }
}

impl Deref for TieredTx<'_> {
  type Target = PgConnection;

  fn deref(&self) -> &Self::Target {
    &self.tx
  }
}

impl DerefMut for TieredTx<'_> {
  fn deref_mut(&mut self) -> &mut Self::Target {
    &mut self.tx
  }
}

impl<'c> sqlx::Executor<'c> for &'c mut TieredTx<'_> {
  type Database = Postgres;

  fn fetch_many<'e, 'q: 'e, E>(self, query: E) -> BoxStream<'e, Result<Either<PgQueryResult, PgRow>, sqlx::Error>>
  where
    'c: 'e,
    E: 'q + Execute<'q, Self::Database>,
  {
    metrics::record_query();
    (&mut *self.tx).fetch_many(query)
  }

  fn fetch_optional<'e, 'q: 'e, E>(self, query: E) -> BoxFuture<'e, Result<Option<PgRow>, sqlx::Error>>
  where
    'c: 'e,
    E: 'q + Execute<'q, Self::Database>,
  {
    metrics::record_query();
    (&mut *self.tx).fetch_optional(query)
  }

  fn prepare_with<'e, 'q: 'e>(
    self,
    sql: &'q str,
    parameters: &'e [PgTypeInfo],
  ) -> BoxFuture<'e, Result<PgStatement<'q>, sqlx::Error>>
  where
    'c: 'e,
  {
    (&mut *self.tx).prepare_with(sql, parameters)
  }

  fn describe<'e, 'q: 'e>(self, sql: &'q str) -> BoxFuture<'e, Result<Describe<Self::Database>, sqlx::Error>>
  where
    'c: 'e,
  {
    (&mut *self.tx).describe(sql)
  }
}

impl ServerDb {
  pub async fn connect(config: DbConfig) -> Result<Self, DbError> {
    if config.max_connections == 0 {
      return Err(DbError::InvalidConfig("max_connections must be > 0".to_owned()));
    }
    if config.statement_timeout_ms == 0 {
      return Err(DbError::InvalidConfig("statement_timeout_ms must be > 0".to_owned()));
    }
    if config.tier_permits.contains(&0) {
      return Err(DbError::InvalidConfig(
        "every WorkloadTier permit budget must be > 0".to_owned(),
      ));
    }

    let app_name = config.application_name();
    let connect_options = PgConnectOptions::from_str(&config.database_url)?.application_name(&app_name);
    let statement_timeout_ms = config.statement_timeout_ms;

    let pool = PgPoolOptions::new()
      .min_connections(0)
      .max_connections(config.max_connections)
      .after_connect(move |conn, _meta| {
        Box::pin(async move {
          let setup = format!(
            "SET statement_timeout = '{statement_timeout_ms}ms'; \
             SET idle_in_transaction_session_timeout = '{IDLE_IN_TRANSACTION_SESSION_TIMEOUT}';"
          );
          conn.execute(setup.as_str()).await?;
          Ok(())
        })
      })
      .connect_with(connect_options.clone())
      .await?;

    let tier_semaphores = config.tier_permits.map(|permits| Arc::new(Semaphore::new(permits)));
    let auth_semaphore = Arc::new(Semaphore::new(DbConfig::auth_session_permits(config.max_connections)));

    Ok(Self {
      inner: Arc::new(ServerDbInner {
        pool,
        connect_options,
        statement_timeout_ms,
        tier_semaphores,
        auth_semaphore,
        role: config.role,
        selfhosted: config.selfhosted,
      }),
    })
  }

  pub fn pool(&self) -> &PgPool {
    &self.inner.pool
  }

  pub fn role(&self) -> ServerRole {
    self.inner.role
  }

  pub fn selfhosted(&self) -> bool {
    self.inner.selfhosted
  }

  pub async fn acquire_tiered(&self, tier: WorkloadTier) -> Result<TieredConn, DbError> {
    let permit = self.acquire_tier_permit(tier).await?;
    let conn = self.inner.pool.acquire().await?;
    metrics::record_pool_acquire();
    Ok(TieredConn { conn, _permit: permit })
  }

  pub async fn acquire_tier_permit(&self, tier: WorkloadTier) -> Result<OwnedSemaphorePermit, DbError> {
    let sem = match tier.general_index() {
      Some(idx) => Arc::clone(&self.inner.tier_semaphores[idx]),
      None => Arc::clone(&self.inner.auth_semaphore),
    };
    sem.acquire_owned().await.map_err(|_| DbError::PoolClosed)
  }

  pub async fn begin_with_permit(&self, permit: OwnedSemaphorePermit) -> Result<TieredTx<'_>, DbError> {
    let conn = self.inner.pool.acquire().await?;
    let pending = tokio::spawn(async move {
      let tx = Transaction::begin(conn, None).await?;
      Ok::<_, sqlx::Error>(PendingTieredTx(Some((tx, permit))))
    })
    .await
    .map_err(|err| sqlx::Error::Protocol(format!("transaction begin task failed: {err}")))??;
    metrics::record_pool_acquire();
    metrics::record_transaction();
    Ok(pending.into_tiered_tx())
  }

  pub async fn begin_tiered(&self, tier: WorkloadTier) -> Result<TieredTx<'_>, DbError> {
    let permit = self.acquire_tier_permit(tier).await?;
    self.begin_with_permit(permit).await
  }

  /// Acquires a [`WorkloadTier::LongQuery`] permit, opens a transaction, sets
  /// `LOCAL statement_timeout = '<timeout_ms>ms'`, and runs `f` with a
  /// [`TieredTx`] whose `sqlx::Executor` automatically increments
  /// [`QueryCountersSnapshot::queries`]. The internal `set_config` call does
  /// not increment the business query counter. Commits when `f` returns `Ok`,
  /// or rolls back on error.
  pub async fn with_long_query_timeout<F, T>(&self, timeout_ms: u64, f: F) -> Result<T, DbError>
  where
    F: for<'a, 'b> FnOnce(&'a mut TieredTx<'b>) -> Pin<Box<dyn Future<Output = Result<T, DbError>> + Send + 'a>>,
  {
    if timeout_ms == 0 {
      return Err(DbError::InvalidConfig("long query timeout_ms must be > 0".to_owned()));
    }
    let mut tiered = self.begin_tiered(WorkloadTier::LongQuery).await?;
    let timeout_value = format!("{timeout_ms}ms");
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
      .bind(&timeout_value)
      .execute(&mut **tiered.tx_mut())
      .await?;
    let result = f(&mut tiered).await;
    match result {
      Ok(value) => {
        tiered.commit().await?;
        Ok(value)
      }
      Err(err) => {
        let _ = tiered.rollback().await;
        Err(err)
      }
    }
  }

  /// Opens an unpooled PostgreSQL connection suitable for session-level
  /// advisory locks or `LISTEN`/`NOTIFY`, with default statement and idle
  /// transaction timeouts applied.
  pub async fn dedicated_session_conn(&self) -> Result<PgConnection, DbError> {
    let mut conn = PgConnection::connect_with(&self.inner.connect_options).await?;
    let setup = format!(
      "SET statement_timeout = '{}ms'; \
       SET idle_in_transaction_session_timeout = '{IDLE_IN_TRANSACTION_SESSION_TIMEOUT}';",
      self.inner.statement_timeout_ms
    );
    conn.execute(setup.as_str()).await?;
    Ok(conn)
  }

  /// Runs full database schema and native component migrations under the
  /// advisory lock (idempotent for fresh empty DBs and existing `v0.27.5` DBs).
  pub async fn migrate_schema(&self) -> Result<SchemaReadiness, DbError> {
    schema::migrate_schema_impl(self).await
  }

  /// Performs a strictly read-only schema and prerequisite check with zero DDL
  /// or table writes, suitable for split online roles (`front`, `graphql`,
  /// `worker`) running with non-DDL database credentials.
  pub async fn verify_schema_readonly(&self) -> Result<SchemaReadiness, DbError> {
    schema::verify_schema_readonly_impl(self).await
  }

  /// Ensures the database is ready for this role: only `selfhosted` +
  /// `allinone` runs [`Self::migrate_schema`]; all `cloud` deployments and all
  /// split online roles (`front`, `graphql`, `worker`) run
  /// [`Self::verify_schema_readonly`] with zero DDL.
  pub async fn ensure_schema_ready(&self) -> Result<SchemaReadiness, DbError> {
    if self.selfhosted() && self.role() == ServerRole::Allinone {
      self.migrate_schema().await
    } else {
      self.verify_schema_readonly().await
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn auth_session_permits_clamp_to_pool_size_without_mutating_tier_permits() {
    let cases = [(1u32, 1usize), (2, 2), (4, 4), (5, 4), (20, 4), (32, 4)];
    for (max_connections, expected_auth_permits) in cases {
      assert_eq!(
        DbConfig::auth_session_permits(max_connections),
        expected_auth_permits,
        "max_connections={max_connections}"
      );
    }

    let cfg = DbConfig::new("postgres://localhost/affine");
    assert_eq!(cfg.max_connections, 20);
    assert_eq!(cfg.tier_permits, [12, 8, 4, 2]);
  }
}
