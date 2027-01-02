use std::collections::{BTreeMap, BTreeSet};

use affine_core::access_control::DocAction;
use chrono::NaiveDate;
use napi::Result;
use y_octo::{ReadDoc, ReadValue};

use super::{
  BackendRuntime, RuntimeError, is_ordinary_workspace_doc,
  legacy_workspace::{QuarantineMode, field, load_root, project_legacy_root, root_maps, root_revision},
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

fn legacy_dates(root: &ReadDoc) -> BTreeMap<String, String> {
  let Some(ReadValue::Map(pages)) = root
    .map("affine:workspace-properties")
    .and_then(|map| map.get("pageProperties"))
  else {
    return BTreeMap::new();
  };
  pages
    .iter()
    .filter_map(|(id, page)| {
      let value = ["system", "journal", "value"].into_iter().try_fold(page, field)?;
      let date = value.as_any()?.as_str()?;
      valid_date(date).then(|| (id.to_owned(), date.to_owned()))
    })
    .collect()
}

fn current_dates(properties: &ReadDoc) -> BTreeMap<String, String> {
  let mut dates = BTreeMap::new();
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
    let date = value.as_any().and_then(|v| v.as_str()).unwrap_or_default();
    dates.insert(id.to_owned(), date.to_owned());
  }
  dates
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
    // The bounded root loader uses its own snapshot. Verify the revision and
    // lifecycle again before using its aliases for permission and AI checks.
    let migrated = {
      let mut conn = pool
        .acquire()
        .await
        .map_err(|e| RuntimeError::database("acquire journal lookup", e))?;
      workspace_lifecycle_active_in(&mut conn).await?
    };
    let root = load_root(
      &pool,
      &workspace_id,
      true,
      QuarantineMode::Full,
      move |doc, workspace_id| {
        let mut aliases = BTreeMap::new();
        let legacy = if migrated {
          if let Some(spaces) = root_maps(doc)?.1 {
            for (id, value) in spaces.iter() {
              if let ReadValue::Doc { guid, .. } = value {
                aliases.insert(id.to_owned(), guid.to_owned());
              }
            }
          }
          None
        } else {
          Some(project_legacy_root(doc, workspace_id)?)
        };
        Ok((legacy, legacy_dates(doc), aliases))
      },
    )
    .await;
    let mut tx = pool
      .begin()
      .await
      .map_err(|e| RuntimeError::database("begin journal lookup", e))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
      .execute(&mut *tx)
      .await
      .map_err(|e| RuntimeError::database("configure journal lookup", e))?;
    let mut ignored: BTreeSet<_> =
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
      if migrated != lifecycle_active {
        return Err(RuntimeError::invalid_state("workspace_lifecycle_status_changed").into());
      }
      let (legacy, mut dates, aliases) = match root {
        Ok(Some((data, revision))) if root_revision(&mut tx, &workspace_id).await? == revision.layout_revision => data,
        Ok(_) => return Err(RuntimeError::invalid_state("workspace_root_changed").into()),
        // Migrated workspaces can use current properties alone unless exclusions need the alias map.
        Err(RuntimeError::SearchSourceInvalid(_)) if lifecycle_active && ignored.is_empty() => {
          (None, BTreeMap::new(), BTreeMap::new())
        }
        Err(error) => return Err(error.into()),
      };
      let mut current = if let Some(properties) = properties {
        let properties = ReadDoc::from_update_v1(properties.blob)
          .map_err(|e| RuntimeError::invalid_state(format!("workspace properties projection failed: {e}")))?;
        current_dates(&properties)
      } else {
        BTreeMap::new()
      };
      // Before migration, both sources use the storage GUID for authorization.
      // After migration, keep each current record's ID and suppress its old alias.
      if let Some(workspace) = &legacy {
        let canonicalize = |(id, date): (String, String)| (workspace.aliases.get(&id).cloned().unwrap_or(id), date);
        dates = dates.into_iter().map(canonicalize).collect();
        current = current.into_iter().map(canonicalize).collect();
      } else {
        for (id, guid) in aliases {
          if current.contains_key(&guid) {
            dates.remove(&id);
          }
          if current.contains_key(&id) {
            dates.remove(&guid);
          }
          if ignored.contains(&guid) || ignored.contains(&id) {
            ignored.insert(id);
            ignored.insert(guid);
          }
        }
      }
      dates.extend(current);
      (legacy, dates)
    };
    let scope = doc_ids.map(BTreeSet::from_iter);
    let mut candidates = dates;
    candidates.retain(|id, journal_date| {
      is_ordinary_workspace_doc(&workspace_id, id)
        && scope.as_ref().is_none_or(|ids| ids.contains(id))
        && valid_date(journal_date)
        && date.as_ref().is_none_or(|value| value == journal_date)
    });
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
