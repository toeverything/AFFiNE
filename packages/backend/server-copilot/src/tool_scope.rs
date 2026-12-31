//! Resolves per-turn Copilot tool allowlists and document retrieval scopes
//! from prompt metadata, persisted `scope_snapshot`, request `params`, and
//! query `toolsConfig`.

use std::collections::BTreeMap;

use serde_json::Value;
use server_db::WorkloadTier;
use server_spi::CopilotScopeMode;

use super::CopilotRuntime;
use server_types::DomainError;

pub struct SessionLookup {
  pub workspace_id: String,
  pub doc_id: Option<String>,
  pub prompt_name: String,
  pub is_legacy_action: bool,
  pub scope_mode: CopilotScopeMode,
}

impl CopilotRuntime {
  pub(super) async fn lookup_stream_session(
    &self,
    user_id: &str,
    session_id: &str,
  ) -> Result<SessionLookup, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin stream session lookup: {err}")))?;
    let row: Option<(String, Option<String>, String, Option<String>)> = sqlx::query_as(
      "SELECT workspace_id, doc_id, prompt_name, prompt_action \
       FROM ai_sessions_metadata WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL",
    )
    .bind(session_id)
    .bind(user_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load stream session: {err}")))?;
    let Some((workspace_id, doc_id, prompt_name, prompt_action)) = row else {
      return Err(DomainError::NotFound("copilot_session_not_found".to_owned()));
    };
    let action = if doc_id.is_some() {
      Some("Doc.Update")
    } else {
      Some("Workspace.Copilot")
    };
    let scope_mode = self
      .validate_session_resource_in_tx(
        tiered.tx_mut(),
        user_id,
        &workspace_id,
        doc_id.as_deref(),
        action,
        &[session_id.to_owned()],
      )
      .await?;
    let _ = tiered.rollback().await;
    Ok(SessionLookup {
      workspace_id,
      doc_id,
      prompt_name,
      is_legacy_action: prompt_action.as_deref().is_some_and(|a| !a.is_empty()),
      scope_mode,
    })
  }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ResolvedToolScope {
  pub scoped_doc_ids: Option<Vec<String>>,
  pub retrieval_mode: String,
  pub required_artifact_ids: Vec<String>,
  pub enabled_tools: Vec<String>,
}

pub(super) fn normalize_tool_name(raw: &str) -> Option<&'static str> {
  match raw.trim() {
    "doc_read" | "docRead" => Some("doc_read"),
    "doc_search" | "docSearch" => Some("doc_search"),
    "doc_compose" | "docCompose" => Some("doc_compose"),
    "code_artifact" | "codeArtifact" => Some("code_artifact"),
    "artifact_read" | "artifactRead" => Some("artifact_read"),
    "artifact_search" | "artifactSearch" => Some("artifact_search"),
    "frontend_get_editor_state" | "frontendGetEditorState" => Some("frontend_get_editor_state"),
    "frontend_read_selection" | "frontendReadSelection" => Some("frontend_read_selection"),
    "frontend_read_nodes" | "frontendReadNodes" => Some("frontend_read_nodes"),
    "frontend_snapshot_document" | "frontendSnapshotDocument" => Some("frontend_snapshot_document"),
    "frontend_edit_document" | "frontendEditDocument" => Some("frontend_edit_document"),
    _ => None,
  }
}

fn parse_tool_array(arr: &[Value]) -> Vec<String> {
  let mut out = Vec::new();
  for item in arr {
    if let Some(raw) = item.as_str()
      && let Some(norm) = normalize_tool_name(raw)
      && !out.iter().any(|existing| existing == norm)
    {
      out.push(norm.to_owned());
    }
  }
  out
}

fn extract_doc_id_array(arr: &[Value]) -> Vec<String> {
  let mut out = Vec::new();
  for item in arr {
    if let Some(id) = item
      .as_str()
      .or_else(|| item.get("docId").and_then(Value::as_str))
      .or_else(|| item.get("id").and_then(Value::as_str))
      .map(str::trim)
      .filter(|s| !s.is_empty())
      && !out.iter().any(|existing| existing == id)
    {
      out.push(id.to_owned());
    }
  }
  out
}

pub(super) fn load_prompt_configured_tools(runtime: &CopilotRuntime, prompt_name: &str) -> Option<Vec<String>> {
  let configured = super::prompt_catalog::builtin_tools(prompt_name)?;
  let mut tools: Vec<String> = configured
    .iter()
    .filter_map(|name| normalize_tool_name(name))
    .filter(|&name| !matches!(name, "artifact_read" | "artifact_search") || runtime.hooks.retrieval.is_some())
    .filter(|name| !super::delegated_exec::DELEGATED_TOOLS.contains(name) || runtime.delegated_spi().is_some())
    .map(str::to_owned)
    .collect();
  if runtime.delegated_spi().is_some()
    && tools
      .iter()
      .any(|t| super::delegated_exec::DELEGATED_TOOLS.contains(&t.as_str()))
    && !tools.iter().any(|t| t == super::delegated_exec::DELEGATED_WRITE_TOOL)
  {
    tools.push(super::delegated_exec::DELEGATED_WRITE_TOOL.to_owned());
  }
  Some(tools)
}

