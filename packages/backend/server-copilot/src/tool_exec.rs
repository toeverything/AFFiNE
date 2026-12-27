//! Copilot document tools use the current document ACL and scope.

use std::sync::Arc;

use serde_json::{Value, json};
use server_db::WorkloadTier;
use server_domain::{
  events::NoopEventPublisher,
  mcp::{McpCredentialService, is_reserved_doc_id},
};
use tracing::warn;

use super::{CopilotRuntime, DocumentPassage, protocol::UpstreamToolCall};
use server_types::DomainError;

pub const MAX_TOOL_RESULT_CHARS: usize = 16_000;

pub fn sanitize_tool_error(tool: &str, err: &DomainError) -> &'static str {
  warn!(tool = %tool, error = %err, "copilot tool execution failed");
  match err {
    DomainError::Forbidden(_) | DomainError::Unauthorized(_) => "access_denied",
    DomainError::NotFound(_) => "not_found",
    DomainError::Validation(_) => "invalid_tool_input",
    DomainError::Unavailable(_) | DomainError::RateLimited(_) | DomainError::PreconditionFailed(_) => {
      "source_unavailable"
    }
    _ => "tool_execution_failed",
  }
}

#[derive(Clone, Debug)]
pub struct ToolExecContext<'a> {
  pub user_id: &'a str,
  pub workspace_id: &'a str,
  pub doc_id: Option<&'a str>,
  pub session_id: &'a str,
  pub message_id: &'a str,
  pub scoped_doc_ids: Option<&'a [String]>,
  pub retrieval_mode: &'a str,
  pub required_artifact_ids: &'a [String],
  pub enabled_tools: &'a [String],
}

pub fn escape_ilike(input: &str) -> String {
  let mut out = String::with_capacity(input.len());
  for ch in input.chars() {
    match ch {
      '\\' | '%' | '_' => {
        out.push('\\');
        out.push(ch);
      }
      other => out.push(other),
    }
  }
  out
}

pub async fn execute_copilot_tool(
  runtime: &CopilotRuntime,
  ctx: &ToolExecContext<'_>,
  tool_call: &UpstreamToolCall,
) -> Value {
  if !ctx.enabled_tools.iter().any(|t| t == &tool_call.name) {
    return json!({ "error": "tool_not_enabled" });
  }
  let args: Value = serde_json::from_str(&tool_call.arguments).unwrap_or_else(|_| json!({}));
  match tool_call.name.as_str() {
    "doc_read" => exec_doc_read(runtime, ctx, &args).await,
    "doc_search" => exec_doc_search(runtime, ctx, &args).await,
    name @ ("artifact_read" | "artifact_search") => match &runtime.hooks.retrieval {
      Some(retrieval) => retrieval.artifact(runtime, ctx, name, &args).await,
      None => json!({ "error": "tool_not_enabled" }),
    },
    "frontend_get_editor_state"
    | "frontend_read_selection"
    | "frontend_read_nodes"
    | "frontend_snapshot_document"
    | "frontend_edit_document" => super::delegated_exec::exec_delegated_tool(runtime, ctx, tool_call, &args).await,
    _ => json!({ "error": "unsupported_tool" }),
  }
}

async fn authorized_docs(
  runtime: &CopilotRuntime,
  ctx: &ToolExecContext<'_>,
  candidates: Option<&[String]>,
  keyword: Option<&str>,
  limit: i64,
) -> Result<Vec<DocumentPassage>, DomainError> {
  let mut tx = runtime
    .db()?
    .begin_tiered(WorkloadTier::InteractiveRead)
    .await
    .map_err(|err| DomainError::Internal(format!("begin Copilot document read: {err}")))?;
  let pattern = keyword.map(|query| format!("%{}%", escape_ilike(query)));
  let candidates: Vec<(String, String, String)> = sqlx::query_as(
    "SELECT page_id, COALESCE(title, ''), COALESCE(summary, '') FROM workspace_pages wp \
     WHERE workspace_id = $1 \
       AND ($2::text[] IS NULL OR page_id = ANY($2)) \
       AND COALESCE(lifecycle_state::text, '') NOT IN ('deleted', 'trashed') \
       AND NOT EXISTS (SELECT 1 FROM ai_workspace_ignored_docs ig WHERE ig.workspace_id = wp.workspace_id AND ig.doc_id = wp.page_id) \
     ORDER BY COALESCE(wp.title ILIKE $3 ESCAPE '\\' OR wp.summary ILIKE $3 ESCAPE '\\', false) DESC, page_id \
     LIMIT $4",
  )
  .bind(ctx.workspace_id).bind(candidates).bind(pattern).bind(limit)
  .fetch_all(&mut **tx.tx_mut()).await
  .map_err(|err| DomainError::Internal(format!("select Copilot documents: {err}")))?;

  let ids: Vec<_> = candidates.iter().map(|(doc_id, _, _)| doc_id.clone()).collect();
  let allowed = runtime
    .filter_accessible_doc_ids_in_tx(tx.tx_mut(), ctx.workspace_id, ctx.user_id, &ids, false)
    .await?;
  tx.commit()
    .await
    .map_err(|err| DomainError::Internal(format!("commit Copilot document access: {err}")))?;
  Ok(
    candidates
      .into_iter()
      .filter(|(id, _, _)| allowed.contains(id) && !is_reserved_doc_id(ctx.workspace_id, id))
      .map(|(doc_id, title, text)| DocumentPassage { doc_id, title, text })
      .collect(),
  )
}

