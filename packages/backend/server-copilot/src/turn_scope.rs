//! Compiles the retrieval scope snapshot of a new user turn from the
//! submission `scopeSelectors`, `focusSelectors`, and `preferredSourceIds`
//! params and the session focus.

use std::collections::{BTreeMap, BTreeSet};

use affine_core::access_control::{
  ReservedDocumentClassification, UserdataTable, classify_reserved_document, is_ordinary_workspace_doc,
  userdata_document_id,
};
use affine_doc_loader::{
  DocumentFacts, WorkspaceFacts, apply_favorites, apply_workspace_db, evaluate_collection, project_orm_records,
  project_workspace_root_facts,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Map, Value, json};
use server_domain::acl::load_workspace_docs_access_in;
use server_spi::CopilotScopeMode;
use sqlx::{Postgres, Row, Transaction};

use super::{CompatSubmission, CopilotRuntime, SessionLookup};
use server_types::DomainError;

const SELECTOR_LIMIT: usize = 100;
const REQUIRED_DOCUMENT_LIMIT: usize = 64;
const SCOPE_PARAM_KEYS: [&str; 3] = ["scopeSelectors", "focusSelectors", "preferredSourceIds"];

#[derive(Clone, Debug, PartialEq, Serialize)]
struct ScopeSelector {
  kind: String,
  id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  name: Option<String>,
  source: String,
}

pub struct TurnScope {
  pub params: Value,
  pub focus: Value,
  pub snapshot: Value,
}

fn invalid(code: &str) -> DomainError {
  DomainError::Validation(code.to_owned())
}

fn trimmed_id(value: &Value) -> Option<String> {
  let id = value.as_str()?.trim();
  (!id.is_empty()).then(|| id.to_owned())
}

/// Reads a selector object with no unknown keys and an optional string `name`.
/// The client form has no `source` key. The stored form must have one.
fn object_selector(value: &Value, stored: bool) -> Option<ScopeSelector> {
  let object = value.as_object()?;
  if object
    .keys()
    .any(|key| !matches!((key.as_str(), stored), ("kind" | "id" | "name", _) | ("source", true)))
  {
    return None;
  }
  let name = match object.get("name") {
    None => None,
    Some(Value::String(name)) => Some(name.clone()),
    Some(_) => return None,
  };
  let source = if stored {
    object.get("source")?.as_str()?.to_owned()
  } else {
    String::new()
  };
  Some(ScopeSelector {
    kind: object.get("kind")?.as_str()?.to_owned(),
    id: trimmed_id(object.get("id")?)?,
    name,
    source,
  })
}

fn client_selectors(value: Option<&Value>, source: &str) -> Result<Vec<ScopeSelector>, DomainError> {
  let Some(value) = value else {
    return Ok(Vec::new());
  };
  let items = value
    .as_array()
    .filter(|items| items.len() <= SELECTOR_LIMIT)
    .ok_or_else(|| invalid("scope_selector_invalid"))?;
  items
    .iter()
    .map(|item| {
      object_selector(item, false)
        .filter(|selector| matches!(selector.kind.as_str(), "document" | "tag" | "collection" | "favorite"))
        .map(|selector| ScopeSelector {
          source: source.to_owned(),
          ..selector
        })
        .ok_or_else(|| invalid("scope_selector_invalid"))
    })
    .collect()
}

fn session_focus(value: Option<&Value>) -> Vec<ScopeSelector> {
  value
    .and_then(Value::as_object)
    .filter(|object| object.len() == 1)
    .and_then(|object| object.get("selectors")?.as_array())
    .filter(|items| items.len() <= SELECTOR_LIMIT)
    .and_then(|items| {
      items
        .iter()
        .map(|item| {
          object_selector(item, true).filter(|selector| {
            matches!(
              selector.kind.as_str(),
              "document" | "tag" | "collection" | "favorite" | "artifact"
            ) && matches!(selector.source.as_str(), "draft" | "focus" | "message")
          })
        })
        .collect::<Option<Vec<_>>>()
    })
    .unwrap_or_default()
}

