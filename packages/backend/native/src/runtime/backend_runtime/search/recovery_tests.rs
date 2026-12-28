use std::{
  sync::{
    Arc, Mutex,
    atomic::{AtomicI64, Ordering},
  },
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
  io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
  net::{TcpListener, TcpStream},
  sync::Notify,
  task::{JoinHandle, JoinSet},
  time::timeout,
};
use uuid::Uuid;

use super::{
  DOCUMENT_PROJECTION_FAILED, RuntimeSearchRequest, SEARCH_TEST_LOCK, SearchRuntime, SearchTable,
  backoff::{PROBE_LEASE_MS, SearchBackoff, SearchBackoffPolicy, SearchClock},
  config_hash,
  generation::expected_physical_table,
  types::{RuntimeSearchQuery, SearchOptions},
};
use crate::runtime::{
  Deployment, RuntimeError, SearchRuntimeConfig,
  backend_runtime::{BackendRuntime, ServerConfigHandle, ServerRole},
  migrations::migrate_all_tables,
};

#[derive(Clone, Copy)]
enum Fault {
  None,
  Http(u16),
  Bulk(u16, &'static str),
  Schema,
  BlockPut,
  BlockPutHtml,
  WorkspaceDelete(Uuid),
  RetiredDelete(Uuid),
}

enum HoldRequest {
  Any,
  Put,
  Bulk(&'static str),
}

#[derive(Default)]
struct Traffic {
  requests: Mutex<Vec<(Method, String)>>,
  fault: Mutex<Option<Fault>>,
  hold: Mutex<Option<HoldRequest>>,
  entered: Notify,
  resume: Notify,
}

impl Traffic {
  fn fault(&self, fault: Fault) {
    *self.fault.lock().unwrap() = Some(fault);
  }

  fn hold(&self, request: HoldRequest) {
    *self.hold.lock().unwrap() = Some(request);
  }

  async fn held(&self) {
    timeout(Duration::from_secs(10), self.entered.notified()).await.unwrap();
  }

  fn count(&self, method: Method) -> usize {
    self
      .requests
      .lock()
      .unwrap()
      .iter()
      .filter(|(seen, _)| *seen == method)
      .count()
  }

  fn len(&self) -> usize {
    self.requests.lock().unwrap().len()
  }
}

struct Proxy {
  endpoint: String,
  traffic: Arc<Traffic>,
  task: JoinHandle<()>,
}

impl Drop for Proxy {
  fn drop(&mut self) {
    self.task.abort();
  }
}

impl Proxy {
  async fn start(upstream: String) -> Result<Self> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let traffic = Arc::new(Traffic::default());
    let state = traffic.clone();
    let task = tokio::spawn(async move {
      let client = Client::new();
      let mut connections = JoinSet::new();
      loop {
        tokio::select! {
          accepted = listener.accept() => {
            let (socket, _) = accepted.unwrap();
            connections.spawn(forward(socket, client.clone(), upstream.clone(), state.clone()));
          }
          result = connections.join_next(), if !connections.is_empty() => {
            result.unwrap().unwrap().unwrap();
          }
        }
      }
    });
    Ok(Self {
      endpoint,
      traffic,
      task,
    })
  }
}

async fn forward(socket: TcpStream, client: Client, upstream: String, traffic: Arc<Traffic>) -> Result<()> {
  let mut socket = BufReader::new(socket);
  let mut line = String::new();
  if socket.read_line(&mut line).await? == 0 {
    return Ok(());
  }
  let mut request = line.split_ascii_whitespace();
  let method = request.next().context("HTTP method")?.parse::<Method>()?;
  let path = request.next().context("HTTP path")?.to_string();
  let mut length = 0;
  let mut content_type = None;
  loop {
    line.clear();
    if socket.read_line(&mut line).await? == 0 || line == "\r\n" {
      break;
    }
    let (key, value) = line.trim_end().split_once(':').context("HTTP header")?;
    if key.eq_ignore_ascii_case("content-length") {
      length = value.trim().parse()?;
    } else if key.eq_ignore_ascii_case("content-type") {
      content_type = Some(value.trim().to_string());
    }
  }
  let mut body = vec![0; length];
  socket.read_exact(&mut body).await?;
  traffic.requests.lock().unwrap().push((method.clone(), path.clone()));
  let fault = *traffic.fault.lock().unwrap();
  let held = {
    let mut hold = traffic.hold.lock().unwrap();
    let matched = match hold.as_ref() {
      Some(HoldRequest::Any) => true,
      Some(HoldRequest::Put) => method == Method::PUT,
      Some(HoldRequest::Bulk(doc)) => path.starts_with("/_bulk") && String::from_utf8_lossy(&body).contains(doc),
      None => false,
    };
    if matched {
      hold.take();
    }
    matched
  };
  if held {
    traffic.entered.notify_one();
    traffic.resume.notified().await;
  }
  let injected = match fault {
    Some(Fault::Http(status)) => Some((status, json!({"error":{"type":"injected"}}))),
    Some(Fault::BlockPut) if method == Method::PUT && path.starts_with("/affine_search_block_") => {
      Some((401, json!({"error":{"type":"security_exception"}})))
    }
    Some(Fault::WorkspaceDelete(id))
      if path.contains("/_delete_by_query") && String::from_utf8_lossy(&body).contains(&id.to_string()) =>
    {
      Some((403, json!({"error":{"type":"security_exception"}})))
    }
    Some(Fault::RetiredDelete(id))
      if method == Method::DELETE
        && [SearchTable::Doc, SearchTable::Block]
          .into_iter()
          .any(|table| path == format!("/{}", expected_physical_table(id, table))) =>
    {
      Some((403, json!({"error":{"type":"security_exception"}})))
    }
    Some(Fault::Schema) if method == Method::PUT => Some((400, json!({"error":{"type":"mapper_parsing_exception"}}))),
    Some(Fault::Bulk(status, error_type)) if path.starts_with("/_bulk") => {
      let items = body
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .count()
        / 2;
      Some((
        200,
        json!({"errors":true,"items":vec![json!({"index":{"status":status,"error":{"type":error_type}}});items]}),
      ))
    }
    _ => None,
  };
  let (status, mut body, response_type) =
    if matches!(fault, Some(Fault::BlockPutHtml)) && method == Method::PUT && path.starts_with("/affine_search_block_")
    {
      (200, b"<html>maintenance</html>".to_vec(), "text/html")
    } else if let Some((status, body)) = injected {
      (status, serde_json::to_vec(&body)?, "application/json")
    } else {
      let mut request = client.request(method.clone(), format!("{upstream}{path}"));
      if let Some(content_type) = content_type {
        request = request.header("Content-Type", content_type);
      }
      let response = request.body(body).send().await?;
      (
        response.status().as_u16(),
        response.bytes().await?.to_vec(),
        "application/json",
      )
    };
  if method == Method::HEAD {
    body.clear();
  }
  let header = format!(
    "HTTP/1.1 {status} InjectedProxy\r\ncontent-type: {response_type}\r\ncontent-length: {}\r\nconnection: \
     close\r\n\r\n",
    body.len()
  );
  let mut socket = socket.into_inner();
  socket.write_all(header.as_bytes()).await?;
  socket.write_all(&body).await?;
  socket.shutdown().await?;
  Ok(())
}

struct ManualClock(AtomicI64);

impl ManualClock {
  fn new() -> Self {
    Self(AtomicI64::new(
      SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64,
    ))
  }

