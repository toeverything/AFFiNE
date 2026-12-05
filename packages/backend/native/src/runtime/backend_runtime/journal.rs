use std::collections::{BTreeMap, BTreeSet};

use affine_core::access_control::DocAction;
use chrono::NaiveDate;
use napi::Result;
use y_octo::ReadDoc;

use super::{
  BackendRuntime, RuntimeError, is_ordinary_workspace_doc, load_current_doc_in, load_doc_states_in,
  load_legacy_workspace_in, permission::PermissionAuthorizer, workspace_lifecycle_active_in,
};

#[napi_derive::napi(object)]
pub struct JournalEntry {
  pub doc_id: String,
  pub journal_date: String,
}

fn valid_date(date: &str) -> bool {
  date.len() == 10 && NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok_and(|d| d.to_string() == date)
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
    let properties_id = format!("db${workspace_id}$docProperties");
    let Some(properties) = load_current_doc_in(&mut tx, &workspace_id, &properties_id).await? else {
      return Ok(Vec::new());
    };
    let properties = ReadDoc::from_update_v1(properties.blob)
      .map_err(|e| RuntimeError::invalid_state(format!("workspace properties projection failed: {e}")))?;
    let legacy = if workspace_lifecycle_active_in(&mut tx).await? {
      None
    } else {
      Some(load_legacy_workspace_in(&mut tx, &workspace_id).await?)
    };
    let scope = doc_ids.map(BTreeSet::from_iter);
    let mut candidates = BTreeMap::new();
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
      let Some(journal_date) = record.get("journal").and_then(|v| v.as_any()).and_then(|v| v.as_str()) else {
        continue;
      };
      let id = legacy
        .as_ref()
        .and_then(|workspace| workspace.aliases.get(id))
        .map_or(id, String::as_str);
      if !is_ordinary_workspace_doc(&workspace_id, id) || scope.as_ref().is_some_and(|ids| !ids.contains(id)) {
        continue;
      }
      if valid_date(journal_date) && date.as_deref().is_none_or(|value| value == journal_date) {
        candidates.insert(id.to_string(), journal_date.to_string());
      }
    }
    let ignored = sqlx::query_scalar::<_, String>("SELECT doc_id FROM ai_workspace_ignored_docs WHERE workspace_id=$1")
      .bind(&workspace_id)
      .fetch_all(&mut *tx)
      .await
      .map_err(|e| RuntimeError::database("load ignored journal documents", e))?;
    for id in ignored {
      candidates.remove(&id);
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