fn preferred_source_ids(value: Option<&Value>) -> Result<Vec<String>, DomainError> {
  let Some(value) = value else {
    return Ok(Vec::new());
  };
  value
    .as_array()
    .filter(|items| items.len() <= SELECTOR_LIMIT)
    .and_then(|items| items.iter().map(trimmed_id).collect::<Option<Vec<_>>>())
    .ok_or_else(|| invalid("scope_selector_invalid"))
}

fn strip_nul(value: Value) -> Value {
  match value {
    Value::String(text) => Value::String(text.replace('\0', "")),
    Value::Array(items) => Value::Array(items.into_iter().map(strip_nul).collect()),
    Value::Object(object) => Value::Object(object.into_iter().map(|(key, value)| (key, strip_nul(value))).collect()),
    other => other,
  }
}

fn merge_selectors(groups: [Vec<ScopeSelector>; 2]) -> Vec<ScopeSelector> {
  let mut merged: Vec<ScopeSelector> = Vec::new();
  for selector in groups.into_iter().flatten() {
    match merged
      .iter_mut()
      .find(|existing| existing.kind == selector.kind && existing.id == selector.id)
    {
      Some(existing) => *existing = selector,
      None => merged.push(selector),
    }
  }
  merged
}

fn non_empty_array(value: Option<&Value>) -> bool {
  value.and_then(Value::as_array).is_some_and(|items| !items.is_empty())
}

fn snapshot(
  now: DateTime<Utc>,
  mode: &str,
  selectors: &[ScopeSelector],
  required_doc_ids: Vec<String>,
  preferred_source_ids: Vec<String>,
) -> Value {
  json!({
    "version": 1,
    "resolvedAt": now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
    "selectors": selectors,
    "requiredDocIds": required_doc_ids,
    "requiredArtifactIds": [],
    "preferredSourceIds": preferred_source_ids,
    "retrieval": {
      "mode": mode,
      "requiredDocIds": required_doc_ids,
      "requiredArtifactIds": [],
      "preferredSourceIds": preferred_source_ids,
    },
  })
}

fn validate_selectors(workspace_id: &str, selectors: &[ScopeSelector]) -> Result<(), DomainError> {
  if selectors.len() > SELECTOR_LIMIT {
    return Err(invalid("scope_selector_limit_exceeded"));
  }
  if selectors.iter().any(|selector| {
    !matches!(
      classify_reserved_document(workspace_id, &selector.id),
      ReservedDocumentClassification::Ordinary
    )
  }) {
    return Err(invalid("scope_selector_invalid"));
  }
  Ok(())
}

async fn load_current_doc_in(
  tx: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  doc_id: &str,
) -> Result<Option<y_octo::JwstCodecResult<Vec<u8>>>, DomainError> {
  let blobs: Vec<Vec<u8>> = sqlx::query_scalar(
    "SELECT blob FROM (SELECT blob, updated_at AS timestamp, true AS snapshot FROM snapshots \
     WHERE workspace_id = $1 AND guid = $2 UNION ALL SELECT blob, created_at AS timestamp, false AS snapshot \
     FROM updates WHERE workspace_id = $1 AND guid = $2) parts ORDER BY snapshot DESC, timestamp ASC",
  )
  .bind(workspace_id)
  .bind(doc_id)
  .fetch_all(&mut **tx)
  .await
  .map_err(|err| DomainError::Internal(format!("load scope document parts: {err}")))?;
  Ok(match blobs.len() {
    0 => None,
    1 => blobs.into_iter().next().map(Ok),
    _ => Some(y_octo::merge_updates_v1(blobs).and_then(|update| update.encode_v1())),
  })
}

async fn load_orm_records_in(
  tx: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  doc_id: &str,
) -> Result<Vec<Value>, DomainError> {
  let Some(blob) = load_current_doc_in(tx, workspace_id, doc_id).await? else {
    return Ok(Vec::new());
  };
  let blob = blob.map_err(|err| DomainError::Internal(format!("merge scope records: {err}")))?;
  project_orm_records(&blob).map_err(|err| DomainError::Internal(format!("scope records projection failed: {err}")))
}

