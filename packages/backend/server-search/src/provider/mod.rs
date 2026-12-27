use serde_json::Value;

use crate::{SearchConfig, SearchError, SearchResult, SearchTable};

pub trait SearchProviderFactory: Send + Sync {
  fn create(&self, config: &SearchConfig) -> SearchResult<Box<dyn SearchProvider>>;
}

#[async_trait::async_trait]
pub trait SearchProvider: Send + Sync {
  fn supports_bulk(&self) -> bool;

  async fn search(&self, physical_table: &str, dsl: Value) -> SearchResult<Value>;
  async fn aggregate(&self, physical_table: &str, dsl: Value) -> SearchResult<Value>;
  async fn provision(&self, physical_table: &str, table: SearchTable) -> SearchResult<()>;
  async fn drop_generation_asset(&self, physical_table: &str) -> SearchResult<()>;
  async fn apply(&self, physical_table: &str, changes: &[SearchChange]) -> SearchResult<()>;
  async fn apply_bulk(&self, changes: &[(&str, &SearchChange)]) -> SearchResult<Vec<BulkItemResult>>;
  async fn gc_document_history(
    &self,
    physical_table: &str,
    workspace_id: &str,
    doc_id: &str,
    source_version: i64,
    permission_version: i64,
    limit: usize,
  ) -> SearchResult<()>;
  async fn gc_workspace(
    &self,
    physical_table: &str,
    workspace_id: &str,
    source_version_high_water: i64,
    limit: usize,
  ) -> SearchResult<bool>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BulkItemResult {
  Applied,
  Rejected,
  Retry,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SearchChange {
  pub table: SearchTable,
  pub external_id: String,
  pub workspace_id: String,
  pub doc_id: String,
  pub source_version: i64,
  pub permission_version: i64,
  pub payload: Value,
}

impl SearchChange {
  pub fn upsert_payload(&self) -> SearchResult<&Value> {
    let payload = &self.payload;
    if payload.get("workspace_id").and_then(Value::as_str) != Some(&self.workspace_id)
      || payload.get("doc_id").and_then(Value::as_str) != Some(&self.doc_id)
      || payload.get("source_version").and_then(Value::as_i64) != Some(self.source_version)
      || payload.get("permission_version").and_then(Value::as_i64) != Some(self.permission_version)
    {
      return Err(SearchError::invalid_input(
        "provider projection tuple does not match payload",
      ));
    }
    let generation_id = payload
      .get("generation_id")
      .and_then(Value::as_str)
      .ok_or_else(|| SearchError::invalid_input("provider projection generation is required"))?;
    if projection_external_id(
      self.table,
      generation_id,
      &self.workspace_id,
      &self.doc_id,
      payload.get("block_id").and_then(Value::as_str),
      self.source_version,
      self.permission_version,
    )? != self.external_id
    {
      return Err(SearchError::invalid_input(
        "provider external id does not match projection tuple",
      ));
    }
    Ok(payload)
  }
}

pub fn projection_external_id(
  table: SearchTable,
  generation_id: &str,
  workspace_id: &str,
  doc_id: &str,
  block_id: Option<&str>,
  source_version: i64,
  permission_version: i64,
) -> SearchResult<String> {
  let block_id = if table == SearchTable::Block {
    Some(
      block_id
        .filter(|block_id| !block_id.is_empty())
        .ok_or_else(|| SearchError::invalid_input("block projection id requires block_id"))?,
    )
  } else {
    None
  };
  let build_id = |generation: &str, workspace: &str, doc: &str, block: Option<&str>| {
    let mut id = format!("{generation}/{workspace}/{doc}/{source_version}/{permission_version}");
    if let Some(block) = block {
      id.push('/');
      id.push_str(block);
    }
    id
  };
  let id = build_id(generation_id, workspace_id, doc_id, block_id);
  if id.len() <= 512 {
    return Ok(id);
  }
  let shorten = |segment: &str| {
    if segment.len() <= 96 {
      segment.to_owned()
    } else {
      format!("sha256:{}", crate::exact_token(segment))
    }
  };
  let compact = build_id(
    &shorten(generation_id),
    &shorten(workspace_id),
    &shorten(doc_id),
    block_id.map(shorten).as_deref(),
  );
  Ok(if compact.len() <= 512 {
    compact
  } else {
    format!("sha256:{}", crate::exact_token(&id))
  })
}
