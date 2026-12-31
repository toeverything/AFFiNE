//! Bounded Copilot tool loop definitions, indexed call aggregation, footnote
//! collection, and reasoning frame formatting.

use serde_json::{Value, json};

use super::{
  AttachmentFootnote, CitationFootnoteFormatter, CopilotRuntime, DocFootnote, StreamMode, append_all_footnotes,
  collect_attachment_footnotes, collect_document_footnotes,
  protocol::{TokenUsage, UpstreamToolCall},
};
use server_types::DomainError;

pub(super) const MAX_TOOL_ROUNDS: usize = 20;
pub(super) const MAX_TOOL_CALLS_PER_ROUND: usize = 8;
pub(super) const MAX_TOTAL_TOOL_CALLS: usize = 64;
pub(super) const MAX_TOOL_ARGS_BYTES: usize = 64 * 1024;
pub(super) const MAX_ROUND_TOOL_ARGS_BYTES: usize = 256 * 1024;
pub(super) const MAX_STREAM_OBJECTS: usize = 4_096;

pub(super) struct V2StreamParams {
  pub user_id: String,
  pub workspace_id: String,
  pub doc_id: Option<String>,
  pub session_id: String,
  pub message_id: String,
  pub user_message_id: String,
  pub usage_event_id: String,
  pub defer_assistant_revert: bool,
  pub user_content: String,
  pub scoped_doc_ids: Option<Vec<String>>,
  pub retrieval_mode: String,
  pub required_artifact_ids: Vec<String>,
  pub enabled_tools: Vec<String>,
  pub target: super::StreamTarget,
  pub messages: Vec<Value>,
  pub mode: StreamMode,
}

pub fn copilot_tool_definitions(enabled_tools: &[String]) -> Vec<Value> {
  let mut all = vec![
    json!({
      "type": "function",
      "function": {
        "name": "doc_read",
        "description": "Read a workspace document by doc_id.",
        "parameters": {
          "type": "object",
          "properties": { "doc_id": { "type": "string" } },
          "required": ["doc_id"]
        }
      }
    }),
    json!({
      "type": "function",
      "function": {
        "name": "doc_search",
        "description": "Search workspace documents by query text.",
        "parameters": {
          "type": "object",
          "properties": {
            "query": { "type": "string" },
            "limit": { "type": "integer" }
          },
          "required": ["query"]
        }
      }
    }),
    json!({
      "type": "function",
      "function": {
        "name": "doc_compose",
        "description": "Write a new document with markdown content. This tool creates structured markdown content for documents including titles, sections, and formatting.",
        "parameters": {
          "type": "object",
          "additionalProperties": false,
          "properties": {
            "title": { "type": "string", "description": "The title of the document" },
            "userPrompt": { "type": "string", "description": "The user description of the document, will be used to generate the document" },
          },
          "required": ["title", "userPrompt"]
        }
      }
    }),
    json!({
      "type": "function",
      "function": {
        "name": "code_artifact",
        "description": "Generate a single-file HTML snippet (with inline <style> and <script>) that accomplishes the requested functionality. The final HTML should be runnable when saved as an .html file and opened in a browser. Do NOT reference external resources (CSS, JS, images) except through data URIs.",
        "parameters": {
          "type": "object",
          "additionalProperties": false,
          "properties": {
            "title": { "type": "string", "description": "The title of the HTML page" },
            "userPrompt": { "type": "string", "description": "The user description of the code artifact, will be used to generate the code artifact" },
          },
          "required": ["title", "userPrompt"]
        }
      }
    }),
    json!({
      "type": "function",
      "function": {
        "name": "artifact_read",
        "description": "Read an indexed workspace artifact by artifact_id.",
        "parameters": {
          "type": "object",
          "properties": { "artifact_id": { "type": "string" } },
          "required": ["artifact_id"]
        }
      }
    }),
    json!({
      "type": "function",
      "function": {
        "name": "artifact_search",
        "description": "Search workspace artifacts by query text.",
        "parameters": {
          "type": "object",
          "properties": {
            "query": { "type": "string" },
            "limit": { "type": "integer" }
          },
          "required": ["query"]
        }
      }
    }),
  ];
  all.extend(super::delegated_exec::delegated_tool_definitions());
  if enabled_tools.is_empty() {
    return Vec::new();
  }
  all
    .into_iter()
    .filter(|def| {
      def
        .pointer("/function/name")
        .and_then(Value::as_str)
        .is_some_and(|name| enabled_tools.iter().any(|t| t == name))
    })
    .collect()
}