pub fn resolve_tool_scope_sync(
  _prompt_name: &str,
  prompt_tools: Option<Vec<String>>,
  scope_snapshot: Option<&Value>,
  params: Option<&Value>,
  query: &BTreeMap<String, String>,
  has_doc: bool,
) -> ResolvedToolScope {
  let retrieval_mode = scope_snapshot
    .and_then(|v| v.pointer("/retrieval/mode"))
    .and_then(Value::as_str)
    .filter(|m| matches!(*m, "workspace" | "required"))
    .unwrap_or("workspace")
    .to_owned();
  let required_artifact_ids = scope_snapshot
    .and_then(|v| v.pointer("/retrieval/requiredArtifactIds"))
    .and_then(Value::as_array)
    .map(|arr| extract_doc_id_array(arr))
    .unwrap_or_default();
  let scoped_doc_ids = (retrieval_mode == "required").then(|| {
    scope_snapshot
      .and_then(|v| v.pointer("/retrieval/requiredDocIds"))
      .and_then(Value::as_array)
      .map(|arr| extract_doc_id_array(arr))
      .unwrap_or_default()
  });

  let mut enabled_tools = prompt_tools.unwrap_or_default();
  if !has_doc {
    enabled_tools.retain(|tool| !super::delegated_exec::DELEGATED_TOOLS.contains(&tool.as_str()));
  }

  if let Some(explicit) = params
    .and_then(Value::as_object)
    .and_then(|obj| obj.get("tools").or_else(|| obj.get("enabledTools")))
    .and_then(Value::as_array)
  {
    let requested = parse_tool_array(explicit);
    enabled_tools.retain(|t| requested.iter().any(|r| r == t));
  }

  if let Some(raw_cfg) = query.get("toolsConfig")
    && let Ok(cfg) = serde_json::from_str::<Value>(raw_cfg)
  {
    if cfg.get("searchWorkspace").and_then(Value::as_bool) == Some(false) {
      enabled_tools.retain(|t| t != "doc_search");
    }
    if cfg.get("readingDocs").and_then(Value::as_bool) == Some(false) {
      enabled_tools.retain(|t| t != "doc_read");
    }
  }

  ResolvedToolScope {
    scoped_doc_ids,
    retrieval_mode,
    required_artifact_ids,
    enabled_tools,
  }
}

#[cfg(feature = "test-support")]
pub async fn resolve_tool_scope(
  runtime: &CopilotRuntime,
  prompt_name: &str,
  scope_snapshot: Option<&Value>,
  params: Option<&Value>,
  query: &BTreeMap<String, String>,
) -> Result<ResolvedToolScope, DomainError> {
  let prompt_tools = load_prompt_configured_tools(runtime, prompt_name);
  Ok(resolve_tool_scope_sync(
    prompt_name,
    prompt_tools,
    scope_snapshot,
    params,
    query,
    false,
  ))
}

#[cfg(test)]
mod tests {
  use std::{collections::BTreeMap, sync::Arc};

  use serde_json::json;
  use server_spi::{CommunityCopilotPolicySpi, CommunityQuotaGate};
  use server_types::DeploymentMode;

  use super::{CopilotRuntime, load_prompt_configured_tools, resolve_tool_scope_sync};

  #[test]
  fn artifact_tools_follow_builtin_chat_and_explicit_scope() {
    let runtime = CopilotRuntime::new(
      Arc::new(CommunityCopilotPolicySpi),
      Arc::new(CommunityQuotaGate),
      "test-root-secret-32-bytes-minimum!!",
      DeploymentMode::Selfhosted,
      Default::default(),
    )
    .unwrap();
    let chat = "Chat With AFFiNE AI";
    let query = BTreeMap::from([(
      "toolsConfig".to_owned(),
      r#"{"searchWorkspace":false,"readingDocs":false}"#.to_owned(),
    )]);
    for (prompt, params, has_doc, expected) in [
      (chat, None, false, &["code_artifact", "doc_compose"][..]),
      (
        chat,
        Some(json!({"tools": ["docCompose", "doc_compose"]})),
        true,
        &["doc_compose"],
      ),
      (
        chat,
        Some(json!({"enabledTools": ["codeArtifact", "code_artifact"]})),
        false,
        &["code_artifact"],
      ),
      (chat, Some(json!({"tools": []})), true, &[]),
      (
        "Write an article about this",
        Some(json!({"tools": ["docCompose", "codeArtifact"]})),
        true,
        &[],
      ),
    ] {
      let mut tools = resolve_tool_scope_sync(
        prompt,
        load_prompt_configured_tools(&runtime, prompt),
        None,
        params.as_ref(),
        &query,
        has_doc,
      )
      .enabled_tools;
      tools.sort();
      assert_eq!(tools, expected, "{prompt}: {params:?}");
    }
  }
}
