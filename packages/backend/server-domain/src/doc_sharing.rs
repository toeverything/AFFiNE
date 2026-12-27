//! Document sharing, per-document role grants, logical/physical ID alias
//! resolution, public root-doc filtering, and document metadata queries.

use std::collections::{HashMap, HashSet};
use std::sync::{
  Arc, Mutex as StdMutex,
  atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::json;
use server_db::{ServerDb, WorkloadTier};
use server_spi::QuotaGate;
use server_types::{AccessGrant, DomainError};
use sqlx::{Postgres, Row, Transaction};
use tokio::sync::watch;

use crate::acl::{DocPermissionsView, DocRole, load_workspace_docs_access_in};
use crate::events::{EventBusPublisher, InvalidationHintV1, InvalidationPublisher};
use crate::users::PublicUserView;

#[derive(Clone, Debug)]
pub struct DocInfoView {
  pub workspace_id: String,
  pub doc_id: String,
  pub public: bool,
  pub mode: i16,
  pub default_role: DocRole,
  pub created_at: Option<DateTime<Utc>>,
  pub updated_at: Option<DateTime<Utc>>,
  pub creator_id: Option<String>,
  pub last_updater_id: Option<String>,
  pub title: Option<String>,
  pub summary: Option<String>,
  pub permissions: DocPermissionsView,
}

#[derive(Clone, Debug)]
pub struct DocMetaView {
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
  pub created_by: Option<PublicUserView>,
  pub updated_by: Option<PublicUserView>,
}

#[derive(Clone, Debug)]
pub struct GrantedDocUserView {
  pub role: DocRole,
  pub user_id: String,
  pub name: String,
  pub email: String,
  pub avatar_url: Option<String>,
  pub created_at: DateTime<Utc>,
}

pub fn is_empty_doc_bin(bin: &[u8]) -> bool {
  bin.is_empty() || (bin.len() == 1 && bin[0] == 0) || (bin.len() == 2 && bin[0] == 0 && bin[1] == 0)
}

pub const MAX_PUBLIC_ROOT_DOC_BYTES: usize = 16 * 1024 * 1024;
pub const DOC_PARTS_TOO_LARGE_MSG: &str = "root_doc_too_large";

pub fn doc_parts_too_large_err() -> DomainError {
  DomainError::Internal(DOC_PARTS_TOO_LARGE_MSG.to_owned())
}

pub fn is_doc_parts_too_large(err: &DomainError) -> bool {
  matches!(err, DomainError::Internal(msg) if msg == DOC_PARTS_TOO_LARGE_MSG)
}

/// Extracts logical `pageId -> subdoc guid` aliases from a workspace root doc.
pub fn extract_root_doc_id_aliases(root_doc_bin: &[u8]) -> Result<HashMap<String, String>, DomainError> {
  extract_root_doc_id_aliases_with_limits(root_doc_bin, y_octo::ReadLimits::default())
}

fn extract_root_doc_id_aliases_with_limits(
  root_doc_bin: &[u8],
  limits: y_octo::ReadLimits,
) -> Result<HashMap<String, String>, DomainError> {
  if is_empty_doc_bin(root_doc_bin) {
    return Ok(HashMap::new());
  }
  let doc =
    crate::yjs_read::load_yjs_doc_with_limits(Arc::<[u8]>::from(root_doc_bin), limits).map_err(|err| match err {
      y_octo::ReadError::ResourceLimit(limit_err) => {
        DomainError::Internal(format!("[affine-doc:resource_limit] {limit_err}"))
      }
      other => DomainError::Internal(format!("read root doc for aliases: {other}")),
    })?;
  Ok(extract_aliases(&doc))
}

fn merge_parts_bounded(
  workspace_id: &str,
  doc_id: &str,
  parts: Vec<Vec<u8>>,
  max_bytes: usize,
) -> Result<Vec<u8>, DomainError> {
  let total_input = parts
    .iter()
    .try_fold(0usize, |acc, part| acc.checked_add(part.len()))
    .unwrap_or(usize::MAX);
  match crate::yjs_read::merge_update_parts_bounded(parts, max_bytes)
    .map_err(|e| DomainError::Internal(format!("merge doc updates: {e}")))?
  {
    Some(merged) => Ok(merged),
    None => {
      tracing::warn!(
        workspace_id = %workspace_id,
        doc_id = %doc_id,
        total_bytes = total_input,
        max_bytes,
        "rejecting merged document binary exceeding byte limit"
      );
      Err(doc_parts_too_large_err())
    }
  }
}

async fn merge_and_extract_root_doc_id_aliases(
  workspace_id: &str,
  parts: Vec<Vec<u8>>,
  max_bytes: usize,
) -> Result<HashMap<String, String>, DomainError> {
  let ws_id = workspace_id.to_owned();
  crate::yjs_read::run_with_doc_decode_permit(move || {
    let merged = merge_parts_bounded(&ws_id, &ws_id, parts, max_bytes)?;
    extract_root_doc_id_aliases(&merged)
  })
  .await
}

fn extract_aliases(doc: &y_octo::ReadDoc) -> HashMap<String, String> {
  let mut aliases = HashMap::new();
  let Some(meta) = doc.map("meta") else {
    return aliases;
  };
  let Some(pages) = meta.get("pages").and_then(y_octo::ReadValue::as_array) else {
    return aliases;
  };
  let Some(spaces) = doc.map("spaces") else {
    return aliases;
  };
  for entry in pages.iter() {
    let Some(page) = entry.as_map() else {
      continue;
    };
    let Some(id) = page
      .get("id")
      .and_then(y_octo::ReadValue::as_any)
      .and_then(|a| a.as_str())
    else {
      continue;
    };
    if let Some(y_octo::ReadValue::Doc { guid, .. }) = spaces.get(id) {
      aliases.insert(id.to_owned(), guid.to_owned());
    }
  }
  aliases
}

/// Builds a sanitized public workspace root Yjs document containing ONLY
/// workspace-level metadata (`name`, `avatar`, `blockVersions`,
/// `workspaceVersion`) and `meta.pages` entries for explicitly published
/// `public_docs`. Never leaks private document IDs or titles.
pub fn parse_doc_cursor(raw: &str) -> Result<(DateTime<Utc>, Option<String>), DomainError> {
  let err = || DomainError::Validation("Invalid document pagination cursor".into());
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Err(err());
  }
  if trimmed.starts_with('[') {
    let val: serde_json::Value = serde_json::from_str(trimmed).map_err(|_| err())?;
    let arr = val.as_array().ok_or_else(err)?;
    if arr.len() != 2 {
      return Err(err());
    }
    let ts_str = arr[0].as_str().ok_or_else(err)?;
    let ts = DateTime::parse_from_rfc3339(ts_str)
      .map_err(|_| err())?
      .with_timezone(&Utc);
    let doc_id = match &arr[1] {
      serde_json::Value::Null => None,
      serde_json::Value::String(s) => {
        let s = s.trim();
        if s.is_empty() { None } else { Some(s.to_owned()) }
      }
      _ => return Err(err()),
    };
    Ok((ts, doc_id))
  } else {
    let ts = DateTime::parse_from_rfc3339(trimmed)
      .map_err(|_| err())?
      .with_timezone(&Utc);
    Ok((ts, None))
  }
}

#[cfg(test)]
mod doc_cursor_tests {
  use super::parse_doc_cursor;
  use server_types::DomainError;

  #[test]
  fn parse_doc_cursor_accepts_tuple_and_bare_timestamp_and_rejects_malformed() {
    let (ts, id) = parse_doc_cursor(r#"["2026-11-27T01:02:03Z","doc-42"]"#).unwrap();
    assert_eq!(ts.to_rfc3339(), "2026-11-27T01:02:03+00:00");
    assert_eq!(id.as_deref(), Some("doc-42"));

    let (ts_null, id_null) = parse_doc_cursor(r#"["2026-11-27T01:02:03Z",null]"#).unwrap();
    assert_eq!(ts_null, ts);
    assert_eq!(id_null, None);

    let (ts_bare, id_bare) = parse_doc_cursor("2026-11-27T01:02:03Z").unwrap();
    assert_eq!(ts_bare, ts);
    assert_eq!(id_bare, None);

    for bad in [
      "",
      "not-a-timestamp",
      "[123, \"doc-1\"]",
      r#"["2026-11-27T01:02:03Z"]"#,
      r#"["2026-11-27T01:02:03Z","doc-1","extra"]"#,
      r#"["2026-11-27T01:02:03Z",42]"#,
      r#"["bad-ts","doc-1"]"#,
    ] {
      assert!(
        matches!(parse_doc_cursor(bad), Err(DomainError::Validation(_))),
        "expected validation error for {bad:?}"
      );
    }
  }
}

#[derive(Default)]
struct PublicRootDocSource {
  aliases: HashMap<String, String>,
  scalars: Vec<(&'static str, y_octo::Any)>,
  block_versions_any: Option<y_octo::Any>,
  block_versions_map: Option<Vec<(String, y_octo::Any)>>,
  existing_pages: HashMap<String, (Option<String>, Option<i64>)>,
}

fn parse_public_root_source(root_doc_bin: &[u8]) -> Result<PublicRootDocSource, DomainError> {
  if is_empty_doc_bin(root_doc_bin) {
    return Ok(PublicRootDocSource::default());
  }
  let src = crate::yjs_read::load_yjs_doc(Arc::<[u8]>::from(root_doc_bin)).map_err(|err| match err {
    y_octo::ReadError::ResourceLimit(limit_err) => {
      DomainError::Internal(format!("[affine-doc:resource_limit] {limit_err}"))
    }
    other => DomainError::Internal(format!("decode workspace root doc: {other}")),
  })?;

  let mut out = PublicRootDocSource {
    aliases: extract_aliases(&src),
    ..PublicRootDocSource::default()
  };

  if let Some(src_meta) = src.map("meta") {
    for key in ["name", "avatar", "workspaceVersion"] {
      if let Some(val) = src_meta.get(key).and_then(y_octo::ReadValue::as_any) {
        out.scalars.push((key, val.to_owned()));
      }
    }
    if let Some(val) = src_meta.get("blockVersions").and_then(y_octo::ReadValue::as_any) {
      out.block_versions_any = Some(val.to_owned());
    } else if let Some(bv) = src_meta.get("blockVersions").and_then(y_octo::ReadValue::as_map) {
      let mut entries = Vec::new();
      for (k, v) in bv.iter() {
        if let Some(any) = v.as_any() {
          entries.push((k.to_owned(), any.to_owned()));
        }
      }
      out.block_versions_map = Some(entries);
    }
    if let Some(pages) = src_meta.get("pages").and_then(y_octo::ReadValue::as_array) {
      for entry in pages.iter() {
        let Some(page) = entry.as_map() else {
          continue;
        };
        let Some(id) = page
          .get("id")
          .and_then(y_octo::ReadValue::as_any)
          .and_then(|a| a.as_str())
        else {
          continue;
        };
        let title = page
          .get("title")
          .and_then(y_octo::ReadValue::as_any)
          .and_then(|a| a.as_str())
          .map(str::to_owned);
        let create_date = page
          .get("createDate")
          .and_then(y_octo::ReadValue::as_any)
          .and_then(|a| a.as_i64().or_else(|| a.as_f64().map(|f| f as i64)));
        out.existing_pages.insert(id.to_owned(), (title, create_date));
      }
    }
  }

  Ok(out)
}

fn build_public_root_doc_from_source(
  source: &PublicRootDocSource,
  public_docs: &[(String, Option<String>)],
) -> Result<Vec<u8>, DomainError> {
  let out = y_octo::Doc::default();
  let mut out_meta = out
    .get_or_create_map("meta")
    .map_err(|e| DomainError::Internal(format!("create public root meta map: {e}")))?;

  for (key, val) in &source.scalars {
    let _ = out_meta.insert((*key).to_owned(), val.clone());
  }
  if let Some(val) = &source.block_versions_any {
    let _ = out_meta.insert("blockVersions".to_owned(), val.clone());
  } else if let Some(entries) = &source.block_versions_map
    && let Ok(mut bv_map) = out.create_map()
  {
    for (k, v) in entries {
      let _ = bv_map.insert(k.clone(), v.clone());
    }
    let _ = out_meta.insert("blockVersions".to_owned(), bv_map);
  }

  let mut out_pages = out
    .create_array()
    .map_err(|e| DomainError::Internal(format!("create public root pages array: {e}")))?;
  let mut seen = HashSet::new();
  for (doc_id, override_title) in public_docs {
    if !seen.insert(doc_id.as_str()) {
      continue;
    }
    let mut page_map = out
      .create_map()
      .map_err(|e| DomainError::Internal(format!("create public page map: {e}")))?;
    let _ = page_map.insert("id".to_owned(), y_octo::Any::String(doc_id.clone()));
    let (existing_title, create_date) = source.existing_pages.get(doc_id).cloned().unwrap_or((None, None));
    let title = override_title
      .as_deref()
      .filter(|s| !s.is_empty())
      .map(str::to_owned)
      .or(existing_title)
      .unwrap_or_default();
    let _ = page_map.insert("title".to_owned(), y_octo::Any::String(title));
    if let Some(ts) = create_date {
      let _ = page_map.insert("createDate".to_owned(), y_octo::Any::BigInt64(ts));
    }
    let tags = out
      .create_array()
      .map_err(|e| DomainError::Internal(format!("create tags array: {e}")))?;
    let _ = page_map.insert("tags".to_owned(), tags);
    let _ = out_pages.push(page_map);
  }
  let _ = out_meta.insert("pages".to_owned(), out_pages);

  out
    .encode_update_v1()
    .map_err(|e| DomainError::Internal(format!("encode public root doc: {e}")))
}

const ROOT_DOC_ALIAS_CACHE_TTL: Duration = Duration::from_secs(30);
const MAX_ROOT_DOC_ALIAS_CACHE_ENTRIES: usize = 4096;

type AliasLoadResult = Result<Arc<HashMap<String, String>>, DomainError>;

struct AliasCacheEntry {
  aliases: Arc<HashMap<String, String>>,
  expires_at: Instant,
}

struct InFlightAliasLoad {
  load_id: u64,
  rx: watch::Receiver<Option<AliasLoadResult>>,
}

#[derive(Default)]
struct AliasCacheState {
  next_load_id: u64,
  entries: HashMap<String, AliasCacheEntry>,
  in_flight: HashMap<String, InFlightAliasLoad>,
}

#[derive(Default)]
struct DocAliasCache {
  lifecycle_globally_active: AtomicBool,
  root_doc_loads: AtomicU64,
  state: StdMutex<AliasCacheState>,
}

impl DocAliasCache {
  fn is_lifecycle_active(&self) -> bool {
    self.lifecycle_globally_active.load(Ordering::Acquire)
  }

  fn mark_lifecycle_active(&self) {
    self.lifecycle_globally_active.store(true, Ordering::Release);
    let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.entries.clear();
    guard.in_flight.clear();
  }

  fn invalidate_workspace(&self, workspace_id: &str) {
    if self.is_lifecycle_active() {
      return;
    }
    let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.entries.remove(workspace_id);
    guard.in_flight.remove(workspace_id);
  }

  fn invalidate_all(&self) {
    if self.is_lifecycle_active() {
      return;
    }
    let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.entries.clear();
    guard.in_flight.clear();
  }
}

struct InFlightAliasGuard<'a> {
  cache: &'a DocAliasCache,
  workspace_id: String,
  load_id: u64,
  active: bool,
}

impl Drop for InFlightAliasGuard<'_> {
  fn drop(&mut self) {
    if !self.active {
      return;
    }
    let mut guard = self
      .cache
      .state
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard
      .in_flight
      .get(&self.workspace_id)
      .is_some_and(|flight| flight.load_id == self.load_id)
    {
      guard.in_flight.remove(&self.workspace_id);
    }
  }
}

#[derive(Clone)]
pub struct DocSharingService {
  db: ServerDb,
  quota_gate: Arc<dyn QuotaGate>,
  invalidation: Arc<dyn InvalidationPublisher>,
  event_bus: Arc<dyn EventBusPublisher>,
  alias_cache: Arc<DocAliasCache>,
}

impl DocSharingService {
  pub fn new(
    db: ServerDb,
    quota_gate: Arc<dyn QuotaGate>,
    invalidation: Arc<dyn InvalidationPublisher>,
    event_bus: Arc<dyn EventBusPublisher>,
  ) -> Self {
    Self {
      db,
      quota_gate,
      invalidation,
      event_bus,
      alias_cache: Arc::new(DocAliasCache::default()),
    }
  }

