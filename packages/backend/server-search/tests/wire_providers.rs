//! Mock HTTP wire-protocol integration tests for ManticoreSearch and
//! Elasticsearch search providers (provisioning, indexing, querying,
//! aggregation, GC, asset drop, auth headers, and error mapping).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::{Value, json};
use server_db::{DbConfig, ServerDb};
use server_search::generation::{activate, config_hash, ensure, fail};
use server_search::provider::{BulkItemResult, SearchChange, SearchProvider, projection_external_id};
use server_search::worker::reconcile_workspace;
use server_search::{EmbeddedSearchIndex, SCHEMA_FINGERPRINT, SearchConfig, SearchError, SearchRuntime, SearchTable};
use server_spi::CommunityQuotaGate;
use sqlx::PgPool;
use test_db_harness::migrations::MigrationSet;
use test_db_harness::pg::{DEFAULT_LEASE_TTL, PgCluster};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uuid::Uuid;

#[path = "support/test_doc.rs"]
mod test_doc;

#[derive(Clone, Debug)]
struct CapturedRequest {
  method: String,
  path: String,
  headers: HashMap<String, String>,
  body: String,
}

#[derive(Clone, Debug)]
struct MockReply {
  status: u16,
  content_type: &'static str,
  body: String,
}

impl MockReply {
  fn json(status: u16, body: Value) -> Self {
    Self {
      status,
      content_type: "application/json",
      body: body.to_string(),
    }
  }
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Option<CapturedRequest> {
  let mut buf = Vec::new();
  let mut chunk = [0u8; 4096];
  let header_end;
  loop {
    let n = socket.read(&mut chunk).await.ok()?;
    if n == 0 {
      return None;
    }
    buf.extend_from_slice(&chunk[..n]);
    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
      header_end = pos + 4;
      break;
    }
  }
  let head_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
  let mut lines = head_str.split("\r\n");
  let request_line = lines.next()?;
  let mut parts = request_line.split_whitespace();
  let method = parts.next()?.to_owned();
  let path = parts.next()?.to_owned();
  let mut headers = HashMap::new();
  for line in lines {
    if let Some((k, v)) = line.split_once(':') {
      headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
    }
  }
  let content_len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
  while buf.len() < header_end + content_len {
    let n = socket.read(&mut chunk).await.ok()?;
    if n == 0 {
      break;
    }
    buf.extend_from_slice(&chunk[..n]);
  }
  let body = String::from_utf8_lossy(&buf[header_end..(header_end + content_len).min(buf.len())]).into_owned();
  Some(CapturedRequest {
    method,
    path,
    headers,
    body,
  })
}

async fn spawn_mock_http<F>(
  handler: F,
) -> (
  SocketAddr,
  Arc<Mutex<Vec<CapturedRequest>>>,
  tokio::task::JoinHandle<()>,
)
where
  F: Fn(&CapturedRequest) -> MockReply + Send + Sync + 'static,
{
  let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
  let addr = listener.local_addr().expect("local addr");
  let recorded = Arc::new(Mutex::new(Vec::new()));
  let rec_clone = Arc::clone(&recorded);
  let handler = Arc::new(handler);
  let handle = tokio::spawn(async move {
    loop {
      let Ok((mut socket, _)) = listener.accept().await else {
        break;
      };
      let rec = Arc::clone(&rec_clone);
      let handler = Arc::clone(&handler);
      tokio::spawn(async move {
        let Some(req) = read_http_request(&mut socket).await else {
          return;
        };
        let reply = handler(&req);
        rec.lock().await.push(req);
        let reason = match reply.status {
          200 => "OK",
          400 => "Bad Request",
          401 => "Unauthorized",
          404 => "Not Found",
          500 => "Internal Server Error",
          _ => "Status",
        };
        let resp = format!(
          "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
          reply.status,
          reply.content_type,
          reply.body.len(),
          reply.body
        );
        let _ = socket.write_all(resp.as_bytes()).await;
        let _ = socket.shutdown().await;
      });
    }
  });
  (addr, recorded, handle)
}

fn sample_doc_change(gen_id: &str, ws_id: &str, doc_id: &str) -> SearchChange {
  let external_id = projection_external_id(SearchTable::Doc, gen_id, ws_id, doc_id, None, 10, 2).unwrap();
  SearchChange {
    table: SearchTable::Doc,
    external_id,
    workspace_id: ws_id.to_owned(),
    doc_id: doc_id.to_owned(),
    source_version: 10,
    permission_version: 2,
    payload: json!({
      "generation_id": gen_id,
      "workspace_id": ws_id,
      "doc_id": doc_id,
      "source_version": 10,
      "permission_version": 2,
      "title": "Search Wire Spec",
      "acl_public_readable": true,
      "acl_member_default_readable": true,
      "acl_read_tokens": ["u1", "u2"],
    }),
  }
}

