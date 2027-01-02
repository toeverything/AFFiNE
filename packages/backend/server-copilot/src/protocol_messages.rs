//! Provider-neutral message conversion into `llm_adapter::core::CoreMessage`
//! for OpenAI Chat Completions, OpenAI Responses, Anthropic Messages, and
//! Gemini GenerateContent.

use llm_adapter::core::{CoreContent, CoreMessage, CoreRole};
use serde_json::{Value, json};

use super::protocol::UpstreamProtocol;
use server_types::DomainError;

fn attachment_filename(part: &Value, default_name: &str) -> String {
  part
    .get("filename")
    .and_then(Value::as_str)
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .unwrap_or(default_name)
    .to_owned()
}

fn openai_audio_format(mime: &str) -> Option<&'static str> {
  match mime.to_ascii_lowercase().as_str() {
    "audio/wav" | "audio/x-wav" | "audio/wave" => Some("wav"),
    "audio/mpeg" | "audio/mp3" => Some("mp3"),
    _ => None,
  }
}

fn unsupported_or_historical_text(part: &Value, mime: &str) -> Result<String, DomainError> {
  if part.get("current_turn").and_then(Value::as_bool) == Some(false) {
    Ok(format!("[Attachment omitted: unsupported media type {mime}]"))
  } else {
    Err(DomainError::Validation(format!(
      "unsupported_attachment_mime_for_provider:{mime}"
    )))
  }
}

fn is_gemini_inline_mime(mime: &str) -> bool {
  let m = mime.to_ascii_lowercase();
  m.starts_with("image/")
    || m.starts_with("audio/")
    || m.starts_with("video/")
    || m.starts_with("text/")
    || m == "application/pdf"
}

fn parse_call_args(call: &Value) -> Value {
  let raw = call
    .pointer("/function/arguments")
    .and_then(Value::as_str)
    .unwrap_or("{}");
  serde_json::from_str(raw).unwrap_or_else(|_| json!({}))
}

pub(super) struct ConvertedMessages {
  pub messages: Vec<CoreMessage>,
  pub chat_ordered_content: Vec<(usize, Vec<Value>)>,
}