  fn advance(&self, ms: i64) {
    self.0.fetch_add(ms, Ordering::SeqCst);
  }
}

impl SearchClock for ManualClock {
  fn now_ms(&self) -> i64 {
    self.0.load(Ordering::SeqCst)
  }
}

fn worker_config(endpoint: &str) -> SearchRuntimeConfig {
  SearchRuntimeConfig {
    enabled: true,
    provider: "elasticsearch".to_string(),
    endpoint: endpoint.to_string(),
    ..Default::default()
  }
}

fn worker(pool: &PgPool, config: &SearchRuntimeConfig, clock: Arc<ManualClock>) -> SearchRuntime {
  let mut runtime = SearchRuntime::new(pool.clone(), config.clone(), Deployment::Cloud).unwrap();
  runtime.backoff = Some(SearchBackoff::with_policy(
    config,
    Some(clock),
    SearchBackoffPolicy {
      base_ms: 10,
      max_ms: 80,
      jitter: 0.0,
    },
  ));
  runtime
}

async fn put_document(pool: &PgPool, workspace: &str, doc: &str) -> Result<()> {
  let bytes: Option<Vec<u8>> = sqlx::query_scalar("SELECT blob FROM snapshots WHERE workspace_id=$1 AND guid=$1")
    .bind(workspace)
    .fetch_optional(pool)
    .await?;
  let mut root = y_octo::Doc::new();
  let previous = bytes.unwrap_or_default();
  if !previous.is_empty() {
    root.apply_update_from_binary_v1(&previous)?;
  }
  let update = affine_doc_loader::add_doc_to_root_doc(previous, doc, None)?;
  root.apply_update_from_binary_v1(&update)?;
  let content = affine_doc_loader::build_full_doc(doc, "Search recovery test document", doc)?;
  sqlx::query(
    "INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,now()),($1,$3,$4,now())
     ON CONFLICT(workspace_id,guid) DO UPDATE SET blob=EXCLUDED.blob,updated_at=now()",
  )
  .bind(workspace)
  .bind(root.encode_update_v1()?)
  .bind(doc)
  .bind(content)
  .execute(pool)
  .await?;
  Ok(())
}

async fn visible(runtime: &SearchRuntime, owner: &str, workspace: &str, doc: &str) -> Result<bool> {
  let result = runtime
    .search_authorized(
      owner,
      workspace,
      RuntimeSearchRequest {
        table: SearchTable::Doc,
        queries: vec![RuntimeSearchQuery {
          query_type: "match".into(),
          field: Some("docId".into()),
          match_value: Some(doc.into()),
          query: None,
          queries: None,
          occur: None,
          boost: None,
        }],
        root_query: 0,
        options: SearchOptions {
          fields: vec!["docId".into()],
          highlights: vec![],
          pagination: Default::default(),
        },
      },
    )
    .await;
  match result {
    Ok(value) => Ok(value["total"] == 1),
    Err(RuntimeError::SearchIndexNotReady | RuntimeError::SearchPermissionSyncing) => Ok(false),
    Err(error) => Err(error.into()),
  }
}

async fn reconcile_until_visible(runtime: &SearchRuntime, owner: &str, workspace: &str, doc: &str) -> Result<()> {
  for _ in 0..16 {
    runtime.reconcile_pending(100).await?;
    if visible(runtime, owner, workspace, doc).await? {
      return Ok(());
    }
  }
  bail!(
    "document {doc} was not visible after reconciliation: {}",
    runtime.status().await?
  )
}

async fn generation_rows(pool: &PgPool, config: &SearchRuntimeConfig) -> Result<Vec<(Uuid, String, Value)>> {
  Ok(
    sqlx::query_as("SELECT id,state,manifest FROM search_projection.generations WHERE config_hash=$1")
      .bind(config_hash(config))
      .fetch_all(pool)
      .await?,
  )
}

async fn start_backend(endpoint: &str) -> Result<(tempfile::TempDir, BackendRuntime)> {
  let directory = tempfile::tempdir()?;
  let path = directory.path().join("config.json");
  std::fs::write(
    &path,
    json!({
      "deployment":{"type":"cloud"},
      "indexer":{"enabled":true,"provider":{"type":"elasticsearch","endpoint":endpoint}},
    })
    .to_string(),
  )?;
  let config = ServerConfigHandle::new(path.to_string_lossy().into_owned(), None)?;
  let mut runtime = BackendRuntime::new(&config, Some("test-private-key".to_string()), None, None)?;
  runtime.role = ServerRole::Worker;
  timeout(Duration::from_secs(10), runtime.start()).await??;
  ensure!(runtime.health().await?.started);
  Ok((directory, runtime))
}

#[tokio::test]
#[ignore = "requires a dedicated PostgreSQL database and an Elasticsearch 9.0.1 node"]
async fn elasticsearch_recovery_fault_injection() -> Result<()> {
  let _guard = SEARCH_TEST_LOCK.lock().await;
  let es = std::env::var("AFFINE_TEST_ELASTICSEARCH_URL")?
    .trim_end_matches('/')
    .to_string();
  let pool = PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
  migrate_all_tables(&pool).await?;
  let mut setup = pool.begin().await?;
  let empty: bool = sqlx::query_scalar(
    "SELECT NOT EXISTS(SELECT FROM workspaces) AND NOT EXISTS(SELECT FROM search_projection.generations)",
  )
  .fetch_one(&mut *setup)
  .await?;
  ensure!(
    empty,
    "use a dedicated empty application database for the recovery test"
  );

  let client = Client::new();
  let info: Value = client.get(&es).send().await?.error_for_status()?.json().await?;
  ensure!(
    info
      .pointer("/version/number")
      .and_then(Value::as_str)
      .is_some_and(|version| version.starts_with("9.") || version.starts_with("8."))
  );
  for table in ["doc", "block"] {
    client.put(format!("{es}/{table}")).send().await?.error_for_status()?;
    client
      .put(format!("{es}/{table}/_doc/recovery-sentinel?refresh=true"))
      .json(&json!({"sentinel":"0.27.4"}))
      .send()
      .await?
      .error_for_status()?;
  }
  let proxy = Proxy::start(es.clone()).await?;
  let config = worker_config(&proxy.endpoint);
  let clock = Arc::new(ManualClock::new());
  let old = Uuid::new_v4();
  let workspace = Uuid::new_v4().to_string();
  let owner = Uuid::new_v4().to_string();
  sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
    .bind(&workspace)
    .execute(&mut *setup)
    .await?;
  sqlx::query(
    "INSERT INTO users(id,name,email,registered,email_verified,disabled) VALUES($1,'Search \
     Fixture',$2,true,now(),false)",
  )
  .bind(&owner)
  .bind(format!("{owner}@example.com"))
  .execute(&mut *setup)
  .await?;
  sqlx::query("INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'owner')")
    .bind(&workspace)
    .bind(&owner)
    .execute(&mut *setup)
    .await?;
  sqlx::query(
    "INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version,manifest,last_error)
     VALUES($1,'elasticsearch','failed',$2,1,'{}','search provider authentication failed')",
  )
  .bind(old)
  .bind(config_hash(&config))
  .execute(&mut *setup)
  .await?;
  setup.commit().await?;
  put_document(&pool, &workspace, "existing").await?;

  proxy.traffic.fault(Fault::Http(401));
  let (directory, backend) = start_backend(&proxy.endpoint).await?;
  timeout(Duration::from_secs(10), backend.reload_config()).await??;
  assert_eq!(backend.cleanup_expired_user_sessions(10).await?, 0);
  assert_eq!(
    proxy.traffic.len(),
    0,
    "startup, reload and housekeeping must skip provider I/O"
  );
  assert_eq!(
    generation_rows(&pool, &config).await?,
    [(old, "failed".into(), json!({}))]
  );
  let workers = std::array::from_fn::<_, 4, _>(|_| worker(&pool, &config, clock.clone()));
  assert!(matches!(
    workers[0].active_generation().await,
    Err(RuntimeError::SearchIndexNotReady)
  ));
  eprintln!("Startup and reload completed during an outage with a legacy failed marker");

  let retired = insert_retired(&pool, &client, &es, &config, false).await?;
  for half_open in [false, true] {
    if half_open {
      let count = proxy.traffic.len();
      for worker in &workers {
        assert_eq!(worker.reconcile_pending(100).await?, 0);
      }
      assert_eq!(proxy.traffic.len(), count);
      clock.advance(10);
      proxy.traffic.fault(Fault::RetiredDelete(retired));
    }
    proxy.traffic.hold(HoldRequest::Any);
    let first = workers[0].reconcile_pending(100);
    let others = async {
      proxy.traffic.held().await;
      let count = proxy.traffic.len();
      let results = tokio::join!(
        workers[1].reconcile_pending(100),
        workers[2].reconcile_pending(100),
        workers[3].reconcile_pending(100)
      );
      proxy.traffic.resume.notify_one();
      assert_eq!((results.0.unwrap(), results.1.unwrap(), results.2.unwrap()), (0, 0, 0));
      assert_eq!(proxy.traffic.len(), count);
    };
    let (result, ()) = tokio::join!(first, others);
    if half_open {
      result?;
    } else {
      assert!(matches!(result, Err(RuntimeError::SearchProviderUnavailable)));
    }
    let rows = generation_rows(&pool, &config).await?;
    assert_eq!(rows.iter().filter(|(_, state, _)| state != "failed").count(), 1);
    assert!(
      rows
        .iter()
        .filter(|(_, state, _)| state != "failed")
        .all(|(id, _, _)| *id != old)
    );
  }
  reconcile_until_visible(&workers[0], &owner, &workspace, "existing").await?;
  let active = workers[0].active_generation().await?.id;
  assert_eq!(proxy.traffic.count(Method::PUT), 2, "one doc index and one block index");
  assert!(workers[0].observability.generation_gc_failures.load(Ordering::Relaxed) > 0);
  put_document(&pool, &workspace, "during-denied-retired-gc").await?;
  reconcile_until_visible(&workers[0], &owner, &workspace, "during-denied-retired-gc").await?;
  assert_eq!(workers[0].active_generation().await?.id, active);
  proxy.traffic.fault(Fault::None);
  clock.advance(60_001);
  workers[0].reconcile_pending(100).await?;
  assert!(
    !generation_rows(&pool, &config)
      .await?
      .iter()
      .any(|(id, _, _)| *id == retired)
  );
  for table in [SearchTable::Doc, SearchTable::Block] {
    let asset = expected_physical_table(retired, table);
    assert_eq!(
      client.head(format!("{es}/{asset}")).send().await?.status().as_u16(),
      404
    );
  }
  workers[0].reconcile_pending(100).await?;
  let malformed = insert_retired(&pool, &client, &es, &config, true).await?;
  let deletes = proxy.traffic.count(Method::DELETE);
  workers[0].reconcile_pending(100).await?;
  assert_eq!(proxy.traffic.count(Method::DELETE), deletes);
  assert!(
    !generation_rows(&pool, &config)
      .await?
      .iter()
      .any(|(id, _, _)| *id == malformed)
  );
  assert_eq!(generation_rows(&pool, &config).await?.len(), 1);
  eprintln!("Denied retired GC allowed promotion and writes, then removed only owned indexes after retry");
  eprintln!("Four workers shared one candidate and one half-open probe, then removed the empty marker");

  for (index, fault) in [
    Fault::Http(401),
    Fault::Http(403),
    Fault::Bulk(403, "cluster_block_exception"),
    Fault::Http(429),
    Fault::Http(503),
  ]
  .into_iter()
  .enumerate()
  {
    let deletes = proxy.traffic.count(Method::DELETE);
    let doc = format!("after-outage-{index}");
    proxy.traffic.fault(fault);
    put_document(&pool, &workspace, &doc).await?;
    assert!(matches!(
      workers[0].reconcile_pending(100).await,
      Err(RuntimeError::SearchProviderUnavailable)
    ));
    let count = proxy.traffic.len();
    assert_eq!(workers[1].reconcile_pending(100).await?, 0);
    assert_eq!(proxy.traffic.len(), count);
    clock.advance(7_200_000);
    assert!(matches!(
      workers[1].reconcile_pending(100).await,
      Err(RuntimeError::SearchProviderUnavailable)
    ));
    assert_eq!(workers[0].active_generation().await?.id, active);
    assert_eq!(proxy.traffic.count(Method::DELETE), deletes);
    let outstanding: i64 = sqlx::query_scalar(
      "SELECT (SELECT count(*) FROM search_projection.document_states WHERE generation_id=$1 AND lease_owner IS NOT \
       NULL)
            + (SELECT count(*) FROM search_projection.workspace_states WHERE generation_id=$1 AND lease_owner IS NOT \
       NULL)",
    )
    .bind(active)
    .fetch_one(&pool)
    .await?;
    assert_eq!(outstanding, 0, "transient provider failure must release claims");
    proxy.traffic.fault(Fault::None);
    clock.advance(80);
    let restarted = worker(&pool, &config, clock.clone());
    reconcile_until_visible(&restarted, &owner, &workspace, &doc).await?;
    assert_eq!(generation_rows(&pool, &config).await?.len(), 1);
    assert_eq!(workers[2].active_generation().await?.id, active);
  }
  for table in ["doc", "block"] {
    let sentinel: Value = client
      .get(format!("{es}/{table}/_doc/recovery-sentinel"))
      .send()
      .await?
      .error_for_status()?
      .json()
      .await?;
    assert_eq!(sentinel["_source"]["sentinel"], "0.27.4");
  }
  eprintln!(
    "401, 403, bulk cluster block, 429 and 503 preserved the active UUID, released claims and preserved legacy indexes"
  );

  put_document(&pool, &workspace, "broken-source").await?;
  proxy.traffic.fault(Fault::Bulk(400, "mapper_parsing_exception"));
  for _ in 0..6 {
    workers[0].reconcile_pending(100).await?;
    let marker: Option<String> = sqlx::query_scalar(
      "SELECT last_error FROM search_projection.document_states WHERE generation_id=$1 AND doc_id='broken-source'",
    )
    .bind(active)
    .fetch_optional(&pool)
    .await?
    .flatten();
    if marker.as_deref() == Some(DOCUMENT_PROJECTION_FAILED) {
      break;
    }
  }
  assert_eq!(
    sqlx::query_scalar::<_, String>(
      "SELECT last_error FROM search_projection.document_states WHERE generation_id=$1 AND doc_id='broken-source'",
    )
    .bind(active)
    .fetch_one(&pool)
    .await?,
    DOCUMENT_PROJECTION_FAILED
  );
  proxy.traffic.fault(Fault::None);
  assert!(visible(&workers[0], &owner, &workspace, "existing").await?);

  put_document(&pool, &workspace, "healthy-after-bad-source").await?;
  reconcile_until_visible(&workers[0], &owner, &workspace, "healthy-after-bad-source").await?;
  put_document(&pool, &workspace, "broken-source").await?;
  reconcile_until_visible(&workers[0], &owner, &workspace, "broken-source").await?;
  parallel_workers(&pool, &proxy, &workers, &owner).await?;
  check_empty_write_probe(&pool, &proxy, &workers, &clock, &workspace, active).await?;

  backend.stop().await?;
  drop(directory);
  let (_directory, restarted) = start_backend(&proxy.endpoint).await?;
  let search = restarted.search.lock().await.clone().unwrap();
  assert_eq!(search.active_generation().await?.id, active);
  assert!(visible(&search, &owner, &workspace, "existing").await?);
  restarted.stop().await?;

  let rejecting = Proxy::start(es.clone()).await?;
  rejecting.traffic.fault(Fault::Http(503));
  let rejecting_config = worker_config(&rejecting.endpoint);
  let rejected = worker(&pool, &rejecting_config, clock.clone());
  let (_directory, backend) = start_backend(&rejecting.endpoint).await?;
  assert!(matches!(
    rejected.reconcile_pending(100).await,
    Err(RuntimeError::SearchProviderUnavailable)
  ));
  assert_eq!(rejected.status().await?["retrying"], true);
  clock.advance(10);
  rejecting.traffic.fault(Fault::Schema);
  assert!(matches!(
    rejected.reconcile_pending(100).await,
    Err(RuntimeError::SearchGenerationInvalid(_))
  ));
  assert_eq!(rejected.status().await?["state"], "failed");
  assert_eq!(rejected.status().await?["retrying"], false);
  assert!(matches!(
    rejected.active_generation().await,
    Err(RuntimeError::SearchIndexFailed(_))
  ));
  timeout(Duration::from_secs(10), backend.reload_config()).await??;
  backend.stop().await?;
  backend.start().await?;
  assert!(matches!(
    worker(&pool, &rejecting_config, clock.clone())
      .reconcile_pending(100)
      .await,
    Err(RuntimeError::SearchIndexFailed(_))
  ));
  let rows = generation_rows(&pool, &rejecting_config).await?;
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].1, "failed");
  assert_eq!(rejecting.traffic.count(Method::PUT), 1);
  backend.stop().await?;
  eprintln!("A bulk item rejected one source and a schema rejection blocked new candidates across runtime restarts");

  delete_denied_workspace(&pool, &proxy, &workers[0], &owner, &workspace, active).await?;
  rotation_and_late_probes(&pool, &proxy, &config, &clock).await?;
  let assets: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM search_projection.generations")
    .fetch_all(&pool)
    .await?;
  for id in assets {
    for table in [SearchTable::Doc, SearchTable::Block] {
      let asset = expected_physical_table(id, table);
      let status = client.delete(format!("{es}/{asset}")).send().await?.status();
      ensure!(status.is_success() || status.as_u16() == 404);
    }
  }
  for table in ["doc", "block"] {
    client
      .delete(format!("{es}/{table}"))
      .send()
      .await?
      .error_for_status()?;
  }
  sqlx::query("DELETE FROM search_projection.generations")
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM public.runtime_states WHERE purpose='search_generation_backoff'")
    .execute(&pool)
    .await?;
  sqlx::query("DELETE FROM workspaces").execute(&pool).await?;
  sqlx::query("DELETE FROM users WHERE id=$1")
    .bind(&owner)
    .execute(&pool)
    .await?;
  Ok(())
}