#[tokio::test]
async fn manticore_provider_wire_protocol_provision_apply_search_gc_and_errors() {
  let (addr, recorded, server) = spawn_mock_http(|req| match (req.method.as_str(), req.path.as_str()) {
    ("POST", "/sql?mode=raw") => {
      if req.body.contains("bad_table") {
        MockReply::json(400, json!({"error": "syntax error"}))
      } else {
        MockReply::json(200, json!({"total": 0}))
      }
    }
    ("POST", "/bulk") => {
      if req.body.contains("fail_doc") {
        MockReply::json(
          200,
          json!({"errors": true, "items": [{"replace": {"status": 500, "error": "disk full"}}]}),
        )
      } else {
        MockReply::json(
          200,
          json!({"errors": false, "items": [{"replace": {"status": 200, "created": 1}}]}),
        )
      }
    }
    ("POST", "/search") => {
      let body: Value = serde_json::from_str(&req.body).unwrap_or_default();
      if body.get("table").and_then(Value::as_str) == Some("bad_query") {
        return MockReply::json(400, json!({"error": "bad query"}));
      }
      if body.get("sort").is_some() {
        return MockReply::json(200, json!({"hits": {"total": 2, "hits": [{"_id": 101}, {"_id": 202}]}}));
      }
      MockReply::json(
        200,
        json!({
          "hits": {
            "total": 2,
            "hits": [{
              "_id": 101,
              "_score": 3.5,
              "_source": {
                "external_id": "g1/ws1/doc1/10/2",
                "doc_id": "doc1",
                "title": "Search Wire Spec",
                "source_version": 10,
                "permission_version": 2
              },
              "highlight": {"title": ["<b>Search</b> Wire Spec"]}
            }]
          }
        }),
      )
    }
    ("POST", "/delete") => MockReply::json(200, json!({"deleted": 2})),
    _ => MockReply::json(404, json!({"error": "not found"})),
  })
  .await;

  let provider = SearchProvider::new(&SearchConfig {
    enabled: true,
    provider: "manticoresearch".into(),
    endpoint: format!("http://{addr}"),
    api_key: "mc-secret-key".into(),
    ..SearchConfig::default()
  })
  .expect("construct manticore provider");

  // 1. Provision table and verify CREATE TABLE SQL + ApiKey header.
  provider.provision("affine_doc_g1", SearchTable::Doc).await.unwrap();
  assert!(matches!(
    provider.provision("bad_table", SearchTable::Doc).await,
    Err(SearchError::InvalidState(_))
  ));

  // 2. Bulk apply NDJSON replace payload.
  let change = sample_doc_change("g1", "ws1", "doc1");
  provider.apply("affine_doc_g1", &[change]).await.unwrap();

  let fail_change = sample_doc_change("g1", "ws1", "fail_doc");
  assert!(matches!(
    provider.apply("affine_doc_g1", &[fail_change]).await,
    Err(SearchError::ProviderUnavailable)
  ));

  // 3. Search translation + response normalization + nextCursor.
  let search_res = provider
    .search(
      "affine_doc_g1",
      json!({
        "query": {"term": {"workspace_id": {"value": "ws1"}}},
        "size": 1
      }),
    )
    .await
    .unwrap();
  assert_eq!(search_res["total"], json!(2));
  assert_eq!(search_res["nodes"][0]["id"], json!("g1/ws1/doc1/10/2"));
  assert_eq!(search_res["nextCursor"], json!("{\"offset\":1}"));

  // 4. Unsupported aggregate & 400 query error mapping.
  assert!(matches!(
    provider.aggregate("affine_doc_g1", json!({})).await,
    Err(SearchError::UnsupportedQuery)
  ));
  assert!(matches!(
    provider.search("bad_query", json!({"query": {"match_all": {}}})).await,
    Err(SearchError::UnsupportedQuery)
  ));

  // 5. GC history & workspace + drop table.
  provider
    .gc_document_history("affine_doc_g1", "ws1", "doc1", 10, 2, 10)
    .await
    .unwrap();
  let has_more = provider.gc_workspace("affine_doc_g1", "ws1", 10, 2).await.unwrap();
  assert!(has_more);
  provider.drop_generation_asset("affine_doc_g1").await.unwrap();

  // Verify wire auth header and NDJSON content-type were sent.
  let reqs = recorded.lock().await;
  assert!(
    reqs
      .iter()
      .all(|r| r.headers.get("authorization").map(String::as_str) == Some("ApiKey mc-secret-key"))
  );
  assert!(
    reqs
      .iter()
      .any(|r| r.path == "/bulk" && r.headers.get("content-type").map(String::as_str) == Some("application/x-ndjson"))
  );
  assert!(
    reqs
      .iter()
      .any(|r| r.path == "/sql?mode=raw" && r.body.starts_with("DROP TABLE IF EXISTS affine_doc_g1"))
  );

  server.abort();
}