/// Converts internal neutral messages into `CoreMessage`s for `llm_adapter`.
///
/// For OpenAI Chat Completions messages that include inline PDF attachments,
/// returns the exact ordered content block array keyed by message index,
/// because `llm_adapter` omits `CoreContent::File` on Chat Completions.
pub(super) fn to_core_messages(
  protocol: UpstreamProtocol,
  messages: &[Value],
  anthropic_schema: Option<&Value>,
) -> Result<ConvertedMessages, DomainError> {
  let mut out: Vec<CoreMessage> = Vec::with_capacity(messages.len() + 1);
  let mut chat_ordered_content: Vec<(usize, Vec<Value>)> = Vec::new();
  let merge_tool_results = matches!(
    protocol,
    UpstreamProtocol::AnthropicMessages | UpstreamProtocol::GeminiStreamGenerateContent
  );

  for msg in messages {
    let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
    if role == "system" {
      let text = msg.get("content").and_then(Value::as_str).unwrap_or_default();
      if !text.is_empty() {
        out.push(CoreMessage {
          role: CoreRole::System,
          content: vec![CoreContent::Text { text: text.to_owned() }],
        });
      }
      continue;
    }

    if role == "tool" {
      let call_id = msg
        .get("tool_call_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| msg.get("tool_name").or_else(|| msg.get("name")).and_then(Value::as_str))
        .unwrap_or("tool")
        .to_owned();
      let raw = msg.get("content").and_then(Value::as_str).unwrap_or_default();
      let output = if protocol == UpstreamProtocol::GeminiStreamGenerateContent {
        serde_json::from_str::<Value>(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
      } else {
        Value::String(raw.to_owned())
      };
      let part = CoreContent::ToolResult {
        call_id,
        output,
        is_error: None,
      };
      if merge_tool_results
        && let Some(last) = out.last_mut()
        && last.role == CoreRole::Tool
      {
        last.content.push(part);
      } else {
        out.push(CoreMessage {
          role: CoreRole::Tool,
          content: vec![part],
        });
      }
      continue;
    }

    if let Some(calls) = msg.get("tool_calls").and_then(Value::as_array) {
      let mut content = Vec::with_capacity(calls.len() + 1);
      if let Some(round_text) = msg.get("content").and_then(Value::as_str)
        && !round_text.is_empty()
      {
        content.push(CoreContent::Text {
          text: round_text.to_owned(),
        });
      }
      for call in calls {
        content.push(CoreContent::ToolCall {
          call_id: call.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
          name: call
            .pointer("/function/name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
          arguments: parse_call_args(call),
          thought: None,
        });
      }
      out.push(CoreMessage {
        role: CoreRole::Assistant,
        content,
      });
      continue;
    }

    let core_role = match role {
      "assistant" => CoreRole::Assistant,
      _ => CoreRole::User,
    };
    let text = msg.get("content").and_then(Value::as_str).unwrap_or_default();
    let msg_index = out.len();
    let mut content = Vec::new();
    let mut chat_blocks: Vec<Value> = Vec::new();
    let mut has_chat_pdf = false;
    if !text.is_empty() {
      content.push(CoreContent::Text { text: text.to_owned() });
      chat_blocks.push(json!({ "type": "text", "text": text }));
    }
    if let Some(parts) = msg.get("media_parts").and_then(Value::as_array) {
      for part in parts {
        let mime = part
          .get("mime")
          .and_then(Value::as_str)
          .unwrap_or("application/octet-stream");
        if let Some(preview) = part.get("text").and_then(Value::as_str) {
          content.push(CoreContent::Text {
            text: preview.to_owned(),
          });
          chat_blocks.push(json!({ "type": "text", "text": preview }));
          continue;
        }
        let data = part.get("data").and_then(Value::as_str).unwrap_or_default();
        if mime.starts_with("image/") && !data.is_empty() {
          let data_uri = format!("data:{mime};base64,{data}");
          content.push(CoreContent::Image {
            source: json!({
              "url": data_uri,
              "media_type": mime,
            }),
          });
          chat_blocks.push(json!({
            "type": "image_url",
            "image_url": { "url": format!("data:{mime};base64,{data}") }
          }));
        } else if mime == "application/pdf" && !data.is_empty() {
          let filename = attachment_filename(part, "attachment.pdf");
          let data_uri = format!("data:{mime};base64,{data}");
          if protocol == UpstreamProtocol::OpenAiChatCompletions {
            has_chat_pdf = true;
            chat_blocks.push(json!({
              "type": "file",
              "file": { "filename": filename, "file_data": data_uri }
            }));
          } else {
            content.push(CoreContent::File {
              source: json!({
                "filename": filename,
                "media_type": mime,
                "data": data_uri,
              }),
            });
          }
        } else if protocol == UpstreamProtocol::OpenAiChatCompletions
          && let Some(fmt) = openai_audio_format(mime)
          && !data.is_empty()
        {
          content.push(CoreContent::Audio {
            source: json!({
              "data": data,
              "media_type": mime,
              "format": fmt,
            }),
          });
          chat_blocks.push(json!({
            "type": "input_audio",
            "input_audio": { "data": data, "format": fmt }
          }));
        } else if protocol == UpstreamProtocol::GeminiStreamGenerateContent
          && !data.is_empty()
          && is_gemini_inline_mime(mime)
        {
          if mime.starts_with("audio/") {
            content.push(CoreContent::Audio {
              source: json!({
                "data": data,
                "media_type": mime,
              }),
            });
          } else {
            content.push(CoreContent::File {
              source: json!({
                "media_type": mime,
                "data": format!("data:{mime};base64,{data}"),
              }),
            });
          }
        } else {
          let note = unsupported_or_historical_text(part, mime)?;
          chat_blocks.push(json!({ "type": "text", "text": note }));
          content.push(CoreContent::Text { text: note });
        }
      }
    }
    if has_chat_pdf {
      chat_ordered_content.push((msg_index, chat_blocks));
    }
    if content.is_empty() {
      content.push(CoreContent::Text { text: String::new() });
    }
    out.push(CoreMessage {
      role: core_role,
      content,
    });
  }

  if protocol == UpstreamProtocol::AnthropicMessages
    && let Some(schema) = anthropic_schema
  {
    let instruction = format!("Respond ONLY with a valid JSON object matching schema: {schema}");
    if let Some(sys) = out.iter_mut().find(|m| m.role == CoreRole::System) {
      sys.content.push(CoreContent::Text { text: instruction });
    } else {
      out.insert(
        0,
        CoreMessage {
          role: CoreRole::System,
          content: vec![CoreContent::Text { text: instruction }],
        },
      );
    }
  }

  Ok(ConvertedMessages {
    messages: out,
    chat_ordered_content,
  })
}