  /// Invalidates cached root-doc logical-to-physical ID aliases for one workspace.
  pub fn invalidate_doc_id_aliases(&self, workspace_id: &str) {
    self.alias_cache.invalidate_workspace(workspace_id);
  }

  /// Invalidates all cached root-doc ID aliases across workspaces.
  pub fn invalidate_all_doc_id_aliases(&self) {
    self.alias_cache.invalidate_all();
  }

  /// Returns whether this service has latched `workspace_doc_lifecycle_activation` as active.
  pub fn is_doc_lifecycle_latched_active(&self) -> bool {
    self.alias_cache.is_lifecycle_active()
  }

  /// Returns how many times the legacy root-doc alias loader queried PostgreSQL.
  pub fn root_doc_alias_load_count(&self) -> u64 {
    self.alias_cache.root_doc_loads.load(Ordering::Acquire)
  }

  /// Checks whether the workspace grant is expired or its quotas are exceeded.
  pub async fn is_workspace_readonly_in(
    tx: &mut Transaction<'_, Postgres>,
    quota_gate: &dyn QuotaGate,
    workspace_id: &str,
    now: DateTime<Utc>,
  ) -> Result<bool, DomainError> {
    let grant = quota_gate.resolve_workspace_grant(tx, workspace_id, now).await?;
    Self::is_workspace_readonly_for_grant_in(tx, quota_gate, workspace_id, &grant, now).await
  }

  pub async fn is_workspace_readonly_for_grant_in(
    tx: &mut Transaction<'_, Postgres>,
    quota_gate: &dyn QuotaGate,
    workspace_id: &str,
    grant: &AccessGrant,
    now: DateTime<Utc>,
  ) -> Result<bool, DomainError> {
    if grant.limits.seat_limit <= 0 || grant.expires_at.is_some_and(|exp| now >= exp) {
      return Ok(true);
    }
    let occupied_seats = crate::workspaces::occupied_seats_for_grant(&mut **tx, workspace_id, grant, now).await?;
    if occupied_seats > i64::from(grant.limits.seat_limit) {
      return Ok(true);
    }
    if grant.limits.storage_quota_bytes < 0 {
      return Ok(false);
    }
    let used_storage =
      crate::workspaces::load_effective_storage_usage_in_tx(tx, quota_gate, workspace_id, grant, now).await?;
    Ok(used_storage > grant.limits.storage_quota_bytes)
  }

  /// Checks total stored byte size before reading `snapshots.blob` and
  /// `updates.blob`, rejecting oversized documents with `root_doc_too_large`
  /// before any blob I/O or Yjs merge occurs.
  pub async fn load_doc_parts_bounded_in(
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    doc_id: &str,
    max_bytes: usize,
  ) -> Result<Option<Vec<Vec<u8>>>, DomainError> {
    let total_bytes: i64 = sqlx::query_scalar(
      r#"SELECT COALESCE((SELECT octet_length(blob)::bigint FROM snapshots WHERE workspace_id = $1 AND guid = $2), 0)
              + COALESCE((SELECT COALESCE(SUM(octet_length(blob)), 0)::bigint FROM updates WHERE workspace_id = $1 AND guid = $2), 0)"#,
    )
    .bind(workspace_id)
    .bind(doc_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|e| DomainError::Internal(format!("measure doc binary size: {e}")))?;

    if total_bytes as usize > max_bytes {
      tracing::warn!(
        workspace_id = %workspace_id,
        doc_id = %doc_id,
        total_bytes,
        max_bytes,
        "rejecting document parts read exceeding byte limit"
      );
      return Err(doc_parts_too_large_err());
    }
    if total_bytes == 0 {
      return Ok(None);
    }

    let snapshot: Option<Vec<u8>> =
      sqlx::query_scalar("SELECT blob FROM snapshots WHERE workspace_id = $1 AND guid = $2")
        .bind(workspace_id)
        .bind(doc_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|e| DomainError::Internal(format!("load doc snapshot: {e}")))?;
    let updates: Vec<Vec<u8>> =
      sqlx::query_scalar("SELECT blob FROM updates WHERE workspace_id = $1 AND guid = $2 ORDER BY created_at ASC")
        .bind(workspace_id)
        .bind(doc_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(|e| DomainError::Internal(format!("load doc updates: {e}")))?;

    let mut parts = Vec::with_capacity(updates.len() + usize::from(snapshot.is_some()));
    if let Some(snap) = snapshot
      && !snap.is_empty()
    {
      parts.push(snap);
    }
    for upd in updates {
      if !upd.is_empty() {
        parts.push(upd);
      }
    }
    if parts.is_empty() {
      return Ok(None);
    }
    Ok(Some(parts))
  }

  async fn load_doc_id_aliases_from_db(&self, workspace_id: &str) -> AliasLoadResult {
    tracing::debug!(
      target: "affine::doc_sharing::alias",
      workspace_id = %workspace_id,
      "resolving legacy workspace root doc aliases"
    );
    self.alias_cache.root_doc_loads.fetch_add(1, Ordering::AcqRel);
    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin get_doc_id_aliases: {e}")))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
      .execute(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("set repeatable read for get_doc_id_aliases: {e}")))?;
    if Self::is_doc_lifecycle_active_in(tx.tx_mut()).await? {
      let _ = tx.rollback().await;
      self.alias_cache.mark_lifecycle_active();
      return Ok(Arc::new(HashMap::new()));
    }
    let parts =
      Self::load_doc_parts_bounded_in(tx.tx_mut(), workspace_id, workspace_id, MAX_PUBLIC_ROOT_DOC_BYTES).await?;
    let _ = tx.rollback().await;
    let Some(parts) = parts else {
      return Ok(Arc::new(HashMap::new()));
    };
    let aliases = merge_and_extract_root_doc_id_aliases(workspace_id, parts, MAX_PUBLIC_ROOT_DOC_BYTES).await?;
    Ok(Arc::new(aliases))
  }

  async fn get_doc_id_aliases_shared(&self, workspace_id: &str) -> AliasLoadResult {
    if self.alias_cache.is_lifecycle_active() {
      return Ok(Arc::new(HashMap::new()));
    }

    loop {
      let maybe_wait = {
        let mut guard = self
          .alias_cache
          .state
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        if let Some(entry) = guard.entries.get(workspace_id) {
          if entry.expires_at > now {
            return Ok(Arc::clone(&entry.aliases));
          }
          guard.entries.remove(workspace_id);
        }
        if let Some(flight) = guard.in_flight.get(workspace_id) {
          Err(flight.rx.clone())
        } else {
          guard.next_load_id = guard.next_load_id.wrapping_add(1);
          let load_id = guard.next_load_id;
          let (tx, rx) = watch::channel(None);
          guard
            .in_flight
            .insert(workspace_id.to_owned(), InFlightAliasLoad { load_id, rx });
          Ok((load_id, tx))
        }
      };

      match maybe_wait {
        Err(mut rx) => {
          if rx.wait_for(Option::is_some).await.is_ok() {
            let borrowed = rx.borrow();
            if let Some(result) = borrowed.as_ref() {
              return result.clone();
            }
          }
          if self.alias_cache.is_lifecycle_active() {
            return Ok(Arc::new(HashMap::new()));
          }
        }
        Ok((load_id, tx)) => {
          let mut guard = InFlightAliasGuard {
            cache: &self.alias_cache,
            workspace_id: workspace_id.to_owned(),
            load_id,
            active: true,
          };
          let result = self.load_doc_id_aliases_from_db(workspace_id).await;
          {
            let mut state = self
              .alias_cache
              .state
              .lock()
              .unwrap_or_else(std::sync::PoisonError::into_inner);
            let still_current = state
              .in_flight
              .get(workspace_id)
              .is_some_and(|flight| flight.load_id == load_id);
            if still_current {
              state.in_flight.remove(workspace_id);
            }
            if still_current
              && let Ok(ref aliases) = result
              && !self.alias_cache.is_lifecycle_active()
            {
              let now = Instant::now();
              state.entries.retain(|_, entry| entry.expires_at > now);
              if state.entries.len() >= MAX_ROOT_DOC_ALIAS_CACHE_ENTRIES {
                state.entries.clear();
              }
              state.entries.insert(
                workspace_id.to_owned(),
                AliasCacheEntry {
                  aliases: Arc::clone(aliases),
                  expires_at: now + ROOT_DOC_ALIAS_CACHE_TTL,
                },
              );
            }
          }
          guard.active = false;
          let _ = tx.send(Some(result.clone()));
          return result;
        }
      }
    }
  }