#[tokio::test]
async fn elasticsearch_provider_wire_protocol_provision_apply_search_aggregate_gc_and_errors() {
  let (addr, recorded, server) = spawn_mock_http(|req| match (req.method.as_str(), req.path.as_str()) {
    ("HEAD", "/affine_doc_g1") => MockReply::json(404, json!({})),
    ("PUT", "/affine_doc_g1") => MockReply::json(200, json!({"acknowledged": true})),
    ("HEAD", "/bad_auth_idx") => MockReply::json(401, json!({"error": "unauthorized"})),
    ("DELETE", "/affine_doc_g1") => MockReply::json(200, json!({"acknowledged": true})),
    ("POST", "/_bulk?refresh=wait_for") => {
      if req.body.contains("reject_doc") {
        MockReply::json(
          200,
          json!({"errors": true, "items": [{"index": {"status": 400, "error": {"type": "mapper_parsing_exception"}}}]}),
        )
      } else {
        MockReply::json(200, json!({"errors": false, "items": [{"index": {"status": 201}}]}))
      }
    }
    ("POST", "/affine_doc_g1/_search") => {
      let body: Value = serde_json::from_str(&req.body).unwrap_or_default();
      if body.get("aggs").is_some() {
        return MockReply::json(
          200,
          json!({
            "aggregations": {
              "result": {
                "buckets": [
                  {
                    "key": "doc1",
                    "doc_count": 3,
                    "result": {
                      "hits": {
                        "hits": [{
                          "_id": "g1/ws1/doc1/10/2",
                          "_score": 2.0,
                          "_source": {"doc_id": "doc1", "source_version": 10, "permission_version": 2}
                        }]
                      }
                    }
                  },
                  {
                    "key": "doc2",
                    "doc_count": 1,
                    "result": {
                      "hits": {
                        "hits": [{
                          "_id": "g1/ws1/doc2/11/2",
                          "_score": 1.0,
                          "_source": {"doc_id": "doc2", "source_version": 11, "permission_version": 2}
                        }]
                      }
                    }
                  }
                ]
              }
            }
          }),
        );
      }
      MockReply::json(
        200,
        json!({
          "hits": {
            "total": {"value": 1, "relation": "eq"},
            "hits": [{
              "_id": "g1/ws1/doc1/10/2",
              "_score": 4.2,
              "sort": [4.2, "g1/ws1/doc1/10/2"],
              "_source": {"doc_id": "doc1", "source_version": 10, "permission_version": 2},
              "fields": {"title": ["Search Wire Spec"]},
              "highlight": {"title": ["<em>Search</em>"]}
            }]
          }
        }),
      )
    }
    ("POST", "/bad_idx/_search") => MockReply::json(400, json!({"error": "query_shard_exception"})),
    ("POST", "/affine_doc_g1/_delete_by_query?conflicts=proceed&refresh=true") => {
      MockReply::json(200, json!({"deleted": 2, "timed_out": false, "failures": []}))
    }
    _ => MockReply::json(404, json!({})),
  })
  .await;

  let provider = SearchProvider::new(&SearchConfig {
    enabled: true,
    provider: "elasticsearch".into(),
    endpoint: format!("http://{addr}"),
    username: "elastic".into(),
    password: "changeme".into(),
    ..SearchConfig::default()
  })
  .expect("construct elasticsearch provider");

  // 1. Provision (HEAD 404 -> PUT mapping) and 401 auth error mapping.
  provider.provision("affine_doc_g1", SearchTable::Doc).await.unwrap();
  assert!(matches!(
    provider.provision("bad_auth_idx", SearchTable::Doc).await,
    Err(SearchError::ProviderUnavailable)
  ));

  // 2. Bulk apply & 400 item rejection.
  let change = sample_doc_change("g1", "ws1", "doc1");
  provider.apply("affine_doc_g1", &[change]).await.unwrap();
  let bad_change = sample_doc_change("g1", "ws1", "reject_doc");
  assert!(matches!(
    provider.apply("affine_doc_g1", &[bad_change]).await,
    Err(SearchError::SourceInvalid(_))
  ));

  // 3. Search with cursor -> search_after and track_total_hits injection.
  let search_res = provider
    .search(
      "affine_doc_g1",
      json!({
        "query": {"term": {"workspace_id": "ws1"}},
        "cursor": "[1.0,\"prev\"]"
      }),
    )
    .await
    .unwrap();
  assert_eq!(search_res["total"], json!(1));
  assert_eq!(search_res["nodes"][0]["id"], json!("g1/ws1/doc1/10/2"));
  assert!(search_res["nextCursor"].as_str().unwrap().contains("g1/ws1/doc1/10/2"));

  // 4. Aggregate normalization & hasMore pagination.
  let agg_res = provider
    .aggregate(
      "affine_doc_g1",
      json!({
        "from": 0,
        "aggs": {
          "result": {
            "terms": {"field": "doc_id", "size": 1},
            "aggs": {"result": {"top_hits": {"size": 1}}}
          }
        }
      }),
    )
    .await
    .unwrap();
  assert_eq!(agg_res["total"], json!(2));
  assert_eq!(agg_res["hasMore"], json!(true));
  assert_eq!(agg_res["buckets"].as_array().unwrap().len(), 1);

  // 5. 400 search -> UnsupportedQuery, GC, and index drop.
  assert!(matches!(
    provider.search("bad_idx", json!({})).await,
    Err(SearchError::UnsupportedQuery)
  ));
  provider
    .gc_document_history("affine_doc_g1", "ws1", "doc1", 10, 2, 10)
    .await
    .unwrap();
  assert!(provider.gc_workspace("affine_doc_g1", "ws1", 10, 2).await.unwrap());
  provider.drop_generation_asset("affine_doc_g1").await.unwrap();

  // Verify Basic auth header and `search_after` / `track_total_hits` on wire.
  let reqs = recorded.lock().await;
  assert!(
    reqs
      .iter()
      .all(|r| r.headers.get("authorization").is_some_and(|v| v.starts_with("Basic ")))
  );
  assert!(reqs.iter().any(|r| {
    r.path == "/affine_doc_g1/_search"
      && r.body.contains("\"track_total_hits\":true")
      && r.body.contains("\"search_after\"")
  }));

  server.abort();
}

fn bulk_actions(body: &str) -> Vec<(Value, Value)> {
  assert!(body.ends_with('\n'));
  let lines = body.lines().collect::<Vec<_>>();
  let (actions, trailing) = lines.as_chunks::<2>();
  assert!(trailing.is_empty());
  actions
    .iter()
    .map(|[header, payload]| {
      (
        serde_json::from_str(header).unwrap(),
        serde_json::from_str(payload).unwrap(),
      )
    })
    .collect()
}

fn bulk_success(actions: &[(Value, Value)]) -> MockReply {
  MockReply::json(
    200,
    json!({"errors": false, "items": actions.iter().map(|(header, _)| {
    json!({"index": {"status": 201, "_index": header["index"]["_index"], "_id": header["index"]["_id"]}})
  }).collect::<Vec<_>>() }),
  )
}

fn elasticsearch_config(addr: SocketAddr) -> SearchConfig {
  SearchConfig {
    enabled: true,
    provider: "elasticsearch".into(),
    endpoint: format!("http://{addr}"),
    ..SearchConfig::default()
  }
}

#[tokio::test]
async fn elasticsearch_bulk_splits_413_and_isolates_item_errors_across_indexes() {
  let (addr, recorded, server) = spawn_mock_http(|req| {
    assert_eq!(req.path, "/_bulk?refresh=wait_for");
    let actions = bulk_actions(&req.body);
    if actions.iter().any(|(_, payload)| payload["doc_id"] == "too-large") {
      return MockReply::json(413, json!({}));
    }
    if actions.iter().any(|(_, payload)| payload["doc_id"] == "bad-item") {
      return MockReply::json(
        200,
        json!({
          "errors": true,
          "items": actions.iter().map(|(_, payload)| {
            if payload["doc_id"] == "bad-item" {
              json!({"index": {"status": 400, "error": {"type": "mapper_parsing_exception"}}})
            } else {
              json!({"index": {"status": 201}})
            }
          }).collect::<Vec<_>>()
        }),
      );
    }
    bulk_success(&actions)
  })
  .await;
  let provider = SearchProvider::new(&elasticsearch_config(addr)).unwrap();
  let too_large = sample_doc_change("g1", "ws1", "too-large");
  let neighbor = sample_doc_change("g1", "ws1", "good");
  let bad_item = sample_doc_change("g1", "ws1", "bad-item");
  let mut block = neighbor.clone();
  block.table = SearchTable::Block;
  block.payload["block_id"] = json!("b1");
  block.external_id = projection_external_id(SearchTable::Block, "g1", "ws1", "good", Some("b1"), 10, 2).unwrap();
  let changes = [
    ("affine_doc_g1", &too_large),
    ("affine_doc_g1", &neighbor),
    ("affine_block_g1", &block),
    ("affine_doc_g1", &bad_item),
  ];
  assert_eq!(
    provider.apply_bulk(&changes).await.unwrap(),
    [
      BulkItemResult::Rejected,
      BulkItemResult::Applied,
      BulkItemResult::Applied,
      BulkItemResult::Rejected
    ]
  );
  let requests = recorded.lock().await;
  let indexes = |request: &CapturedRequest| {
    bulk_actions(&request.body)
      .into_iter()
      .map(|(header, _)| header["index"]["_index"].clone())
      .collect::<Vec<_>>()
  };
  assert_eq!(
    requests
      .iter()
      .map(|request| request.body.lines().count() / 2)
      .collect::<Vec<_>>(),
    [4, 2, 1, 1, 2]
  );
  assert_eq!(
    indexes(&requests[0]),
    ["affine_doc_g1", "affine_doc_g1", "affine_block_g1", "affine_doc_g1"]
  );
  server.abort();
}

