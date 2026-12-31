//! Copilot document tools use the current document ACL and scope.

use std::{sync::Arc, time::Duration};

use serde_json::{Value, json};
use server_db::WorkloadTier;
use server_domain::{
  events::NoopEventPublisher,
  mcp::{McpCredentialService, is_reserved_doc_id},
};
use tracing::warn;

use super::{
  CopilotRuntime, DocumentPassage, StreamTarget, collect_action_text,
  prompt_catalog::{render_builtin_prompt, turn_params},
  protocol::{TokenUsage, UpstreamToolCall},
};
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

#[cfg(any(test, feature = "test-support"))]
pub async fn execute_copilot_tool(
  runtime: &CopilotRuntime,
  ctx: &ToolExecContext<'_>,
  tool_call: &UpstreamToolCall,
) -> Value {
  execute_copilot_tool_with_target(runtime, ctx, None, tool_call).await.0
}

pub(super) async fn execute_copilot_tool_with_target(
  runtime: &CopilotRuntime,
  ctx: &ToolExecContext<'_>,
  target: Option<&StreamTarget>,
  tool_call: &UpstreamToolCall,
) -> (Value, TokenUsage) {
  if !ctx.enabled_tools.iter().any(|t| t == &tool_call.name) {
    return (json!({ "error": "tool_not_enabled" }), TokenUsage::default());
  }
  let args: Value = serde_json::from_str(&tool_call.arguments).unwrap_or_else(|_| json!({}));
  let result = match tool_call.name.as_str() {
    "doc_compose" => return exec_doc_compose(runtime, target, &args).await,
    "code_artifact" => return exec_code_artifact(runtime, target, &args).await,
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
  };
  (result, TokenUsage::default())
}

async fn collect_artifact_text<'a>(
  runtime: &CopilotRuntime,
  target: Option<&StreamTarget>,
  args: &'a Value,
  prompt_name: &str,
) -> Option<(&'a str, String, TokenUsage)> {
  let target = target?;
  let title = args.get("title")?.as_str()?;
  let user_prompt = args.get("userPrompt")?.as_str()?;
  let rendered = render_builtin_prompt(prompt_name, &turn_params(user_prompt, None))?;
  let messages: Vec<_> = rendered
    .into_iter()
    .map(|(role, content)| json!({ "role": role, "content": content }))
    .collect();
  let (text, usage) = tokio::time::timeout(
    Duration::from_secs(120),
    collect_action_text(runtime, target, &messages, None),
  )
  .await
  .ok()?
  .ok()?;
  Some((title, text, usage))
}

async fn exec_doc_compose(
  runtime: &CopilotRuntime,
  target: Option<&StreamTarget>,
  args: &Value,
) -> (Value, TokenUsage) {
  let (title, markdown, usage) = collect_artifact_text(runtime, target, args, "Write an article about this")
    .await
    .unwrap_or_default();
  let word_count = markdown.split_whitespace().count();
  let result = if word_count == 0 {
    json!({ "type": "error", "name": "Doc Write Failed", "message": "Could not write the document." })
  } else {
    json!({ "title": title, "markdown": markdown, "wordCount": word_count })
  };
  (result, usage)
}