fn passage(ctx: &ToolExecContext<'_>, hit: DocumentPassage) -> Value {
  json!({
    "content": hit.text,
    "source": {
      "type": "document",
      "workspace_id": ctx.workspace_id,
      "doc_id": hit.doc_id,
      "title": hit.title,
    }
  })
}

async fn exec_doc_read(runtime: &CopilotRuntime, ctx: &ToolExecContext<'_>, args: &Value) -> Value {
  let Some(doc_id) = args
    .get("doc_id")
    .or_else(|| args.get("docId"))
    .and_then(Value::as_str)
    .map(str::trim)
    .filter(|id| !id.is_empty())
  else {
    return json!({ "error": "invalid_tool_input" });
  };
  if ctx
    .scoped_doc_ids
    .is_some_and(|scope| !scope.iter().any(|id| id == doc_id))
  {
    return json!({ "error": "document is outside request scope" });
  }
  match authorized_docs(runtime, ctx, Some(&[doc_id.to_owned()]), None, 1).await {
    Ok(ids) if ids.is_empty() => return json!({ "error": "access_denied" }),
    Ok(_) => {}
    Err(err) => return json!({ "error": sanitize_tool_error("doc_read", &err) }),
  }
  let Ok(db) = runtime.db() else {
    return json!({ "error": "database unavailable" });
  };
  let docs = McpCredentialService::new(db.clone(), Arc::new(NoopEventPublisher::default()));
  match docs.read_document_title_and_markdown(ctx.workspace_id, doc_id).await {
    Ok(Some((title, text))) => passage(
      ctx,
      DocumentPassage {
        doc_id: doc_id.to_owned(),
        title: title.unwrap_or_default(),
        text: text.chars().take(MAX_TOOL_RESULT_CHARS).collect(),
      },
    ),
    Ok(None) => json!({ "error": "not_found" }),
    Err(err) => json!({ "error": sanitize_tool_error("doc_read", &err) }),
  }
}

async fn exec_doc_search(runtime: &CopilotRuntime, ctx: &ToolExecContext<'_>, args: &Value) -> Value {
  let Some(query) = args
    .get("query")
    .and_then(Value::as_str)
    .map(str::trim)
    .filter(|query| !query.is_empty() && query.chars().count() <= 2000)
  else {
    return json!({ "hits": [] });
  };
  let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(5).clamp(1, 20);
  if let Some(retrieval) = &runtime.hooks.retrieval {
    let hits = retrieval.search(runtime, ctx, ctx.scoped_doc_ids, query, limit).await;
    let hit_ids: Vec<_> = hits
      .iter()
      .filter(|hit| ctx.scoped_doc_ids.is_none_or(|scope| scope.contains(&hit.doc_id)))
      .map(|hit| hit.doc_id.clone())
      .collect();
    if !hit_ids.is_empty() {
      let Ok(authorized) = authorized_docs(runtime, ctx, Some(&hit_ids), None, hit_ids.len() as i64).await else {
        return json!({ "hits": [] });
      };
      let hits: Vec<_> = hits
        .into_iter()
        .filter(|hit| authorized.iter().any(|doc| doc.doc_id == hit.doc_id))
        .take(limit as usize)
        .map(|hit| passage(ctx, hit))
        .collect();
      if !hits.is_empty() {
        return json!({ "hits": hits });
      }
    }
  }
  let Ok(candidates) = authorized_docs(runtime, ctx, ctx.scoped_doc_ids, Some(query), 80).await else {
    return json!({ "hits": [] });
  };
  let Ok(db) = runtime.db() else {
    return json!({ "hits": [] });
  };
  let docs = McpCredentialService::new(db.clone(), Arc::new(NoopEventPublisher::default()));
  let needle = query.to_lowercase();
  let mut hits = Vec::new();
  for mut document in candidates {
    if !document.title.to_lowercase().contains(&needle) && !document.text.to_lowercase().contains(&needle) {
      let Ok(Some((title, text))) = docs
        .read_document_title_and_markdown(ctx.workspace_id, &document.doc_id)
        .await
      else {
        continue;
      };
      let title = title.unwrap_or(document.title);
      let matching_line = text.lines().find(|line| line.to_lowercase().contains(&needle));
      if !title.to_lowercase().contains(&needle) && matching_line.is_none() {
        continue;
      }
      document.title = title;
      document.text = matching_line.unwrap_or(&text).to_owned();
    }
    document.text = document.text.chars().take(1000).collect();
    hits.push(passage(ctx, document));
    if hits.len() == limit as usize {
      break;
    }
  }
  json!({ "hits": hits })
}
