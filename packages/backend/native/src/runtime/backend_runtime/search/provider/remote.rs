use std::{collections::HashSet, time::Duration};

use reqwest::{Client, redirect::Policy};
use serde_json::{Value, json};

use super::{
  BulkBatchResult, EncodedBulkItem, SearchChange, SearchTable, chunk_encoded_items, is_transient_index_error,
  provider_bulk_status_error, provider_item_write_error, split_encoded_chunk, webpki_tls_config,
};
use crate::runtime::{RuntimeError, RuntimeResult, SearchRuntimeConfig};

const MAX_RESPONSE_BYTES: usize = 50 * 1024 * 1024;

pub(in crate::runtime::backend_runtime::search) struct RemoteProvider {
  client: Client,
  endpoint: String,
  api_key: String,
  username: String,
  password: String,
}

impl RemoteProvider {
  pub(super) fn new(config: &SearchRuntimeConfig) -> RuntimeResult<Self> {
    let endpoint = config.endpoint.trim_end_matches('/');
    let url = url::Url::parse(endpoint).map_err(|_| RuntimeError::config("invalid search provider endpoint"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
      return Err(RuntimeError::config("invalid search provider endpoint"));
    }
    let client = Client::builder()
      .tls_backend_preconfigured(
        webpki_tls_config()
          .map_err(|error| RuntimeError::invalid_state(format!("search TLS config failed: {error}")))?,
      )
      .redirect(Policy::none())
      .timeout(Duration::from_secs(30));
    let client = client
      .build()
      .map_err(|error| RuntimeError::invalid_state(format!("search HTTP client failed: {error}")))?;
    Ok(Self {
      client,
      endpoint: endpoint.to_string(),
      api_key: config.api_key.clone(),
      username: config.username.clone(),
      password: config.password.clone(),
    })
  }

  pub(super) async fn search(&self, physical_table: &str, mut dsl: Value) -> RuntimeResult<Value> {
    ensure_projection_source(&mut dsl);
    dsl["track_total_hits"] = json!(true);
    let cursor = dsl.as_object_mut().and_then(|object| object.remove("cursor"));
    if let Some(cursor) = cursor {
      let cursor = cursor
        .as_str()
        .ok_or_else(|| RuntimeError::invalid_input("invalid search cursor"))?;
      dsl["search_after"] =
        serde_json::from_str(cursor).map_err(|error| RuntimeError::json("invalid search cursor", error))?;
    }
    let mut request = self
      .client
      .post(format!("{}/{physical_table}/_search", self.endpoint))
      .json(&dsl);
    if !self.api_key.is_empty() {
      request = request.header("Authorization", format!("ApiKey {}", self.api_key));
    } else if !self.username.is_empty() {
      request = request.basic_auth(&self.username, Some(&self.password));
    }
    let response = request
      .send()
      .await
      .map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    let status = response.status();
    let bytes = read_response(response).await?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    if !status.is_success() {
      return Err(search_status_error(status.as_u16(), &value));
    }

    validate_search_response(&value)?;
    normalize(value)
  }

  pub(super) async fn aggregate(&self, physical_table: &str, mut dsl: Value) -> RuntimeResult<Value> {
    if let Some(top_hits) = dsl.pointer_mut("/aggs/result/aggs/result/top_hits") {
      ensure_projection_source(top_hits);
    }
    let limit = dsl
      .pointer("/aggs/result/terms/size")
      .and_then(Value::as_u64)
      .unwrap_or(10);
    let skip = dsl.get("from").and_then(Value::as_u64).unwrap_or_default();
    if let Some(size) = dsl.pointer_mut("/aggs/result/terms/size") {
      *size = json!(skip.saturating_add(limit).saturating_add(1));
    }
    dsl["track_total_hits"] = json!(true);
    let response = self
      .request(reqwest::Method::POST, &format!("{physical_table}/_search"))
      .json(&dsl)
      .send()
      .await
      .map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    let status = response.status();
    let bytes = read_response(response).await?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    if !status.is_success() {
      return Err(search_status_error(status.as_u16(), &value));
    }

    validate_search_response(&value)?;
    normalize_aggregate(value, skip as usize, limit as usize)
  }

  pub(super) async fn provision(&self, physical_table: &str, table: SearchTable) -> RuntimeResult<()> {
    let response = self
      .request(reqwest::Method::HEAD, physical_table)
      .send()
      .await
      .map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    if response.status().is_success() {
      return Ok(());
    }
    if response.status().as_u16() != 404 {
      return Err(provision_error(response.status().as_u16(), &[]));
    }
    let response = self
      .request(reqwest::Method::PUT, physical_table)
      .json(&super::mapping(table))
      .send()
      .await
      .map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    let status = response.status();
    let body = read_response(response).await?;
    if status.is_success() {
      return validate_index_acknowledgement(&body, Some(physical_table));
    }
    let status = status.as_u16();
    let error = provision_error(status, &body);
    if status == 400
      && !error.is_permanent_search_generation()
      && (provision_error_type(&body).as_deref() == Some("resource_already_exists_exception")
        || self
          .request(reqwest::Method::HEAD, physical_table)
          .send()
          .await
          .is_ok_and(|response| response.status().as_u16() == 200))
    {
      return Ok(());
    }
    Err(error)
  }

  pub(super) async fn drop_generation_asset(&self, physical_table: &str) -> RuntimeResult<()> {
    let response = self
      .request(reqwest::Method::DELETE, physical_table)
      .send()
      .await
      .map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    let status = response.status();
    if status.as_u16() == 404 {
      return Ok(());
    }
    if !status.is_success() {
      return Err(RuntimeError::SearchProviderUnavailable);
    }
    validate_index_acknowledgement(&read_response(response).await?, None)
  }

  pub(super) async fn apply_multi(
    &self,
    doc_table: &str,
    block_table: &str,
    changes: &[SearchChange],
  ) -> RuntimeResult<BulkBatchResult> {
    let mut result = BulkBatchResult::default();
    if changes.is_empty() {
      return Ok(result);
    }
    let mut encoded = Vec::with_capacity(changes.len());
    let mut all_docs = HashSet::new();
    for change in changes {
      let payload = change.upsert_payload()?;
      let physical_table = match change.table {
        SearchTable::Doc => doc_table,
        SearchTable::Block => block_table,
      };
      let mut line = String::new();
      line.push_str(
        &serde_json::to_string(&json!({
          "index": {
            "_index": physical_table,
            "_id": change.external_id
          }
        }))
        .map_err(|error| RuntimeError::json("encode immutable provider upsert", error))?,
      );
      line.push('\n');
      line.push_str(
        &serde_json::to_string(payload)
          .map_err(|error| RuntimeError::json("encode immutable provider document", error))?,
      );
      line.push('\n');
      let key = (change.workspace_id.clone(), change.doc_id.clone());
      all_docs.insert(key.clone());
      encoded.push(EncodedBulkItem { key, ndjson: line });
    }

    let chunks = chunk_encoded_items(&encoded);
    for range in chunks {
      if result.provider_unavailable {
        retry_elasticsearch_items(&encoded[range.start..], &mut result);
        break;
      }
      let slice = &encoded[range.clone()];
      match self.send_elasticsearch_chunk(slice, &mut result).await {
        Ok(()) => {}
        Err(RuntimeError::SearchProviderUnavailable) => {
          result.provider_unavailable = true;
          retry_elasticsearch_items(&encoded[range.start..], &mut result);
          break;
        }
        Err(error) => return Err(error),
      }
    }

    for key in all_docs {
      if result.permanent_failures.contains_key(&key) || result.retryable_failures.contains(&key) {
        continue;
      }
      result.succeeded.insert(key);
    }
    if result.succeeded.is_empty() && !result.retryable_failures.is_empty() {
      result.provider_unavailable = true;
    }
    Ok(result)
  }

  async fn send_elasticsearch_chunk(
    &self,
    items: &[EncodedBulkItem],
    result: &mut BulkBatchResult,
  ) -> RuntimeResult<()> {
    if items.is_empty() {
      return Ok(());
    }
    let mut stack: Vec<&[EncodedBulkItem]> = vec![items];

    while let Some(chunk) = stack.pop() {
      if chunk.is_empty() {
        continue;
      }
      let mut body = String::with_capacity(chunk.iter().map(|item| item.ndjson.len()).sum());
      for item in chunk {
        body.push_str(&item.ndjson);
      }
      result.bulk_requests += 1;
      result.bulk_items += chunk.len() as u64;
      // Always use `refresh=wait_for` on every chunk and split sub-chunk:
      // single-chunk hot path stays at 1 request with zero extra overhead, and
      // multi-chunk / 413-split batches guarantee every touched primary shard
      // is immediately searchable even across multi-shard indices or partial
      // 503s.
      let response = self
        .request(reqwest::Method::POST, "_bulk?refresh=wait_for")
        .header("content-type", "application/x-ndjson")
        .body(body)
        .send()
        .await
        .map_err(|_| RuntimeError::SearchProviderUnavailable)?;
      let status = response.status();
      let bytes = read_response(response).await?;
      if status.as_u16() == 413 {
        if let Some((left, right)) = split_encoded_chunk(chunk) {
          result.bulk_413_splits += 1;
          stack.push(right);
          stack.push(left);
          continue;
        }
        result
          .permanent_failures
          .entry(chunk[0].key.clone())
          .or_insert_with(|| {
            (
              "provider_payload_too_large".to_string(),
              "single bulk action exceeded HTTP 413 payload limit".to_string(),
            )
          });
        continue;
      }
      if !status.is_success() {
        let error = bulk_status_error(status.as_u16(), &bytes);
        if matches!(error, RuntimeError::SearchProviderUnavailable) {
          return Err(error);
        }
        if error.is_permanent_search_source() {
          if let Some((left, right)) = split_encoded_chunk(chunk) {
            stack.push(right);
            stack.push(left);
            continue;
          }
          result
            .permanent_failures
            .entry(chunk[0].key.clone())
            .or_insert_with(|| {
              (
                format!("provider_rejected_{}", status.as_u16()),
                format!("bulk HTTP status {}", status.as_u16()),
              )
            });
          continue;
        }
        return Err(error);
      }
      let value: Value = serde_json::from_slice(&bytes).map_err(|_| RuntimeError::SearchProviderUnavailable)?;
      let response_items = value
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| RuntimeError::invalid_state("invalid provider bulk response"))?;
      if response_items.len() != chunk.len() {
        return Err(RuntimeError::invalid_state("provider_apply_failed"));
      }
      let mut cluster_block = false;
      for (entry, item) in chunk.iter().zip(response_items.iter()) {
        let item_result = item
          .as_object()
          .and_then(|item| item.values().next())
          .and_then(Value::as_object)
          .ok_or_else(|| RuntimeError::invalid_state("provider_apply_failed"))?;
        let item_status = item_result
          .get("status")
          .and_then(Value::as_u64)
          .and_then(|status| u16::try_from(status).ok())
          .ok_or_else(|| RuntimeError::invalid_state("provider_apply_failed"))?;
        if item_result.get("error").is_some() || !(200..300).contains(&item_status) {
          let error_type = item_result
            .get("error")
            .and_then(|error| error.get("type"))
            .and_then(Value::as_str);
          let reason = item_result
            .get("error")
            .and_then(|error| error.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
          let read_only = matches!(item_status, 403 | 429)
            && (reason.contains("read_only_allow_delete") || reason.contains("read-only / allow delete"));
          if error_type == Some("cluster_block_exception") || read_only {
            if !cluster_block {
              let (error_type, reason) = safe_block_details(error_type, reason);
              eprintln!(
                "WARN Elasticsearch bulk write blocked: status={item_status} type={error_type} reason={reason}"
              );
            }
            cluster_block = true;
            result.retryable_failures.insert(entry.key.clone());
            continue;
          }
          let error = provider_item_write_error(item_status, error_type);
          if matches!(error, RuntimeError::SearchProviderUnavailable) {
            result.retryable_failures.insert(entry.key.clone());
          } else if error.is_permanent_search_source() {
            let code = if item_status == 413 {
              "provider_payload_too_large".to_string()
            } else {
              format!("provider_rejected_{item_status}")
            };
            result.permanent_failures.entry(entry.key.clone()).or_insert_with(|| {
              (
                code,
                format!(
                  "status={item_status} type={} reason={reason}",
                  error_type.unwrap_or("unknown")
                ),
              )
            });
          } else {
            result.retryable_failures.insert(entry.key.clone());
          }
        }
      }
      if cluster_block {
        result.provider_unavailable = true;
        for pending in stack {
          retry_elasticsearch_items(pending, result);
        }
        break;
      }
    }
    Ok(())
  }

  pub(super) async fn gc_document_history(
    &self,
    physical_table: &str,
    workspace_id: &str,
    doc_id: &str,
    source_version: i64,
    permission_version: i64,
    limit: usize,
  ) -> RuntimeResult<()> {
    let query = json!({"bool":{"must":[
      {"term":{"workspace_id":{"value":workspace_id}}},
      {"term":{"doc_id":{"value":doc_id}}}
    ],"must_not":[{"bool":{"must":[
      {"term":{"source_version":{"value":source_version}}},
      {"term":{"permission_version":{"value":permission_version}}}
    ]}}]}});
    let response = self
      .request(
        reqwest::Method::POST,
        &format!("{physical_table}/_delete_by_query?conflicts=proceed"),
      )
      .json(&json!({"query":query,"max_docs":limit.max(1)}))
      .send()
      .await
      .map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    let status = response.status();
    let body = read_response(response).await?;
    if !status.is_success() {
      return Err(RuntimeError::SearchProviderUnavailable);
    }
    let value: Value = serde_json::from_slice(&body).map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    validate_delete_response(&value)
  }

  pub(super) async fn gc_workspace(
    &self,
    physical_table: &str,
    workspace_id: &str,
    source_version_high_water: i64,
    limit: usize,
  ) -> RuntimeResult<bool> {
    let limit = limit.max(1);
    let response = self
      .request(
        reqwest::Method::POST,
        &format!("{physical_table}/_delete_by_query?conflicts=proceed&refresh=true"),
      )
      .json(&json!({
        "query":{"bool":{"must":[
          {"term":{"workspace_id":{"value":workspace_id}}},
          {"range":{"source_version":{"lte":source_version_high_water}}}
        ]}},
        "max_docs":limit
      }))
      .send()
      .await
      .map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    let status = response.status();
    let body = read_response(response).await?;
    if !status.is_success() {
      return Err(RuntimeError::SearchProviderUnavailable);
    }
    let value: Value = serde_json::from_slice(&body).map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    validate_delete_response(&value)?;
    let deleted = value
      .get("deleted")
      .and_then(Value::as_u64)
      .ok_or_else(|| RuntimeError::invalid_state("invalid provider workspace GC response"))?;
    Ok(deleted >= limit as u64)
  }

  fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
    let mut request = self.client.request(method, format!("{}/{path}", self.endpoint));
    if !self.api_key.is_empty() {
      request = request.header("Authorization", format!("ApiKey {}", self.api_key));
    } else if !self.username.is_empty() {
      request = request.basic_auth(&self.username, Some(&self.password));
    }
    request
  }
}