#[tokio::test]
async fn elasticsearch_bulk_splits_permanent_request_errors_by_document() {
  for (status, error_type) in [
    (400, "mapper_parsing_exception"),
    (400, "strict_dynamic_mapping_exception"),
    (422, "document_parsing_exception"),
  ] {
    let (addr, recorded, server) = spawn_mock_http(move |req| {
      assert_eq!(req.path, "/_bulk?refresh=wait_for");
      let actions = bulk_actions(&req.body);
      if actions.iter().any(|(_, payload)| payload["doc_id"] == "bad") {
        return MockReply::json(status, json!({"error": {"type": error_type}}));
      }
      bulk_success(&actions)
    })
    .await;
    let provider = SearchProvider::new(&elasticsearch_config(addr)).unwrap();
    let bad_doc = sample_doc_change("g1", "ws1", "bad");
    let mut bad_block = bad_doc.clone();
    bad_block.table = SearchTable::Block;
    bad_block.payload["block_id"] = json!("b1");
    bad_block.external_id = projection_external_id(SearchTable::Block, "g1", "ws1", "bad", Some("b1"), 10, 2).unwrap();
    let left = sample_doc_change("g1", "ws1", "good-left");
    let right = sample_doc_change("g1", "ws1", "good-right");
    let changes = [
      ("docs", &bad_doc),
      ("blocks", &bad_block),
      ("docs", &left),
      ("docs", &right),
    ];
    assert_eq!(
      provider.apply_bulk(&changes).await.unwrap(),
      [
        BulkItemResult::Rejected,
        BulkItemResult::Rejected,
        BulkItemResult::Applied,
        BulkItemResult::Applied,
      ],
      "{status} {error_type}",
    );
    assert_eq!(
      recorded
        .lock()
        .await
        .iter()
        .map(|req| bulk_actions(&req.body).len())
        .collect::<Vec<_>>(),
      [4, 2, 2],
    );
    server.abort();
  }
}

#[tokio::test]
async fn elasticsearch_bulk_counts_actions_and_exact_ndjson_bytes() {
  let (addr, recorded, server) = spawn_mock_http(|req| {
    assert_eq!(req.path, "/_bulk?refresh=wait_for");
    bulk_success(&bulk_actions(&req.body))
  })
  .await;
  let provider = SearchProvider::new(&elasticsearch_config(addr)).unwrap();
  let item = sample_doc_change("g1", "ws1", "doc");
  let small = ("docs", &item);
  assert_eq!(
    provider.apply_bulk(&vec![small; 1_001]).await.unwrap(),
    vec![BulkItemResult::Applied; 1_001]
  );

  let mut first = item.clone();
  first.payload["title"] = json!("");
  let mut second = first.clone();
  let header = json!({"index": {"_index": "docs", "_id": first.external_id}});
  let fixed_bytes = format!("{header}\n{}\n", first.payload).len();
  let title_bytes = 2 * 1024 * 1024 - fixed_bytes;
  first.payload["title"] = json!("a".repeat(title_bytes));
  second.payload["title"] = json!("b".repeat(title_bytes));
  let result = provider
    .apply_bulk(&[("docs", &first), ("docs", &second), small])
    .await
    .unwrap();
  assert_eq!(result, [BulkItemResult::Applied; 3]);
  second.payload["title"] = json!("b".repeat(title_bytes + 1));
  assert_eq!(
    provider
      .apply_bulk(&[("docs", &first), ("docs", &second)])
      .await
      .unwrap(),
    [BulkItemResult::Applied; 2]
  );

  let requests = recorded.lock().await;
  let sizes = requests.iter().map(|request| request.body.len()).collect::<Vec<_>>();
  assert_eq!(requests[0].body.lines().count(), 2_000);
  assert_eq!(requests[1].body.lines().count(), 2);
  assert_eq!(sizes.len(), 6);
  assert_eq!(sizes[2], 4 * 1024 * 1024);
  assert_eq!(sizes[3], sizes[1]);
  assert_eq!(sizes[4], 2 * 1024 * 1024);
  assert_eq!(sizes[5], 2 * 1024 * 1024 + 1);
  server.abort();
}

#[test]
fn external_ids_preserve_short_keys_and_compact_only_long_segments() {
  let doc = "界".repeat(32);
  let long_doc = format!("{doc}x");
  let generation = "g".repeat(96);
  let workspace = "w".repeat(96);
  let id = |doc: &str, block: &str| {
    projection_external_id(SearchTable::Block, &generation, &workspace, doc, Some(block), 10, 2).unwrap()
  };
  let block = "b".repeat(215);
  let at_limit = id(&long_doc, &block);
  assert_eq!(at_limit.len(), 512);
  assert_eq!(at_limit, format!("{generation}/{workspace}/{long_doc}/10/2/{block}"));
  let shortened = id(&long_doc, &format!("{block}b"));
  let segments = shortened.split('/').collect::<Vec<_>>();
  assert_eq!(&segments[..2], [generation.as_str(), workspace.as_str()]);
  assert!(segments[2].starts_with("sha256:"));
  assert!(segments[5].starts_with("sha256:"));
  assert_eq!(segments[2].len(), 71);
  let still_short = id(&doc, &format!("{block}bb"));
  assert_eq!(still_short.split('/').nth(2), Some(doc.as_str()));
  assert_ne!(shortened, still_short);
}