async fn exec_code_artifact(
  runtime: &CopilotRuntime,
  target: Option<&StreamTarget>,
  args: &Value,
) -> (Value, TokenUsage) {
  let (title, text, usage) = collect_artifact_text(runtime, target, args, "Code Artifact")
    .await
    .unwrap_or_default();
  let mut html = text.trim();
  if html.starts_with("```") {
    if let Some((_, rest)) = html.split_once('\n') {
      html = rest;
    }
    html = html.strip_suffix("```").unwrap_or(html);
  }
  let result = if html.trim().is_empty() {
    json!({ "type": "error", "name": "Code Artifact Failed", "message": "Could not generate the HTML file." })
  } else {
    json!({ "title": title, "html": html, "size": html.encode_utf16().count() })
  };
  (result, usage)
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

#[cfg(test)]
mod tests {
  use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
  use server_spi::{CommunityCopilotPolicySpi, CommunityQuotaGate};
  use server_types::DeploymentMode;
  use tokio::net::TcpListener;
  use zeroize::Zeroizing;

  use super::*;

  #[tokio::test]
  async fn artifact_tools_return_payloads_usage_and_safe_errors() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let provider = Router::new().route(
      "/v1/chat/completions",
      post(|Json(body): Json<Value>| async move {
        let user = body["messages"][1]["content"].as_str().unwrap();
        let content = if user.contains("write about a kite") {
          " # A kite\n\nIt flies. "
        } else if user == "show a crab" {
          "  ```html\n<p>🦀</p>\n``` \n"
        } else if user == "empty fence" {
          "```html\n \n```"
        } else if user == "no opening fence" {
          "<p>literal ```"
        } else if user.contains("empty document") {
          ""
        } else if user.contains("blank document") {
          " \t\n"
        } else {
          assert!(user.contains("provider error"), "{user}");
          let err = json!({"error": {"message": "private provider response sk-artifact-test"}});
          return (
            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
            format!("data: {err}\n\n"),
          )
            .into_response();
        };
        let delta = json!({"choices": [{"delta": {"content": content}}]});
        let usage = json!({"choices": [], "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}});
        (
          StatusCode::OK,
          [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
          format!("data: {delta}\n\ndata: {usage}\n\ndata: [DONE]\n\n"),
        )
          .into_response()
      }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let runtime = CopilotRuntime::new(
      Arc::new(CommunityCopilotPolicySpi),
      Arc::new(CommunityQuotaGate),
      "test-root-secret-32-bytes-minimum!!",
      DeploymentMode::Selfhosted,
      Default::default(),
    )
    .unwrap();
    let target = StreamTarget {
      base_url: format!("http://{addr}"),
      byok_endpoint: None,
      api_key: Zeroizing::new("sk-artifact-test".to_owned()),
      provider: "openai".to_owned(),
      model: "gpt-4o-mini".to_owned(),
      using_byok: false,
      provider_source: "official",
      requires_unlimited_copilot: false,
      prompt_reasoning_effort: None,
    };
    let ctx = ToolExecContext {
      user_id: "user",
      workspace_id: "workspace",
      doc_id: None,
      session_id: "session",
      message_id: "message",
      scoped_doc_ids: None,
      retrieval_mode: "workspace",
      required_artifact_ids: &[],
      enabled_tools: &["doc_compose".to_owned(), "code_artifact".to_owned()],
    };
    let doc_error = json!({"type": "error", "name": "Doc Write Failed", "message": "Could not write the document."});
    let code_error =
      json!({"type": "error", "name": "Code Artifact Failed", "message": "Could not generate the HTML file."});
    let args = |prompt: &str| json!({"title": "Sample", "userPrompt": prompt});
    let used = TokenUsage {
      prompt_tokens: 3,
      completion_tokens: 2,
      total_tokens: 5,
    };
    let no_usage = TokenUsage::default();

    for (name, args, expected, expected_usage) in [
      (
        "doc_compose",
        args("write about a kite"),
        json!({"title": "Sample", "markdown": " # A kite\n\nIt flies. ", "wordCount": 5}),
        used,
      ),
      ("doc_compose", args("empty document"), doc_error.clone(), used),
      ("doc_compose", args("blank document"), doc_error.clone(), used),
      ("doc_compose", json!({"title": "Sample"}), doc_error.clone(), no_usage),
      ("doc_compose", args("provider error"), doc_error.clone(), no_usage),
      (
        "code_artifact",
        args("show a crab"),
        json!({"title": "Sample", "html": "<p>🦀</p>\n", "size": 10}),
        used,
      ),
      ("code_artifact", args("empty fence"), code_error.clone(), used),
      (
        "code_artifact",
        args("no opening fence"),
        json!({"title": "Sample", "html": "<p>literal ```", "size": 14}),
        used,
      ),
      (
        "code_artifact",
        json!({"userPrompt": "show a crab"}),
        code_error.clone(),
        no_usage,
      ),
      ("code_artifact", args("provider error"), code_error, no_usage),
    ] {
      let call = UpstreamToolCall {
        name: name.to_owned(),
        arguments: args.to_string(),
        ..Default::default()
      };
      let (result, usage) = execute_copilot_tool_with_target(&runtime, &ctx, Some(&target), &call).await;
      assert_eq!(result, expected, "{name}: {args}");
      assert_eq!(usage, expected_usage, "{name}: {args}");
    }
    let call = UpstreamToolCall {
      name: "doc_compose".to_owned(),
      arguments: args("write about a kite").to_string(),
      ..Default::default()
    };
    assert_eq!(execute_copilot_tool(&runtime, &ctx, &call).await, doc_error);
    server.abort();
  }
}
