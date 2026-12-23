use std::collections::{BTreeMap, BTreeSet};

use affine_doc_loader::{WorkspaceFacts, project_workspace_root_facts_doc};
use sqlx::PgConnection;
use y_octo::{Doc, Map, Value};

use super::{RuntimeError, RuntimeResult, is_ordinary_workspace_doc, load_current_doc_in};

pub(in crate::runtime) struct LegacyWorkspace {
  pub(in crate::runtime) facts: WorkspaceFacts,
  pub(in crate::runtime) aliases: BTreeMap<String, String>,
  pub(in crate::runtime) revision: String,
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

pub(in crate::runtime) async fn load_legacy_workspace_in(
  connection: &mut PgConnection,
  workspace_id: &str,
) -> RuntimeResult<LegacyWorkspace> {
  let (doc, revision) = load_workspace_root_in(connection, workspace_id).await?;
  project_legacy_workspace(&doc, workspace_id, revision)
}

pub(super) async fn load_workspace_root_in(
  connection: &mut PgConnection,
  workspace_id: &str,
) -> RuntimeResult<(Doc, String)> {
  let root = load_current_doc_in(connection, workspace_id, workspace_id)
    .await
    .map_err(|error| match error {
      RuntimeError::InvalidState(message) => {
        RuntimeError::SearchSourceInvalid(format!("legacy workspace root merge failed: {message}"))
      }
      other => other,
    })?;
  Ok(match root {
    Some(root) => {
      let mut doc = Doc::new();
      doc
        .apply_update_from_binary_v1(&root.blob)
        .map_err(|error| RuntimeError::SearchSourceInvalid(format!("legacy workspace root decode failed: {error}")))?;
      (doc, root.updated_at.timestamp_millis().to_string())
    }
    None => (Doc::new(), "0".to_string()),
  })
}

pub(super) fn workspace_spaces(doc: &Doc) -> RuntimeResult<Option<Map>> {
  if !doc.keys().iter().any(|key| key == "spaces") {
    return Ok(None);
  }
  doc
    .get_map("spaces")
    .map(Some)
    .map_err(|error| RuntimeError::SearchSourceInvalid(format!("legacy workspace spaces projection failed: {error}")))
}

pub(super) fn project_legacy_workspace(
  doc: &Doc,
  workspace_id: &str,
  revision: String,
) -> RuntimeResult<LegacyWorkspace> {
  let facts = project_workspace_root_facts_doc(doc)
    .map_err(|error| RuntimeError::SearchSourceInvalid(format!("legacy workspace root projection failed: {error}")))?;
  let mut aliases = BTreeMap::new();
  if let Some(spaces) = workspace_spaces(doc)? {
    for document in &facts.documents {
      if let Some(Value::Doc(subdoc)) = spaces.get(&document.id) {
        let guid = subdoc.guid();
        if is_ordinary_workspace_doc(workspace_id, guid) {
          aliases.insert(document.id.clone(), guid.to_string());
        }
      }
    }
  }
  Ok(LegacyWorkspace {
    facts,
    aliases,
    revision,
  })
}