async fn insert_wire_doc(pool: &PgPool, generation: Uuid, workspace: &str, doc_id: &str) {
  let document = test_doc::build_test_doc(doc_id, "Bulk test text", doc_id);
  sqlx::query("INSERT INTO snapshots(workspace_id, guid, blob, updated_at) VALUES ($1, $2, $3, now())")
    .bind(workspace)
    .bind(doc_id)
    .bind(document)
    .execute(pool)
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO search_projection.document_states(generation_id, workspace_id, doc_id, target_source_version, target_source_exists)
     VALUES ($1, $2, $3, nextval('search_projection.source_mutation_version'), true) ON CONFLICT DO NOTHING",
  )
  .bind(generation).bind(workspace).bind(doc_id).execute(pool).await.unwrap();
}

#[test]
fn workspace_repair_checkpoint_stops_before_buffered_repairs_on_lease_expiry() {
  let cluster = PgCluster::start_docker().expect("start PostgreSQL 16");
  let template = cluster.ensure_template(&MigrationSet::from_migrations(vec![])).unwrap();
  let lease = cluster.lease(&template, DEFAULT_LEASE_TTL).unwrap();
  tokio::runtime::Builder::new_multi_thread()
    .worker_threads(2)
    .enable_all()
    .build()
    .unwrap()
    .block_on(async {
      let db = ServerDb::connect(DbConfig::new(lease.url())).await.unwrap();
      sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
        .execute(db.pool())
        .await
        .unwrap();
      db.ensure_schema_ready().await.unwrap();
      let pool = db.pool();
      let wire_pool = pool.clone();
      let (addr, recorded, server) = spawn_mock_http(move |req| {
        if req.method == "HEAD" {
          return MockReply::json(200, json!({}));
        }
        assert!(req.path.ends_with("/_search"));
        assert!(req.body.contains("b-queued"));
        tokio::task::block_in_place(|| {
          tokio::runtime::Handle::current().block_on(async {
            let expired = sqlx::query(
              "UPDATE search_projection.workspace_states SET lease_expires_at = clock_timestamp()
               WHERE workspace_id = 'repair-ws' AND claim_fence IS NOT NULL",
            )
            .execute(&wire_pool)
            .await
            .unwrap();
            assert_eq!(expired.rows_affected(), 1);
          })
        });
        MockReply::json(200, json!({"hits": {"total": {"value": 0}, "hits": []}}))
      })
      .await;
      let config = elasticsearch_config(addr);
      let provider = SearchProvider::new(&config).unwrap();
      let generation = ensure(pool, &config, Some(&provider), false).await.unwrap();
      sqlx::raw_sql(
        "INSERT INTO storage_reconciliation_checkpoints(kind, scope, status, completed_at)
         VALUES ('workspace_doc_lifecycle_activation', 'global', 'active', now());
         INSERT INTO workspaces(id) VALUES ('repair-ws');",
      )
      .execute(pool)
      .await
      .unwrap();
      for doc_id in ["a-checked", "b-queued", "c-pending"] {
        insert_wire_doc(pool, generation.id, "repair-ws", doc_id).await;
      }
      sqlx::query(
        "UPDATE search_projection.document_states
         SET published_source_version = target_source_version, published_source_exists = target_source_exists,
             published_permission_version = target_permission_version,
             last_error = CASE WHEN doc_id = 'a-checked' THEN 'search_document_projection_failed' END
         WHERE workspace_id = 'repair-ws'",
      )
      .execute(pool)
      .await
      .unwrap();
      sqlx::query(
        "UPDATE search_projection.workspace_states
         SET covered = true, pending_scope = 'none' WHERE workspace_id = 'repair-ws'",
      )
      .execute(pool)
      .await
      .unwrap();

      assert!(
        reconcile_workspace(
          pool,
          &EmbeddedSearchIndex::new(),
          Some(&provider),
          &generation,
          "repair-ws"
        )
        .await
        .unwrap()
      );
      let progress: Value =
        sqlx::query_scalar("SELECT progress FROM search_projection.workspace_states WHERE workspace_id = 'repair-ws'")
          .fetch_one(pool)
          .await
          .unwrap();
      assert_eq!(progress["kind"], "source");
      assert_eq!(progress["after_doc_id"], "a-checked");
      assert_eq!(
        recorded.lock().await.iter().filter(|req| req.method == "POST").count(),
        1
      );
      server.abort();
    });
}