async fn insert_retired(
  pool: &PgPool,
  client: &Client,
  es: &str,
  config: &SearchRuntimeConfig,
  malformed: bool,
) -> Result<Uuid> {
  let id = Uuid::new_v4();
  let manifest = if malformed {
    json!({"doc":"doc","block":"block"})
  } else {
    let doc = expected_physical_table(id, SearchTable::Doc);
    let block = expected_physical_table(id, SearchTable::Block);
    for asset in [&doc, &block] {
      client.put(format!("{es}/{asset}")).send().await?.error_for_status()?;
    }
    json!({"doc":doc,"block":block})
  };
  sqlx::query(
    "INSERT INTO \
     search_projection.generations(id,provider,state,config_hash,schema_version,manifest,last_error,created_at)
     VALUES($1,'elasticsearch','failed',$2,1,$3,'provider_apply_failed',now()-interval '2 hours')",
  )
  .bind(id)
  .bind(config_hash(config))
  .bind(manifest)
  .execute(pool)
  .await?;
  Ok(id)
}

async fn parallel_workers(pool: &PgPool, proxy: &Proxy, workers: &[SearchRuntime; 4], owner: &str) -> Result<()> {
  let workspaces = [Uuid::new_v4().to_string(), Uuid::new_v4().to_string()];
  for workspace in &workspaces {
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(workspace)
      .execute(pool)
      .await?;
    sqlx::query("INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'owner')")
      .bind(workspace)
      .bind(owner)
      .execute(pool)
      .await?;
  }
  put_document(pool, &workspaces[0], "parallel-a").await?;
  proxy.traffic.hold(HoldRequest::Bulk("parallel-a"));
  let first = workers[0].reconcile_pending(100);
  let second = async {
    proxy.traffic.held().await;
    let result = async {
      put_document(pool, &workspaces[1], "parallel-b").await?;
      timeout(
        Duration::from_secs(8),
        reconcile_until_visible(&workers[1], owner, &workspaces[1], "parallel-b"),
      )
      .await??;
      let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.runtime_states WHERE purpose='search_generation_backoff'")
          .fetch_one(pool)
          .await?;
      assert_eq!(rows, 0);
      Ok::<(), anyhow::Error>(())
    }
    .await;
    proxy.traffic.resume.notify_one();
    result
  };
  let (first, second) = tokio::join!(first, second);
  first?;
  second?;
  eprintln!("A healthy worker finished and queried a second workspace while the first write was held");
  Ok(())
}

