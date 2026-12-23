use std::time::Duration;

use reqwest::{Client, redirect::Policy};
use serde_json::{Value, json};

use super::{
  SearchChange, SearchTable, is_transient_index_error, provider_bulk_status_error, provider_item_write_error,
  webpki_tls_config,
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

  pub(super) async fn apply(&self, physical_table: &str, changes: &[SearchChange]) -> RuntimeResult<()> {
    if changes.is_empty() {
      return Ok(());
    }
    self.apply_elasticsearch(physical_table, changes).await
  }

  async fn apply_elasticsearch(&self, physical_table: &str, changes: &[SearchChange]) -> RuntimeResult<()> {
    let mut body = String::new();
    for change in changes {
      let payload = change.upsert_payload()?;
      body.push_str(
        &serde_json::to_string(&json!({
          "index": {
            "_index": physical_table,
            "_id": change.external_id
          }
        }))
        .map_err(|error| RuntimeError::json("encode immutable provider upsert", error))?,
      );
      body.push('\n');
      body.push_str(
        &serde_json::to_string(payload)
          .map_err(|error| RuntimeError::json("encode immutable provider document", error))?,
      );
      body.push('\n');
    }
    if body.is_empty() {
      return Ok(());
    }
    let response = self
      .request(reqwest::Method::POST, "_bulk?refresh=wait_for")
      .header("content-type", "application/x-ndjson")
      .body(body)
      .send()
      .await
      .map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    let status = response.status();
    let body = read_response(response).await?;
    if !status.is_success() {
      return Err(bulk_status_error(status.as_u16(), &body));
    }
    let value: Value = serde_json::from_slice(&body).map_err(|_| RuntimeError::SearchProviderUnavailable)?;
    validate_bulk_response(&value, changes.len())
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
        &format!("{physical_table}/_delete_by_query?conflicts=proceed&refresh=true"),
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

fn validate_bulk_response(value: &Value, expected_items: usize) -> RuntimeResult<()> {
  let items = value
    .get("items")
    .and_then(Value::as_array)
    .ok_or_else(|| RuntimeError::invalid_state("invalid provider bulk response"))?;
  if items.len() != expected_items {
    return Err(RuntimeError::invalid_state("provider_apply_failed"));
  }
  let mut failure = None;
  for item in items {
    let result = item
      .as_object()
      .and_then(|item| item.values().next())
      .and_then(Value::as_object)
      .ok_or_else(|| RuntimeError::invalid_state("provider_apply_failed"))?;
    let status = result
      .get("status")
      .and_then(Value::as_u64)
      .and_then(|status| u16::try_from(status).ok())
      .ok_or_else(|| RuntimeError::invalid_state("provider_apply_failed"))?;
    if result.get("error").is_some() || !(200..300).contains(&status) {
      let error_type = result
        .get("error")
        .and_then(|error| error.get("type"))
        .and_then(Value::as_str);
      let error = provider_item_write_error(status, error_type);
      if matches!(error, RuntimeError::SearchProviderUnavailable) {
        return Err(error);
      }
      failure.get_or_insert(error);
      continue;
    }
  }
  if let Some(error) = failure {
    return Err(error);
  }
  if value.get("errors").and_then(Value::as_bool) != Some(false) {
    return Err(RuntimeError::invalid_state("provider_apply_failed"));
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
  fn temporary_bulk_items_override_bad_documents() {
    let bad = json!({"index":{"status":400,"error":{"type":"mapper_parsing_exception"}}});
    let busy = json!({"index":{"status":429,"error":{"type":"es_rejected_execution_exception"}}});
    for items in [[bad.clone(), busy.clone()], [busy, bad]] {
      assert!(matches!(
        super::validate_bulk_response(&json!({"errors":true,"items":items}), 2),
        Err(RuntimeError::SearchProviderUnavailable)
      ));
    }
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
    assert!(super::bulk_status_error(413, b"<html>").is_permanent_search_source());
    assert!(matches!(
      super::bulk_status_error(307, b""),
      RuntimeError::SearchProviderUnavailable
    ));
  }

  use serde_json::json;

  use super::{
    normalize_aggregate, provision_error, validate_bulk_response, validate_delete_response, validate_search_response,
  };
  use crate::runtime::RuntimeError;

  #[test]
  fn delete_response_rejects_partial_provider_failures() {
    assert!(validate_delete_response(&json!({"failures":[]})).is_ok());
    assert!(validate_delete_response(&json!({"timed_out":true})).is_err());
    assert!(validate_delete_response(&json!({"failures":[{"reason":"stale"}]})).is_err());
  }

  #[test]
  fn bulk_response_requires_every_item_to_succeed() {
    for (response, expected_items, valid) in [
      (
        json!({"errors":false,"items":[{"index":{"status":201}},{"index":{"status":200}}]}),
        2,
        true,
      ),
      (json!({"errors":false,"items":[{"index":{"status":404}}]}), 1, false),
      (
        json!({"errors":true,"items":[{"index":{"status":201}},{"index":{"status":400,"error":{}}}]}),
        2,
        false,
      ),
      (json!({"errors":false}), 1, false),
    ] {
      assert_eq!(validate_bulk_response(&response, expected_items).is_ok(), valid);
    }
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
      let response = json!({"errors":true,"items":[{"index":{"status":status,"error":{"type":error_type}}}]});
      let error = validate_bulk_response(&response, 1).unwrap_err();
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