fn safe_block_details<'a>(error_type: Option<&'a str>, reason: &str) -> (&'a str, &'static str) {
  let error_type = error_type
    .filter(|kind| kind.len() <= 120 && kind.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'_'))
    .unwrap_or("unknown");
  // The text outside the block description can include index or document names.
  let reason = [
    "disk usage exceeded flood-stage watermark, index has read-only-allow-delete block",
    "index read-only / allow delete (api)",
    "read_only_allow_delete",
    "read-only / allow delete",
    "index write (api)",
    "state not recovered / initialized",
  ]
  .into_iter()
  .find(|description| reason.contains(description))
  .unwrap_or("[redacted block description]");
  (error_type, reason)
}

fn retry_elasticsearch_items(items: &[EncodedBulkItem], result: &mut BulkBatchResult) {
  for item in items {
    if !result.permanent_failures.contains_key(&item.key) {
      result.retryable_failures.insert(item.key.clone());
    }
  }
}

fn bulk_status_error(status: u16, body: &[u8]) -> RuntimeError {
  if status == 400 && is_transient_index_error(provision_error_type(body).as_deref()) {
    return RuntimeError::SearchProviderUnavailable;
  }
  provider_bulk_status_error(status)
}

fn provision_error_type(body: &[u8]) -> Option<String> {
  let value: Value = serde_json::from_slice(body).ok()?;
  value.pointer("/error/type")?.as_str().map(str::to_string)
}