#[test]
fn elasticsearch_publication_preserves_active_generation_and_fences_failures_and_repairs() {
  let cluster = PgCluster::start_docker().expect("start PostgreSQL 16");
  let template = cluster.ensure_template(&MigrationSet::from_migrations(vec![])).unwrap();
  let lease = cluster.lease(&template, DEFAULT_LEASE_TTL).unwrap();
  tokio::runtime::Builder::new_multi_thread()
    .worker_threads(2)
    .enable_all()
    .build()
    .unwrap()
    .block_on(async {
      let db = ServerDb::connect(DbConfig::new(lease.url())).await.unwrap();
      sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
        .execute(db.pool())
        .await
        .unwrap();
      db.ensure_schema_ready().await.unwrap();
      let pool = db.pool();

      let wire_pool = pool.clone();
      let (addr, recorded, server) = spawn_mock_http(move |req| {
        if req.method == "HEAD" {
          return MockReply::json(200, json!({}));
        }
        if req.path.ends_with("/_search") {
          return MockReply::json(200, json!({"hits": {"total": {"value": 0}, "hits": []}}));
        }
        assert_eq!(req.path, "/_bulk?refresh=wait_for");
        let actions = bulk_actions(&req.body);
        if actions.iter().any(|(_, payload)| payload["doc_id"] == "too-large") {
          return MockReply::json(413, json!({}));
        }
        if actions.iter().any(|(_, payload)| payload["doc_id"] == "race-doc") {
          tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
              let updated = sqlx::query(
                "UPDATE search_projection.document_states SET claim_fence = nextval('search_projection.claim_fence')
           WHERE doc_id = 'race-doc' AND claim_fence IS NOT NULL",
              )
              .execute(&wire_pool)
              .await
              .unwrap();
              assert_eq!(updated.rows_affected(), 1);
            })
          });
          return MockReply::json(
            200,
            json!({
              "errors": true,
              "items": actions.iter().map(|(_, payload)| {
                if payload["doc_id"] == "race-doc" {
                  json!({"index": {"status": 400, "error": {"type": "mapper_parsing_exception"}}})
                } else {
                  json!({"index": {"status": 201}})
                }
              }).collect::<Vec<_>>()
            }),
          );
        }
        if actions.iter().any(|(_, payload)| payload["doc_id"] == "repair-doc") {
          tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
              let (claim, target, published): (Option<i64>, i64, i64) = sqlx::query_as(
                "SELECT claim_fence, target_source_version, published_source_version
           FROM search_projection.document_states WHERE doc_id = 'repair-doc'",
              )
              .fetch_one(&wire_pool)
              .await
              .unwrap();
              assert!(claim.is_some_and(|fence| fence > 0));
              assert!(published > 0 && target > published);
              assert!(actions.iter().all(|(_, payload)| payload["source_version"] == target));
            })
          });
        }
        bulk_success(&actions)
      })
      .await;
      let config = elasticsearch_config(addr);
      let provider = SearchProvider::new(&config).unwrap();
      let generation = ensure(pool, &config, Some(&provider), false).await.unwrap();
      sqlx::query(
        "UPDATE search_projection.generations SET scan_high_water_sid = 0, scan_cursor_sid = 0 WHERE id = $1",
      )
      .bind(generation.id)
      .execute(pool)
      .await
      .unwrap();
      activate(pool, &generation, &config).await.unwrap();
      let failed_id = Uuid::new_v4();
      sqlx::query(
        "INSERT INTO search_projection.generations(id, provider, state, config_hash, schema_version, last_error)
     VALUES ($1, 'elasticsearch', 'failed', $2, $3, 'old failure')",
      )
      .bind(failed_id)
      .bind(config_hash(&config))
      .bind(SCHEMA_FINGERPRINT)
      .execute(pool)
      .await
      .unwrap();

      let runtime = SearchRuntime::new(pool.clone(), Arc::new(CommunityQuotaGate::new()), config).unwrap();
      runtime.initialize().await.unwrap();
      assert_eq!(runtime.active_generation().await.unwrap().id, generation.id);
      assert!(!fail(pool, &generation, "late failure").await.unwrap());

      for workspace in ["bulk-ws", "repair-ws"] {
        sqlx::query("INSERT INTO workspaces(id) VALUES ($1)")
          .bind(workspace)
          .execute(pool)
          .await
          .unwrap();
        sqlx::query(
          "INSERT INTO search_projection.workspace_states(generation_id, workspace_id, covered, pending_scope)
       VALUES ($1, $2, true, 'none')
       ON CONFLICT (generation_id, workspace_id) DO UPDATE SET covered = true, pending_scope = 'none'",
        )
        .bind(generation.id)
        .bind(workspace)
        .execute(pool)
        .await
        .unwrap();
      }
      for doc_id in ["good-doc", "race-doc", "too-large"] {
        insert_wire_doc(pool, generation.id, "bulk-ws", doc_id).await;
      }
      let embedded = EmbeddedSearchIndex::new();
      assert!(
        reconcile_workspace(pool, &embedded, Some(&provider), &generation, "bulk-ws")
          .await
          .unwrap()
      );
      type PublicationState = (String, bool, Option<String>, bool, Option<i64>);
      let rows: Vec<PublicationState> = sqlx::query_as(
        "SELECT doc_id, published_source_version = target_source_version, last_error,
            available_at = 'infinity'::timestamptz, claim_fence
     FROM search_projection.document_states WHERE workspace_id = 'bulk-ws' ORDER BY doc_id",
      )
      .fetch_all(pool)
      .await
      .unwrap();
      assert_eq!(rows[0], ("good-doc".to_owned(), true, None, false, None));
      assert_eq!(
        (&rows[1].0[..], rows[1].1, &rows[1].2, rows[1].3),
        ("race-doc", false, &None, false)
      );
      assert!(rows[1].4.is_some());
      assert_eq!(
        rows[2],
        (
          "too-large".to_owned(),
          false,
          Some("search_document_projection_failed".to_owned()),
          true,
          None
        )
      );

      insert_wire_doc(pool, generation.id, "repair-ws", "repair-doc").await;
      sqlx::query(
        "UPDATE search_projection.document_states
     SET published_source_version = target_source_version, published_source_exists = target_source_exists,
         published_permission_version = target_permission_version
     WHERE workspace_id = 'repair-ws'",
      )
      .execute(pool)
      .await
      .unwrap();
      sqlx::query(
        "INSERT INTO storage_reconciliation_checkpoints(kind, scope, status, completed_at)
     VALUES ('workspace_doc_lifecycle_activation', 'global', 'active', now())",
      )
      .execute(pool)
      .await
      .unwrap();
      assert!(
        reconcile_workspace(pool, &embedded, Some(&provider), &generation, "repair-ws")
          .await
          .unwrap()
      );
      let repair: (bool, Option<i64>) = sqlx::query_as(
        "SELECT published_source_version = target_source_version, claim_fence
     FROM search_projection.document_states WHERE doc_id = 'repair-doc'",
      )
      .fetch_one(pool)
      .await
      .unwrap();
      assert_eq!(repair, (true, None));
      assert_eq!(runtime.active_generation().await.unwrap().id, generation.id);
      let requests = recorded.lock().await;
      assert!(
        requests
          .iter()
          .any(|req| req.path == "/_bulk?refresh=wait_for" && req.body.contains("repair-doc"))
      );
      let combined = requests
        .iter()
        .filter(|req| req.path == "/_bulk?refresh=wait_for")
        .find(|req| req.body.contains("good-doc") && req.body.contains("too-large"))
        .unwrap();
      let mut indexes = bulk_actions(&combined.body)
        .into_iter()
        .map(|(action, _)| action["index"]["_index"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
      indexes.sort_unstable();
      indexes.dedup();
      assert_eq!(indexes.len(), 2);
      server.abort();
    });
}