  pub async fn get_doc_id_aliases(&self, workspace_id: &str) -> Result<HashMap<String, String>, DomainError> {
    if self.alias_cache.is_lifecycle_active() {
      return Ok(HashMap::new());
    }
    let aliases = self.get_doc_id_aliases_shared(workspace_id).await?;
    Ok((*aliases).clone())
  }

  async fn is_doc_lifecycle_active_in(tx: &mut Transaction<'_, Postgres>) -> Result<bool, DomainError> {
    let has_checkpoints: bool =
      sqlx::query_scalar("SELECT to_regclass('public.storage_reconciliation_checkpoints') IS NOT NULL")
        .fetch_one(&mut **tx)
        .await
        .map_err(|e| DomainError::Internal(format!("check storage_reconciliation_checkpoints: {e}")))?;
    if !has_checkpoints {
      return Ok(false);
    }
    sqlx::query_scalar(
      r#"SELECT EXISTS(
           SELECT 1 FROM storage_reconciliation_checkpoints
           WHERE kind = 'workspace_doc_lifecycle_activation'
             AND scope = 'global'
             AND status = 'active'
         )"#,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(|e| DomainError::Internal(format!("query workspace_doc_lifecycle_activation: {e}")))
  }

  /// Resolves a logical `doc_id` to its physical storage doc ID when the
  /// workspace has not activated `workspace_doc_lifecycle`.
  pub async fn resolve_storage_doc_id(&self, workspace_id: &str, doc_id: &str) -> Result<String, DomainError> {
    if doc_id == workspace_id
      || doc_id.starts_with("db$")
      || doc_id.starts_with("userdata$")
      || self.alias_cache.is_lifecycle_active()
    {
      return Ok(doc_id.to_owned());
    }
    let aliases = self.get_doc_id_aliases_shared(workspace_id).await?;
    Ok(aliases.get(doc_id).cloned().unwrap_or_else(|| doc_id.to_owned()))
  }

  pub async fn publish_doc(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    raw_doc_id: &str,
    mode: i16,
  ) -> Result<DocInfoView, DomainError> {
    let doc_id = self.resolve_storage_doc_id(workspace_id, raw_doc_id).await?;
    if workspace_id == doc_id {
      return Err(DomainError::Validation("expect_to_publish_doc".to_owned()));
    }

    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin publish_doc: {e}")))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("publish_doc clock: {e}")))?;

    let access = load_workspace_docs_access_in(
      tx.tx_mut(),
      self.quota_gate.as_ref(),
      workspace_id,
      Some(actor_user_id),
      std::slice::from_ref(&doc_id),
      now,
    )
    .await?;
    let entry = access
      .docs
      .get(&doc_id)
      .ok_or_else(|| DomainError::Forbidden(format!("doc_action_denied:{workspace_id}:{doc_id}:Doc.Publish")))?;
    if !entry.permissions.doc_publish {
      return Err(DomainError::Forbidden(format!(
        "doc_action_denied:{workspace_id}:{doc_id}:Doc.Publish"
      )));
    }
    if Self::is_workspace_readonly_in(tx.tx_mut(), self.quota_gate.as_ref(), workspace_id, now).await? {
      return Err(DomainError::Forbidden(format!(
        "doc_action_denied:{workspace_id}:{doc_id}:Doc.Publish"
      )));
    }

    // Lock snapshot FOR UPDATE + updates FOR SHARE so ghost policy rows are never written.
    let snapshot =
      sqlx::query_scalar::<_, String>("SELECT guid FROM snapshots WHERE workspace_id = $1 AND guid = $2 FOR UPDATE")
        .bind(workspace_id)
        .bind(&doc_id)
        .fetch_optional(&mut **tx.tx_mut())
        .await
        .map_err(|e| DomainError::Internal(format!("lock published doc snapshot: {e}")))?;
    let updates = sqlx::query_scalar::<_, String>(
      "SELECT guid FROM updates WHERE workspace_id = $1 AND guid = $2 ORDER BY created_at FOR SHARE",
    )
    .bind(workspace_id)
    .bind(&doc_id)
    .fetch_all(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("lock published doc updates: {e}")))?;
    if snapshot.is_none() && updates.is_empty() {
      return Err(DomainError::NotFound(format!("doc_not_found:{workspace_id}:{doc_id}")));
    }

    sqlx::query(
      r#"INSERT INTO doc_access_policies
           (workspace_id, doc_id, visibility, public_role, published_at)
         VALUES ($1, $2, 'public', 'external', now())
         ON CONFLICT (workspace_id, doc_id) DO UPDATE SET
           visibility = 'public',
           public_role = 'external',
           published_at = now(),
           updated_at = now()"#,
    )
    .bind(workspace_id)
    .bind(&doc_id)
    .execute(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("write public doc policy: {e}")))?;

