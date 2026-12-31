use std::sync::Arc;

use serde_json::{Value, json};
use server_spi::CopilotSseFrame;
use tokio::sync::mpsc;
use tracing::warn;

use super::{
  CopilotRuntime, StreamMode, UpstreamToolCall,
  auto_title::maybe_generate_auto_title,
  build_upstream_http_client, build_upstream_request_with_tools,
  protocol::TokenUsage,
  resolve_protocol, sanitize_byok_error,
  tool_exec::{ToolExecContext, execute_copilot_tool_with_target},
  tool_loop::{
    MAX_STREAM_OBJECTS, MAX_TOOL_ROUNDS, MAX_TOTAL_TOOL_CALLS, TextStreamCalloutState, ToolLoopFootnotes,
    V2StreamParams, apply_final_tool_calls, apply_reasoning_chunk, apply_text_chunk, copilot_tool_definitions,
    merge_stream_objects, merge_tool_calls, update_usage_event_tokens,
  },
  upstream_stream::{UpstreamSseReader, UpstreamStreamError},
};
use server_types::DomainError;

const MAX_ACCUMULATED_BYTES: usize = 1024 * 1024;

pub(super) async fn run_v2_upstream_stream(
  runtime: Arc<CopilotRuntime>,
  mut params: V2StreamParams,
  tx: mpsc::Sender<Result<CopilotSseFrame, DomainError>>,
) {
  let client = match build_upstream_http_client(&runtime, &params.target).await {
    Ok(c) => c,
    Err(err) => {
      let _ = tx.send(Err(err)).await;
      return;
    }
  };
  let protocol = match resolve_protocol(
    &params.target.provider,
    params.target.byok_endpoint.as_ref(),
    &params.target.model,
  ) {
    Ok(p) => p,
    Err(err) => {
      let _ = tx.send(Err(err)).await;
      return;
    }
  };

  runtime.retain_delegated_write_tool_if_leased(
    &params.user_id,
    &params.session_id,
    &params.workspace_id,
    params.doc_id.as_deref(),
    &mut params.enabled_tools,
  );
  let tools = copilot_tool_definitions(&params.enabled_tools);
  let mut footnotes = ToolLoopFootnotes::default();
  let mut callout = TextStreamCalloutState::default();
  let mut total_usage = TokenUsage::default();
  let (mut accumulated, mut stream_objects) = (String::new(), Vec::new());
  let mut accumulated_bytes: usize = 0;
  let mut total_tool_calls: usize = 0;
  let mut aborted = false;

  for round in 0..MAX_TOOL_ROUNDS {
    let round_tools = (round + 1 < MAX_TOOL_ROUNDS && !tools.is_empty()).then_some(tools.as_slice());
    let req =
      match build_upstream_request_with_tools(&client, &params.target, protocol, &params.messages, None, round_tools) {
        Ok(r) => r,
        Err(err) => {
          let _ = tx.send(Err(err)).await;
          return;
        }
      };
    let response = match req.send().await {
      Ok(resp) => resp,
      Err(err) => {
        let msg = sanitize_byok_error(&err.to_string(), Some(params.target.api_key.as_str()));
        warn!(provider = %params.target.provider, error = %msg, "copilot upstream request failed");
        let _ = tx
          .send(Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned())))
          .await;
        return;
      }
    };
    if !response.status().is_success() {
      let status = response.status().as_u16();
      let _ = tx
        .send(Err(DomainError::Internal(format!(
          "copilot_provider_side_error:{}:http:status {status}",
          params.target.provider
        ))))
        .await;
      return;
    }

    let mut round_tool_calls: Vec<UpstreamToolCall> = Vec::new();
    let mut round_text = String::new();
    let mut round_usage = TokenUsage::default();
    let mut reader = UpstreamSseReader::new(response, protocol, params.target.api_key.as_str());

    loop {
      let Some(next) = reader.next_chunk_until_closed(tx.closed(), || tx.is_closed()).await else {
        aborted = true;
        break;
      };
      let parsed = match next {
        Ok(Some(chunk)) => chunk,
        Ok(None) => break,
        Err(UpstreamStreamError::ProviderError(sanitized)) => {
          let _ = tx
            .send(Err(DomainError::Internal(format!(
              "copilot_provider_side_error:{}:stream:{sanitized}",
              params.target.provider
            ))))
            .await;
          return;
        }
        Err(
          UpstreamStreamError::Transport(_) | UpstreamStreamError::LineTooLong | UpstreamStreamError::BudgetExceeded,
        ) => {
          let _ = tx
            .send(Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned())))
            .await;
          return;
        }
      };
      for (idx, url) in parsed.citations {
        footnotes.record_citation(idx, url);
      }
      if !parsed.tool_calls.is_empty()
        && let Err(err) = merge_tool_calls(&mut round_tool_calls, parsed.tool_calls)
      {
        let _ = tx.send(Err(err)).await;
        return;
      }
      if !parsed.final_tool_calls.is_empty()
        && let Err(err) = apply_final_tool_calls(&mut round_tool_calls, parsed.final_tool_calls)
      {
        let _ = tx.send(Err(err)).await;
        return;
      }
      if let Some(usage) = parsed.usage {
        round_usage.update_in_round(usage);
      }
      if let Some(reasoning) = parsed.reasoning {
        let frame_data = match apply_reasoning_chunk(
          params.mode,
          &reasoning,
          &mut callout,
          &mut accumulated,
          &mut accumulated_bytes,
          MAX_ACCUMULATED_BYTES,
          &mut stream_objects,
        ) {
          Ok(d) => d,
          Err(err) => {
            let _ = tx.send(Err(err)).await;
            return;
          }
        };
        if tx
          .send(Ok(CopilotSseFrame::Message {
            id: Some(params.message_id.clone()),
            data: frame_data,
          }))
          .await
          .is_err()
        {
          aborted = true;
          break;
        }
      }
      if let Some(delta) = parsed.delta {
        let frame_data = match apply_text_chunk(
          params.mode,
          &delta,
          &mut callout,
          &mut accumulated,
          &mut round_text,
          &mut accumulated_bytes,
          MAX_ACCUMULATED_BYTES,
          &mut stream_objects,
        ) {
          Ok(d) => d,
          Err(err) => {
            let _ = tx.send(Err(err)).await;
            return;
          }
        };
        if tx
          .send(Ok(CopilotSseFrame::Message {
            id: Some(params.message_id.clone()),
            data: frame_data,
          }))
          .await
          .is_err()
        {
          aborted = true;
          break;
        }
      }
    }
    let finished = reader.is_finished();

    total_usage.accumulate_round(round_usage);

    if !aborted && !finished {
      let _ = tx
        .send(Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned())))
        .await;
      return;
    }

    if aborted || round_tool_calls.is_empty() || round + 1 >= MAX_TOOL_ROUNDS {
      break;
    }

    let exec_ctx = ToolExecContext {
      user_id: &params.user_id,
      workspace_id: &params.workspace_id,
      doc_id: params.doc_id.as_deref(),
      session_id: &params.session_id,
      message_id: &params.message_id,
      scoped_doc_ids: params.scoped_doc_ids.as_deref(),
      retrieval_mode: &params.retrieval_mode,
      required_artifact_ids: &params.required_artifact_ids,
      enabled_tools: &params.enabled_tools,
    };
    let mut assistant_calls = Vec::with_capacity(round_tool_calls.len());
    let mut tool_messages = Vec::with_capacity(round_tool_calls.len());
    for call in &round_tool_calls {
      if tx.is_closed() {
        aborted = true;
        break;
      }
      if total_tool_calls >= MAX_TOTAL_TOOL_CALLS {
        let _ = tx
          .send(Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned())))
          .await;
        return;
      }
      total_tool_calls += 1;

      let parsed_args = serde_json::from_str::<Value>(&call.arguments).unwrap_or_else(|_| json!({}));
      if matches!(params.mode, StreamMode::Object) {
        if stream_objects.len() >= MAX_STREAM_OBJECTS {
          let _ = tx
            .send(Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned())))
            .await;
          return;
        }
        let obj = json!({
          "type": "tool-call",
          "toolCallId": call.id,
          "toolName": call.name,
          "args": parsed_args,
        });
        stream_objects.push(obj.clone());
        if tx
          .send(Ok(CopilotSseFrame::Message {
            id: Some(params.message_id.clone()),
            data: obj.to_string(),
          }))
          .await
          .is_err()
        {
          aborted = true;
          break;
        }
      }
      let (output, usage) = tokio::select! {
        () = tx.closed() => {
          aborted = true;
          break;
        }
        result = execute_copilot_tool_with_target(&runtime, &exec_ctx, Some(&params.target), call) => result,
      };
      total_usage.accumulate_round(usage);
      footnotes.record_tool_result(&call.name, &output);
      if matches!(params.mode, StreamMode::Object) {
        if stream_objects.len() >= MAX_STREAM_OBJECTS {
          let _ = tx
            .send(Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned())))
            .await;
          return;
        }
        let obj = json!({
          "type": "tool-result",
          "toolCallId": call.id,
          "toolName": call.name,
          "args": parsed_args,
          "result": output,
        });
        stream_objects.push(obj.clone());
        if tx
          .send(Ok(CopilotSseFrame::Message {
            id: Some(params.message_id.clone()),
            data: obj.to_string(),
          }))
          .await
          .is_err()
        {
          aborted = true;
          break;
        }
      }
      assistant_calls.push(json!({
        "id": call.id,
        "type": "function",
        "function": { "name": call.name, "arguments": call.arguments }
      }));
      tool_messages.push(json!({
        "role": "tool",
        "tool_call_id": call.id,
        "tool_name": call.name,
        "content": output.to_string(),
      }));
    }
    if aborted {
      break;
    }
    params.messages.push(json!({
      "role": "assistant",
      "content": round_text,
      "tool_calls": assistant_calls,
    }));
    params.messages.extend(tool_messages);
  }

  if !aborted {
    let suffix = footnotes.render_suffix(&accumulated);
    if !suffix.is_empty() && accumulated_bytes.saturating_add(suffix.len()) <= MAX_ACCUMULATED_BYTES {
      accumulated.push_str(&suffix);
      let frame_data = match params.mode {
        StreamMode::Object => {
          let obj = json!({ "type": "text-delta", "textDelta": suffix });
          if stream_objects.len() < MAX_STREAM_OBJECTS {
            stream_objects.push(obj.clone());
          }
          obj.to_string()
        }
        _ => suffix,
      };
      let _ = tx
        .send(Ok(CopilotSseFrame::Message {
          id: Some(params.message_id.clone()),
          data: frame_data,
        }))
        .await;
    }
  }

  if aborted && params.defer_assistant_revert {
    drop(tx);
    return;
  }

  let (final_content, objects_json, metadata_json) = if aborted {
    ("> Request aborted".to_owned(), None, None)
  } else {
    let merged = merge_stream_objects(stream_objects);
    let objs = (!merged.is_empty()).then_some(Value::Array(merged));
    (
      accumulated,
      objs,
      Some(json!({ "model": params.target.model, "provider": params.target.provider })),
    )
  };
  if let Err(err) = runtime
    .persist_assistant_turn_for_user(
      &params.session_id,
      Some(&params.user_message_id),
      &final_content,
      None,
      objects_json,
      metadata_json,
      params.defer_assistant_revert && !aborted,
    )
    .await
  {
    warn!(session_id = %params.session_id, error = %err, "failed to persist copilot assistant turn");
    let _ = tx
      .send(Err(DomainError::Internal(
        "copilot_failed_to_create_message".to_owned(),
      )))
      .await;
    return;
  }
  drop(tx);
  if !aborted {
    update_usage_event_tokens(&runtime, &params.usage_event_id, total_usage).await;
    let session_id = params.session_id;
    let user_content = params.user_content;
    let target = params.target;
    tokio::spawn(async move {
      maybe_generate_auto_title(&runtime, &session_id, &user_content, &final_content, &target).await;
    });
  }
}