fn provision_error(status: u16, body: &[u8]) -> RuntimeError {
  if status == 400
    && matches!(
      provision_error_type(body).as_deref(),
      Some("mapper_parsing_exception" | "strict_dynamic_mapping_exception")
    )
  {
    RuntimeError::SearchGenerationInvalid("provider schema rejected generation".to_string())
  } else {
    RuntimeError::SearchProviderUnavailable
  }
}

fn validate_index_acknowledgement(body: &[u8], physical_table: Option<&str>) -> RuntimeResult<()> {
  let value: Value = serde_json::from_slice(body).map_err(|_| RuntimeError::SearchProviderUnavailable)?;
  if value.get("acknowledged").and_then(Value::as_bool) != Some(true)
    || physical_table.is_some_and(|table| value.get("index").is_some_and(|index| index.as_str() != Some(table)))
  {
    return Err(RuntimeError::SearchProviderUnavailable);
  }
  Ok(())
}

fn search_status_error(status: u16, value: &Value) -> RuntimeError {
  if status == 400 && !is_transient_index_error(value.pointer("/error/type").and_then(Value::as_str)) {
    RuntimeError::SearchUnsupportedQuery
  } else {
    RuntimeError::SearchProviderUnavailable
  }
}

fn validate_search_response(value: &Value) -> RuntimeResult<()> {
  if value.get("timed_out").and_then(Value::as_bool) == Some(true)
    || value.pointer("/_shards/failed").and_then(Value::as_u64).unwrap_or(0) > 0
  {
    return Err(RuntimeError::SearchProviderUnavailable);
  }
  Ok(())
}