    sqlx::query(
      r#"INSERT INTO workspace_pages (workspace_id, page_id, mode, published_at)
         VALUES ($1, $2, $3, now())
         ON CONFLICT (workspace_id, page_id) DO UPDATE SET
           mode = EXCLUDED.mode,
           published_at = EXCLUDED.published_at"#,
    )
    .bind(workspace_id)
    .bind(&doc_id)
    .bind(mode)
    .execute(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("write public doc metadata: {e}")))?;

    let info = self
      .load_doc_info_in(tx.tx_mut(), workspace_id, Some(actor_user_id), &doc_id, now, false)
      .await?
      .ok_or_else(|| DomainError::NotFound(format!("doc_not_found:{workspace_id}:{doc_id}")))?;

    tx.commit()
      .await
      .map_err(|e| DomainError::Internal(format!("commit publish_doc: {e}")))?;

    self
      .publish_doc_share_state_changed(workspace_id, &doc_id, "public-state-changed")
      .await;
    Ok(info)
  }

  pub async fn unpublish_doc(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    raw_doc_id: &str,
  ) -> Result<DocInfoView, DomainError> {
    let doc_id = self.resolve_storage_doc_id(workspace_id, raw_doc_id).await?;
    if workspace_id == doc_id {
      return Err(DomainError::Validation("expect_to_revoke_public_doc".to_owned()));
    }

    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin unpublish_doc: {e}")))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("unpublish_doc clock: {e}")))?;

    let access = load_workspace_docs_access_in(
      tx.tx_mut(),
      self.quota_gate.as_ref(),
      workspace_id,
      Some(actor_user_id),
      std::slice::from_ref(&doc_id),
      now,
    )
    .await?;
    let entry = access
      .docs
      .get(&doc_id)
      .ok_or_else(|| DomainError::Forbidden(format!("doc_action_denied:{workspace_id}:{doc_id}:Doc.Unpublish")))?;
    // Readonly/over-quota workspaces ARE allowed to unpublish.
    if !entry.permissions.doc_unpublish {
      return Err(DomainError::Forbidden(format!(
        "doc_action_denied:{workspace_id}:{doc_id}:Doc.Unpublish"
      )));
    }

    let is_public: bool = sqlx::query_scalar(
      "SELECT EXISTS(SELECT 1 FROM doc_access_policies WHERE workspace_id = $1 AND doc_id = $2 AND visibility = 'public' AND public_role = 'external')",
    )
    .bind(workspace_id)
    .bind(&doc_id)
    .fetch_one(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("check public doc: {e}")))?;
    if !is_public {
      return Err(DomainError::Validation("doc_is_not_public".to_owned()));
    }

    sqlx::query(
      r#"INSERT INTO doc_access_policies
           (workspace_id, doc_id, visibility, public_role, published_at)
         VALUES ($1, $2, 'private', NULL, NULL)
         ON CONFLICT (workspace_id, doc_id) DO UPDATE SET
           visibility = 'private',
           public_role = NULL,
           published_at = NULL,
           updated_at = now()"#,
    )
    .bind(workspace_id)
    .bind(&doc_id)
    .execute(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("clear public doc policy: {e}")))?;

    sqlx::query(
      r#"INSERT INTO workspace_pages (workspace_id, page_id, mode, published_at)
         VALUES ($1, $2, 0, NULL)
         ON CONFLICT (workspace_id, page_id) DO UPDATE SET
           published_at = NULL"#,
    )
    .bind(workspace_id)
    .bind(&doc_id)
    .execute(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("clear public doc page metadata: {e}")))?;

    let info = self
      .load_doc_info_in(tx.tx_mut(), workspace_id, Some(actor_user_id), &doc_id, now, false)
      .await?
      .ok_or_else(|| DomainError::NotFound(format!("doc_not_found:{workspace_id}:{doc_id}")))?;

    tx.commit()
      .await
      .map_err(|e| DomainError::Internal(format!("commit unpublish_doc: {e}")))?;

    self
      .publish_doc_share_state_changed(workspace_id, &doc_id, "public-state-changed")
      .await;
    Ok(info)
  }

  /// Removes the explicit role of one user. The Owner grant cannot be removed.
  pub async fn revoke_doc_role(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    raw_doc_id: &str,
    target_user_id: &str,
  ) -> Result<(), DomainError> {
    let doc_id = self.resolve_storage_doc_id(workspace_id, raw_doc_id).await?;
    if workspace_id == doc_id {
      return Err(DomainError::Validation(format!(
        "expect_to_revoke_doc_user_roles:{workspace_id}:{doc_id}"
      )));
    }
    let denied = |action: &str| DomainError::Forbidden(format!("doc_action_denied:{workspace_id}:{doc_id}:{action}"));

    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin revoke_doc_role: {e}")))?;
    let ws_exists: Option<String> = sqlx::query_scalar("SELECT id FROM workspaces WHERE id = $1 FOR NO KEY UPDATE")
      .bind(workspace_id)
      .fetch_optional(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("lock workspace for revoke_doc_role: {e}")))?;
    if ws_exists.is_none() {
      return Err(DomainError::NotFound("workspace_not_found".to_owned()));
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("revoke_doc_role clock: {e}")))?;

    // The row lock keeps the role stable until the permission check and the delete are done.
    let current_role: Option<DocRole> = sqlx::query_scalar::<_, String>(
      "SELECT role FROM doc_grants WHERE workspace_id = $1 AND doc_id = $2 AND principal_type = 'user' AND principal_id = $3 FOR UPDATE",
    )
    .bind(workspace_id)
    .bind(&doc_id)
    .bind(target_user_id)
    .fetch_optional(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("lock doc role target: {e}")))?
    .map(|r| DocRole::parse(&r));

    let access = load_workspace_docs_access_in(
      tx.tx_mut(),
      self.quota_gate.as_ref(),
      workspace_id,
      Some(actor_user_id),
      std::slice::from_ref(&doc_id),
      now,
    )
    .await?;
    let entry = access.docs.get(&doc_id).ok_or_else(|| denied("Doc.Users.Manage"))?;
    if current_role == Some(DocRole::Owner) {
      return Err(denied("Doc.TransferOwner"));
    }
    if !entry.permissions.doc_users_manage {
      return Err(denied("Doc.Users.Manage"));
    }

    sqlx::query(
      "DELETE FROM doc_grants WHERE workspace_id = $1 AND doc_id = $2 AND principal_type = 'user' AND principal_id = $3",
    )
    .bind(workspace_id)
    .bind(&doc_id)
    .bind(target_user_id)
    .execute(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("revoke doc grant: {e}")))?;
    tx.commit()
      .await
      .map_err(|e| DomainError::Internal(format!("commit revoke_doc_role: {e}")))?;

    self
      .publish_doc_grants_changed(workspace_id, &doc_id, "grants-changed")
      .await;
    Ok(())
  }

  /// Removes the default-role override of one document, so that the document
  /// inherits the workspace default again. `new_role` must be the inherited role.
  pub async fn restore_doc_default_role(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    raw_doc_id: &str,
    new_role: DocRole,
  ) -> Result<(), DomainError> {
    let doc_id = self.resolve_storage_doc_id(workspace_id, raw_doc_id).await?;
    if workspace_id == doc_id {
      return Err(DomainError::Validation(format!(
        "expect_to_update_doc_user_role:{workspace_id}:{doc_id}"
      )));
    }
    if new_role == DocRole::Owner {
      return Err(DomainError::Validation("doc_default_role_can_not_be_owner".to_owned()));
    }
    let denied = || DomainError::Forbidden(format!("doc_action_denied:{workspace_id}:{doc_id}:Doc.Users.Manage"));

    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin restore_doc_default_role: {e}")))?;
    let ws_exists: Option<String> = sqlx::query_scalar("SELECT id FROM workspaces WHERE id = $1 FOR NO KEY UPDATE")
      .bind(workspace_id)
      .fetch_optional(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("lock workspace for restore_doc_default_role: {e}")))?;
    if ws_exists.is_none() {
      return Err(DomainError::NotFound(format!("space_not_found:{workspace_id}")));
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("restore_doc_default_role clock: {e}")))?;

    let access = load_workspace_docs_access_in(
      tx.tx_mut(),
      self.quota_gate.as_ref(),
      workspace_id,
      Some(actor_user_id),
      std::slice::from_ref(&doc_id),
      now,
    )
    .await?;
    if !access
      .docs
      .get(&doc_id)
      .is_some_and(|entry| entry.permissions.doc_users_manage)
    {
      return Err(denied());
    }

    // `FOR SHARE` keeps the inherited role stable until the commit.
    let inherited_role: Option<String> = sqlx::query_scalar(
      "SELECT member_default_doc_role FROM workspace_access_policies WHERE workspace_id = $1 FOR SHARE",
    )
    .bind(workspace_id)
    .fetch_optional(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("load inherited doc role: {e}")))?;
    let inherited_role = inherited_role.as_deref().map_or(DocRole::Manager, DocRole::parse);
    if new_role != inherited_role {
      return Err(server_spi::pro_edition_required());
    }

    let current_role = load_doc_default_role_in(tx.tx_mut(), workspace_id, &doc_id).await?;
    if new_role >= current_role
      && Self::is_workspace_readonly_in(tx.tx_mut(), self.quota_gate.as_ref(), workspace_id, now).await?
    {
      return Err(denied());
    }

    sqlx::query(
      r#"UPDATE doc_access_policies
         SET member_default_role = NULL, updated_at = clock_timestamp()
         WHERE workspace_id = $1 AND doc_id = $2 AND member_default_role IS NOT NULL"#,
    )
    .bind(workspace_id)
    .bind(&doc_id)
    .execute(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("restore doc default role: {e}")))?;
    tx.commit()
      .await
      .map_err(|e| DomainError::Internal(format!("commit restore_doc_default_role: {e}")))?;

    self
      .publish_doc_share_state_changed(workspace_id, &doc_id, "default-role-changed")
      .await;
    Ok(())
  }

  /// Loads document metadata and permissions for an external caller.
  /// Enforces `Doc.Read` so unauthorized members or non-members never receive
  /// document metadata (`title`, `summary`, `creatorId`, `mode`, `defaultRole`).
  pub async fn get_doc_info(
    &self,
    workspace_id: &str,
    actor_user_id: Option<&str>,
    raw_doc_id: &str,
  ) -> Result<Option<DocInfoView>, DomainError> {
    let doc_id = self.resolve_storage_doc_id(workspace_id, raw_doc_id).await?;
    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin get_doc_info: {e}")))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("get_doc_info clock: {e}")))?;
    let info = self
      .load_doc_info_in(tx.tx_mut(), workspace_id, actor_user_id, &doc_id, now, true)
      .await?;
    let _ = tx.rollback().await;
    Ok(info)
  }

  /// Resolves effective document permissions for an already-resolved physical
  /// `storage_doc_id` without re-running legacy root-doc alias resolution.
  pub async fn get_resolved_doc_permissions(
    &self,
    workspace_id: &str,
    actor_user_id: Option<&str>,
    storage_doc_id: &str,
  ) -> Result<Option<DocPermissionsView>, DomainError> {
    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin get_doc_permissions: {e}")))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("get_doc_permissions clock: {e}")))?;
    let doc_id = storage_doc_id.to_owned();
    let access = match load_workspace_docs_access_in(
      tx.tx_mut(),
      self.quota_gate.as_ref(),
      workspace_id,
      actor_user_id,
      std::slice::from_ref(&doc_id),
      now,
    )
    .await
    {
      Ok(a) => a,
      Err(DomainError::NotFound(_)) => {
        let _ = tx.rollback().await;
        return Ok(None);
      }
      Err(e) => return Err(e),
    };
    let perms = access.docs.get(&doc_id).map(|e| e.permissions);
    let _ = tx.rollback().await;
    Ok(perms)
  }

  /// Resolves effective document permissions for internal authorization checks
  /// (e.g. realtime topic subscriptions) without leaking document metadata.
  pub async fn get_doc_permissions(
    &self,
    workspace_id: &str,
    actor_user_id: Option<&str>,
    raw_doc_id: &str,
  ) -> Result<Option<DocPermissionsView>, DomainError> {
    let doc_id = self.resolve_storage_doc_id(workspace_id, raw_doc_id).await?;
    self
      .get_resolved_doc_permissions(workspace_id, actor_user_id, &doc_id)
      .await
  }

  async fn load_doc_info_in(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    actor_user_id: Option<&str>,
    doc_id: &str,
    now: DateTime<Utc>,
    require_read: bool,
  ) -> Result<Option<DocInfoView>, DomainError> {
    let access = match load_workspace_docs_access_in(
      tx,
      self.quota_gate.as_ref(),
      workspace_id,
      actor_user_id,
      &[doc_id.to_owned()],
      now,
    )
    .await
    {
      Ok(a) => a,
      Err(DomainError::NotFound(_)) if require_read => {
        return Err(DomainError::Forbidden(format!(
          "doc_action_denied:{workspace_id}:{doc_id}:Doc.Read"
        )));
      }
      Err(e) => return Err(e),
    };
    let Some(entry) = access.docs.get(doc_id) else {
      if require_read {
        return Err(DomainError::Forbidden(format!(
          "doc_action_denied:{workspace_id}:{doc_id}:Doc.Read"
        )));
      }
      return Ok(None);
    };
    if require_read && !entry.permissions.doc_read {
      return Err(DomainError::Forbidden(format!(
        "doc_action_denied:{workspace_id}:{doc_id}:Doc.Read"
      )));
    }
    let default_role = load_doc_default_role_in(tx, workspace_id, doc_id).await?;

    let page_row = sqlx::query(
      "SELECT mode, title, summary, published_at, lifecycle_state::text AS lifecycle_state FROM workspace_pages WHERE workspace_id = $1 AND page_id = $2",
    )
    .bind(workspace_id)
    .bind(doc_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| DomainError::Internal(format!("load workspace_pages info: {e}")))?;

    if page_row
      .as_ref()
      .and_then(|r| r.get::<Option<String>, _>("lifecycle_state"))
      .as_deref()
      == Some("deleted")
    {
      return Ok(None);
    }

    let source_row = sqlx::query(
      r#"SELECT
           MIN(created_at) AS created_at,
           MAX(updated_at) AS updated_at,
           (array_agg(created_by ORDER BY created_at ASC) FILTER (WHERE created_by IS NOT NULL))[1] AS created_by,
           (array_agg(updated_by ORDER BY updated_at DESC) FILTER (WHERE updated_by IS NOT NULL))[1] AS updated_by
         FROM (
           SELECT created_at, updated_at, created_by, updated_by
           FROM snapshots
           WHERE workspace_id = $1 AND guid = $2
           UNION ALL
           SELECT created_at, created_at AS updated_at, created_by, created_by AS updated_by
           FROM updates
           WHERE workspace_id = $1 AND guid = $2
         ) raw_sources
         HAVING COUNT(*) > 0"#,
    )
    .bind(workspace_id)
    .bind(doc_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| DomainError::Internal(format!("load doc source info: {e}")))?;

    let Some(source_row) = source_row else {
      return Ok(None);
    };

    let mode: i16 = page_row.as_ref().map(|r| r.get("mode")).unwrap_or(0);
    let title: Option<String> = page_row.as_ref().and_then(|r| r.get("title"));
    let summary: Option<String> = page_row.as_ref().and_then(|r| r.get("summary"));
    let created_at: Option<DateTime<Utc>> = source_row.get("created_at");
    let updated_at: Option<DateTime<Utc>> = source_row.get("updated_at");
    let creator_id: Option<String> = source_row.get("created_by");
    let last_updater_id: Option<String> = source_row.get("updated_by");

    Ok(Some(DocInfoView {
      workspace_id: workspace_id.to_owned(),
      doc_id: doc_id.to_owned(),
      public: entry.public,
      mode,
      default_role,
      created_at,
      updated_at,
      creator_id,
      last_updater_id,
      title,
      summary,
      permissions: entry.permissions,
    }))
  }

  pub async fn get_doc_meta(
    &self,
    workspace_id: &str,
    actor_user_id: &str,
    raw_doc_id: &str,
  ) -> Result<DocMetaView, DomainError> {
    let doc_id = self.resolve_storage_doc_id(workspace_id, raw_doc_id).await?;
    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin get_doc_meta: {e}")))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("get_doc_meta clock: {e}")))?;
    let access = load_workspace_docs_access_in(
      tx.tx_mut(),
      self.quota_gate.as_ref(),
      workspace_id,
      Some(actor_user_id),
      std::slice::from_ref(&doc_id),
      now,
    )
    .await?;
    if !access.docs.get(&doc_id).is_some_and(|e| e.permissions.doc_read) {
      return Err(DomainError::Forbidden(format!(
        "doc_action_denied:{workspace_id}:{doc_id}:Doc.Read"
      )));
    }
    let row = sqlx::query(
      r#"SELECT s.created_at, s.updated_at,
                cu.id AS c_id, cu.name AS c_name, cu.avatar_url AS c_avatar,
                uu.id AS u_id, uu.name AS u_name, uu.avatar_url AS u_avatar
         FROM snapshots s
         LEFT JOIN users cu ON cu.id = s.created_by
         LEFT JOIN users uu ON uu.id = s.updated_by
         WHERE s.workspace_id = $1 AND s.guid = $2"#,
    )
    .bind(workspace_id)
    .bind(&doc_id)
    .fetch_optional(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("load doc meta: {e}")))?
    .ok_or_else(|| DomainError::NotFound(format!("doc_not_found:{workspace_id}:{doc_id}")))?;
    let _ = tx.rollback().await;

    let created_by = row.get::<Option<String>, _>("c_id").map(|id| PublicUserView {
      id,
      name: row.get::<Option<String>, _>("c_name").unwrap_or_default(),
      avatar_url: row.get("c_avatar"),
    });
    let updated_by = row.get::<Option<String>, _>("u_id").map(|id| PublicUserView {
      id,
      name: row.get::<Option<String>, _>("u_name").unwrap_or_default(),
      avatar_url: row.get("u_avatar"),
    });
    Ok(DocMetaView {
      created_at: row.get("created_at"),
      updated_at: row.get("updated_at"),
      created_by,
      updated_by,
    })
  }

  pub async fn list_public_docs(
    &self,
    workspace_id: &str,
    actor_user_id: Option<&str>,
  ) -> Result<Vec<DocInfoView>, DomainError> {
    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin list_public_docs: {e}")))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("list_public_docs clock: {e}")))?;

    let rows = sqlx::query(
      r#"SELECT wp.page_id, wp.mode, wp.title, wp.summary,
                dap.member_default_role,
                s.created_at, s.updated_at, s.created_by, s.updated_by
         FROM workspace_pages wp
         JOIN doc_access_policies dap
           ON dap.workspace_id = wp.workspace_id AND dap.doc_id = wp.page_id
         LEFT JOIN snapshots s
           ON s.workspace_id = wp.workspace_id AND s.guid = wp.page_id
         WHERE wp.workspace_id = $1
           AND wp.published_at IS NOT NULL
           AND dap.visibility = 'public'
           AND dap.public_role = 'external'
           AND dap.published_at IS NOT NULL
           AND COALESCE(wp.lifecycle_state::text <> 'deleted', true)
         ORDER BY wp.published_at ASC, wp.page_id ASC"#,
    )
    .bind(workspace_id)
    .fetch_all(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("list public docs: {e}")))?;

    if rows.is_empty() {
      let _ = tx.rollback().await;
      return Ok(Vec::new());
    }

    let doc_ids: Vec<String> = rows.iter().map(|r| r.get("page_id")).collect();
    let access = load_workspace_docs_access_in(
      tx.tx_mut(),
      self.quota_gate.as_ref(),
      workspace_id,
      actor_user_id,
      &doc_ids,
      now,
    )
    .await?;
    let _ = tx.rollback().await;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
      let doc_id: String = row.get("page_id");
      let Some(entry) = access.docs.get(&doc_id) else {
        continue;
      };
      if !entry.permissions.doc_read {
        continue;
      }
      let default_role = row
        .get::<Option<String>, _>("member_default_role")
        .map(|s| DocRole::parse(&s))
        .unwrap_or(DocRole::Manager);
      out.push(DocInfoView {
        workspace_id: workspace_id.to_owned(),
        doc_id,
        public: entry.public,
        mode: row.get::<Option<i16>, _>("mode").unwrap_or(0),
        default_role,
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
        creator_id: row.get("created_by"),
        last_updater_id: row.get("updated_by"),
        title: row.get("title"),
        summary: row.get("summary"),
        permissions: entry.permissions,
      });
    }
    Ok(out)
  }

  pub async fn list_docs(
    &self,
    workspace_id: &str,
    actor_user_id: &str,
    first: i64,
    offset: i64,
    after_cursor: Option<&str>,
    require_manage: bool,
  ) -> Result<(i64, Vec<DocInfoView>, bool), DomainError> {
    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin list_docs: {e}")))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("list_docs clock: {e}")))?;

    let access = load_workspace_docs_access_in(
      tx.tx_mut(),
      self.quota_gate.as_ref(),
      workspace_id,
      Some(actor_user_id),
      &[],
      now,
    )
    .await?;
    if require_manage && !access.workspace_permissions.users_manage {
      return Err(DomainError::Forbidden("Workspace.Users.Manage denied".to_owned()));
    }

    let order_sql = if require_manage {
      "ORDER BY src.created_at ASC, src.doc_id ASC"
    } else {
      "ORDER BY src.updated_at DESC, src.doc_id ASC"
    };
    let query_sql = format!(
      r#"WITH doc_sources AS (
           SELECT guid AS doc_id,
                  MIN(created_at) AS created_at,
                  MAX(updated_at) AS updated_at
           FROM (
             SELECT guid, created_at, updated_at
             FROM snapshots
             WHERE workspace_id = $1
             UNION ALL
             SELECT guid, created_at, created_at AS updated_at
             FROM updates
             WHERE workspace_id = $1
           ) raw_sources
           GROUP BY guid
         )
         SELECT src.doc_id, src.created_at, src.updated_at
         FROM doc_sources src
         LEFT JOIN workspace_pages wp ON wp.workspace_id = $1 AND wp.page_id = src.doc_id
         WHERE src.doc_id <> $1
           AND src.doc_id NOT LIKE 'db$%'
           AND src.doc_id NOT LIKE 'userdata$%'
           AND wp.lifecycle_state IS NULL
         {order_sql}"#
    );
    let source_rows = sqlx::query(&query_sql)
      .bind(workspace_id)
      .fetch_all(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("list workspace doc ids: {e}")))?;

    let all_entries: Vec<(String, DateTime<Utc>, DateTime<Utc>)> = source_rows
      .into_iter()
      .map(|r| (r.get("doc_id"), r.get("created_at"), r.get("updated_at")))
      .collect();

    let filtered_entries: Vec<(String, DateTime<Utc>, DateTime<Utc>)> = if require_manage {
      all_entries
    } else {
      let all_ids: Vec<String> = all_entries.iter().map(|(id, _, _)| id.clone()).collect();
      let docs_access = load_workspace_docs_access_in(
        tx.tx_mut(),
        self.quota_gate.as_ref(),
        workspace_id,
        Some(actor_user_id),
        &all_ids,
        now,
      )
      .await?;
      all_entries
        .into_iter()
        .filter(|(id, _, _)| docs_access.docs.get(id).is_some_and(|e| e.permissions.doc_read))
        .collect()
    };

    let total = filtered_entries.len() as i64;
    let parsed_cursor: Option<(DateTime<Utc>, Option<String>)> = match after_cursor {
      Some(raw) => Some(parse_doc_cursor(raw)?),
      None => None,
    };

    let after_filtered: Vec<String> = match parsed_cursor {
      Some((cursor_ts, Some(cursor_doc_id))) => filtered_entries
        .into_iter()
        .filter(|(id, created_at, updated_at)| {
          if require_manage {
            (*created_at > cursor_ts) || (*created_at == cursor_ts && id.as_str() > cursor_doc_id.as_str())
          } else {
            (*updated_at < cursor_ts) || (*updated_at == cursor_ts && id.as_str() > cursor_doc_id.as_str())
          }
        })
        .map(|(id, _, _)| id)
        .collect(),
      Some((cursor_ts, None)) => filtered_entries
        .into_iter()
        .filter(|(_, created_at, updated_at)| {
          if require_manage {
            *created_at > cursor_ts
          } else {
            *updated_at < cursor_ts
          }
        })
        .map(|(id, _, _)| id)
        .collect(),
      None => filtered_entries.into_iter().map(|(id, _, _)| id).collect(),
    };

    let start = usize::try_from(offset.max(0)).unwrap_or(0);
    let take = usize::try_from(first.clamp(1, 100)).unwrap_or(20);
    let mut page_ids: Vec<String> = after_filtered.into_iter().skip(start).take(take + 1).collect();
    let has_next_page = page_ids.len() > take;
    page_ids.truncate(take);

    let mut out = Vec::with_capacity(page_ids.len());
    for doc_id in page_ids {
      if let Some(info) = self
        .load_doc_info_in(tx.tx_mut(), workspace_id, Some(actor_user_id), &doc_id, now, false)
        .await?
      {
        out.push(info);
      }
    }
    let _ = tx.rollback().await;
    Ok((total, out, has_next_page))
  }

  pub async fn paginate_granted_users(
    &self,
    workspace_id: &str,
    raw_doc_id: &str,
    actor_user_id: &str,
    first: i64,
    offset: i64,
    after: Option<&str>,
  ) -> Result<(i64, Vec<GrantedDocUserView>, bool), DomainError> {
    let doc_id = self.resolve_storage_doc_id(workspace_id, raw_doc_id).await?;
    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin paginate_granted_users: {e}")))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("paginate_granted_users clock: {e}")))?;

    let access = load_workspace_docs_access_in(
      tx.tx_mut(),
      self.quota_gate.as_ref(),
      workspace_id,
      Some(actor_user_id),
      std::slice::from_ref(&doc_id),
      now,
    )
    .await?;
    if !access.docs.get(&doc_id).is_some_and(|e| e.permissions.doc_users_read) {
      return Err(DomainError::Forbidden(format!(
        "doc_action_denied:{workspace_id}:{doc_id}:Doc.Users.Read"
      )));
    }

    let total: i64 = sqlx::query_scalar(
      "SELECT COUNT(*)::bigint FROM doc_grants WHERE workspace_id = $1 AND doc_id = $2 AND principal_type = 'user'",
    )
    .bind(workspace_id)
    .bind(&doc_id)
    .fetch_one(&mut **tx.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("count doc_grants: {e}")))?;

    enum DocGrantCursor {
      Composite(DateTime<Utc>, String),
      TimestampOnly(DateTime<Utc>),
    }

    let after_key: Option<DocGrantCursor> = if let Some(raw_cursor) = after.filter(|s| !s.trim().is_empty()) {
      if let Some((ts_str, uid)) = raw_cursor.split_once('|') {
        DateTime::parse_from_rfc3339(ts_str)
          .ok()
          .map(|dt| DocGrantCursor::Composite(dt.with_timezone(&Utc), uid.to_owned()))
      } else {
        // Legacy cursor encoding plain `user_id` or RFC3339 timestamp.
        let by_user: Option<(DateTime<Utc>, String)> = sqlx::query_as(
          "SELECT created_at, principal_id FROM doc_grants WHERE workspace_id = $1 AND doc_id = $2 AND principal_type = 'user' AND principal_id = $3",
        )
        .bind(workspace_id)
        .bind(&doc_id)
        .bind(raw_cursor)
        .fetch_optional(&mut **tx.tx_mut())
        .await
        .map_err(|e| DomainError::Internal(format!("resolve doc_grants cursor: {e}")))?;
        if let Some((ts, uid)) = by_user {
          Some(DocGrantCursor::Composite(ts, uid))
        } else {
          DateTime::parse_from_rfc3339(raw_cursor)
            .ok()
            .map(|dt| DocGrantCursor::TimestampOnly(dt.with_timezone(&Utc)))
        }
      }
    } else {
      None
    };

    let limit = first.clamp(1, 100);
    let fetch_limit = limit + 1;
    let rows = match after_key {
      Some(DocGrantCursor::Composite(after_ts, after_uid)) => {
        sqlx::query(
          r#"SELECT g.role, g.created_at, u.id, u.name, u.email, u.avatar_url
             FROM doc_grants g
             JOIN users u ON u.id = g.principal_id
             WHERE g.workspace_id = $1
               AND g.doc_id = $2
               AND g.principal_type = 'user'
               AND (g.created_at > $3 OR (g.created_at = $3 AND g.principal_id > $4))
             ORDER BY g.created_at ASC, g.principal_id ASC
             OFFSET $5 LIMIT $6"#,
        )
        .bind(workspace_id)
        .bind(&doc_id)
        .bind(after_ts)
        .bind(after_uid)
        .bind(offset.max(0))
        .bind(fetch_limit)
        .fetch_all(&mut **tx.tx_mut())
        .await
      }
      Some(DocGrantCursor::TimestampOnly(after_ts)) => {
        sqlx::query(
          r#"SELECT g.role, g.created_at, u.id, u.name, u.email, u.avatar_url
             FROM doc_grants g
             JOIN users u ON u.id = g.principal_id
             WHERE g.workspace_id = $1
               AND g.doc_id = $2
               AND g.principal_type = 'user'
               AND g.created_at >= $3
             ORDER BY g.created_at ASC, g.principal_id ASC
             OFFSET $4 LIMIT $5"#,
        )
        .bind(workspace_id)
        .bind(&doc_id)
        .bind(after_ts)
        .bind(offset.max(0).saturating_add(1))
        .bind(fetch_limit)
        .fetch_all(&mut **tx.tx_mut())
        .await
      }
      None => {
        sqlx::query(
          r#"SELECT g.role, g.created_at, u.id, u.name, u.email, u.avatar_url
             FROM doc_grants g
             JOIN users u ON u.id = g.principal_id
             WHERE g.workspace_id = $1 AND g.doc_id = $2 AND g.principal_type = 'user'
             ORDER BY g.created_at ASC, g.principal_id ASC
             OFFSET $3 LIMIT $4"#,
        )
        .bind(workspace_id)
        .bind(&doc_id)
        .bind(offset.max(0))
        .bind(fetch_limit)
        .fetch_all(&mut **tx.tx_mut())
        .await
      }
    }
    .map_err(|e| DomainError::Internal(format!("list doc_grants: {e}")))?;
    let _ = tx.rollback().await;

    let has_next_page = (rows.len() as i64) > limit;
    let items = rows
      .into_iter()
      .take(usize::try_from(limit).unwrap_or(20))
      .map(|r| GrantedDocUserView {
        role: DocRole::parse(r.get::<String, _>("role").as_str()),
        user_id: r.get("id"),
        name: r.get("name"),
        email: r.get("email"),
        avatar_url: r.get("avatar_url"),
        created_at: r.get("created_at"),
      })
      .collect();
    Ok((total, items, has_next_page))
  }

  /// Checks anonymous read access to a published document.
  pub async fn head_public_doc(
    &self,
    workspace_id: &str,
    _actor_user_id: Option<&str>,
    raw_doc_id: &str,
  ) -> Result<(&'static str, String), DomainError> {
    if raw_doc_id == workspace_id {
      return Err(public_doc_read_denied(workspace_id, raw_doc_id));
    }
    let doc_id = self.resolve_storage_doc_id(workspace_id, raw_doc_id).await?;
    let mut tx = self
      .db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin head_public_doc: {e}")))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("head_public_doc clock: {e}")))?;

    let publish_mode = self
      .authorize_public_doc_read_in(tx.tx_mut(), workspace_id, &doc_id, now)
      .await?;
    let _ = tx.rollback().await;
    Ok((publish_mode, doc_id))
  }

  async fn authorize_public_doc_read_in(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    doc_id: &str,
    now: DateTime<Utc>,
  ) -> Result<&'static str, DomainError> {
    if doc_id == workspace_id {
      return Err(public_doc_read_denied(workspace_id, doc_id));
    }
    let doc_id_owned = doc_id.to_owned();
    let access = match load_workspace_docs_access_in(
      tx,
      self.quota_gate.as_ref(),
      workspace_id,
      None,
      std::slice::from_ref(&doc_id_owned),
      now,
    )
    .await
    {
      Ok(a) => a,
      Err(DomainError::NotFound(_)) => {
        return Err(public_doc_read_denied(workspace_id, doc_id));
      }
      Err(e) => return Err(e),
    };
    access
      .docs
      .get(doc_id)
      .filter(|entry| entry.storage_doc_id != workspace_id && entry.public && entry.permissions.doc_read)
      .map(|entry| entry.publish_mode)
      .ok_or_else(|| public_doc_read_denied(workspace_id, doc_id))
  }

  /// Reads a public doc binary inside `REPEATABLE READ READ ONLY` transactions
  /// so `Doc.Read` / `publish_mode` authorization and `snapshots` + `updates`
  /// reads observe one consistent MVCC snapshot without ever holding a DB
  /// transaction across Yjs decode permits.
  pub async fn get_public_doc_binary(
    &self,
    workspace_id: &str,
    _actor_user_id: Option<&str>,
    raw_doc_id: &str,
  ) -> Result<(Vec<u8>, &'static str, String), DomainError> {
    if raw_doc_id == workspace_id {
      return Err(public_doc_read_denied(workspace_id, raw_doc_id));
    }
    let mut tx1 = self
      .db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin get_public_doc_binary: {e}")))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
      .execute(&mut **tx1.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("set repeatable read for get_public_doc_binary: {e}")))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx1.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("get_public_doc_binary clock: {e}")))?;

    let lifecycle_active = Self::is_doc_lifecycle_active_in(tx1.tx_mut()).await?;
    let is_direct = lifecycle_active || raw_doc_id.starts_with("db$") || raw_doc_id.starts_with("userdata$");

    let (doc_id, publish_mode, parts) = if is_direct {
      let doc_id = raw_doc_id.to_owned();
      let publish_mode = self
        .authorize_public_doc_read_in(tx1.tx_mut(), workspace_id, &doc_id, now)
        .await?;
      let parts = Self::load_doc_parts_bounded_in(tx1.tx_mut(), workspace_id, &doc_id, usize::MAX)
        .await?
        .ok_or_else(|| DomainError::NotFound(format!("doc_not_found:{workspace_id}:{doc_id}")))?;
      let _ = tx1.rollback().await;
      (doc_id, publish_mode, parts)
    } else {
      let root_parts =
        Self::load_doc_parts_bounded_in(tx1.tx_mut(), workspace_id, workspace_id, MAX_PUBLIC_ROOT_DOC_BYTES).await?;
      let _ = tx1.rollback().await;

      let resolved_id = match root_parts {
        Some(parts) => merge_and_extract_root_doc_id_aliases(workspace_id, parts, MAX_PUBLIC_ROOT_DOC_BYTES)
          .await?
          .get(raw_doc_id)
          .cloned()
          .unwrap_or_else(|| raw_doc_id.to_owned()),
        None => raw_doc_id.to_owned(),
      };

      let mut tx2 = self
        .db
        .begin_tiered(WorkloadTier::InteractiveRead)
        .await
        .map_err(|e| DomainError::Unavailable(format!("begin get_public_doc_binary read: {e}")))?;
      sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut **tx2.tx_mut())
        .await
        .map_err(|e| DomainError::Internal(format!("set repeatable read for get_public_doc_binary read: {e}")))?;
      let now2: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx2.tx_mut())
        .await
        .map_err(|e| DomainError::Internal(format!("get_public_doc_binary read clock: {e}")))?;
      let doc_id = if Self::is_doc_lifecycle_active_in(tx2.tx_mut()).await? {
        raw_doc_id.to_owned()
      } else {
        resolved_id
      };
      let publish_mode = self
        .authorize_public_doc_read_in(tx2.tx_mut(), workspace_id, &doc_id, now2)
        .await?;
      let parts = Self::load_doc_parts_bounded_in(tx2.tx_mut(), workspace_id, &doc_id, usize::MAX)
        .await?
        .ok_or_else(|| DomainError::NotFound(format!("doc_not_found:{workspace_id}:{doc_id}")))?;
      let _ = tx2.rollback().await;
      (doc_id, publish_mode, parts)
    };

    let bin = if parts.len() == 1 {
      parts.into_iter().next().unwrap_or_default()
    } else {
      let ws = workspace_id.to_owned();
      let d = doc_id.clone();
      crate::yjs_read::run_with_doc_decode_permit(move || merge_parts_bounded(&ws, &d, parts, usize::MAX)).await?
    };
    Ok((bin, publish_mode, doc_id))
  }

  pub async fn get_public_root_doc(
    &self,
    workspace_id: &str,
    _actor_user_id: Option<&str>,
    requested_doc_id: &str,
  ) -> Result<Vec<u8>, DomainError> {
    if requested_doc_id == workspace_id {
      return Err(public_doc_read_denied(workspace_id, requested_doc_id));
    }
    let mut tx1 = self
      .db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin get_public_root_doc: {e}")))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
      .execute(&mut **tx1.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("set repeatable read for get_public_root_doc: {e}")))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx1.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("get_public_root_doc clock: {e}")))?;

    let lifecycle_active = Self::is_doc_lifecycle_active_in(tx1.tx_mut()).await?;
    if lifecycle_active {
      let storage_doc_id = requested_doc_id.to_owned();
      let _ = self
        .authorize_public_doc_read_in(tx1.tx_mut(), workspace_id, &storage_doc_id, now)
        .await?;
      let Some(root_parts) =
        Self::load_doc_parts_bounded_in(tx1.tx_mut(), workspace_id, workspace_id, MAX_PUBLIC_ROOT_DOC_BYTES).await?
      else {
        return Err(DomainError::NotFound(format!(
          "doc_not_found:{workspace_id}:{storage_doc_id}"
        )));
      };
      let public_rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT wp.page_id, wp.title
           FROM workspace_pages wp
           JOIN doc_access_policies dap
             ON dap.workspace_id = wp.workspace_id AND dap.doc_id = wp.page_id
           WHERE wp.workspace_id = $1
             AND wp.published_at IS NOT NULL
             AND dap.visibility = 'public'
             AND dap.public_role = 'external'
             AND dap.published_at IS NOT NULL
             AND COALESCE(wp.lifecycle_state::text <> 'deleted', true)
           ORDER BY wp.published_at ASC, wp.page_id ASC"#,
      )
      .bind(workspace_id)
      .fetch_all(&mut **tx1.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("load public docs for root doc: {e}")))?;
      let _ = tx1.rollback().await;

      let ws = workspace_id.to_owned();
      return crate::yjs_read::run_with_doc_decode_permit(move || {
        let root_bin = merge_parts_bounded(&ws, &ws, root_parts, MAX_PUBLIC_ROOT_DOC_BYTES)?;
        let source = parse_public_root_source(&root_bin)?;
        build_public_root_doc_from_source(&source, &public_rows)
      })
      .await;
    }

    let root_parts =
      Self::load_doc_parts_bounded_in(tx1.tx_mut(), workspace_id, workspace_id, MAX_PUBLIC_ROOT_DOC_BYTES).await?;
    let Some(root_parts) = root_parts else {
      let storage_doc_id = requested_doc_id.to_owned();
      let _ = self
        .authorize_public_doc_read_in(tx1.tx_mut(), workspace_id, &storage_doc_id, now)
        .await?;
      let _ = tx1.rollback().await;
      return Err(DomainError::NotFound(format!(
        "doc_not_found:{workspace_id}:{storage_doc_id}"
      )));
    };
    let _ = tx1.rollback().await;

    let ws = workspace_id.to_owned();
    let source = crate::yjs_read::run_with_doc_decode_permit(move || {
      let root_bin = merge_parts_bounded(&ws, &ws, root_parts, MAX_PUBLIC_ROOT_DOC_BYTES)?;
      parse_public_root_source(&root_bin)
    })
    .await?;

    let mut tx2 = self
      .db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Unavailable(format!("begin get_public_root_doc access: {e}")))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
      .execute(&mut **tx2.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("set repeatable read for get_public_root_doc access: {e}")))?;
    let now2: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx2.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("get_public_root_doc access clock: {e}")))?;
    let lifecycle_active_now = Self::is_doc_lifecycle_active_in(tx2.tx_mut()).await?;
    let storage_doc_id = if lifecycle_active_now {
      requested_doc_id.to_owned()
    } else {
      source
        .aliases
        .get(requested_doc_id)
        .cloned()
        .unwrap_or_else(|| requested_doc_id.to_owned())
    };

    let _ = self
      .authorize_public_doc_read_in(tx2.tx_mut(), workspace_id, &storage_doc_id, now2)
      .await?;

    let public_rows: Vec<(String, Option<String>)> = sqlx::query_as(
      r#"SELECT wp.page_id, wp.title
         FROM workspace_pages wp
         JOIN doc_access_policies dap
           ON dap.workspace_id = wp.workspace_id AND dap.doc_id = wp.page_id
         WHERE wp.workspace_id = $1
           AND wp.published_at IS NOT NULL
           AND dap.visibility = 'public'
           AND dap.public_role = 'external'
           AND dap.published_at IS NOT NULL
           AND COALESCE(wp.lifecycle_state::text <> 'deleted', true)
         ORDER BY wp.published_at ASC, wp.page_id ASC"#,
    )
    .bind(workspace_id)
    .fetch_all(&mut **tx2.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("load public docs for root doc: {e}")))?;
    let _ = tx2.rollback().await;

    let display_ids: HashMap<String, String> = if lifecycle_active_now {
      HashMap::new()
    } else {
      source.aliases.iter().map(|(k, v)| (v.clone(), k.clone())).collect()
    };
    let metas: Vec<(String, Option<String>)> = public_rows
      .into_iter()
      .map(|(doc_id, title)| {
        let display_id = if doc_id == storage_doc_id {
          requested_doc_id.to_owned()
        } else {
          display_ids.get(&doc_id).cloned().unwrap_or(doc_id)
        };
        (display_id, title)
      })
      .collect();

    tokio::task::spawn_blocking(move || build_public_root_doc_from_source(&source, &metas))
      .await
      .map_err(|e| DomainError::Internal(format!("join build public root doc: {e}")))?
  }

  pub async fn publish_doc_share_state_changed(&self, workspace_id: &str, doc_id: &str, reason: &str) {
    let _ = self
      .invalidation
      .publish_invalidation(&InvalidationHintV1::WorkspaceInventoryChanged {
        workspace_id: workspace_id.to_owned(),
        doc_id: Some(doc_id.to_owned()),
      })
      .await;
    let _ = self
      .event_bus
      .publish_event(
        "sync.permissions.changed",
        json!({
          "spaceType": "workspace",
          "spaceId": workspace_id,
          "docId": doc_id,
        }),
        None,
      )
      .await;
    let mut ids = HashSet::from([doc_id.to_owned()]);
    if let Ok(aliases) = self.get_doc_id_aliases(workspace_id).await {
      for (logical, physical) in aliases {
        if physical == doc_id {
          ids.insert(logical);
        }
      }
    }
    for id in ids {
      let _ = self
        .event_bus
        .publish_event(
          "realtime.topic.changed",
          json!({
            "topic": "doc.share-state.changed",
            "room": format!("workspace:{workspace_id}:doc:{id}:share-state"),
            "input": { "workspaceId": workspace_id, "docId": id },
            "event": { "changed": true, "reason": reason },
          }),
          None,
        )
        .await;
    }
  }

  pub async fn publish_doc_grants_changed(&self, workspace_id: &str, doc_id: &str, reason: &str) {
    let _ = self
      .invalidation
      .publish_invalidation(&InvalidationHintV1::WorkspaceInventoryChanged {
        workspace_id: workspace_id.to_owned(),
        doc_id: Some(doc_id.to_owned()),
      })
      .await;
    let _ = self
      .event_bus
      .publish_event(
        "sync.permissions.changed",
        json!({
          "spaceType": "workspace",
          "spaceId": workspace_id,
          "docId": doc_id,
        }),
        None,
      )
      .await;
    self
      .publish_doc_grants_topics(workspace_id, HashSet::from([doc_id.to_owned()]), reason)
      .await;
  }

  pub(crate) async fn publish_member_grants_removed(&self, workspace_id: &str, doc_ids: Vec<String>) {
    let _ = self
      .event_bus
      .publish_event(
        "sync.permissions.changed",
        json!({ "spaceType": "workspace", "spaceId": workspace_id }),
        None,
      )
      .await;
    let _ = self
      .invalidation
      .publish_invalidation(&InvalidationHintV1::WorkspaceInventoryChanged {
        workspace_id: workspace_id.to_owned(),
        doc_id: None,
      })
      .await;
    if !doc_ids.is_empty() {
      self
        .publish_doc_grants_topics(workspace_id, doc_ids.into_iter().collect(), "grants-changed")
        .await;
    }
  }

  async fn publish_doc_grants_topics(&self, workspace_id: &str, mut ids: HashSet<String>, reason: &str) {
    if let Ok(aliases) = self.get_doc_id_aliases(workspace_id).await {
      let logical_ids: Vec<_> = aliases
        .into_iter()
        .filter_map(|(logical, physical)| ids.contains(&physical).then_some(logical))
        .collect();
      ids.extend(logical_ids);
    }
    for id in ids {
      let _ = self
        .event_bus
        .publish_event(
          "realtime.topic.changed",
          json!({
            "topic": "doc.grants.changed",
            "room": format!("workspace:{workspace_id}:doc:{id}:grants"),
            "input": { "workspaceId": workspace_id, "docId": id },
            "event": { "changed": true, "reason": reason },
          }),
          None,
        )
        .await;
    }
  }
}

