use std::collections::{BTreeMap, BTreeSet};

use affine_doc_loader::{
  CollectionFact, CollectionFilter, DocumentFacts, TagFact, WorkspaceFacts, blob_refs::MAX_SOURCE_UPDATES,
};
use sqlx::{PgConnection, PgPool};
use y_octo::{ReadDoc, ReadError, ReadValue};

use super::{RuntimeError, RuntimeResult, is_ordinary_workspace_doc, workspace_lifecycle_active_in};
use crate::{
  doc::{LEGACY_ROOT_MAX_INPUT_BYTES, LEGACY_ROOT_READ_LIMITS},
  runtime::{
    HEAVY_PARSE_SEMAPHORE, collect_parse_memory,
    storage_runtime::{load_current_doc_bounded_in, lock_current_doc_read, merge_current_doc_with_limits},
  },
};

pub(in crate::runtime) struct LegacyWorkspace {
  pub(in crate::runtime) facts: WorkspaceFacts,
  pub(in crate::runtime) aliases: BTreeMap<String, String>,
}

impl LegacyWorkspace {
  pub(in crate::runtime) fn active_doc_ids(&self) -> BTreeSet<String> {
    self
      .facts
      .documents
      .iter()
      .filter(|doc| !doc.trash)
      .map(|doc| self.aliases.get(&doc.id).unwrap_or(&doc.id).clone())
      .collect()
  }
}

pub(super) const ROOT_PARSER_VERSION: i32 = 1;

