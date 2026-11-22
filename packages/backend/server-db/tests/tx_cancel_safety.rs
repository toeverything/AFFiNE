use std::{
  future::Future,
  pin::Pin,
  sync::Arc,
  task::{Context, Poll, Wake, Waker},
};

use postgres::{Client, NoTls};
use server_db::{DbConfig, ServerDb, WorkloadTier, begin_pool_tx, commit_pool_tx, rollback_pool_tx};
use test_db_harness::pg::PgCluster;
use tokio::sync::Notify;

struct EmptyDbGuard {
  admin_url: String,
  db_name: String,
  url: String,
}

impl EmptyDbGuard {
  fn create(cluster: &PgCluster, prefix: &str) -> Self {
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let db_name = format!("test_{prefix}_{}", &suffix[..12]);
    let mut admin = Client::connect(cluster.admin_url(), NoTls).expect("connect test admin");
    admin
      .batch_execute(&format!("CREATE DATABASE \"{db_name}\""))
      .expect("create empty test database");
    let url = cluster.url_for(&db_name);
    Self {
      admin_url: cluster.admin_url().to_owned(),
      db_name,
      url,
    }
  }
}

impl Drop for EmptyDbGuard {
  fn drop(&mut self) {
    if let Ok(mut admin) = Client::connect(&self.admin_url, NoTls) {
      let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.db_name));
    }
  }
}

/// Polls `fut` until it completes or returns `Poll::Pending` `remaining_pending`
/// times, then drops `fut`.
struct DropAfterPending<F> {
  fut: Pin<Box<F>>,
  remaining_pending: usize,
}

impl<F: Future> Future for DropAfterPending<F> {
  type Output = Option<F::Output>;

  fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
    match self.fut.as_mut().poll(cx) {
      Poll::Ready(output) => Poll::Ready(Some(output)),
      Poll::Pending => {
        self.remaining_pending -= 1;
        if self.remaining_pending == 0 {
          Poll::Ready(None)
        } else {
          Poll::Pending
        }
      }
    }
  }
}

async fn drop_after_pending<F: Future>(fut: F, pending_polls: usize) -> Option<F::Output> {
  DropAfterPending {
    fut: Box::pin(fut),
    remaining_pending: pending_polls,
  }
  .await
}

fn test_runtime() -> tokio::runtime::Runtime {
  tokio::runtime::Builder::new_multi_thread()
    .worker_threads(2)
    .enable_all()
    .build()
    .expect("build tokio runtime")
}

async fn assert_no_idle_in_tx(admin_url: &str, db_name: &str) {
  let admin_url = admin_url.to_owned();
  let query_db = db_name.to_owned();
  let count: i64 = tokio::task::spawn_blocking(move || {
    let mut admin = Client::connect(&admin_url, NoTls).expect("connect admin for pg_stat_activity");
    admin
      .query_one(
        "SELECT COUNT(*) FROM pg_stat_activity WHERE datname = $1 AND state LIKE 'idle in transaction%'",
        &[&query_db],
      )
      .expect("query pg_stat_activity")
      .get(0)
  })
  .await
  .expect("join pg_stat_activity check");
  assert_eq!(
    count, 0,
    "database {db_name} still has {count} idle-in-transaction session(s)"
  );
}

struct NotifyWaker(Arc<Notify>);

impl Wake for NotifyWaker {
  fn wake(self: Arc<Self>) {
    self.0.notify_one();
  }

  fn wake_by_ref(self: &Arc<Self>) {
    self.0.notify_one();
  }
}

fn idle_in_tx_pid(admin_url: &str, db_name: &str) -> Option<i32> {
  let admin_url = admin_url.to_owned();
  let db_name = db_name.to_owned();
  std::thread::spawn(move || {
    let mut admin = Client::connect(&admin_url, NoTls).expect("connect admin for idle_in_tx_pid");
    admin
      .query_opt(
        "SELECT pid FROM pg_stat_activity WHERE datname = $1 AND state = 'idle in transaction' LIMIT 1",
        &[&db_name],
      )
      .expect("query idle_in_tx_pid")
      .map(|row| row.get(0))
  })
  .join()
  .expect("join idle_in_tx_pid thread")
}

fn backend_state(admin_url: &str, pid: i32) -> String {
  let admin_url = admin_url.to_owned();
  std::thread::spawn(move || {
    let mut admin = Client::connect(&admin_url, NoTls).expect("connect admin for backend state");
    admin
      .query_one("SELECT state FROM pg_stat_activity WHERE pid = $1", &[&pid])
      .expect("query backend state")
      .get(0)
  })
  .join()
  .expect("join backend_state thread")
}