fn public_doc_read_denied(workspace_id: &str, doc_id: &str) -> DomainError {
  DomainError::Forbidden(format!("doc_action_denied:{workspace_id}:{doc_id}:Doc.Read"))
}

pub async fn load_doc_default_role_in(
  tx: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  doc_id: &str,
) -> Result<DocRole, DomainError> {
  let role: String = sqlx::query_scalar(
    r#"SELECT COALESCE(
         (SELECT member_default_role FROM doc_access_policies WHERE workspace_id = $1 AND doc_id = $2),
         (SELECT member_default_doc_role FROM workspace_access_policies WHERE workspace_id = $1),
         'manager'
       )"#,
  )
  .bind(workspace_id)
  .bind(doc_id)
  .fetch_one(&mut **tx)
  .await
  .map_err(|e| DomainError::Internal(format!("load doc default role: {e}")))?;
  Ok(DocRole::parse(&role))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn build_public_root_doc_filters_out_private_docs() {
    let root = y_octo::Doc::default();
    let mut meta = root.get_or_create_map("meta").unwrap();
    meta
      .insert("name".to_owned(), y_octo::Any::String("Demo WS".to_owned()))
      .unwrap();
    let mut pages = root.create_array().unwrap();
    for (id, title) in [("pub-1", "Public Page"), ("priv-1", "Top Secret")] {
      let mut p = root.create_map().unwrap();
      p.insert("id".to_owned(), y_octo::Any::String(id.to_owned())).unwrap();
      p.insert("title".to_owned(), y_octo::Any::String(title.to_owned()))
        .unwrap();
      pages.push(p).unwrap();
    }
    meta.insert("pages".to_owned(), pages).unwrap();
    let root_bin = root.encode_update_v1().unwrap();

    let source = parse_public_root_source(&root_bin).unwrap();
    let public_bin = build_public_root_doc_from_source(&source, &[("pub-1".to_owned(), None)]).unwrap();
    let decoded = y_octo::Doc::try_from_binary_v1(&public_bin).unwrap();
    let out_meta = decoded.get_map("meta").unwrap();
    assert_eq!(
      out_meta.get("name"),
      Some(y_octo::Value::Any(y_octo::Any::String("Demo WS".to_owned())))
    );
    let Some(y_octo::Value::Array(out_pages)) = out_meta.get("pages") else {
      panic!("expected pages array");
    };
    let ids: Vec<String> = out_pages
      .iter()
      .filter_map(|v| match v {
        y_octo::Value::Map(m) => match m.get("id") {
          Some(y_octo::Value::Any(y_octo::Any::String(s))) => Some(s),
          _ => None,
        },
        _ => None,
      })
      .collect();
    assert_eq!(ids, vec!["pub-1".to_owned()]);
    assert!(!String::from_utf8_lossy(&public_bin).contains("Top Secret"));
    assert!(!String::from_utf8_lossy(&public_bin).contains("priv-1"));
  }

  fn push_varuint(buf: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
      buf.push(((v as u8) & 0x7f) | 0x80);
      v >>= 7;
    }
    buf.push(v as u8);
  }

  fn push_varstring(buf: &mut Vec<u8>, s: &str) {
    push_varuint(buf, s.len() as u64);
    buf.extend_from_slice(s.as_bytes());
  }

  fn synthetic_deleted_zero_len_string_update(client: u64) -> Vec<u8> {
    let mut buf = Vec::new();
    push_varuint(&mut buf, 1);
    push_varuint(&mut buf, 4);
    push_varuint(&mut buf, client);
    push_varuint(&mut buf, 0);
    buf.push(0x07);
    buf.push(0x01);
    push_varstring(&mut buf, "legacy_zero_str");
    push_varuint(&mut buf, 2);
    buf.push(0x04);
    buf.push(0x00);
    push_varuint(&mut buf, client);
    push_varuint(&mut buf, 0);
    push_varstring(&mut buf, "a");
    buf.push(0x84);
    push_varuint(&mut buf, client);
    push_varuint(&mut buf, 1);
    push_varstring(&mut buf, "");
    buf.push(0x04);
    buf.push(0x00);
    push_varuint(&mut buf, client);
    push_varuint(&mut buf, 0);
    push_varstring(&mut buf, "b");
    push_varuint(&mut buf, 1);
    push_varuint(&mut buf, client);
    push_varuint(&mut buf, 1);
    push_varuint(&mut buf, 1);
    push_varuint(&mut buf, 2);
    buf
  }

  fn synthetic_zero_len_deleted_update(client: u64) -> Vec<u8> {
    let mut buf = Vec::new();
    push_varuint(&mut buf, 1);
    push_varuint(&mut buf, 3);
    push_varuint(&mut buf, client);
    push_varuint(&mut buf, 0);
    buf.push(0x07);
    buf.push(0x01);
    push_varstring(&mut buf, "legacy_zero_del");
    push_varuint(&mut buf, 2);
    buf.push(0x04);
    buf.push(0x00);
    push_varuint(&mut buf, client);
    push_varuint(&mut buf, 0);
    push_varstring(&mut buf, "x");
    buf.push(0x81);
    push_varuint(&mut buf, client);
    push_varuint(&mut buf, 1);
    push_varuint(&mut buf, 0);
    push_varuint(&mut buf, 0);
    buf
  }

  #[test]
  fn extract_root_doc_id_aliases_handles_empty_single_merged_and_zero_len_deleted_frames() {
    for empty in [&[][..], &[0u8][..], &[0u8, 0u8][..]] {
      assert!(extract_root_doc_id_aliases(empty).unwrap().is_empty());
    }

    let root = y_octo::Doc::with_client(301);
    let mut meta = root.get_or_create_map("meta").unwrap();
    let mut pages = root.create_array().unwrap();
    let mut p1 = root.create_map().unwrap();
    p1.insert("id".to_owned(), y_octo::Any::String("logical-1".into()))
      .unwrap();
    pages.push(p1).unwrap();
    meta.insert("pages".to_owned(), pages).unwrap();

    let mut spaces = root.get_or_create_map("spaces").unwrap();
    let sub1 = y_octo::Doc::with_options(y_octo::DocOptions::new().with_guid("physical-1".to_owned()));
    spaces.insert("logical-1".to_owned(), sub1).unwrap();

    let single_snap = root.encode_update_v1().unwrap();
    let single_aliases = extract_root_doc_id_aliases(&single_snap).unwrap();
    assert_eq!(single_aliases.get("logical-1").map(String::as_str), Some("physical-1"));

    let sv = root.get_state_vector();
    let Some(y_octo::Value::Array(mut pages_arr)) = root.get_map("meta").unwrap().get("pages") else {
      panic!("expected pages array");
    };
    let mut p2 = root.create_map().unwrap();
    p2.insert("id".to_owned(), y_octo::Any::String("logical-2".into()))
      .unwrap();
    pages_arr.push(p2).unwrap();
    let sub2 = y_octo::Doc::with_options(y_octo::DocOptions::new().with_guid("physical-2".to_owned()));
    root
      .get_or_create_map("spaces")
      .unwrap()
      .insert("logical-2".to_owned(), sub2)
      .unwrap();
    let inc_update = root.encode_state_as_update_v1(&sv).unwrap();

    let merged = y_octo::merge_updates_v1([
      synthetic_deleted_zero_len_string_update(900_021),
      synthetic_zero_len_deleted_update(900_022),
      single_snap,
      inc_update,
    ])
    .and_then(|u| u.encode_v1())
    .expect("merge_updates_v1 with zero-len frames");

    let aliases = extract_root_doc_id_aliases(&merged).unwrap();
    assert_eq!(aliases.get("logical-1").map(String::as_str), Some("physical-1"));
    assert_eq!(aliases.get("logical-2").map(String::as_str), Some("physical-2"));

    // Cross-client update where c1 has complete meta.pages + spaces and c2 has a client clock gap:
    // ReadDoc returns IncompleteSnapshot, and Doc fallback recovers c1's aliases.
    let doc_c1 = y_octo::DocOptions::new().with_client_id(1).build();
    let mut delta_meta = doc_c1.get_or_create_map("meta").unwrap();
    let mut delta_pages = doc_c1.create_array().unwrap();
    let mut delta_page = doc_c1.create_map().unwrap();
    delta_page
      .insert("id".to_owned(), y_octo::Any::String("delta-doc-1".into()))
      .unwrap();
    delta_pages.push(delta_page).unwrap();
    delta_meta.insert("pages".to_owned(), delta_pages).unwrap();
    let mut delta_spaces = doc_c1.get_or_create_map("spaces").unwrap();
    let delta_subdoc = y_octo::DocOptions::new().with_guid("delta-guid-1".into()).build();
    delta_spaces.insert("delta-doc-1".to_owned(), delta_subdoc).unwrap();

    let mut doc_c2 = y_octo::DocOptions::new().with_client_id(2).build();
    let mut c2_other = doc_c2.get_or_create_map("other").unwrap();
    c2_other
      .insert("a".to_owned(), y_octo::Any::String("first".into()))
      .unwrap();
    let sv_c2 = doc_c2.get_state_vector();
    c2_other
      .insert("b".to_owned(), y_octo::Any::String("second".into()))
      .unwrap();
    doc_c2
      .apply_update_from_binary_v1(doc_c1.encode_update_v1().unwrap())
      .unwrap();

    let delta_bin = doc_c2.encode_state_as_update_v1(&sv_c2).unwrap();
    assert!(matches!(
      y_octo::ReadDoc::from_full_update_v1_with_limits(delta_bin.clone(), y_octo::ReadLimits::default()),
      Err(y_octo::ReadError::IncompleteSnapshot(_))
    ));
    let delta_aliases = extract_root_doc_id_aliases(&delta_bin).unwrap();
    assert_eq!(
      delta_aliases.get("delta-doc-1").map(String::as_str),
      Some("delta-guid-1")
    );

    // Scan-phase ReadLimits (max_structs) must return ResourceLimit without falling back to unbounded Doc.
    let tiny_limits = y_octo::ReadLimits {
      max_structs: 1,
      ..y_octo::ReadLimits::default()
    };
    assert!(matches!(
      y_octo::ReadDoc::from_full_update_v1_with_limits(merged.clone(), tiny_limits.clone()),
      Err(y_octo::ReadError::ResourceLimit(_))
    ));
    let limit_err = extract_root_doc_id_aliases_with_limits(&merged, tiny_limits).unwrap_err();
    assert!(
      matches!(limit_err, DomainError::Internal(ref msg) if msg.contains("[affine-doc:resource_limit]")),
      "expected [affine-doc:resource_limit] marker, got: {limit_err:?}"
    );

    let corrupt_err = extract_root_doc_id_aliases(b"\xff\xff\xff").unwrap_err();
    assert!(
      matches!(corrupt_err, DomainError::Internal(ref msg) if !msg.contains("[affine-doc:resource_limit]")),
      "corrupt input must not emit [affine-doc:resource_limit] marker, got: {corrupt_err:?}"
    );
  }

  #[test]
  fn legacy_root_doc_over_16mib_rejected_across_all_routes_and_under_16mib_resolves() {
    let cluster = test_db_harness::pg::PgCluster::from_env_or_docker().expect("test postgres cluster");
    let migrations_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../server/migrations");
    let migrations = test_db_harness::migrations::MigrationSet::load(&migrations_dir).expect("load migrations");
    let template = cluster.ensure_template(&migrations).expect("ensure template");
    let lease = cluster
      .lease(&template, test_db_harness::pg::DEFAULT_LEASE_TTL)
      .expect("lease test db");
    let db_url = lease.url().to_owned();

    let rt = tokio::runtime::Builder::new_current_thread()
      .enable_all()
      .build()
      .expect("runtime");
    rt.block_on(async move {
      let db = ServerDb::connect(server_db::DbConfig {
        database_url: db_url,
        channel: "canary".into(),
        role: server_types::ServerRole::Allinone,
        selfhosted: true,
        max_connections: 4,
        statement_timeout_ms: 5_000,
        tier_permits: [8, 4, 2, 2],
      })
      .await
      .expect("connect db");
      sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
        .execute(db.pool())
        .await
        .expect("reset schema");
      db.ensure_schema_ready().await.expect("ensure schema");

      let ws_id = format!("ws-bigroot-{}", uuid::Uuid::new_v4().simple());
      sqlx::query("INSERT INTO workspaces (id) VALUES ($1)")
        .bind(&ws_id)
        .execute(db.pool())
        .await
        .unwrap();

      // Build a synthetic legacy root doc > 16 MiB (16.5 MiB padding + logical-big -> storage-big).
      let root = y_octo::Doc::with_client(501);
      let mut meta = root.get_or_create_map("meta").unwrap();
      meta
        .insert(
          "pad".to_owned(),
          y_octo::Any::String("x".repeat(16 * 1024 * 1024 + 512 * 1024)),
        )
        .unwrap();
      let mut pages = root.create_array().unwrap();
      let mut p = root.create_map().unwrap();
      p.insert("id".to_owned(), y_octo::Any::String("logical-big".into()))
        .unwrap();
      pages.push(p).unwrap();
      meta.insert("pages".to_owned(), pages).unwrap();

      let mut spaces = root.get_or_create_map("spaces").unwrap();
      let sub = y_octo::Doc::with_options(y_octo::DocOptions::new().with_guid("storage-big".to_owned()));
      spaces.insert("logical-big".to_owned(), sub).unwrap();
      let root_bin = root.encode_update_v1().unwrap();
      assert!(root_bin.len() > MAX_PUBLIC_ROOT_DOC_BYTES);

      sqlx::query(
        "INSERT INTO snapshots (workspace_id, guid, blob, size, created_at, updated_at)
         VALUES ($1, $1, $2, $3, now(), now())",
      )
      .bind(&ws_id)
      .bind(&root_bin)
      .bind(root_bin.len() as i64)
      .execute(db.pool())
      .await
      .unwrap();

      let noop = Arc::new(crate::events::NoopEventPublisher::default());
      let svc = DocSharingService::new(
        db.clone(),
        Arc::new(server_spi::CommunityQuotaGate::new()),
        noop.clone(),
        noop,
      );

      let pub_bin_err = svc
        .get_public_doc_binary(&ws_id, None, "logical-big")
        .await
        .expect_err("public doc binary must reject >16 MiB legacy root before loading blob");
      assert!(
        matches!(pub_bin_err, DomainError::Internal(ref msg) if msg == "root_doc_too_large"),
        "expected root_doc_too_large from get_public_doc_binary, got: {pub_bin_err:?}"
      );

      let pub_root_err = svc
        .get_public_root_doc(&ws_id, None, "logical-big")
        .await
        .expect_err("public root doc must reject >16 MiB legacy root before loading blob");
      assert!(
        matches!(pub_root_err, DomainError::Internal(ref msg) if msg == "root_doc_too_large"),
        "expected root_doc_too_large from get_public_root_doc, got: {pub_root_err:?}"
      );

      let head_err = svc
        .head_public_doc(&ws_id, None, "logical-big")
        .await
        .expect_err("head_public_doc must reject >16 MiB legacy root before loading blob");
      assert!(
        matches!(head_err, DomainError::Internal(ref msg) if msg == "root_doc_too_large"),
        "expected root_doc_too_large from head_public_doc, got: {head_err:?}"
      );

      let aliases_err = svc
        .get_doc_id_aliases(&ws_id)
        .await
        .expect_err("get_doc_id_aliases must reject >16 MiB legacy root before loading blob");
      assert!(
        matches!(aliases_err, DomainError::Internal(ref msg) if msg == "root_doc_too_large"),
        "expected root_doc_too_large from get_doc_id_aliases, got: {aliases_err:?}"
      );

      let resolve_err = svc
        .resolve_storage_doc_id(&ws_id, "logical-big")
        .await
        .expect_err("resolve_storage_doc_id must reject >16 MiB legacy root before loading blob");
      assert!(
        matches!(resolve_err, DomainError::Internal(ref msg) if msg == "root_doc_too_large"),
        "expected root_doc_too_large from resolve_storage_doc_id, got: {resolve_err:?}"
      );

      // Build a synthetic legacy root doc < 16 MiB and verify normal alias resolution succeeds.
      let small_ws_id = format!("ws-smallroot-{}", uuid::Uuid::new_v4().simple());
      sqlx::query("INSERT INTO workspaces (id) VALUES ($1)")
        .bind(&small_ws_id)
        .execute(db.pool())
        .await
        .unwrap();

      let small_root = y_octo::Doc::with_client(502);
      let mut small_meta = small_root.get_or_create_map("meta").unwrap();
      let mut small_pages = small_root.create_array().unwrap();
      let mut sp = small_root.create_map().unwrap();
      sp.insert("id".to_owned(), y_octo::Any::String("logical-small".into()))
        .unwrap();
      small_pages.push(sp).unwrap();
      small_meta.insert("pages".to_owned(), small_pages).unwrap();

      let mut small_spaces = small_root.get_or_create_map("spaces").unwrap();
      let small_sub = y_octo::Doc::with_options(y_octo::DocOptions::new().with_guid("storage-small".to_owned()));
      small_spaces.insert("logical-small".to_owned(), small_sub).unwrap();
      let small_root_bin = small_root.encode_update_v1().unwrap();
      assert!(small_root_bin.len() < MAX_PUBLIC_ROOT_DOC_BYTES);

      sqlx::query(
        "INSERT INTO snapshots (workspace_id, guid, blob, size, created_at, updated_at)
         VALUES ($1, $1, $2, $3, now(), now())",
      )
      .bind(&small_ws_id)
      .bind(&small_root_bin)
      .bind(small_root_bin.len() as i64)
      .execute(db.pool())
      .await
      .unwrap();

      let small_aliases = svc
        .get_doc_id_aliases(&small_ws_id)
        .await
        .expect("get_doc_id_aliases must decode <16 MiB legacy root");
      assert_eq!(
        small_aliases.get("logical-small").map(String::as_str),
        Some("storage-small")
      );

      let small_resolved = svc
        .resolve_storage_doc_id(&small_ws_id, "logical-small")
        .await
        .expect("resolve_storage_doc_id must resolve alias from <16 MiB legacy root");
      assert_eq!(small_resolved, "storage-small");

      // Direct member request for the root doc itself (`doc_id == workspace_id`) must also enforce
      // the 16 MiB cap before reading blobs (single snapshot > 16 MiB, snapshot + updates > 16 MiB,
      // and < 16 MiB succeeds).
      let member_id = format!("member-bigroot-{}", uuid::Uuid::new_v4().simple());
      sqlx::query(
        "INSERT INTO users (id, name, email, registered, disabled, email_verified, created_at)
         VALUES ($1, 'BigRoot Member', $2, true, false, now(), now())",
      )
      .bind(&member_id)
      .bind(format!("{member_id}@example.com"))
      .execute(db.pool())
      .await
      .unwrap();
      for target_ws in [&ws_id, &small_ws_id] {
        sqlx::query(
          "INSERT INTO workspace_members (id, workspace_id, user_id, role, state, source, created_at, updated_at)
           VALUES ($1, $2, $3, 'owner', 'active', 'legacy', now(), now())",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(target_ws)
        .bind(&member_id)
        .execute(db.pool())
        .await
        .unwrap();
      }

      // (i) Direct root request with single snapshot > 16 MiB is rejected before blob load.
      let workspaces = crate::workspaces::WorkspaceService::new(
        db.clone(),
        Arc::new(server_spi::CommunityQuotaGate::new()),
        Arc::new(crate::events::NoopEventPublisher::default()),
      );
      let direct_big_err = workspaces
        .get_doc_binary_for_actor(&ws_id, Some(&member_id), &ws_id)
        .await
        .expect_err("direct root request must reject >16 MiB snapshot before loading blob");
      assert!(
        matches!(direct_big_err, DomainError::Validation(ref msg) if msg == "document binary exceeds merge budget"),
        "{direct_big_err:?}"
      );

      // (ii) Direct root request with snapshot (10 MiB) + update (7 MiB) > 16 MiB is rejected before blob load.
      let split_ws_id = format!("ws-splitroot-{}", uuid::Uuid::new_v4().simple());
      sqlx::query("INSERT INTO workspaces (id) VALUES ($1)")
        .bind(&split_ws_id)
        .execute(db.pool())
        .await
        .unwrap();
      sqlx::query(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role, state, source, created_at, updated_at)
         VALUES ($1, $2, $3, 'owner', 'active', 'legacy', now(), now())",
      )
      .bind(uuid::Uuid::new_v4().to_string())
      .bind(&split_ws_id)
      .bind(&member_id)
      .execute(db.pool())
      .await
      .unwrap();
      let snap_10m = vec![0u8; 10 * 1024 * 1024];
      let upd_7m = vec![0u8; 7 * 1024 * 1024];
      sqlx::query(
        "INSERT INTO snapshots (workspace_id, guid, blob, size, created_at, updated_at)
         VALUES ($1, $1, $2, $3, now(), now())",
      )
      .bind(&split_ws_id)
      .bind(&snap_10m)
      .bind(snap_10m.len() as i64)
      .execute(db.pool())
      .await
      .unwrap();
      sqlx::query(
        "INSERT INTO updates (workspace_id, guid, blob, created_at)
         VALUES ($1, $1, $2, now())",
      )
      .bind(&split_ws_id)
      .bind(&upd_7m)
      .execute(db.pool())
      .await
      .unwrap();
      let direct_split_err = workspaces
        .get_doc_binary_for_actor(&split_ws_id, Some(&member_id), &split_ws_id)
        .await
        .expect_err("direct root request must reject snapshot + updates > 16 MiB before loading blob");
      assert!(
        matches!(direct_split_err, DomainError::Validation(ref msg) if msg == "document binary exceeds merge budget"),
        "{direct_split_err:?}"
      );

      // (iii) Direct root request with < 16 MiB root doc returns the binary.
      let (small_bin, mode) = workspaces
        .get_doc_binary_for_actor(&small_ws_id, Some(&member_id), &small_ws_id)
        .await
        .expect("read the root document")
        .expect("root document exists");
      assert_eq!(mode, None);
      assert_eq!(small_bin, small_root_bin);

      for doc_id in [small_ws_id.as_str(), "logical-small"] {
        let err = svc
          .get_public_doc_binary(&small_ws_id, Some(&member_id), doc_id)
          .await
          .expect_err("public reads require a published page");
        assert!(matches!(err, DomainError::Forbidden(ref msg) if msg.ends_with(":Doc.Read")));
      }
    });
    drop(lease);
  }
}