async fn check_empty_write_probe(
  pool: &PgPool,
  proxy: &Proxy,
  workers: &[SearchRuntime; 4],
  clock: &ManualClock,
  workspace: &str,
  active: Uuid,
) -> Result<()> {
  put_document(pool, workspace, "write-probe").await?;
  proxy.traffic.fault(Fault::Bulk(429, "es_rejected_execution_exception"));
  assert!(matches!(
    workers[0].reconcile_pending(100).await,
    Err(RuntimeError::SearchProviderUnavailable)
  ));
  proxy.traffic.fault(Fault::None);
  sqlx::query(
    "UPDATE search_projection.workspace_states SET lease_expires_at=now()+interval '1 minute'
     WHERE generation_id=$1",
  )
  .bind(active)
  .execute(pool)
  .await?;
  clock.advance(80);
  assert_eq!(workers[1].reconcile_pending(100).await?, 0);
  assert_eq!(workers[1].status().await?["retrying"], true);
  sqlx::query("UPDATE search_projection.workspace_states SET lease_expires_at=NULL WHERE generation_id=$1")
    .bind(active)
    .execute(pool)
    .await?;
  workers[2].reconcile_pending(100).await?;
  assert_eq!(workers[2].status().await?["retrying"], false);
  Ok(())
}