#[derive(Clone, Copy, Debug)]
enum TxApi {
  Tiered,
  PoolHelper,
}

#[test]
fn begin_tiered_and_begin_pool_tx_cancel_do_not_leak_transaction_state() {
  let cluster = PgCluster::from_env_or_docker().expect("test PG16 cluster");
  let empty = EmptyDbGuard::create(&cluster, "txcancel_begin");
  let rt = test_runtime();

  rt.block_on(async {
    let mut cfg = DbConfig::new(&empty.url);
    cfg.max_connections = 1;
    let db = ServerDb::connect(cfg).await.expect("connect ServerDb");

    let mut conn = db.acquire_tiered(WorkloadTier::InteractiveRead).await.expect("warm up");
    let one: i32 = sqlx::query_scalar("SELECT 1")
      .fetch_one(&mut *conn)
      .await
      .expect("select 1");
    assert_eq!(one, 1);
    drop(conn);

    for api in [TxApi::Tiered, TxApi::PoolHelper] {
      for round in 0..500usize {
        let pending_polls = (round % 5) + 1;
        match api {
          TxApi::Tiered => {
            if let Some(res) = drop_after_pending(db.begin_tiered(WorkloadTier::InteractiveRead), pending_polls).await {
              let tx = res.unwrap_or_else(|err| panic!("{api:?} round {round} begin_tiered failed: {err}"));
              tx.rollback().await.expect("rollback completed tiered tx");
            }
          }
          TxApi::PoolHelper => {
            if let Some(res) = drop_after_pending(begin_pool_tx(db.pool()), pending_polls).await {
              let tx = res.unwrap_or_else(|err| panic!("{api:?} round {round} begin_pool_tx failed: {err}"));
              rollback_pool_tx(tx).await.expect("rollback completed pool tx");
            }
          }
        }

        let mut conn = db
          .acquire_tiered(WorkloadTier::InteractiveRead)
          .await
          .expect("acquire after cancel");
        let val: i32 = sqlx::query_scalar("SELECT 1")
          .fetch_one(&mut *conn)
          .await
          .expect("select 1 after cancel");
        assert_eq!(val, 1);
        drop(conn);

        match api {
          TxApi::Tiered => {
            let mut tx = db
              .begin_tiered(WorkloadTier::InteractiveRead)
              .await
              .expect("begin fresh tiered tx");
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
              .execute(&mut *tx)
              .await
              .unwrap_or_else(|err| panic!("{api:?} round {round} (pending_polls={pending_polls}) failed: {err}"));
            tx.rollback().await.expect("rollback fresh tiered tx");
          }
          TxApi::PoolHelper => {
            let mut tx = begin_pool_tx(db.pool()).await.expect("begin fresh pool tx");
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
              .execute(&mut *tx)
              .await
              .unwrap_or_else(|err| panic!("{api:?} round {round} (pending_polls={pending_polls}) failed: {err}"));
            rollback_pool_tx(tx).await.expect("rollback fresh pool tx");
          }
        }
      }
      assert_no_idle_in_tx(&empty.admin_url, &empty.db_name).await;
    }
  });
}