macro_rules! root_revision_sql {
  ($workspace:literal) => {
    concat!(
      "concat_ws(':',
         COALESCE(((extract(epoch FROM (SELECT updated_at FROM snapshots WHERE workspace_id=",
      $workspace,
      " AND guid=",
      $workspace,
      "))*1000000)::bigint)::text,'0'),
         COALESCE((SELECT octet_length(blob) FROM snapshots WHERE workspace_id=",
      $workspace,
      " AND guid=",
      $workspace,
      ")::text,'0'),
         (SELECT count(*)::text FROM updates WHERE workspace_id=",
      $workspace,
      " AND guid=",
      $workspace,
      "),
         COALESCE(((extract(epoch FROM (SELECT max(created_at) FROM updates WHERE workspace_id=",
      $workspace,
      " AND guid=",
      $workspace,
      "))*1000000)::bigint)::text,'0'))"
    )
  };
}

pub(super) use root_revision_sql;
const ROOT_REVISION_SQL: &str = concat!("SELECT ", root_revision_sql!("$1"));

pub(super) async fn root_revision(connection: &mut PgConnection, workspace_id: &str) -> RuntimeResult<String> {
  sqlx::query_scalar(ROOT_REVISION_SQL)
    .bind(workspace_id)
    .fetch_one(connection)
    .await
    .map_err(|error| RuntimeError::database("load legacy workspace root revision", error))
}

pub(super) async fn quarantine_root(
  connection: &mut PgConnection,
  workspace_id: &str,
  revision: &str,
  error_code: &str,
) -> RuntimeResult<()> {
  sqlx::query(
    "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status,metadata)
     VALUES('legacy_root_quarantine',$1,'failed',jsonb_build_object(
       'rootRevision',$2::text,'errorCode',$3::text,'failedAt',clock_timestamp(),'parserVersion',$4::integer))
     ON CONFLICT(kind,scope) DO UPDATE SET status='failed',metadata=EXCLUDED.metadata,updated_at=clock_timestamp()",
  )
  .bind(workspace_id)
  .bind(revision)
  .bind(error_code)
  .bind(ROOT_PARSER_VERSION)
  .execute(connection)
  .await
  .map_err(|error| RuntimeError::database("quarantine legacy workspace root", error))?;
  Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum QuarantineMode {
  Lifecycle,
  Lightweight,
  Full,
}

pub(super) async fn quarantined_root(
  connection: &mut PgConnection,
  workspace_id: &str,
  revision: &str,
  mode: QuarantineMode,
) -> RuntimeResult<Option<String>> {
  sqlx::query_scalar(
    "SELECT metadata->>'errorCode' FROM storage_reconciliation_checkpoints
     WHERE kind='legacy_root_quarantine' AND scope=$1 AND status='failed' AND metadata->>'rootRevision'=$2
       AND metadata->'parserVersion'=to_jsonb($3::integer)
       AND CASE $4::text
         WHEN 'lifecycle' THEN metadata->>'errorCode'='lifecycle_resource_limit'
         WHEN 'lightweight' THEN metadata->>'errorCode' IN ('resource_limit','invalid_binary')
         ELSE metadata->>'errorCode' IN ('scope_resource_limit','resource_limit','invalid_binary')
       END",
  )
  .bind(workspace_id)
  .bind(revision)
  .bind(ROOT_PARSER_VERSION)
  .bind(match mode {
    QuarantineMode::Lifecycle => "lifecycle",
    QuarantineMode::Lightweight => "lightweight",
    QuarantineMode::Full => "full",
  })
  .fetch_optional(connection)
  .await
  .map_err(|error| RuntimeError::database("load legacy workspace root quarantine", error))
}

pub(in crate::runtime) async fn load_legacy_workspace(
  pool: &PgPool,
  workspace_id: &str,
) -> RuntimeResult<Option<LegacyWorkspace>> {
  Ok(
    load_root(pool, workspace_id, false, QuarantineMode::Full, project_legacy_root)
      .await?
      .map(|(root, _)| root),
  )
}

pub(super) async fn load_root_scope_metadata(pool: &PgPool, workspace_id: &str) -> RuntimeResult<LegacyWorkspace> {
  load_root(pool, workspace_id, true, QuarantineMode::Full, project_legacy_root)
    .await?
    .map(|(root, _)| root)
    .ok_or_else(|| RuntimeError::invalid_state("workspace_lifecycle_status_changed"))
}

pub(super) struct LegacyRootRevision {
  pub(super) descriptor_ms: String,
  pub(super) layout_revision: String,
}

pub(super) async fn load_legacy_active_doc_ids(
  pool: &PgPool,
  workspace_id: &str,
) -> RuntimeResult<Option<(BTreeSet<String>, LegacyRootRevision)>> {
  load_root(
    pool,
    workspace_id,
    false,
    QuarantineMode::Lightweight,
    |doc, workspace_id| {
      let (meta, spaces) = root_maps(doc)?;
      let mut ids = BTreeSet::new();
      let mut budget = LEGACY_ROOT_MAX_INPUT_BYTES;
      visit_pages(meta, |_, id, trash| {
        if !trash {
          let physical = page_alias(spaces, workspace_id, id).unwrap_or(id);
          charge_output(&mut budget, physical.len() + std::mem::size_of::<String>())?;
          ids.insert(physical.to_string());
        }
        Ok(())
      })?;
      Ok(ids)
    },
  )
  .await
}

pub(super) async fn load_root<T: Send + 'static>(
  pool: &PgPool,
  workspace_id: &str,
  include_active: bool,
  mode: QuarantineMode,
  project: impl FnOnce(&ReadDoc, &str) -> RuntimeResult<T> + Send + 'static,
) -> RuntimeResult<Option<(T, LegacyRootRevision)>> {
  {
    let mut connection = pool
      .acquire()
      .await
      .map_err(|error| RuntimeError::database("acquire legacy workspace read", error))?;
    if !include_active && workspace_lifecycle_active_in(&mut connection).await? {
      return Ok(None);
    }
    let revision = root_revision(&mut connection, workspace_id).await?;
    check_root_quarantine(&mut connection, workspace_id, &revision, mode).await?;
  }
  let permit = HEAVY_PARSE_SEMAPHORE
    .acquire()
    .await
    .expect("heavy parse semaphore stays open");
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin legacy workspace payload read", error))?;
  sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
    .execute(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("configure legacy workspace snapshot", error))?;
  if !include_active && workspace_lifecycle_active_in(&mut transaction).await? {
    return Ok(None);
  }
  let revision = root_revision(&mut transaction, workspace_id).await?;
  check_root_quarantine(&mut transaction, workspace_id, &revision, mode).await?;
  let parts = load_current_doc_bounded_in(
    &mut transaction,
    workspace_id,
    workspace_id,
    LEGACY_ROOT_MAX_INPUT_BYTES as i64,
    MAX_SOURCE_UPDATES,
  )
  .await;
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit legacy workspace payload read", error))?;
  let (result, scope_limited) = match parts {
    Ok((snapshot, updates)) => {
      let workspace_id = workspace_id.to_string();
      crate::blocking::spawn(permit, move || {
        let bytes = snapshot.as_ref().map_or(0, |doc| doc.blob.len())
          + updates.iter().map(|update| update.blob.len()).sum::<usize>();
        let mut scope_limited = false;
        let result = merge_current_doc_with_limits(snapshot, updates, &LEGACY_ROOT_READ_LIMITS).and_then(|current| {
          let (blob, timestamp_ms) =
            current.map_or_else(|| (vec![0, 0], 0), |doc| (doc.blob, doc.updated_at.timestamp_millis()));
          let doc = decode_root(blob)?;
          let result = project(&doc, &workspace_id);
          scope_limited = mode == QuarantineMode::Full && matches!(result, Err(RuntimeError::CurrentDocLimit));
          result.map(|root| (root, timestamp_ms))
        });
        collect_parse_memory(bytes);
        (result, scope_limited)
      })
      .await
      .map_err(|error| RuntimeError::invalid_state(format!("legacy workspace root parser failed: {error}")))?
    }
    Err(error) => {
      drop(permit);
      (Err(error), false)
    }
  };
  let (code, error) = match result {
    Err(error @ RuntimeError::CurrentDocLimit) if scope_limited => ("scope_resource_limit", error),
    Err(error @ RuntimeError::CurrentDocLimit) => ("resource_limit", error),
    Err(error @ (RuntimeError::InvalidState(_) | RuntimeError::SearchSourceInvalid(_))) => ("invalid_binary", error),
    other => {
      return other.map(|(root, timestamp_ms)| {
        Some((
          root,
          LegacyRootRevision {
            descriptor_ms: timestamp_ms.to_string(),
            layout_revision: revision,
          },
        ))
      });
    }
  };
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin legacy workspace quarantine write", error))?;
  lock_current_doc_read(&mut transaction, workspace_id, workspace_id).await?;
  if root_revision(&mut transaction, workspace_id).await? == revision
    && (include_active || !workspace_lifecycle_active_in(&mut transaction).await?)
  {
    quarantine_root(&mut transaction, workspace_id, &revision, code).await?;
  }
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit legacy workspace quarantine write", error))?;
  Err(RuntimeError::SearchSourceInvalid(format!(
    "legacy workspace root {code}: {error}"
  )))
}

async fn check_root_quarantine(
  connection: &mut PgConnection,
  workspace_id: &str,
  revision: &str,
  mode: QuarantineMode,
) -> RuntimeResult<()> {
  if let Some(code) = quarantined_root(connection, workspace_id, revision, mode).await? {
    return Err(RuntimeError::SearchSourceInvalid(format!(
      "legacy workspace root quarantined: {code}"
    )));
  }
  Ok(())
}

fn decode_root(bytes: Vec<u8>) -> RuntimeResult<ReadDoc> {
  ReadDoc::from_update_v1_with_limits(bytes, LEGACY_ROOT_READ_LIMITS).map_err(|error| match error {
    ReadError::ResourceLimit(_) => RuntimeError::CurrentDocLimit,
    _ => RuntimeError::SearchSourceInvalid(format!("legacy workspace root decode failed: {error}")),
  })
}

fn invalid_shape() -> RuntimeError {
  RuntimeError::SearchSourceInvalid("invalid legacy workspace root metadata".into())
}

type RootMaps<'a> = (Option<y_octo::ReadMap<'a>>, Option<y_octo::ReadMap<'a>>);

pub(super) fn root_maps(doc: &ReadDoc) -> RuntimeResult<RootMaps<'_>> {
  for name in ["meta", "spaces"] {
    if doc.array(name).is_some_and(|array| !array.is_empty()) {
      return Err(invalid_shape());
    }
  }
  Ok((doc.map("meta"), doc.map("spaces")))
}

fn page_alias<'a>(spaces: Option<y_octo::ReadMap<'a>>, workspace_id: &str, id: &str) -> Option<&'a str> {
  match spaces.and_then(|spaces| spaces.get(id))? {
    ReadValue::Doc { guid, .. } if is_ordinary_workspace_doc(workspace_id, guid) => Some(guid),
    _ => None,
  }
}

fn visit_pages(
  meta: Option<y_octo::ReadMap<'_>>,
  mut visit: impl FnMut(ReadValue<'_>, &str, bool) -> RuntimeResult<()>,
) -> RuntimeResult<()> {
  let mut ids = BTreeSet::new();
  if let Some(pages) = meta.and_then(|meta| meta.get("pages")) {
    for page in array_items(pages).ok_or_else(invalid_shape)? {
      let id = field(page, "id")
        .and_then(ReadValue::as_any)
        .and_then(|value| value.as_str())
        .filter(|id| !id.is_empty())
        .ok_or_else(invalid_shape)?;
      if !ids.insert(id) {
        return Err(invalid_shape());
      }
      let trash = field(page, "trash").is_some_and(|value| {
        value.as_any().is_none_or(|value| {
          value
            .as_bool()
            .or_else(|| value.as_str().map(|value| !value.is_empty()))
            .or_else(|| value.as_f64().map(|value| value != 0.0 && !value.is_nan()))
            .unwrap_or(!value.is_null() && !value.is_undefined())
        })
      });
      visit(page, id, trash)?;
    }
  }
  Ok(())
}

fn charge_output(budget: &mut usize, bytes: usize) -> RuntimeResult<()> {
  *budget = budget.checked_sub(bytes).ok_or(RuntimeError::CurrentDocLimit)?;
  Ok(())
}

pub(super) fn project_legacy_root(doc: &ReadDoc, workspace_id: &str) -> RuntimeResult<LegacyWorkspace> {
  let (meta, spaces) = root_maps(doc)?;
  let mut budget = LEGACY_ROOT_MAX_INPUT_BYTES;
  let mut facts = WorkspaceFacts {
    complete: !doc.is_incomplete(),
    documents: Vec::new(),
    tags: Vec::new(),
    collections: Vec::new(),
  };
  let mut aliases = BTreeMap::new();
  visit_pages(meta, |page, id, trash| {
    let timestamp = |key| {
      let value = field(page, key)?.as_any()?;
      value.as_i64().or_else(|| {
        value
          .as_f64()
          .filter(|value| value.is_finite())
          .map(|value| value as i64)
      })
    };
    let title = string_field(page, "title").unwrap_or_default();
    let tags = strings(field(page, "tags"));
    charge_output(
      &mut budget,
      std::mem::size_of::<DocumentFacts>()
        + id.len()
        + title.len()
        + tags
          .iter()
          .map(|tag| std::mem::size_of::<String>() + tag.len())
          .sum::<usize>(),
    )?;
    facts.documents.push(DocumentFacts {
      id: id.to_string(),
      title,
      created_at: timestamp("createDate"),
      updated_at: timestamp("updatedDate"),
      tags,
      trash,
      ..DocumentFacts::default()
    });
    if let Some(guid) = page_alias(spaces, workspace_id, id) {
      charge_output(&mut budget, id.len() + guid.len() + 2 * std::mem::size_of::<String>())?;
      aliases.insert(id.to_string(), guid.to_string());
    }
    Ok(())
  })?;

  let mut document_ids_by_tag = BTreeMap::<&str, Vec<&str>>::new();
  for document in &facts.documents {
    let tags = document.tags.iter().map(String::as_str).collect::<BTreeSet<_>>();
    for tag in tags {
      document_ids_by_tag.entry(tag).or_default().push(&document.id);
    }
  }
  let tags = meta
    .and_then(|meta| meta.get("properties"))
    .and_then(|properties| field(properties, "tags"))
    .and_then(|tags| field(tags, "options"))
    .and_then(array_items);
  let mut associations = 0;
  for tag in tags.into_iter().flatten() {
    let Some(id) = string_field(tag, "id") else { continue };
    let document_ids = document_ids_by_tag.get(id.as_str()).map_or(&[][..], Vec::as_slice);
    associations += document_ids.len();
    if associations > 1_000_000 {
      return Err(RuntimeError::CurrentDocLimit);
    }
    let name = string_field(tag, "value").unwrap_or_default();
    charge_output(
      &mut budget,
      std::mem::size_of::<TagFact>()
        + id.len()
        + name.len()
        + document_ids
          .iter()
          .map(|id| std::mem::size_of::<String>() + id.len())
          .sum::<usize>(),
    )?;
    facts.tags.push(TagFact {
      id,
      name,
      document_ids: document_ids.iter().map(|id| (*id).to_string()).collect(),
    });
  }
  let collections = doc
    .map("setting")
    .and_then(|setting| setting.get("collections"))
    .and_then(array_items);
  collect_root_collections(collections.into_iter().flatten(), &mut budget, &mut facts.collections)?;
  Ok(LegacyWorkspace { facts, aliases })
}

fn collect_root_collections<'a>(
  collections: impl Iterator<Item = ReadValue<'a>>,
  budget: &mut usize,
  output: &mut Vec<CollectionFact>,
) -> RuntimeResult<()> {
  for collection in collections {
    let Some(id) = string_field(collection, "id") else {
      continue;
    };
    let name = string_field(collection, "name").unwrap_or_default();
    charge_output(budget, std::mem::size_of::<CollectionFact>() + id.len() + name.len())?;
    let mut fact = CollectionFact {
      id,
      name,
      filters: Vec::new(),
      allow_list: Vec::new(),
    };
    let mut filter_budget = *budget;
    let filters = field(collection, "rules")
      .and_then(|rules| field(rules, "filters"))
      .and_then(array_items);
    for filter in filters.into_iter().flatten() {
      let Some(filter) = collection_filter(filter) else {
        fact.filters = Vec::new();
        filter_budget = *budget;
        break;
      };
      charge_output(
        &mut filter_budget,
        std::mem::size_of::<CollectionFilter>()
          + filter.filter_type.len()
          + filter.key.len()
          + filter.method.len()
          + filter.value.as_ref().map_or(0, String::len),
      )?;
      fact.filters.push(filter);
    }
    *budget = filter_budget;
    for value in field(collection, "allowList")
      .and_then(array_items)
      .into_iter()
      .flatten()
    {
      if let Some(value) = read_value_string(value) {
        charge_output(budget, std::mem::size_of::<String>() + value.len())?;
        fact.allow_list.push(value);
      }
    }
    output.push(fact);
  }
  Ok(())
}

fn collection_filter(filter: ReadValue<'_>) -> Option<CollectionFilter> {
  let value = match field(filter, "value") {
    Some(value) => {
      let value = value.as_any()?;
      if value.is_null() || value.is_undefined() {
        None
      } else {
        Some(value.as_str()?.to_string())
      }
    }
    None => None,
  };
  Some(CollectionFilter {
    filter_type: string_field(filter, "type")?,
    key: string_field(filter, "key")?,
    method: string_field(filter, "method")?,
    value,
  })
}

fn array_items(value: ReadValue<'_>) -> Option<impl Iterator<Item = ReadValue<'_>>> {
  let (array, any) = match value {
    ReadValue::Array(array) => (Some(array), None),
    ReadValue::Any(any) => (None, Some(any.array()?)),
    _ => return None,
  };
  Some(
    array
      .into_iter()
      .flat_map(|array| array.iter())
      .chain(any.into_iter().flatten().map(ReadValue::Any)),
  )
}

pub(super) fn field<'a>(value: ReadValue<'a>, key: &str) -> Option<ReadValue<'a>> {
  match value {
    ReadValue::Map(map) => map.get(key),
    ReadValue::Any(any) => any.get(key).map(ReadValue::Any),
    _ => None,
  }
}

fn string_field(value: ReadValue<'_>, key: &str) -> Option<String> {
  read_value_string(field(value, key)?)
}

fn read_value_string(value: ReadValue<'_>) -> Option<String> {
  match value {
    ReadValue::Any(value) => value.as_str().map(str::to_string),
    ReadValue::Text(text) => Some(text.to_string()),
    _ => None,
  }
}

fn strings(value: Option<ReadValue<'_>>) -> Vec<String> {
  value
    .and_then(array_items)
    .into_iter()
    .flatten()
    .filter_map(read_value_string)
    .collect()
}

#[cfg(test)]
mod tests {
  #[test]
  fn collection_budget_is_charged_before_publishing_entries() -> anyhow::Result<()> {
    let root = y_octo::Doc::with_client(1);
    root.get_or_create_map("setting")?.insert(
      "collections".into(),
      serde_json::from_value::<y_octo::Any>(serde_json::json!([
        {"id":"c", "allowList":["document"], "rules":{"filters":[{"type":"system","key":"favorite","method":"is","value":"true"}]}}
      ]))?,
    )?;
    let root = decode_root(root.encode_update_v1()?)?;
    let items = root.map("setting").unwrap().get("collections").unwrap();
    let fact_bytes = std::mem::size_of::<CollectionFact>() + 1;
    let filter_bytes = std::mem::size_of::<CollectionFilter>() + "systemfavoriteistrue".len();
    for budget in [
      fact_bytes - 1,
      fact_bytes + filter_bytes - 1,
      fact_bytes + filter_bytes + std::mem::size_of::<String>(),
    ] {
      let mut budget = budget;
      let mut output = Vec::new();
      assert!(matches!(
        collect_root_collections(array_items(items).unwrap(), &mut budget, &mut output),
        Err(RuntimeError::CurrentDocLimit)
      ));
      assert!(output.is_empty());
    }
    Ok(())
  }

  use super::*;

  #[test]
  fn readonly_legacy_projection_preserves_workspace_facts_and_aliases() -> anyhow::Result<()> {
    use y_octo::{Any, Doc, DocOptions, Value};

    let doc = Doc::with_client(1);
    let mut meta = doc.get_or_create_map("meta")?;
    let mut pages = doc.create_array()?;
    for (id, trash) in [("active", false), ("trashed", true)] {
      let mut page = doc.create_map()?;
      page.insert("id".into(), id)?;
      page.insert("trash".into(), if trash { Any::True } else { Any::False })?;
      page.insert("title".into(), "readable title")?;
      page.insert("createDate".into(), Any::Integer(100))?;
      page.insert(
        "tags".into(),
        serde_json::from_value::<Any>(serde_json::json!(["tag"]))?,
      )?;
      pages.push(Value::Map(page))?;
    }
    meta.insert("pages".into(), Value::Array(pages))?;
    meta.insert(
      "properties".into(),
      serde_json::from_value::<Any>(serde_json::json!({"tags":{"options":[{"id":"tag","value":"Label"}]}}))?,
    )?;
    doc.get_or_create_map("setting")?.insert(
      "collections".into(),
      serde_json::from_value::<Any>(serde_json::json!([{
        "id":"collection","name":"Favorites","allowList":["active"],
        "rules":{"filters":[{"type":"system","key":"favorite","method":"is","value":"true"}]}
      }]))?,
    )?;
    let stored = DocOptions::new().with_guid("stored".into()).build();
    doc
      .get_or_create_map("spaces")?
      .insert("active".into(), Value::Doc(stored))?;
    let bytes = doc.encode_update_v1()?;
    let legacy = project_legacy_root(&decode_root(bytes.clone())?, "workspace")?;
    assert_eq!(legacy.facts, affine_doc_loader::project_workspace_root_facts(&bytes)?);
    assert_eq!(legacy.active_doc_ids(), BTreeSet::from(["stored".to_string()]));
    Ok(())
  }

  #[test]
  fn root_facts_match_legacy_shapes_and_scalar_coercion() -> anyhow::Result<()> {
    use y_octo::{Any, Doc, Value};

    for (pages, filters, valid) in [
      (
        serde_json::json!([
          {"id":"p1","trash":"false","tags":["tag",32,"tag"]},
          {"id":"p2","trash":0},
          {"id":"p3","trash":42}
        ]),
        serde_json::json!([{"type":"system","key":"favorite","method":"is","value":"true"}, {"type":false}]),
        true,
      ),
      (serde_json::json!([{"id":"p"},{"id":"p"}]), serde_json::json!([]), false),
      (serde_json::json!([{"id":""}]), serde_json::json!([]), false),
      (serde_json::json!([false]), serde_json::json!([]), false),
    ] {
      let doc = Doc::with_client(1);
      let mut meta = doc.get_or_create_map("meta")?;
      meta.insert("pages".into(), serde_json::from_value::<Any>(pages)?)?;
      meta.insert(
        "properties".into(),
        serde_json::from_value::<Any>(serde_json::json!({
          "tags":{"options":[{"id":"tag","value":"First"},{"id":"tag","value":"Second"}]}
        }))?,
      )?;
      doc.get_or_create_map("setting")?.insert(
        "collections".into(),
        serde_json::from_value::<Any>(serde_json::json!([
          {"id":"collection", "allowList":["p1", false], "rules":{"filters":filters}}
        ]))?,
      )?;
      let bytes = doc.encode_update_v1()?;
      let facts = project_legacy_root(&decode_root(bytes.clone())?, "workspace").map(|root| root.facts);
      let original = affine_doc_loader::project_workspace_root_facts(&bytes);
      if valid {
        assert_eq!(facts?, original?);
      } else {
        assert!(facts.is_err() && original.is_err());
      }
    }
    for name in ["meta", "spaces"] {
      let doc = Doc::with_client(1);
      doc.get_or_create_array(name)?.push("not-a-map")?;
      assert!(project_legacy_root(&decode_root(doc.encode_update_v1()?)?, "workspace").is_err());
    }
    let doc = Doc::with_client(1);
    let mut page = doc.create_map()?;
    page.insert("id".into(), "nan")?;
    page.insert("trash".into(), Any::Float64(f64::NAN.into()))?;
    let mut pages = doc.create_array()?;
    pages.push(Value::Map(page))?;
    doc
      .get_or_create_map("meta")?
      .insert("pages".into(), Value::Array(pages))?;
    let facts = project_legacy_root(&decode_root(doc.encode_update_v1()?)?, "workspace")?.facts;
    assert!(!facts.documents[0].trash);
    Ok(())
  }

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a freshly migrated PostgreSQL database"]
  async fn root_quarantine_survives_a_new_pool_until_the_source_revision_changes() -> anyhow::Result<()> {
    use sqlx::postgres::PgPoolOptions;

    let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
    let database_url = std::env::var("DATABASE_URL")?;
    let original = PgPoolOptions::new().max_connections(2).connect(&database_url).await?;
    crate::runtime::migrations::migrate_runtime_tables(&original).await?;
    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&original)
    .await?;
    for (fixture, error_code) in [
      ("decode('ff','hex')", "invalid_binary"),
      ("convert_to(repeat('x', 97 * 1024 * 1024), 'UTF8')", "resource_limit"),
    ] {
      let workspace = format!("quarantine-{}", uuid::Uuid::new_v4());
      sqlx::query("INSERT INTO workspaces(id,created_at) VALUES($1,CURRENT_TIMESTAMP)")
        .bind(&workspace)
        .execute(&original)
        .await?;
      sqlx::query(&format!(
        "INSERT INTO snapshots(workspace_id,guid,updated_at,blob) VALUES($1,$1,to_timestamp(1),{fixture})"
      ))
      .bind(&workspace)
      .execute(&original)
      .await?;
      assert!(matches!(load_legacy_workspace(&original, &workspace).await,
        Err(RuntimeError::SearchSourceInvalid(message)) if message.contains(error_code)
      ));
      let restarted = PgPoolOptions::new().max_connections(2).connect(&database_url).await?;
      assert!(matches!(load_legacy_workspace(&restarted, &workspace).await,
        Err(RuntimeError::SearchSourceInvalid(message)) if message.contains("quarantined") && message.contains(error_code)
      ));
      let quarantine = sqlx::query_as::<_, (String, String)>(
        "SELECT metadata->>'rootRevision', metadata->>'errorCode' FROM storage_reconciliation_checkpoints
         WHERE kind='legacy_root_quarantine' AND scope=$1 AND status='failed'",
      )
      .bind(&workspace)
      .fetch_one(&restarted)
      .await?;
      let mut connection = restarted.acquire().await?;
      assert_eq!(
        quarantine,
        (
          root_revision(&mut connection, &workspace).await?,
          error_code.to_string()
        )
      );
      drop(connection);
      sqlx::query(
        "UPDATE snapshots SET blob=decode('0000','hex'),updated_at=to_timestamp(2) WHERE workspace_id=$1 AND guid=$1",
      )
      .bind(&workspace)
      .execute(&restarted)
      .await?;
      assert!(load_legacy_workspace(&restarted, &workspace).await?.is_some());
      sqlx::query("DELETE FROM storage_reconciliation_checkpoints WHERE scope=$1")
        .bind(&workspace)
        .execute(&restarted)
        .await?;
      sqlx::query("DELETE FROM snapshots WHERE workspace_id=$1")
        .bind(&workspace)
        .execute(&restarted)
        .await?;
      sqlx::query("DELETE FROM workspaces WHERE id=$1")
        .bind(&workspace)
        .execute(&restarted)
        .await?;
      restarted.close().await;
    }
    Ok(())
  }

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a freshly migrated PostgreSQL database"]
  async fn root_quarantine_recovers_after_compaction_with_unchanged_max_timestamp() -> anyhow::Result<()> {
    let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
    let pool = PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
    let workspace = format!("quarantine-compact-{}", uuid::Uuid::new_v4());
    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    sqlx::query(
      "INSERT INTO updates(workspace_id,guid,created_at,blob)
       SELECT $1,$1,to_timestamp(i),decode('0000','hex') FROM generate_series(1,$2::bigint) AS i",
    )
    .bind(&workspace)
    .bind(MAX_SOURCE_UPDATES + 1)
    .execute(&pool)
    .await?;
    assert!(matches!(load_legacy_active_doc_ids(&pool, &workspace).await,
      Err(RuntimeError::SearchSourceInvalid(reason)) if reason.contains("resource_limit")));
    let timestamp: chrono::DateTime<chrono::Utc> =
      sqlx::query_scalar("SELECT max(created_at) FROM updates WHERE workspace_id=$1")
        .bind(&workspace)
        .fetch_one(&pool)
        .await?;
    assert!(matches!(load_legacy_active_doc_ids(&pool, &workspace).await,
      Err(RuntimeError::SearchSourceInvalid(reason)) if reason.contains("quarantined")));
    assert_eq!(
      super::super::compact_doc(
        pool.clone(),
        &workspace,
        &workspace,
        MAX_SOURCE_UPDATES + 1,
        0,
        0,
        false
      )
      .await?,
      Some((MAX_SOURCE_UPDATES + 1, false))
    );
    let after: chrono::DateTime<chrono::Utc> =
      sqlx::query_scalar("SELECT updated_at FROM snapshots WHERE workspace_id=$1 AND guid=$1")
        .bind(&workspace)
        .fetch_one(&pool)
        .await?;
    assert_eq!(timestamp, after);
    assert!(
      load_legacy_active_doc_ids(&pool, &workspace)
        .await?
        .unwrap()
        .0
        .is_empty()
    );
    sqlx::query("DELETE FROM doc_blob_ref_projections WHERE workspace_id=$1")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    sqlx::query("DELETE FROM runtime_doc_creators WHERE workspace_id=$1")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    sqlx::query("DELETE FROM snapshots WHERE workspace_id=$1")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    sqlx::query("DELETE FROM storage_reconciliation_checkpoints WHERE scope=$1")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    Ok(())
  }
}
