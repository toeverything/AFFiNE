//! Pure `y_octo 0.4` extractors and transactional persistence helpers for
//! workspace root metadata (`name`, `avatar_key`) and page metadata
//! (`title`, `summary`), aligned with `affine_doc_loader`.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use server_types::DomainError;
use sqlx::{Postgres, Transaction};
use y_octo::{ReadError, ReadMap, ReadValue};

use crate::acl::{ReservedDocClass, classify_reserved_doc};
use crate::doc_sharing::is_empty_doc_bin;
use crate::yjs_read::{load_yjs_doc, load_yjs_doc_with_limits, merge_update_parts_bounded};

pub const DEFAULT_MAX_SUMMARY_LENGTH: usize = 150;

/// Dedicated read limits for workspace lifecycle migration, aligned 1:1 with
/// `packages/backend/native/src/doc/mod.rs`.
pub const WORKSPACE_LIFECYCLE_MIGRATION_READ_LIMITS: y_octo::ReadLimits = y_octo::ReadLimits {
  max_input_bytes: 256 * 1024 * 1024,
  max_structs: 16_000_000,
  max_clients: 200_000,
  max_collection_entries: 32_000_000,
  max_any_depth: y_octo::Any::DEFAULT_MAX_DEPTH,
  max_content_bytes: 256 * 1024 * 1024,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LifecycleRootMigrationOutcome {
  Completed {
    root_status: &'static str,
    pages: Vec<(String, bool)>,
  },
  ResourceLimit(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LegacyRootPageEntry {
  pub doc_id: String,
  pub trashed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LegacyRootDecodeError {
  ResourceLimit(String),
  InvalidMetadata(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceDocMeta {
  pub name: Option<String>,
  pub avatar_key: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageDocMeta {
  pub title: String,
  pub summary: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParsedDocMeta {
  None,
  Workspace(WorkspaceDocMeta),
  Page(PageDocMeta),
}

/// Strips NUL (`\0`) bytes so valid Yjs text never fails PostgreSQL `TEXT`
/// inserts with SQLSTATE `22021`.
pub fn sanitize_pg_text(value: String) -> String {
  if value.contains('\0') {
    value.replace('\0', "")
  } else {
    value
  }
}

/// Extracts legacy `{ id, trash }` entries from a workspace root doc's
/// `meta.pages` array under bounded `ReadLimits` without any unbounded `Doc`
/// fallback.
pub fn extract_legacy_root_pages_with_limits(
  bytes: &[u8],
  limits: y_octo::ReadLimits,
) -> Result<Vec<LegacyRootPageEntry>, LegacyRootDecodeError> {
  if is_empty_doc_bin(bytes) {
    return Ok(Vec::new());
  }
  let doc = load_yjs_doc_with_limits(Arc::<[u8]>::from(bytes), limits).map_err(|err| match err {
    ReadError::ResourceLimit(detail) => LegacyRootDecodeError::ResourceLimit(detail.to_owned()),
    other => LegacyRootDecodeError::InvalidMetadata(other.to_string()),
  })?;
  Ok(extract_legacy_root_pages_from_read_doc(&doc))
}

/// Filters extracted legacy root pages to ordinary workspace documents and
/// deduplicates by `doc_id` (clearing trash state when duplicate entries exist).
pub fn dedup_ordinary_legacy_root_pages(
  workspace_id: &str,
  pages: impl IntoIterator<Item = LegacyRootPageEntry>,
) -> Vec<(String, bool)> {
  let mut unique = BTreeMap::<String, Option<bool>>::new();
  for page in pages {
    if classify_reserved_doc(workspace_id, &page.doc_id) == ReservedDocClass::Ordinary {
      unique
        .entry(page.doc_id)
        .and_modify(|state| *state = None)
        .or_insert(Some(page.trashed));
    }
  }
  unique
    .into_iter()
    .filter_map(|(id, state)| state.map(|is_trashed| (id, is_trashed)))
    .collect()
}

/// Checks total stored byte size of a workspace root doc (`snapshots` +
/// `updates`) before loading any `blob` column. Returns `Ok(Err(detail))` when
/// total bytes exceed `max_input_bytes`.
pub async fn check_lifecycle_root_bytes_in(
  tx: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  max_input_bytes: usize,
) -> Result<Result<usize, String>, DomainError> {
  let total: i64 = sqlx::query_scalar(
    "SELECT COALESCE((SELECT octet_length(blob)::bigint FROM snapshots WHERE workspace_id = $1 AND guid = $1), 0) \
          + COALESCE((SELECT COALESCE(SUM(octet_length(blob)), 0)::bigint FROM updates WHERE workspace_id = $1 AND guid = $1), 0)",
  )
  .bind(workspace_id)
  .fetch_one(&mut **tx)
  .await
  .map_err(|err| DomainError::Internal(format!("measure workspace lifecycle root doc size: {err}")))?;
  let total_usize = usize::try_from(total).unwrap_or(usize::MAX);
  if total_usize > max_input_bytes {
    Ok(Err(format!(
      "input bytes {total_usize} exceeds limit {max_input_bytes}"
    )))
  } else {
    Ok(Ok(total_usize))
  }
}

/// Merges and decodes a workspace root doc's legacy `meta.pages` under bounded
/// `limits`, separating recoverable `ResourceLimit` failures from terminal
/// `absent` / `invalid_binary` / `invalid_metadata` / `decoded` states.
pub fn merge_and_decode_lifecycle_root_pages(
  workspace_id: &str,
  snapshot: Option<Vec<u8>>,
  updates: Vec<Vec<u8>>,
  limits: y_octo::ReadLimits,
) -> LifecycleRootMigrationOutcome {
  if snapshot.is_none() && updates.is_empty() {
    return LifecycleRootMigrationOutcome::Completed {
      root_status: "absent",
      pages: Vec::new(),
    };
  }
  let parts: Vec<Vec<u8>> = snapshot.into_iter().chain(updates).filter(|b| !b.is_empty()).collect();
  if parts.is_empty() {
    return LifecycleRootMigrationOutcome::Completed {
      root_status: "decoded",
      pages: Vec::new(),
    };
  }
  let merged = match merge_update_parts_bounded(parts, limits.max_input_bytes) {
    Ok(Some(merged)) => merged,
    Ok(None) => {
      return LifecycleRootMigrationOutcome::ResourceLimit(format!(
        "merged root binary exceeds limit {}",
        limits.max_input_bytes
      ));
    }
    Err(_) => {
      return LifecycleRootMigrationOutcome::Completed {
        root_status: "invalid_binary",
        pages: Vec::new(),
      };
    }
  };
  match extract_legacy_root_pages_with_limits(&merged, limits) {
    Ok(pages) => LifecycleRootMigrationOutcome::Completed {
      root_status: "decoded",
      pages: dedup_ordinary_legacy_root_pages(workspace_id, pages),
    },
    Err(LegacyRootDecodeError::InvalidMetadata(_)) => LifecycleRootMigrationOutcome::Completed {
      root_status: "invalid_metadata",
      pages: Vec::new(),
    },
    Err(LegacyRootDecodeError::ResourceLimit(detail)) => LifecycleRootMigrationOutcome::ResourceLimit(detail),
  }
}

fn push_legacy_root_page(out: &mut Vec<LegacyRootPageEntry>, doc_id: &str, trashed: bool) {
  if !doc_id.trim().is_empty() {
    out.push(LegacyRootPageEntry {
      doc_id: doc_id.to_owned(),
      trashed,
    });
  }
}

fn push_legacy_root_page_from_read_any(out: &mut Vec<LegacyRootPageEntry>, any: &y_octo::ReadAny<'_>) {
  if let Some(doc_id) = any.get("id").and_then(|a| a.as_str()) {
    let trashed = any.get("trash").and_then(|a| a.as_bool()) == Some(true);
    push_legacy_root_page(out, doc_id, trashed);
  }
}

fn extract_legacy_root_pages_from_read_doc(doc: &y_octo::ReadDoc) -> Vec<LegacyRootPageEntry> {
  let mut pages_out = Vec::new();
  let Some(meta) = doc.map("meta") else {
    return pages_out;
  };
  match meta.get("pages") {
    Some(ReadValue::Array(pages)) => {
      for entry in pages.iter() {
        match entry {
          ReadValue::Map(page) => {
            if let Some(doc_id) = page.get("id").and_then(|v| v.as_any()).and_then(|a| a.as_str()) {
              let trashed = page.get("trash").and_then(|v| v.as_any()).and_then(|a| a.as_bool()) == Some(true);
              push_legacy_root_page(&mut pages_out, doc_id, trashed);
            }
          }
          ReadValue::Any(any) => push_legacy_root_page_from_read_any(&mut pages_out, &any),
          _ => {}
        }
      }
    }
    Some(ReadValue::Any(any)) => {
      if let Some(entries) = any.array() {
        for entry in entries {
          push_legacy_root_page_from_read_any(&mut pages_out, &entry);
        }
      }
    }
    _ => {}
  }
  pages_out
}

pub fn parse_workspace_doc_content(bin: &[u8]) -> Result<Option<WorkspaceDocMeta>, ReadError> {
  if is_empty_doc_bin(bin) {
    return Ok(None);
  }
  let doc = load_yjs_doc(Arc::<[u8]>::from(bin))?;
  let Some(meta) = doc.map("meta") else {
    return Ok(None);
  };
  if meta.is_empty() && doc.array("meta").is_some_and(|arr| !arr.is_empty()) {
    return Ok(None);
  }
  let name = read_string_field(meta, "name").map(sanitize_pg_text);
  let avatar_key = read_string_field(meta, "avatar").map(sanitize_pg_text);
  Ok(Some(WorkspaceDocMeta { name, avatar_key }))
}

pub fn parse_page_doc_content(bin: &[u8], max_summary_length: usize) -> Result<Option<PageDocMeta>, ReadError> {
  if is_empty_doc_bin(bin) {
    return Ok(None);
  }
  let doc = load_yjs_doc(Arc::<[u8]>::from(bin))?;
  let Some(blocks) = doc.map("blocks") else {
    return Ok(None);
  };
  let mut root_id = None;
  for (key, value) in blocks.iter() {
    let Some(block) = value.as_map() else {
      continue;
    };
    if read_string_field(block, "sys:flavour").as_deref() == Some("affine:page") {
      root_id = Some(read_string_field(block, "sys:id").unwrap_or_else(|| key.to_owned()));
      break;
    }
  }
  let Some(root_id) = root_id else {
    return Ok(None);
  };
  let Some(root_block) = blocks.get(&root_id).and_then(ReadValue::as_map) else {
    return Ok(None);
  };
  let title = sanitize_pg_text(read_string_field(root_block, "prop:title").unwrap_or_default());

  let mut summary = String::new();
  let mut remaining = max_summary_length as isize;
  let mut stack = vec![root_id.clone()];
  let mut visited = HashSet::from([root_id]);

  while let Some(block_id) = stack.pop() {
    if remaining <= 0 {
      break;
    }
    let Some(block) = blocks.get(&block_id).and_then(ReadValue::as_map) else {
      continue;
    };
    let flavour = read_string_field(block, "sys:flavour");
    match flavour.as_deref() {
      Some("affine:page" | "affine:note") => {
        push_children(block, &mut stack, &mut visited);
      }
      Some("affine:paragraph" | "affine:list" | "affine:code") => {
        if remaining > 0 {
          append_text(block, &mut summary, &mut remaining);
        }
        push_children(block, &mut stack, &mut visited);
      }
      _ => {}
    }
  }

  Ok(Some(PageDocMeta {
    title,
    summary: sanitize_pg_text(summary),
  }))
}

pub fn parse_doc_metadata(workspace_id: &str, doc_id: &str, bin: &[u8]) -> Result<ParsedDocMeta, ReadError> {
  match classify_reserved_doc(workspace_id, doc_id) {
    ReservedDocClass::WorkspaceRoot => Ok(
      parse_workspace_doc_content(bin)?
        .map(ParsedDocMeta::Workspace)
        .unwrap_or(ParsedDocMeta::None),
    ),
    ReservedDocClass::Ordinary => Ok(
      parse_page_doc_content(bin, DEFAULT_MAX_SUMMARY_LENGTH)?
        .map(ParsedDocMeta::Page)
        .unwrap_or(ParsedDocMeta::None),
    ),
    ReservedDocClass::WorkspaceSystem | ReservedDocClass::UserPrivate { .. } | ReservedDocClass::Invalid => {
      Ok(ParsedDocMeta::None)
    }
  }
}

pub async fn upsert_page_metadata_in(
  tx: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  page_id: &str,
  meta: &PageDocMeta,
) -> Result<(), sqlx::Error> {
  sqlx::query(
    r#"INSERT INTO workspace_pages (workspace_id, page_id, title, summary)
       SELECT $1, $2, $3, $4
       WHERE EXISTS (SELECT 1 FROM workspaces WHERE id = $1)
         AND NOT EXISTS (
           SELECT 1 FROM workspace_pages
           WHERE workspace_id = $1 AND page_id = $2 AND lifecycle_state::text = 'deleted'
         )
       ON CONFLICT (workspace_id, page_id) DO UPDATE
         SET title = EXCLUDED.title,
             summary = EXCLUDED.summary
       WHERE workspace_pages.lifecycle_state IS DISTINCT FROM 'deleted'
         AND (
           workspace_pages.title IS DISTINCT FROM EXCLUDED.title
           OR workspace_pages.summary IS DISTINCT FROM EXCLUDED.summary
         )"#,
  )
  .bind(workspace_id)
  .bind(page_id)
  .bind(&meta.title)
  .bind(&meta.summary)
  .execute(&mut **tx)
  .await?;
  Ok(())
}

pub async fn upsert_page_title_in(
  tx: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  page_id: &str,
  title: &str,
) -> Result<(), sqlx::Error> {
  let clean_title = sanitize_pg_text(title.to_owned());
  sqlx::query(
    r#"INSERT INTO workspace_pages (workspace_id, page_id, title)
       SELECT $1, $2, $3
       WHERE EXISTS (SELECT 1 FROM workspaces WHERE id = $1)
         AND NOT EXISTS (
           SELECT 1 FROM workspace_pages
           WHERE workspace_id = $1 AND page_id = $2 AND lifecycle_state::text = 'deleted'
         )
       ON CONFLICT (workspace_id, page_id) DO UPDATE
         SET title = EXCLUDED.title
       WHERE workspace_pages.lifecycle_state IS DISTINCT FROM 'deleted'
         AND workspace_pages.title IS DISTINCT FROM EXCLUDED.title"#,
  )
  .bind(workspace_id)
  .bind(page_id)
  .bind(&clean_title)
  .execute(&mut **tx)
  .await?;
  Ok(())
}

fn read_string_field(map: ReadMap<'_>, key: &str) -> Option<String> {
  match map.get(key)? {
    ReadValue::Any(any) => any.as_str().map(str::to_owned),
    ReadValue::Text(text) => Some(text.to_string()),
    _ => None,
  }
}

fn push_children(block: ReadMap<'_>, stack: &mut Vec<String>, visited: &mut HashSet<String>) {
  if let Some(children) = block.get("sys:children").and_then(ReadValue::as_array) {
    let mut pending = Vec::new();
    for child in children.iter() {
      if let Some(child_id) = child.as_any().and_then(|a| a.as_str())
        && visited.insert(child_id.to_owned())
      {
        pending.push(child_id.to_owned());
      }
    }
    for child_id in pending.into_iter().rev() {
      stack.push(child_id);
    }
  }
}

fn append_text(block: ReadMap<'_>, summary: &mut String, remaining: &mut isize) {
  let content = read_string_field(block, "prop:text");
  if let Some(content) = content {
    let len = content.encode_utf16().count();
    summary.push_str(&content);
    *remaining -= len as isize;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parse_workspace_and_page_doc_content_recover_incomplete_snapshot_and_sanitize_nul() {
    // 1. Workspace root doc with client clock gap (IncompleteSnapshot).
    let root_c1 = y_octo::DocOptions::new().with_client_id(1).build();
    let mut meta = root_c1.get_or_create_map("meta").unwrap();
    meta
      .insert("name".to_owned(), y_octo::Any::String("WS\0Clean".into()))
      .unwrap();
    meta
      .insert("avatar".to_owned(), y_octo::Any::String("av\0-1".into()))
      .unwrap();

    let mut root_c2 = y_octo::DocOptions::new().with_client_id(2).build();
    let mut other = root_c2.get_or_create_map("other").unwrap();
    other.insert("a".to_owned(), y_octo::Any::String("1".into())).unwrap();
    let sv_c2 = root_c2.get_state_vector();
    other.insert("b".to_owned(), y_octo::Any::String("2".into())).unwrap();
    root_c2
      .apply_update_from_binary_v1(root_c1.encode_update_v1().unwrap())
      .unwrap();

    let root_delta = root_c2.encode_state_as_update_v1(&sv_c2).unwrap();
    assert!(matches!(
      y_octo::ReadDoc::from_full_update_v1(root_delta.clone()),
      Err(ReadError::IncompleteSnapshot(_))
    ));
    let ws_meta = parse_workspace_doc_content(&root_delta)
      .expect("incomplete snapshot workspace root must decode")
      .expect("workspace meta must be present");
    assert_eq!(ws_meta.name.as_deref(), Some("WSClean"));
    assert_eq!(ws_meta.avatar_key.as_deref(), Some("av-1"));

    // 2. Page doc with client clock gap (IncompleteSnapshot).
    let page_c1 = y_octo::DocOptions::new().with_client_id(11).build();
    let mut blocks = page_c1.get_or_create_map("blocks").unwrap();
    let mut page = page_c1.create_map().unwrap();
    page
      .insert("sys:id".to_owned(), y_octo::Any::String("p1".into()))
      .unwrap();
    page
      .insert("sys:flavour".to_owned(), y_octo::Any::String("affine:page".into()))
      .unwrap();
    let mut title = page_c1.create_text().unwrap();
    title.insert(0, "Title\0Nul").unwrap();
    page.insert("prop:title".to_owned(), title).unwrap();
    let mut children = page_c1.create_array().unwrap();
    children.push(y_octo::Any::String("para1".into())).unwrap();
    page.insert("sys:children".to_owned(), children).unwrap();
    blocks.insert("p1".to_owned(), page).unwrap();

    let mut para = page_c1.create_map().unwrap();
    para
      .insert("sys:id".to_owned(), y_octo::Any::String("para1".into()))
      .unwrap();
    para
      .insert("sys:flavour".to_owned(), y_octo::Any::String("affine:paragraph".into()))
      .unwrap();
    let mut text = page_c1.create_text().unwrap();
    text.insert(0, "Body\0Text").unwrap();
    para.insert("prop:text".to_owned(), text).unwrap();
    blocks.insert("para1".to_owned(), para).unwrap();

    let mut page_c2 = y_octo::DocOptions::new().with_client_id(12).build();
    let mut scratch = page_c2.get_or_create_map("scratch").unwrap();
    scratch.insert("x".to_owned(), y_octo::Any::String("1".into())).unwrap();
    let sv_page_c2 = page_c2.get_state_vector();
    scratch.insert("y".to_owned(), y_octo::Any::String("2".into())).unwrap();
    page_c2
      .apply_update_from_binary_v1(page_c1.encode_update_v1().unwrap())
      .unwrap();

    let page_delta = page_c2.encode_state_as_update_v1(&sv_page_c2).unwrap();
    assert!(matches!(
      y_octo::ReadDoc::from_full_update_v1(page_delta.clone()),
      Err(ReadError::IncompleteSnapshot(_))
    ));
    let page_meta = parse_page_doc_content(&page_delta, DEFAULT_MAX_SUMMARY_LENGTH)
      .expect("incomplete snapshot page must decode")
      .expect("page meta must be present");
    assert_eq!(page_meta.title, "TitleNul");
    assert_eq!(page_meta.summary, "BodyText");
  }
}