#[test]
fn non_tx_write_persists_after_cancelled_begin() {
  let cluster = PgCluster::from_env_or_docker().expect("test PG16 cluster");
  let empty = EmptyDbGuard::create(&cluster, "txcancel_write");
  let rt = test_runtime();

  rt.block_on(async {
    let mut cfg = DbConfig::new(&empty.url);
    cfg.max_connections = 1;
    let db = ServerDb::connect(cfg).await.expect("connect ServerDb");

    let mut conn = db
      .acquire_tiered(WorkloadTier::InteractiveWrite)
      .await
      .expect("setup conn");
    sqlx::query("CREATE TABLE items (id INT PRIMARY KEY)")
      .execute(&mut *conn)
      .await
      .expect("create table");
    drop(conn);

    let mut next_id = 0i32;
    for api in [TxApi::Tiered, TxApi::PoolHelper] {
      for round in 0..30usize {
        let id = next_id;
        next_id += 1;
        let pending_polls = (round % 5) + 1;
        match api {
          TxApi::Tiered => {
            if let Some(res) = drop_after_pending(db.begin_tiered(WorkloadTier::InteractiveWrite), pending_polls).await
            {
              let tx = res.unwrap_or_else(|err| panic!("{api:?} round {round} begin_tiered failed: {err}"));
              tx.rollback().await.expect("rollback completed tiered tx");
            }
          }
          TxApi::PoolHelper => {
            if let Some(res) = drop_after_pending(begin_pool_tx(db.pool()), pending_polls).await {
              let tx = res.unwrap_or_else(|err| panic!("{api:?} round {round} begin_pool_tx failed: {err}"));
              rollback_pool_tx(tx).await.expect("rollback completed pool tx");
            }
          }
        }

        let mut conn = db
          .acquire_tiered(WorkloadTier::InteractiveWrite)
          .await
          .expect("acquire for insert");
        sqlx::query("INSERT INTO items (id) VALUES ($1)")
          .bind(id)
          .execute(&mut *conn)
          .await
          .expect("insert item");
        drop(conn);

        match api {
          TxApi::Tiered => {
            let tx = db
              .begin_tiered(WorkloadTier::InteractiveWrite)
              .await
              .expect("begin tiered tx to rollback");
            tx.rollback().await.expect("rollback tiered tx");
          }
          TxApi::PoolHelper => {
            let tx = begin_pool_tx(db.pool()).await.expect("begin pool tx to rollback");
            rollback_pool_tx(tx).await.expect("rollback pool tx");
          }
        }

        let mut conn = db
          .acquire_tiered(WorkloadTier::InteractiveRead)
          .await
          .expect("verify conn");
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM items WHERE id = $1)")
          .bind(id)
          .fetch_one(&mut *conn)
          .await
          .expect("check row exists");
        assert!(
          exists,
          "{api:?} round {round} (pending_polls={pending_polls}): non-tx INSERT was lost in leaked tx"
        );
      }
    }
  });
}

#[test]
fn commit_and_rollback_cancel_leave_pool_connection_clean() {
  let cluster = PgCluster::from_env_or_docker().expect("test PG16 cluster");
  let empty = EmptyDbGuard::create(&cluster, "txcancel_end");
  let rt = test_runtime();

  rt.block_on(async {
    let mut cfg = DbConfig::new(&empty.url);
    cfg.max_connections = 1;
    let db = ServerDb::connect(cfg).await.expect("connect ServerDb");

    let mut conn = db
      .acquire_tiered(WorkloadTier::InteractiveWrite)
      .await
      .expect("setup conn");
    sqlx::query("CREATE TABLE end_items (id INT PRIMARY KEY)")
      .execute(&mut *conn)
      .await
      .expect("create table");
    drop(conn);

    let mut next_id = 0i32;
    for (api, do_commit) in [
      (TxApi::Tiered, true),
      (TxApi::Tiered, false),
      (TxApi::PoolHelper, true),
      (TxApi::PoolHelper, false),
    ] {
      for round in 0..50usize {
        let id = next_id;
        next_id += 1;
        let pending_polls = (round % 3) + 1;

        match (api, do_commit) {
          (TxApi::Tiered, true) => {
            let mut tx = db
              .begin_tiered(WorkloadTier::InteractiveWrite)
              .await
              .expect("begin tiered tx");
            sqlx::query("INSERT INTO end_items (id) VALUES ($1)")
              .bind(id)
              .execute(&mut *tx)
              .await
              .expect("insert in tiered tx");
            if let Some(res) = drop_after_pending(tx.commit(), pending_polls).await {
              res.unwrap_or_else(|err| panic!("{api:?} commit round {round} failed: {err}"));
            }
          }
          (TxApi::Tiered, false) => {
            let mut tx = db
              .begin_tiered(WorkloadTier::InteractiveWrite)
              .await
              .expect("begin tiered tx");
            sqlx::query("INSERT INTO end_items (id) VALUES ($1)")
              .bind(id)
              .execute(&mut *tx)
              .await
              .expect("insert in tiered tx");
            if let Some(res) = drop_after_pending(tx.rollback(), pending_polls).await {
              res.unwrap_or_else(|err| panic!("{api:?} rollback round {round} failed: {err}"));
            }
          }
          (TxApi::PoolHelper, true) => {
            let mut tx = begin_pool_tx(db.pool()).await.expect("begin pool tx");
            sqlx::query("INSERT INTO end_items (id) VALUES ($1)")
              .bind(id)
              .execute(&mut *tx)
              .await
              .expect("insert in pool tx");
            if let Some(res) = drop_after_pending(commit_pool_tx(tx), pending_polls).await {
              res.unwrap_or_else(|err| panic!("{api:?} commit round {round} failed: {err}"));
            }
          }
          (TxApi::PoolHelper, false) => {
            let mut tx = begin_pool_tx(db.pool()).await.expect("begin pool tx");
            sqlx::query("INSERT INTO end_items (id) VALUES ($1)")
              .bind(id)
              .execute(&mut *tx)
              .await
              .expect("insert in pool tx");
            if let Some(res) = drop_after_pending(rollback_pool_tx(tx), pending_polls).await {
              res.unwrap_or_else(|err| panic!("{api:?} rollback round {round} failed: {err}"));
            }
          }
        }

        let mut tx = db
          .begin_tiered(WorkloadTier::InteractiveRead)
          .await
          .expect("begin check tx");
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
          .execute(&mut *tx)
          .await
          .unwrap_or_else(|err| {
            panic!("{api:?} commit={do_commit} round {round} (pending_polls={pending_polls}) failed: {err}")
          });
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM end_items WHERE id = $1)")
          .bind(id)
          .fetch_one(&mut *tx)
          .await
          .expect("query end_items");
        assert_eq!(
          exists, do_commit,
          "{api:?} commit={do_commit} round {round}: unexpected row state"
        );
        tx.rollback().await.expect("rollback check tx");
      }
      assert_no_idle_in_tx(&empty.admin_url, &empty.db_name).await;
    }
  });
}

