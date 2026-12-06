use std::collections::{BTreeMap, BTreeSet};

use affine_core::access_control::DocAction;
use chrono::NaiveDate;
use napi::Result;
use y_octo::{Any, Doc, ReadDoc, Value};

use super::{
  BackendRuntime, RuntimeError, is_ordinary_workspace_doc,
  legacy_workspace::{load_workspace_root_in, project_legacy_workspace, workspace_spaces},
  load_current_doc_in, load_doc_states_in,
  permission::PermissionAuthorizer,
  workspace_lifecycle_active_in,
};

#[napi_derive::napi(object)]
pub struct JournalEntry {
  pub doc_id: String,
  pub journal_date: String,
}

fn valid_date(date: &str) -> bool {
  date.len() == 10 && NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok_and(|d| d.to_string() == date)
}

fn legacy_journal_date(page: Value) -> Option<String> {
  let mut field = page;
  for key in ["system", "journal", "value"] {
    field = match field {
      Value::Map(map) => map.get(key)?,
      Value::Any(Any::Object(mut object)) => Value::Any(object.remove(key)?),
      _ => return None,
    };
  }
  match field {
    Value::Any(Any::String(date)) => Some(date),
    _ => None,
  }
}

fn legacy_dates(root: &Doc) -> BTreeMap<String, String> {
  let Some(Value::Map(pages)) = root
    .get_map("affine:workspace-properties")
    .ok()
    .and_then(|map| map.get("pageProperties"))
  else {
    return BTreeMap::new();
  };
  pages
    .iter()
    .filter_map(|(id, page)| Some((id, legacy_journal_date(page)?)))
    .collect()
}

fn merge_dates(dates: &mut BTreeMap<String, String>, properties: &ReadDoc) {
  for id in properties.root_names() {
    let Some(record) = properties.map(id) else { continue };
    if record
      .get("$$DELETED")
      .and_then(|v| v.as_any())
      .and_then(|v| v.as_bool())
      == Some(true)
    {
      continue;
    }
    // Match DocPropertiesStore: null falls back, but an empty string clears the legacy date.
    let Some(value) = record.get("journal") else { continue };
    if value.as_any().is_some_and(|v| v.is_null() || v.is_undefined()) {
      continue;
    }
    if let Some(date) = value.as_any().and_then(|v| v.as_str()) {
      dates.insert(id.to_string(), date.to_string());
    } else {
      dates.remove(id);
    }
  }
}

#[napi_derive::napi]
impl BackendRuntime {
  #[napi]
  pub async fn search_journals(
    &self,
    workspace_id: String,
    user_id: String,
    limit: u32,
    date: Option<String>,
    doc_ids: Option<Vec<String>>,
  ) -> Result<Vec<JournalEntry>> {
    if !(1..=20).contains(&limit) || date.as_deref().is_some_and(|date| !valid_date(date)) {
      return Err(napi::Error::from_reason("Invalid journal search date or limit"));
    }
    let pool = self.pool().await?;
    let mut tx = pool
      .begin()
      .await
      .map_err(|e| RuntimeError::database("begin journal lookup", e))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
      .execute(&mut *tx)
      .await
      .map_err(|e| RuntimeError::database("configure journal lookup", e))?;
    let ignored: BTreeSet<_> =
      sqlx::query_scalar::<_, String>("SELECT doc_id FROM ai_workspace_ignored_docs WHERE workspace_id=$1")
        .bind(&workspace_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| RuntimeError::database("load ignored journal documents", e))?
        .into_iter()
        .collect();
    let lifecycle_active = workspace_lifecycle_active_in(&mut tx).await?;
    let properties_id = format!("db${workspace_id}$docProperties");
    let properties = load_current_doc_in(&mut tx, &workspace_id, &properties_id).await?;
    let (legacy, dates) = {
      let (root, revision) = load_workspace_root_in(&mut tx, &workspace_id).await?;
      let mut dates = legacy_dates(&root);
      if let Some(properties) = properties {
        let properties = ReadDoc::from_update_v1(properties.blob)
          .map_err(|e| RuntimeError::invalid_state(format!("workspace properties projection failed: {e}")))?;
        merge_dates(&mut dates, &properties);
      }
      let legacy = if lifecycle_active {
        // Migration switches reads to logical IDs, but exclusions can still contain storage GUIDs.
        if !ignored.is_empty()
          && let Some(spaces) = workspace_spaces(&root)?
        {
          dates.retain(|id, _| !matches!(spaces.get(id), Some(Value::Doc(doc)) if ignored.contains(doc.guid())));
        }
        None
      } else {
        Some(project_legacy_workspace(&root, &workspace_id, revision)?)
      };
      (legacy, dates)
    };
    let scope = doc_ids.map(BTreeSet::from_iter);
    let mut candidates = BTreeMap::new();
    for (id, journal_date) in dates {
      let id = legacy
        .as_ref()
        .and_then(|workspace| workspace.aliases.get(&id))
        .unwrap_or(&id);
      if !is_ordinary_workspace_doc(&workspace_id, id) || scope.as_ref().is_some_and(|ids| !ids.contains(id)) {
        continue;
      }
      if valid_date(&journal_date) && date.as_ref().is_none_or(|value| value == &journal_date) {
        candidates.insert(id.clone(), journal_date);
      }
    }
    for id in ignored {
      candidates.remove(&id);
      if let Some(storage_id) = legacy.as_ref().and_then(|workspace| workspace.aliases.get(&id)) {
        candidates.remove(storage_id);
      }
    }
    let ids = candidates.keys().cloned().collect::<Vec<_>>();
    let active = if let Some(legacy) = legacy {
      let active = legacy.active_doc_ids();
      ids.into_iter().filter(|id| active.contains(id)).collect()
    } else {
      load_doc_states_in(&mut tx, &workspace_id, &ids)
        .await?
        .into_iter()
        .filter(|doc| doc.lifecycle.is_none())
        .map(|doc| doc.doc_id)
        .collect::<Vec<_>>()
    };
    if active.is_empty() {
      return Ok(Vec::new());
    }
    let authorizer =
      PermissionAuthorizer::with_telemetry(pool, self.config()?.deployment, self.permission_telemetry.clone());
    let decisions = authorizer
      .authorize_doc_action_batch_in(&mut tx, &workspace_id, Some(&user_id), &active, DocAction::Read)
      .await?;
    let mut entries: Vec<_> = candidates
      .into_iter()
      .filter(|(id, _)| decisions.get(id).is_some_and(|decision| decision.allowed))
      .map(|(doc_id, journal_date)| JournalEntry { doc_id, journal_date })
      .collect();
    entries.sort_by(|a, b| {
      b.journal_date
        .cmp(&a.journal_date)
        .then_with(|| a.doc_id.cmp(&b.doc_id))
    });
    entries.truncate(limit as usize);
    tx.commit()
      .await
      .map_err(|e| RuntimeError::database("finish journal lookup", e))?;
    Ok(entries)
  }
}