impl CopilotRuntime {
  /// Resolves the scope of a new user turn and returns the turn params
  /// without the scope keys, the session focus to keep, and the snapshot.
  pub async fn compile_turn_scope_in_tx(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    lookup: &SessionLookup,
    sub: &CompatSubmission,
  ) -> Result<TurnScope, DomainError> {
    let stored_focus: Option<Value> = sqlx::query_scalar(
      "SELECT focus FROM ai_sessions_metadata WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(&sub.session_id)
    .bind(&sub.user_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("lock session focus: {err}")))?
    .ok_or_else(|| DomainError::NotFound("copilot_session_not_found".to_owned()))?;
    let mut metadata = match sub.params.clone() {
      Some(Value::Object(metadata)) => metadata,
      _ => Map::new(),
    };
    let mut raw = Map::new();
    for key in SCOPE_PARAM_KEYS {
      if let Some(value) = metadata.remove(key) {
        raw.insert(key.to_owned(), value);
      }
    }
    metadata.remove("docs");
    let params = strip_nul(Value::Object(metadata));
    let focus = match raw.get("focusSelectors") {
      Some(value) => client_selectors(Some(value), "focus")?,
      None => session_focus(stored_focus.as_ref()),
    };
    let now = Utc::now();
    let focus_value = json!({ "selectors": focus });

    if lookup.scope_mode == CopilotScopeMode::Personal {
      if !sub.attachments.is_empty()
        || !focus.is_empty()
        || non_empty_array(raw.get("scopeSelectors"))
        || non_empty_array(raw.get("preferredSourceIds"))
      {
        return Err(invalid(
          "bad_request:Local workspaces don't support attachments or references.",
        ));
      }
      return Ok(TurnScope {
        params,
        focus: focus_value,
        snapshot: snapshot(now, "required", &[], Vec::new(), Vec::new()),
      });
    }

    let selectors = merge_selectors([focus, client_selectors(raw.get("scopeSelectors"), "draft")?]);
    let preferred = preferred_source_ids(raw.get("preferredSourceIds"))?;
    validate_selectors(&lookup.workspace_id, &selectors)?;
    let snapshot = if selectors.is_empty() {
      snapshot(now, "workspace", &selectors, Vec::new(), preferred)
    } else {
      let required = self
        .resolve_required_docs_in(tx, &lookup.workspace_id, &sub.user_id, &selectors, now)
        .await?;
      snapshot(now, "required", &selectors, required, preferred)
    };
    Ok(TurnScope {
      params,
      focus: focus_value,
      snapshot: strip_nul(snapshot),
    })
  }