fn validate_delete_response(value: &Value) -> RuntimeResult<()> {
  if value.get("timed_out").and_then(Value::as_bool) == Some(true)
    || value
      .get("failures")
      .and_then(Value::as_array)
      .is_some_and(|failures| !failures.is_empty())
  {
    return Err(RuntimeError::SearchProviderUnavailable);
  }
  Ok(())
}

fn ensure_projection_source(dsl: &mut Value) {
  let mut source = dsl
    .get("_source")
    .and_then(Value::as_array)
    .cloned()
    .unwrap_or_default();
  for field in ["doc_id", "source_version", "permission_version"] {
    if !source.iter().any(|value| value.as_str() == Some(field)) {
      source.push(json!(field));
    }
  }
  dsl["_source"] = json!(source);
}

async fn read_response(mut response: reqwest::Response) -> RuntimeResult<Vec<u8>> {
  if response
    .content_length()
    .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
  {
    return Err(RuntimeError::invalid_state("provider_response_too_large"));
  }
  let mut bytes = Vec::new();
  while let Some(chunk) = response
    .chunk()
    .await
    .map_err(|_| RuntimeError::SearchProviderUnavailable)?
  {
    if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
      return Err(RuntimeError::invalid_state("provider_response_too_large"));
    }
    bytes.extend_from_slice(&chunk);
  }
  Ok(bytes)
}