#[test]
fn begin_tiered_cancel_after_begin_holds_permit_until_rollback_completes() {
  let cluster = PgCluster::from_env_or_docker().expect("test PG16 cluster");
  let empty = EmptyDbGuard::create(&cluster, "txcancel_handoff");
  let rt = tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .expect("build current_thread tokio runtime");

  rt.block_on(async {
    let mut cfg = DbConfig::new(&empty.url);
    cfg.max_connections = 2;
    cfg.tier_permits = [1, 1, 1, 1];
    let db = ServerDb::connect(cfg).await.expect("connect ServerDb");

    let mut conn = db.acquire_tiered(WorkloadTier::InteractiveRead).await.expect("warm up");
    let one: i32 = sqlx::query_scalar("SELECT 1")
      .fetch_one(&mut *conn)
      .await
      .expect("select 1");
    assert_eq!(one, 1);
    drop(conn);
    while db.pool().num_idle() == 0 {
      tokio::task::yield_now().await;
    }

    let notify = Arc::new(Notify::new());
    let waker = Waker::from(Arc::new(NotifyWaker(Arc::clone(&notify))));
    let mut cx = Context::from_waker(&waker);
    let mut begin_fut = Box::pin(db.begin_tiered(WorkloadTier::InteractiveRead));

    let mut tx_pid = None;
    for _ in 0..16 {
      let notified = notify.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      match begin_fut.as_mut().poll(&mut cx) {
        Poll::Pending => {}
        Poll::Ready(res) => panic!(
          "expected begin_tiered to stay pending before handoff, got {:?}",
          res.is_ok()
        ),
      }
      notified.await;
      if let Some(pid) = idle_in_tx_pid(&empty.admin_url, &empty.db_name) {
        tx_pid = Some(pid);
        break;
      }
    }
    let tx_pid = tx_pid.expect("BEGIN did not reach idle in transaction before handoff");

    // Drop the outer future after BEGIN finished on the spawned task without polling JoinHandle again.
    drop(begin_fut);

    // Without yielding, the tier permit stays held until ROLLBACK finishes.
    let mut permit_fut = Box::pin(db.acquire_tier_permit(WorkloadTier::InteractiveRead));
    let mut noop_cx = Context::from_waker(Waker::noop());
    let immediate = permit_fut.as_mut().poll(&mut noop_cx);
    assert!(
      matches!(immediate, Poll::Pending),
      "tier permit was released before cancelled BEGIN finished ROLLBACK (pid={tx_pid}, state={})",
      backend_state(&empty.admin_url, tx_pid)
    );

    // After the cleanup task finishes ROLLBACK and drops the permit, the backend is idle.
    let _permit = permit_fut.await.expect("acquire permit after rollback completes");
    let state = backend_state(&empty.admin_url, tx_pid);
    assert_eq!(
      state, "idle",
      "backend pid {tx_pid} stayed in `{state}` after permit release"
    );
  });
}