  async fn resolve_required_docs_in(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    user_id: &str,
    selectors: &[ScopeSelector],
    now: DateTime<Utc>,
  ) -> Result<Vec<String>, DomainError> {
    let has_kind = |kind: &str| selectors.iter().any(|selector| selector.kind == kind);
    let collection = has_kind("collection");
    let favorite = collection || has_kind("favorite");
    let metadata = collection || has_kind("tag");

    let doc_filter = (!metadata && !favorite).then(|| {
      selectors
        .iter()
        .filter(|selector| selector.kind == "document")
        .map(|selector| selector.id.clone())
        .collect::<Vec<_>>()
    });
    let states: Vec<(String, Option<String>)> = sqlx::query_as(
      "SELECT source.doc_id, page.lifecycle_state::text FROM (SELECT DISTINCT guid AS doc_id FROM \
       (SELECT guid FROM snapshots WHERE workspace_id = $1 AND ($2::text[] IS NULL OR guid = ANY($2)) UNION ALL \
       SELECT guid FROM updates WHERE workspace_id = $1 AND ($2::text[] IS NULL OR guid = ANY($2))) records) source \
       LEFT JOIN workspace_pages page ON page.workspace_id = $1 AND page.page_id = source.doc_id \
       WHERE page.lifecycle_state IS DISTINCT FROM 'deleted' ORDER BY source.doc_id",
    )
    .bind(workspace_id)
    .bind(doc_filter)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("load scope document states: {err}")))?;

    let mut facts = WorkspaceFacts {
      complete: false,
      documents: Vec::new(),
      tags: Vec::new(),
      collections: Vec::new(),
    };
    if metadata
      && let Some(Ok(root)) = load_current_doc_in(tx, workspace_id, workspace_id).await?
      && let Ok(projected) = project_workspace_root_facts(&root)
    {
      facts = projected;
    }
    let mut root_documents = facts
      .documents
      .into_iter()
      .map(|doc| (doc.id.clone(), doc))
      .collect::<BTreeMap<_, _>>();
    let mut documents = states
      .into_iter()
      .filter(|(doc_id, _)| is_ordinary_workspace_doc(workspace_id, doc_id))
      .map(|(doc_id, lifecycle)| {
        let mut doc = root_documents.remove(&doc_id).unwrap_or_else(|| DocumentFacts {
          id: doc_id,
          ..Default::default()
        });
        doc.trash = lifecycle.as_deref() == Some("trashed");
        doc
      })
      .collect::<Vec<_>>();

    if collection {
      let records = load_orm_records_in(tx, workspace_id, &format!("db${workspace_id}$docProperties")).await?;
      apply_workspace_db(&mut documents, &records);
      self.enrich_product_facts_in(tx, workspace_id, &mut documents).await?;
    }
    if favorite {
      let favorite_id = userdata_document_id(user_id, workspace_id, UserdataTable::Favorite)
        .map_err(|_| invalid("userdata_subject_denied"))?;
      let records = load_orm_records_in(tx, workspace_id, &favorite_id).await?;
      apply_favorites(&mut documents, &records);
    }

    let doc_ids = documents.iter().map(|doc| doc.id.clone()).collect::<Vec<_>>();
    let quota_gate = self.quota_gate_arc();
    let access =
      load_workspace_docs_access_in(tx, quota_gate.as_ref(), workspace_id, Some(user_id), &doc_ids, now).await?;
    let readable = doc_ids
      .into_iter()
      .filter(|id| {
        access
          .docs
          .get(id)
          .is_some_and(|entry| !entry.deleted && entry.permissions.doc_read)
      })
      .collect::<BTreeSet<_>>();
    let active = documents
      .iter()
      .filter(|doc| !doc.trash && readable.contains(&doc.id))
      .map(|doc| doc.id.clone())
      .collect::<BTreeSet<_>>();

    let mut required = BTreeSet::new();
    for selector in selectors {
      match selector.kind.as_str() {
        "document" => {
          if readable.contains(&selector.id) {
            required.insert(selector.id.clone());
          }
        }
        "tag" => {
          let tag = facts
            .tags
            .iter()
            .find(|tag| tag.id == selector.id)
            .ok_or_else(|| invalid("scope_selector_not_found"))?;
          required.extend(tag.document_ids.iter().filter(|id| active.contains(*id)).cloned());
        }
        "collection" => {
          let collection = facts
            .collections
            .iter()
            .find(|collection| collection.id == selector.id)
            .ok_or_else(|| invalid("scope_selector_not_found"))?;
          let resolved = evaluate_collection(collection, &documents, now)
            .map_err(|err| invalid(&format!("scope_selector_unsupported: {err}")))?;
          required.extend(resolved.into_iter().filter(|id| active.contains(id)));
        }
        "favorite" => required.extend(
          documents
            .iter()
            .filter(|doc| doc.favorite && active.contains(&doc.id))
            .map(|doc| doc.id.clone()),
        ),
        _ => return Err(invalid("scope_selector_unsupported")),
      }
    }
    if required.len() > REQUIRED_DOCUMENT_LIMIT {
      return Err(invalid("copilot_selected_sources_limit_exceeded"));
    }
    Ok(required.into_iter().collect())
  }

  async fn enrich_product_facts_in(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    documents: &mut [DocumentFacts],
  ) -> Result<(), DomainError> {
    let rows = sqlx::query(
      "SELECT page.page_id, page.title, policy.visibility FROM workspace_pages page \
       LEFT JOIN doc_access_policies policy ON policy.workspace_id = page.workspace_id AND policy.doc_id = page.page_id \
       WHERE page.workspace_id = $1",
    )
    .bind(workspace_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("load scope product facts: {err}")))?;
    for row in rows {
      let id: String = row.get("page_id");
      if let Some(document) = documents.iter_mut().find(|document| document.id == id) {
        if let Some(title) = row.get::<Option<String>, _>("title") {
          document.title = title;
        }
        document.shared = row.get::<Option<String>, _>("visibility").as_deref() == Some("public");
      }
    }
    Ok(())
  }
}