#[derive(Default)]
pub(super) struct ToolLoopFootnotes {
  pub docs: Vec<DocFootnote>,
  pub attachments: Vec<AttachmentFootnote>,
  pub citations: CitationFootnoteFormatter,
}

impl ToolLoopFootnotes {
  pub fn record_tool_result(&mut self, tool_name: &str, output: &Value) {
    self.docs.extend(collect_document_footnotes(tool_name, output));
    self.attachments.extend(collect_attachment_footnotes(tool_name, output));
  }

  pub fn record_citation(&mut self, index: usize, url: String) {
    self.citations.consume(index, url);
  }

  pub fn render_suffix(&self, assistant_text: &str) -> String {
    append_all_footnotes(assistant_text, &self.docs, &self.attachments, &self.citations)
  }
}

#[derive(Default)]
pub struct TextStreamCalloutState {
  in_callout: bool,
}

impl TextStreamCalloutState {
  pub fn push_reasoning(&mut self, chunk: &str) -> String {
    let escaped = chunk.replace('\n', "\n> ");
    if !self.in_callout {
      self.in_callout = true;
      format!("\n[!]\n{escaped}")
    } else {
      escaped
    }
  }

  pub fn push_text(&mut self, chunk: &str) -> String {
    if self.in_callout {
      self.in_callout = false;
      format!("\n\n{chunk}")
    } else {
      chunk.to_owned()
    }
  }
}

pub(super) fn apply_reasoning_chunk(
  mode: StreamMode,
  reasoning: &str,
  callout: &mut TextStreamCalloutState,
  accumulated: &mut String,
  accumulated_bytes: &mut usize,
  max_bytes: usize,
  stream_objects: &mut Vec<Value>,
) -> Result<String, DomainError> {
  if matches!(mode, StreamMode::Object) {
    if accumulated_bytes.saturating_add(reasoning.len()) > max_bytes || stream_objects.len() >= MAX_STREAM_OBJECTS {
      return Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned()));
    }
    *accumulated_bytes += reasoning.len();
    let obj = json!({ "type": "reasoning", "textDelta": reasoning });
    stream_objects.push(obj.clone());
    return Ok(obj.to_string());
  }
  let formatted = callout.push_reasoning(reasoning);
  if accumulated_bytes.saturating_add(formatted.len()) > max_bytes {
    return Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned()));
  }
  *accumulated_bytes += formatted.len();
  accumulated.push_str(&formatted);
  Ok(formatted)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_text_chunk(
  mode: StreamMode,
  delta: &str,
  callout: &mut TextStreamCalloutState,
  accumulated: &mut String,
  round_text: &mut String,
  accumulated_bytes: &mut usize,
  max_bytes: usize,
  stream_objects: &mut Vec<Value>,
) -> Result<String, DomainError> {
  round_text.push_str(delta);
  if matches!(mode, StreamMode::Object) {
    if accumulated_bytes.saturating_add(delta.len()) > max_bytes || stream_objects.len() >= MAX_STREAM_OBJECTS {
      return Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned()));
    }
    *accumulated_bytes += delta.len();
    accumulated.push_str(delta);
    let obj = json!({ "type": "text-delta", "textDelta": delta });
    stream_objects.push(obj.clone());
    return Ok(obj.to_string());
  }
  let formatted = callout.push_text(delta);
  if accumulated_bytes.saturating_add(formatted.len()) > max_bytes {
    return Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned()));
  }
  *accumulated_bytes += formatted.len();
  accumulated.push_str(&formatted);
  Ok(formatted)
}