#[tokio::test]
async fn elasticsearch_bulk_retries_request_errors_and_unknown_item_responses() {
  let (addr, _, server) = spawn_mock_http(|req| {
    let actions = bulk_actions(&req.body);
    let doc_id = actions[0].1["doc_id"].as_str().unwrap();
    if let Ok(status) = doc_id.parse::<u16>() {
      return MockReply::json(status, json!({"error": {"type": "mapper_parsing_exception"}}));
    }
    match doc_id {
      "cluster-block" => MockReply::json(
        200,
        json!({
          "errors": true, "items": [{"index": {"status": 400, "error": {"type": "cluster_block_exception"}}}]
        }),
      ),
      "unknown-request" => MockReply::json(400, json!({"error": {"type": "unknown_exception"}})),
      "missing-item" => MockReply::json(200, json!({"errors": false, "items": []})),
      _ => MockReply::json(
        200,
        json!({"errors": false, "items": [{"unknown_action": {"status": 201}}]}),
      ),
    }
  })
  .await;
  let provider = SearchProvider::new(&elasticsearch_config(addr)).unwrap();
  for doc_id in [
    "401",
    "403",
    "404",
    "408",
    "409",
    "425",
    "429",
    "500",
    "503",
    "cluster-block",
    "unknown-request",
    "missing-item",
    "unknown-action",
  ] {
    let change = sample_doc_change("g1", "ws1", doc_id);
    assert_eq!(
      provider.apply_bulk(&[("docs", &change)]).await.unwrap(),
      [BulkItemResult::Retry],
      "{doc_id}"
    );
  }
  server.abort();
}