async fn rotation_and_late_probes(
  pool: &PgPool,
  proxy: &Proxy,
  config: &SearchRuntimeConfig,
  clock: &Arc<ManualClock>,
) -> Result<()> {
  let old = worker(pool, config, clock.clone());
  let active = old.active_generation().await?.id;
  let rotated = SearchRuntimeConfig {
    api_key: "rotated".into(),
    ..config.clone()
  };
  let rotator = worker(pool, &rotated, clock.clone());
  proxy.traffic.fault(Fault::BlockPutHtml);
  let before = proxy.traffic.count(Method::PUT);
  assert!(matches!(
    rotator.reconcile_pending(1).await,
    Err(RuntimeError::SearchProviderUnavailable)
  ));
  let rows = generation_rows(pool, &rotated).await?;
  assert_eq!(rows.len(), 1);
  let candidate = rows[0].0;
  assert_eq!(rows[0].1, "building");
  assert_eq!(candidate_cursor(pool, candidate).await?, (None, None));
  assert_eq!(old.active_generation().await?.id, active);
  assert_eq!(proxy.traffic.count(Method::PUT), before + 2);

  proxy.traffic.fault(Fault::BlockPut);
  clock.advance(80);
  assert!(matches!(
    rotator.reconcile_pending(1).await,
    Err(RuntimeError::SearchProviderUnavailable)
  ));
  assert_eq!(candidate_cursor(pool, candidate).await?, (None, None));
  assert_eq!(old.active_generation().await?.id, active);
  proxy.traffic.fault(Fault::None);
  old.reconcile_pending(100).await?;
  assert_eq!(old.active_generation().await?.id, active);
  clock.advance(80);
  rotator.reconcile_pending(1).await?;
  assert_eq!(generation_rows(pool, &rotated).await?[0].0, candidate);
  assert_eq!(proxy.traffic.count(Method::PUT), before + 4);
  eprintln!("HTML 200 and 401 on block PUT preserved the old active index and the candidate UUID");

  drain_active_fixture(pool).await?;
  let competitor_config = SearchRuntimeConfig {
    api_key: "between-batches".into(),
    ..config.clone()
  };
  let competitor = worker(pool, &competitor_config, clock.clone());
  assert!(matches!(
    competitor.reconcile_pending(1).await,
    Err(RuntimeError::SearchIndexNotReady)
  ));
  assert!(generation_rows(pool, &competitor_config).await?.is_empty());
  let (_, first_cursor) = candidate_cursor(pool, candidate).await?;
  rotator.reconcile_pending(1).await?;
  let (_, second_cursor) = candidate_cursor(pool, candidate).await?;
  assert!(second_cursor > first_cursor);
  for _ in 0..16 {
    rotator.reconcile_pending(100).await?;
    if let Ok(index) = rotator.active_generation().await {
      assert_eq!(index.id, candidate);
      break;
    }
  }
  assert_eq!(rotator.active_generation().await?.id, candidate);
  drain_active_fixture(pool).await?;

  let orphan_config = SearchRuntimeConfig {
    api_key: "abandoned-build".into(),
    ..config.clone()
  };
  let takeover_clock = Arc::new(ManualClock::new());
  let orphan = worker(pool, &orphan_config, takeover_clock.clone());
  orphan.reconcile_pending(1).await?;
  let orphan_id = generation_rows(pool, &orphan_config).await?[0].0;
  drop(orphan);
  let competitor = worker(pool, &competitor_config, takeover_clock.clone());
  assert!(matches!(
    competitor.reconcile_pending(1).await,
    Err(RuntimeError::SearchIndexNotReady)
  ));
  let (workspace, revision): (String, i64) = sqlx::query_as(
    "SELECT workspace_id,target_root_revision FROM search_projection.workspace_states WHERE generation_id=$1 LIMIT 1",
  )
  .bind(orphan_id)
  .fetch_one(pool)
  .await?;
  takeover_clock.advance(90_001);
  put_document(pool, &workspace, "saved-after-indexer-exit").await?;
  let refreshed: bool = sqlx::query_scalar(
    r#"SELECT target_root_revision > $3 AND updated_at > to_timestamp($4::bigint/1000.0)-interval '90 seconds'
       FROM search_projection.workspace_states WHERE generation_id=$1 AND workspace_id=$2"#,
  )
  .bind(orphan_id)
  .bind(&workspace)
  .bind(revision)
  .bind(takeover_clock.now_ms())
  .fetch_one(pool)
  .await?;
  assert!(
    refreshed,
    "the user snapshot refreshed the abandoned generation's workspace"
  );
  competitor.reconcile_pending(1).await?;
  assert_ne!(generation_rows(pool, &competitor_config).await?[0].0, orphan_id);
  assert!(
    generation_rows(pool, &orphan_config)
      .await?
      .iter()
      .all(|(_, state, _)| state != "building")
  );
  // The R2 lease takeover cases start their own configurations with no active
  // generation.
  drain_active_fixture(pool).await?;
  eprintln!(
    "A competing configuration waited between live batches and took over after 90s despite a new user snapshot"
  );

  for (index, fault) in [Fault::Schema, Fault::Http(503)].into_iter().enumerate() {
    clock.advance(90_001);
    let config = SearchRuntimeConfig {
      api_key: format!("rotation-{index}"),
      ..config.clone()
    };
    let alternate = SearchRuntimeConfig {
      api_key: format!("alternate-{index}"),
      ..config.clone()
    };
    proxy.traffic.fault(fault);
    proxy.traffic.hold(if matches!(fault, Fault::Schema) {
      HoldRequest::Put
    } else {
      HoldRequest::Any
    });
    let first = worker(pool, &config, clock.clone());
    let second = worker(pool, &config, clock.clone());
    let different = worker(pool, &alternate, clock.clone());
    let pending = first.reconcile_pending(1);
    let takeover = async {
      proxy.traffic.held().await;
      let result = async {
        let rows = generation_rows(pool, &config).await?;
        assert_eq!(rows.len(), 1);
        assert!(matches!(
          different.reconcile_pending(1).await,
          Err(RuntimeError::SearchIndexNotReady)
        ));
        assert!(generation_rows(pool, &alternate).await?.is_empty());
        clock.advance(PROBE_LEASE_MS + 1);
        proxy.traffic.fault(Fault::None);
        second.reconcile_pending(1).await?;
        Ok::<_, anyhow::Error>(rows[0].0)
      }
      .await;
      proxy.traffic.resume.notify_one();
      result
    };
    let (late, id) = tokio::join!(pending, takeover);
    let id = id?;
    assert!(
      matches!(
        late,
        Err(RuntimeError::SearchGenerationInvalid(_) | RuntimeError::SearchProviderUnavailable)
      ),
      "late result for rotation {index}: {late:?}"
    );
    let rows = generation_rows(pool, &config).await?;
    assert_eq!((rows.len(), rows[0].0, rows[0].1.as_str()), (1, id, "building"));
    assert_eq!(second.status().await?["retrying"], false);
  }
  eprintln!(
    "Old active workers preserved rotated candidates, partial provision resumed, and two stale probes lost authority"
  );
  Ok(())
}