pub(super) async fn update_usage_event_tokens(runtime: &CopilotRuntime, usage_event_id: &str, usage: TokenUsage) {
  if !usage.has_any() || usage_event_id.is_empty() {
    return;
  }
  if let Ok(db) = runtime.db()
    && let Ok(mut tx) = db.begin_tiered(server_db::WorkloadTier::InteractiveWrite).await
  {
    let _ = sqlx::query(
      "UPDATE ai_usage_events SET prompt_tokens = $2, completion_tokens = $3, total_tokens = $4 WHERE id = $1",
    )
    .bind(usage_event_id)
    .bind(usage.prompt_tokens)
    .bind(usage.completion_tokens)
    .bind(usage.total_tokens)
    .execute(&mut **tx.tx_mut())
    .await;
    let _ = tx.commit().await;
  }
}

/// Merges adjacent `text-delta` / `reasoning` chunks and replaces matching
/// `tool-call` entries in-place with their `tool-result` before persistence.
pub fn merge_stream_objects(objects: Vec<Value>) -> Vec<Value> {
  let mut merged: Vec<Value> = Vec::with_capacity(objects.len());
  for item in objects {
    let ty = item.get("type").and_then(Value::as_str).unwrap_or_default();
    if matches!(ty, "text-delta" | "reasoning")
      && let Some(delta) = item.get("textDelta").and_then(Value::as_str)
      && let Some(last) = merged.last_mut()
      && last.get("type").and_then(Value::as_str) == Some(ty)
      && let Some(prev) = last.get("textDelta").and_then(Value::as_str)
    {
      let combined = format!("{prev}{delta}");
      last["textDelta"] = Value::String(combined);
      continue;
    }
    if ty == "tool-result"
      && let (Some(call_id), Some(tool_name)) = (
        item.get("toolCallId").and_then(Value::as_str),
        item.get("toolName").and_then(Value::as_str),
      )
      && let Some(slot) = merged.iter_mut().find(|existing| {
        existing.get("type").and_then(Value::as_str) == Some("tool-call")
          && existing.get("toolCallId").and_then(Value::as_str) == Some(call_id)
          && existing.get("toolName").and_then(Value::as_str) == Some(tool_name)
      })
    {
      *slot = item;
      continue;
    }
    merged.push(item);
  }
  merged
}

/// Merges streaming tool call deltas by `index` (when present) and enforces
/// per-round call count and argument byte limits.
pub fn merge_tool_calls(acc: &mut Vec<UpstreamToolCall>, incoming: Vec<UpstreamToolCall>) -> Result<(), DomainError> {
  let mut total_arg_bytes: usize = acc.iter().map(|c| c.arguments.len()).sum();
  for call in incoming {
    let target = if let Some(idx) = call.index {
      acc.iter_mut().find(|existing| existing.index == Some(idx))
    } else if !call.id.is_empty() || !call.name.is_empty() {
      None
    } else {
      acc.last_mut()
    };

    if let Some(existing) = target {
      if existing.id.is_empty() && !call.id.is_empty() {
        existing.id = call.id;
      }
      if existing.name.is_empty() && !call.name.is_empty() {
        existing.name = call.name;
      }
      if existing.arguments.len().saturating_add(call.arguments.len()) > MAX_TOOL_ARGS_BYTES
        || total_arg_bytes.saturating_add(call.arguments.len()) > MAX_ROUND_TOOL_ARGS_BYTES
      {
        return Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned()));
      }
      total_arg_bytes += call.arguments.len();
      existing.arguments.push_str(&call.arguments);
    } else {
      if acc.len() >= MAX_TOOL_CALLS_PER_ROUND
        || call.arguments.len() > MAX_TOOL_ARGS_BYTES
        || total_arg_bytes.saturating_add(call.arguments.len()) > MAX_ROUND_TOOL_ARGS_BYTES
      {
        return Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned()));
      }
      total_arg_bytes += call.arguments.len();
      acc.push(call);
    }
  }
  Ok(())
}