#[test]
fn upsert_documents_releases_claimed_leases_on_renew_and_apply_errors() {
  let cluster = PgCluster::start_docker().expect("start PostgreSQL 16");
  let template = cluster.ensure_template(&MigrationSet::from_migrations(vec![])).unwrap();
  let lease = cluster.lease(&template, DEFAULT_LEASE_TTL).unwrap();
  tokio::runtime::Builder::new_multi_thread()
    .worker_threads(2)
    .enable_all()
    .build()
    .unwrap()
    .block_on(async {
      let db = ServerDb::connect(DbConfig::new(lease.url())).await.unwrap();
      sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
        .execute(db.pool())
        .await
        .unwrap();
      db.ensure_schema_ready().await.unwrap();
      let pool = db.pool();

      let embedded_config = SearchConfig {
        enabled: true,
        ..SearchConfig::default()
      };
      let embedded_generation = ensure(pool, &embedded_config, None, false).await.unwrap();

      let seed_workspace = |generation_id: Uuid, workspace_id: &'static str| async move {
        sqlx::query("INSERT INTO workspaces(id) VALUES ($1)")
          .bind(workspace_id)
          .execute(pool)
          .await
          .unwrap();
        sqlx::query(
          "INSERT INTO search_projection.workspace_states(generation_id, workspace_id, covered, pending_scope)
           VALUES ($1, $2, true, 'none')
           ON CONFLICT (generation_id, workspace_id) DO UPDATE SET covered = true, pending_scope = 'none'",
        )
        .bind(generation_id)
        .bind(workspace_id)
        .execute(pool)
        .await
        .unwrap();
        for doc_id in ["doc-a", "doc-b"] {
          insert_wire_doc(pool, generation_id, workspace_id, doc_id).await;
        }
      };

      type LeaseState = (String, bool, Option<i64>, Option<String>, bool);
      let load_states = |generation_id: Uuid, workspace_id: &'static str| async move {
        sqlx::query_as::<_, LeaseState>(
          "SELECT doc_id,
                  published_source_version = target_source_version,
                  claim_fence,
                  lease_owner,
                  lease_expires_at IS NOT NULL
           FROM search_projection.document_states
           WHERE generation_id = $1 AND workspace_id = $2
           ORDER BY doc_id",
        )
        .bind(generation_id)
        .bind(workspace_id)
        .fetch_all(pool)
        .await
        .unwrap()
      };

      // Case 1: renew_claims fails with IndexNotReady after claim_document succeeds.
      seed_workspace(embedded_generation.id, "ws-renew-fail").await;
      let prepared_embedded = EmbeddedSearchIndex::new();
      prepared_embedded.prepare_generation(embedded_generation.id).await;
      sqlx::raw_sql(
        r#"CREATE OR REPLACE FUNCTION search_projection.test_expire_ws_lease_on_doc_claim()
           RETURNS trigger AS $$
           BEGIN
             IF NEW.workspace_id = 'ws-renew-fail'
                AND NEW.doc_id = 'doc-b'
                AND OLD.claim_fence IS NULL
                AND NEW.claim_fence IS NOT NULL THEN
               UPDATE search_projection.workspace_states
               SET lease_expires_at = clock_timestamp()
               WHERE generation_id = NEW.generation_id
                 AND workspace_id = NEW.workspace_id;
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql;
           CREATE TRIGGER test_expire_ws_lease_trigger
             AFTER UPDATE ON search_projection.document_states
             FOR EACH ROW
             EXECUTE FUNCTION search_projection.test_expire_ws_lease_on_doc_claim();"#,
      )
      .execute(pool)
      .await
      .unwrap();

      let renew_err = reconcile_workspace(pool, &prepared_embedded, None, &embedded_generation, "ws-renew-fail")
        .await
        .unwrap_err();
      assert!(
        matches!(renew_err, SearchError::IndexNotReady),
        "expected IndexNotReady on renew_claims failure, got {renew_err:?}"
      );
      assert_eq!(
        load_states(embedded_generation.id, "ws-renew-fail").await,
        vec![
          ("doc-a".to_owned(), false, None, None, false),
          ("doc-b".to_owned(), false, None, None, false),
        ],
        "renew_claims failure must release all claimed document leases"
      );

      sqlx::raw_sql(
        "DROP TRIGGER test_expire_ws_lease_trigger ON search_projection.document_states;
         DROP FUNCTION search_projection.test_expire_ws_lease_on_doc_claim();",
      )
      .execute(pool)
      .await
      .unwrap();
      assert!(
        reconcile_workspace(pool, &prepared_embedded, None, &embedded_generation, "ws-renew-fail")
          .await
          .unwrap()
      );
      assert_eq!(
        load_states(embedded_generation.id, "ws-renew-fail").await,
        vec![
          ("doc-a".to_owned(), true, None, None, false),
          ("doc-b".to_owned(), true, None, None, false),
        ],
        "documents must publish immediately on the next tick after renew_claims recovery"
      );

      // Case 2: apply_documents fails with a non-retryable error (malformed Manticore bulk response).
      let fail_manticore = Arc::new(std::sync::atomic::AtomicBool::new(true));
      let fail_manticore_flag = Arc::clone(&fail_manticore);
      let (mc_addr, _, mc_server) = spawn_mock_http(move |req| match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/sql?mode=raw") => MockReply::json(200, json!({"total": 0})),
        ("POST", "/bulk") => {
          if fail_manticore_flag.load(std::sync::atomic::Ordering::SeqCst) {
            MockReply {
              status: 200,
              content_type: "application/json",
              body: "not-json".to_owned(),
            }
          } else {
            let count = req.body.lines().filter(|line| !line.is_empty()).count();
            let items = (0..count)
              .map(|_| json!({"replace": {"status": 200, "created": 1}}))
              .collect::<Vec<_>>();
            MockReply::json(200, json!({"errors": false, "items": items}))
          }
        }
        other => panic!("unexpected Manticore request: {other:?}"),
      })
      .await;
      let mc_config = SearchConfig {
        enabled: true,
        provider: "manticoresearch".into(),
        endpoint: format!("http://{mc_addr}"),
        ..SearchConfig::default()
      };
      let mc_provider = SearchProvider::new(&mc_config).unwrap();
      let mc_generation = ensure(pool, &mc_config, Some(&mc_provider), false).await.unwrap();
      seed_workspace(mc_generation.id, "ws-apply-err").await;

      let apply_err = reconcile_workspace(
        pool,
        &EmbeddedSearchIndex::new(),
        Some(&mc_provider),
        &mc_generation,
        "ws-apply-err",
      )
      .await
      .unwrap_err();
      assert!(
        matches!(apply_err, SearchError::Json { .. }),
        "expected Json error on malformed Manticore bulk response, got {apply_err:?}"
      );
      assert_eq!(
        load_states(mc_generation.id, "ws-apply-err").await,
        vec![
          ("doc-a".to_owned(), false, None, None, false),
          ("doc-b".to_owned(), false, None, None, false),
        ],
        "apply_documents error must release all claimed document leases"
      );

      fail_manticore.store(false, std::sync::atomic::Ordering::SeqCst);
      assert!(
        reconcile_workspace(
          pool,
          &EmbeddedSearchIndex::new(),
          Some(&mc_provider),
          &mc_generation,
          "ws-apply-err",
        )
        .await
        .unwrap()
      );
      assert_eq!(
        load_states(mc_generation.id, "ws-apply-err").await,
        vec![
          ("doc-a".to_owned(), true, None, None, false),
          ("doc-b".to_owned(), true, None, None, false),
        ],
        "documents must publish immediately on the next tick after apply_documents recovers"
      );
      mc_server.abort();

      // Case 3: Elasticsearch 503 maps items to BulkItemResult::Retry, releases each claim, and returns ProviderUnavailable.
      let fail_bulk = Arc::new(std::sync::atomic::AtomicBool::new(true));
      let fail_bulk_flag = Arc::clone(&fail_bulk);
      let (addr, _, server) = spawn_mock_http(move |req| {
        if req.method == "HEAD" {
          return MockReply::json(200, json!({}));
        }
        assert_eq!(req.path, "/_bulk?refresh=wait_for");
        if fail_bulk_flag.load(std::sync::atomic::Ordering::SeqCst) {
          return MockReply::json(503, json!({"error": {"type": "unavailable_shards_exception"}}));
        }
        bulk_success(&bulk_actions(&req.body))
      })
      .await;
      let es_config = elasticsearch_config(addr);
      let es_provider = SearchProvider::new(&es_config).unwrap();
      let es_generation = ensure(pool, &es_config, Some(&es_provider), false).await.unwrap();
      seed_workspace(es_generation.id, "ws-provider-unavailable").await;

      let unavailable_err = reconcile_workspace(
        pool,
        &EmbeddedSearchIndex::new(),
        Some(&es_provider),
        &es_generation,
        "ws-provider-unavailable",
      )
      .await
      .unwrap_err();
      assert!(
        matches!(unavailable_err, SearchError::ProviderUnavailable),
        "expected ProviderUnavailable on ES 503, got {unavailable_err:?}"
      );
      assert_eq!(
        load_states(es_generation.id, "ws-provider-unavailable").await,
        vec![
          ("doc-a".to_owned(), false, None, None, false),
          ("doc-b".to_owned(), false, None, None, false),
        ],
        "ProviderUnavailable must leave all document leases released"
      );

      fail_bulk.store(false, std::sync::atomic::Ordering::SeqCst);
      assert!(
        reconcile_workspace(
          pool,
          &EmbeddedSearchIndex::new(),
          Some(&es_provider),
          &es_generation,
          "ws-provider-unavailable",
        )
        .await
        .unwrap()
      );
      assert_eq!(
        load_states(es_generation.id, "ws-provider-unavailable").await,
        vec![
          ("doc-a".to_owned(), true, None, None, false),
          ("doc-b".to_owned(), true, None, None, false),
        ],
        "documents must publish immediately on the next tick after provider recovers"
      );
      server.abort();
    });
}