fn normalize(value: Value) -> RuntimeResult<Value> {
  let hits = value
    .pointer("/hits/hits")
    .and_then(Value::as_array)
    .ok_or_else(|| RuntimeError::invalid_state("invalid provider response"))?;
  let total = value
    .pointer("/hits/total/value")
    .or_else(|| value.pointer("/hits/total"))
    .and_then(Value::as_u64)
    .ok_or_else(|| RuntimeError::invalid_state("inexact provider total"))?;
  let nodes = hits
    .iter()
    .map(|hit| {
      let fields = hit.get("fields").cloned().unwrap_or_else(|| json!({}));
      json!({
        "id":hit.get("_id").and_then(Value::as_str).unwrap_or_default(),
        "score":hit.get("_score").and_then(Value::as_f64).unwrap_or_default(),
        "fields":fields,
        "highlights":hit.get("highlight").cloned().unwrap_or_else(||json!({})),
        "_source":hit.get("_source").cloned().unwrap_or_else(||json!({})),
      })
    })
    .collect::<Vec<_>>();
  let next_cursor = hits
    .last()
    .and_then(|hit| hit.get("sort"))
    .map(serde_json::to_string)
    .transpose()
    .map_err(|error| RuntimeError::json("encode provider cursor", error))?;
  Ok(json!({"total":total,"nodes":nodes,"nextCursor":next_cursor}))
}