async fn candidate_cursor(pool: &PgPool, id: Uuid) -> Result<(Option<i32>, Option<i32>)> {
  Ok(
    sqlx::query_as("SELECT scan_high_water_sid,scan_cursor_sid FROM search_projection.generations WHERE id=$1")
      .bind(id)
      .fetch_one(pool)
      .await?,
  )
}

async fn drain_active_fixture(pool: &PgPool) -> Result<()> {
  sqlx::query("UPDATE search_projection.generations SET state='draining',drained_at=now() WHERE state='active'")
    .execute(pool)
    .await?;
  Ok(())
}

async fn delete_denied_workspace(
  pool: &PgPool,
  proxy: &Proxy,
  worker: &SearchRuntime,
  owner: &str,
  healthy_workspace: &str,
  generation: Uuid,
) -> Result<()> {
  let deleted = Uuid::new_v4();
  let workspace = deleted.to_string();
  sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
    .bind(&workspace)
    .execute(pool)
    .await?;
  sqlx::query("INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'owner')")
    .bind(&workspace)
    .bind(owner)
    .execute(pool)
    .await?;
  put_document(pool, &workspace, "to-be-deleted").await?;
  reconcile_until_visible(worker, owner, &workspace, "to-be-deleted").await?;
  sqlx::query("DELETE FROM workspaces WHERE id=$1")
    .bind(&workspace)
    .execute(pool)
    .await?;

  proxy.traffic.fault(Fault::WorkspaceDelete(deleted));
  let failures = worker.observability.generation_gc_failures.load(Ordering::Relaxed);
  put_document(pool, healthy_workspace, "after-delete-denied").await?;
  worker.reconcile_pending(100).await?;
  let pending: (String, String, bool) = sqlx::query_as(
    "SELECT progress->>'kind',pending_scope,available_at>now() FROM search_projection.workspace_states
     WHERE generation_id=$1 AND workspace_id=$2",
  )
  .bind(generation)
  .bind(&workspace)
  .fetch_one(pool)
  .await?;
  assert_eq!(pending, ("deleted".to_string(), "workspace".to_string(), true));
  assert!(worker.observability.generation_gc_failures.load(Ordering::Relaxed) > failures);

  // An unpublished document can still be present while the deletion is pending.
  sqlx::query(
    "INSERT INTO \
     search_projection.document_states(generation_id,workspace_id,doc_id,target_source_version,target_source_exists,\
     available_at)
     VALUES($1,$2,'residual',1,false,now()-interval '1 minute')
     ON CONFLICT(generation_id,workspace_id,doc_id) DO NOTHING",
  )
  .bind(generation)
  .bind(&workspace)
  .execute(pool)
  .await?;
  for _ in 0..16 {
    worker.reconcile_pending(1).await?;
    if visible(worker, owner, healthy_workspace, "after-delete-denied").await? {
      break;
    }
  }
  assert!(visible(worker, owner, healthy_workspace, "after-delete-denied").await?);
  let status = worker.status().await?;
  assert_eq!(status["metrics"]["pendingPublications"], 0);
  assert!(status["metrics"]["gcBacklog"].as_i64().unwrap() > 0);
  proxy.traffic.fault(Fault::None);
  for _ in 0..8 {
    let updated = sqlx::query(
      "UPDATE search_projection.workspace_states SET available_at=now() WHERE generation_id=$1 AND workspace_id=$2",
    )
    .bind(generation)
    .bind(&workspace)
    .execute(pool)
    .await?;
    if updated.rows_affected() == 0 {
      break;
    }
    worker.reconcile_pending(100).await?;
  }
  assert!(
    !sqlx::query_scalar::<_, bool>(
      "SELECT EXISTS(SELECT 1 FROM search_projection.workspace_states WHERE generation_id=$1 AND workspace_id=$2)",
    )
    .bind(generation)
    .bind(&workspace)
    .fetch_one(pool)
    .await?
  );
  eprintln!(
    "A real workspace deletion deferred its denied provider cleanup while the next workspace remained writable"
  );
  Ok(())
}