/// Applies confirmed final tool calls from a stream, replacing accumulated
/// argument fragments for matching slots and re-checking per-call and
/// per-round argument byte budgets.
pub(super) fn apply_final_tool_calls(
  acc: &mut Vec<UpstreamToolCall>,
  finals: Vec<UpstreamToolCall>,
) -> Result<(), DomainError> {
  let mut total_arg_bytes: usize = acc.iter().map(|c| c.arguments.len()).sum();
  for call in finals {
    let target_pos = call
      .index
      .and_then(|idx| acc.iter().position(|existing| existing.index == Some(idx)))
      .or_else(|| {
        (!call.id.is_empty())
          .then(|| acc.iter().position(|existing| existing.id == call.id))
          .flatten()
      });

    if let Some(pos) = target_pos {
      let existing = &mut acc[pos];
      if !call.id.is_empty() {
        existing.id = call.id;
      }
      if !call.name.is_empty() {
        existing.name = call.name;
      }
      let next_total = total_arg_bytes
        .saturating_sub(existing.arguments.len())
        .saturating_add(call.arguments.len());
      if call.arguments.len() > MAX_TOOL_ARGS_BYTES || next_total > MAX_ROUND_TOOL_ARGS_BYTES {
        return Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned()));
      }
      total_arg_bytes = next_total;
      existing.arguments = call.arguments;
    } else {
      if acc.len() >= MAX_TOOL_CALLS_PER_ROUND
        || call.arguments.len() > MAX_TOOL_ARGS_BYTES
        || total_arg_bytes.saturating_add(call.arguments.len()) > MAX_ROUND_TOOL_ARGS_BYTES
      {
        return Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned()));
      }
      total_arg_bytes += call.arguments.len();
      acc.push(call);
    }
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::{copilot_tool_definitions, json, merge_stream_objects};

  #[test]
  fn artifact_tool_definitions_require_title_and_user_prompt() {
    for (name, title, prompt) in [
      (
        "doc_compose",
        "The title of the document",
        "The user description of the document, will be used to generate the document",
      ),
      (
        "code_artifact",
        "The title of the HTML page",
        "The user description of the code artifact, will be used to generate the code artifact",
      ),
    ] {
      let tools = copilot_tool_definitions(&[name.to_owned()]);
      assert_eq!(tools.len(), 1);
      let def = &tools[0];
      assert_eq!(def["type"], "function");
      assert_eq!(def["function"]["name"], name);
      assert_eq!(
        def["function"]["parameters"],
        json!({
          "type": "object",
          "additionalProperties": false,
          "properties": {
            "title": {"type": "string", "description": title},
            "userPrompt": {"type": "string", "description": prompt},
          },
          "required": ["title", "userPrompt"],
        }),
      );
    }
  }

  #[test]
  fn merge_stream_objects_keeps_artifact_results_in_call_order() {
    for (name, result) in [
      (
        "doc_compose",
        json!({"title": "Article", "markdown": "# Title", "wordCount": 2}),
      ),
      (
        "code_artifact",
        json!({"title": "Page", "html": "<p>Hi</p>", "size": 9}),
      ),
    ] {
      let call = json!({
        "type": "tool-call",
        "toolCallId": "artifact",
        "toolName": name,
        "args": {"title": result["title"], "userPrompt": "Create an example"},
      });
      let mut finished = call.clone();
      finished["type"] = json!("tool-result");
      finished["result"] = result;
      let delta = json!({"type": "text-delta", "textDelta": "Artifact ready."});
      assert_eq!(
        merge_stream_objects(vec![call, delta.clone(), finished.clone()]),
        [finished, delta],
      );
    }
  }
}