fn normalize_aggregate(value: Value, skip: usize, limit: usize) -> RuntimeResult<Value> {
  let buckets = value
    .pointer("/aggregations/result/buckets")
    .and_then(Value::as_array)
    .ok_or_else(|| RuntimeError::invalid_state("invalid provider aggregate response"))?;
  let nodes = buckets
    .iter()
    .map(|bucket| {
      let hits = bucket
        .pointer("/result/hits/hits")
        .and_then(Value::as_array)
        .ok_or_else(|| RuntimeError::invalid_state("invalid provider aggregate hits"))?;
      Ok(json!({
        "key":bucket.get("key").cloned().unwrap_or(Value::Null),
        "count":bucket.get("doc_count").cloned().unwrap_or(json!(0)),
        "hits":hits.iter().map(normalize_hit).collect::<Vec<_>>()
      }))
    })
    .collect::<RuntimeResult<Vec<_>>>()?;
  let total = nodes.len();
  let has_more = total > skip.saturating_add(limit);
  let nodes = nodes.into_iter().skip(skip).take(limit).collect::<Vec<_>>();
  Ok(json!({"total":total,"hasMore":has_more,"buckets":nodes}))
}

fn normalize_hit(hit: &Value) -> Value {
  json!({
    "id":hit.get("_id").and_then(Value::as_str).unwrap_or_default(),
    "score":hit.get("_score").and_then(Value::as_f64).unwrap_or_default(),
    "fields":hit.get("fields").cloned().unwrap_or_else(||json!({})),
    "highlights":hit.get("highlight").cloned().unwrap_or_else(||json!({})),
    "_source":hit.get("_source").cloned().unwrap_or_else(||json!({})),
  })
}

#[cfg(test)]
mod tests {
  #[test]
  fn index_mutations_require_json_acknowledgement() {
    for table in [None, Some("expected")] {
      for body in [r#"<html>maintenance</html>"#, r#"{}"#, r#"{"acknowledged":false}"#] {
        assert!(matches!(
          super::validate_index_acknowledgement(body.as_bytes(), table),
          Err(RuntimeError::SearchProviderUnavailable)
        ));
      }
      assert!(super::validate_index_acknowledgement(br#"{"acknowledged":true}"#, table).is_ok());
    }
    assert!(
      super::validate_index_acknowledgement(br#"{"acknowledged":true,"index":"expected"}"#, Some("expected")).is_ok()
    );
    assert!(matches!(
      super::validate_index_acknowledgement(br#"{"acknowledged":true,"index":"wrong"}"#, Some("expected")),
      Err(RuntimeError::SearchProviderUnavailable)
    ));
  }

  #[test]
  fn search_and_aggregate_treat_index_errors_as_transient() {
    for kind in [
      "index_closed_exception",
      "cluster_block_exception",
      "index_not_found_exception",
    ] {
      assert!(matches!(
        super::search_status_error(400, &json!({"error":{"type":kind}})),
        RuntimeError::SearchProviderUnavailable
      ));
    }
    assert!(matches!(
      super::search_status_error(400, &json!({"error":{"type":"parsing_exception"}})),
      RuntimeError::SearchUnsupportedQuery
    ));
  }

  #[test]
  fn bulk_http_failures_distinguish_index_and_source_errors() {
    for kind in [
      "cluster_block_exception",
      "index_closed_exception",
      "index_not_found_exception",
    ] {
      let body = serde_json::to_vec(&json!({"error":{"type":kind}})).unwrap();
      assert!(matches!(
        super::bulk_status_error(400, &body),
        RuntimeError::SearchProviderUnavailable
      ));
    }
    assert!(super::bulk_status_error(400, b"{}").is_permanent_search_source());
    assert!(super::bulk_status_error(413, b"<html>").is_permanent_search_source());
    assert!(super::bulk_status_error(422, b"{}").is_permanent_search_source());
    assert!(matches!(
      super::bulk_status_error(307, b""),
      RuntimeError::SearchProviderUnavailable
    ));
  }

  use serde_json::json;

  use super::{
    normalize_aggregate, provider_item_write_error, provision_error, validate_delete_response, validate_search_response,
  };
  use crate::runtime::RuntimeError;

  #[test]
  fn delete_response_rejects_partial_provider_failures() {
    assert!(validate_delete_response(&json!({"failures":[]})).is_ok());
    assert!(validate_delete_response(&json!({"timed_out":true})).is_err());
    assert!(validate_delete_response(&json!({"failures":[{"reason":"stale"}]})).is_err());
  }

  #[test]
  fn bulk_item_errors_classify_source_vs_transient_correctly() {
    for (status, error_type, source_invalid) in [
      (400, "mapper_parsing_exception", true),
      (400, "cluster_block_exception", false),
      (400, "index_not_found_exception", false),
      (413, "", true),
      (422, "", true),
      (401, "", false),
      (403, "cluster_block_exception", false),
      (404, "", false),
      (408, "", false),
      (409, "", false),
      (425, "", false),
      (429, "", false),
      (503, "", false),
    ] {
      let error = provider_item_write_error(status, (!error_type.is_empty()).then_some(error_type));
      if source_invalid {
        assert!(error.is_permanent_search_source(), "{status} {error_type}");
      } else {
        assert!(
          matches!(error, RuntimeError::SearchProviderUnavailable),
          "{status} {error_type}"
        );
      }
    }
  }

  #[test]
  fn provision_only_rejects_known_schema_errors_permanently() {
    for (status, body, permanent) in [
      (400, r#"{"error":{"type":"mapper_parsing_exception"}}"#, true),
      (400, r#"{"error":{"type":"strict_dynamic_mapping_exception"}}"#, true),
      (400, r#"{"error":{"type":"illegal_argument_exception"}}"#, false),
      (400, r#"{"error":{"type":"validation_exception"}}"#, false),
      (400, "<html>gateway error</html>", false),
      (400, r#"{"error":{"type":"mapper_parsing_exception""#, false),
      (401, "", false),
      (403, "", false),
      (429, "", false),
      (503, "", false),
    ] {
      let error = provision_error(status, body.as_bytes());
      if permanent {
        assert!(error.is_permanent_search_generation(), "{status} {body}");
      } else {
        assert!(
          matches!(error, RuntimeError::SearchProviderUnavailable),
          "{status} {body}"
        );
      }
    }
  }

  #[test]
  fn search_rejects_partial_provider_results() {
    for response in [
      json!({"timed_out":true,"_shards":{"failed":0}}),
      json!({"timed_out":false,"_shards":{"failed":1}}),
    ] {
      assert!(matches!(
        validate_search_response(&response),
        Err(RuntimeError::SearchProviderUnavailable)
      ));
    }
    assert!(validate_search_response(&json!({"timed_out":false,"_shards":{"failed":0}})).is_ok());
  }

  #[test]
  fn aggregate_normalization_reports_extra_buckets() {
    let value = json!({
      "aggregations":{"result":{"buckets":[
        {"key":"one","doc_count":2,"result":{"hits":{"hits":[]}}},
        {"key":"two","doc_count":1,"result":{"hits":{"hits":[]}}}
      ]}}
    });
    let result = normalize_aggregate(value, 0, 1).unwrap();
    assert_eq!(result["total"], 2);
    assert_eq!(result["hasMore"], true);
    assert_eq!(result["buckets"].as_array().unwrap().len(), 1);
    assert!(result["buckets"][0]["hits"].is_array());
  }

  #[test]
  fn aggregate_normalization_applies_bucket_skip_before_limit() {
    let value = json!({
      "aggregations":{"result":{"buckets":[
        {"key":"one","doc_count":2,"result":{"hits":{"hits":[]}}},
        {"key":"two","doc_count":1,"result":{"hits":{"hits":[]}}},
        {"key":"three","doc_count":1,"result":{"hits":{"hits":[]}}}
      ]}}
    });
    let result = normalize_aggregate(value, 1, 1).unwrap();
    assert_eq!(result["total"], 3);
    assert_eq!(result["hasMore"], true);
    assert_eq!(result["buckets"][0]["key"], "two");
  }
}
