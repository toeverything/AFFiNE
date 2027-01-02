//! Bounded upstream SSE transport, SSRF-pinned HTTP helpers, and unified
//! four-protocol incremental stream decoding backed by
//! `llm_adapter::backend::IncrementalStreamParser`.

use std::{
  collections::{HashMap, HashSet, VecDeque},
  future::Future,
  net::SocketAddr,
  pin::Pin,
  sync::atomic::{AtomicU64, Ordering},
  time::Duration,
};

use futures_util::{Stream, StreamExt};
use llm_adapter::{
  backend::IncrementalStreamParser,
  core::{CoreUsage, StreamEvent},
  stream::SseFrame,
};
use reqwest::{Client, redirect::Policy};
use serde_json::Value;
use server_domain::safe_fetch::{SafeFetchPolicy, is_blocked_ip, validate_url_policy};
use tokio::sync::mpsc;
use url::{Host, Url};

use super::{
  protocol::{ParsedSseChunk, TokenUsage, UpstreamProtocol, UpstreamToolCall},
  protocol_build::to_chat_protocol,
  sanitize_byok_error,
  tool_loop::{MAX_ROUND_TOOL_ARGS_BYTES, MAX_TOOL_ARGS_BYTES},
};
use server_types::DomainError;

pub const PROVIDER_MAX_SSE_LINE_BYTES: usize = 256 * 1024;
pub const PROVIDER_MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 16 * 1024;
const DNS_TIMEOUT: Duration = Duration::from_secs(5);

static GEMINI_CALL_SEQ: AtomicU64 = AtomicU64::new(1);

pub async fn build_ssrf_pinned_client(url_str: &str, policy: &SafeFetchPolicy) -> Result<Client, DomainError> {
  let url = Url::parse(url_str).map_err(|e| DomainError::Validation(format!("invalid upstream URL: {e}")))?;
  validate_url_policy(&url, policy).map_err(|e| DomainError::Forbidden(format!("upstream URL blocked: {e}")))?;

  let port = url
    .port_or_known_default()
    .ok_or_else(|| DomainError::Validation("upstream URL has no default port".into()))?;
  let allow_private = policy.allow_private_origins.contains(&url.origin());

  let (domain_to_pin, addrs): (Option<String>, Vec<SocketAddr>) = match url.host() {
    Some(Host::Ipv4(v4)) => (None, vec![SocketAddr::new(v4.into(), port)]),
    Some(Host::Ipv6(v6)) => (None, vec![SocketAddr::new(v6.into(), port)]),
    Some(Host::Domain(domain)) => {
      let resolved = tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((domain, port)))
        .await
        .map_err(|_| DomainError::Unavailable("upstream DNS resolution timed out".into()))?
        .map_err(|_| DomainError::Unavailable("upstream DNS resolution failed".into()))?;
      let list: Vec<SocketAddr> = resolved.collect();
      if list.is_empty() {
        return Err(DomainError::Unavailable("upstream DNS returned no addresses".into()));
      }
      (Some(domain.to_owned()), list)
    }
    None => return Err(DomainError::Validation("upstream URL missing host".into())),
  };

  if !allow_private && addrs.iter().any(|addr| is_blocked_ip(addr.ip())) {
    return Err(DomainError::Forbidden("upstream IP address is blocked".into()));
  }

  let mut builder = Client::builder()
    .no_proxy()
    .redirect(Policy::none())
    .connect_timeout(policy.connect_timeout)
    .timeout(policy.timeout);
  if let Some(domain) = domain_to_pin {
    builder = builder.resolve_to_addrs(&domain, &addrs);
  }
  builder
    .build()
    .map_err(|_| DomainError::Internal("failed to build upstream HTTP client".into()))
}

pub async fn read_bounded_error_text(response: reqwest::Response, api_key: Option<&str>) -> String {
  let mut buf = Vec::new();
  let mut stream = response.bytes_stream();
  while let Some(Ok(chunk)) = stream.next().await {
    let remaining = MAX_ERROR_BODY_BYTES.saturating_sub(buf.len());
    if remaining == 0 {
      break;
    }
    buf.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
    if buf.len() >= MAX_ERROR_BODY_BYTES {
      break;
    }
  }
  sanitize_byok_error(&String::from_utf8_lossy(&buf), api_key)
}

pub(super) fn drain_bounded_sse_lines<F>(
  line_buf: &mut Vec<u8>,
  max_line_bytes: usize,
  mut on_line: F,
) -> Result<bool, DomainError>
where
  F: FnMut(&str) -> Result<bool, DomainError>,
{
  let mut offset = 0usize;
  let mut finished = false;
  while let Some(rel_pos) = line_buf[offset..].iter().position(|&b| b == b'\n') {
    if rel_pos > max_line_bytes {
      line_buf.clear();
      return Err(DomainError::Validation(
        "upstream SSE line exceeded maximum allowed size".into(),
      ));
    }
    let slice = &line_buf[offset..offset + rel_pos];
    offset += rel_pos + 1;
    let line = String::from_utf8_lossy(slice);
    if on_line(line.trim())? {
      finished = true;
      break;
    }
  }
  if offset > 0 {
    let remaining = line_buf.len() - offset;
    line_buf.copy_within(offset.., 0);
    line_buf.truncate(remaining);
  }
  if !finished && line_buf.len() > max_line_bytes {
    return Err(DomainError::Validation(
      "upstream SSE line exceeded maximum allowed size".into(),
    ));
  }
  Ok(finished)
}

pub async fn collect_bounded_sse_stream<F>(
  response: reqwest::Response,
  provider: &str,
  api_key: &str,
  max_body: usize,
  delta_tx: Option<&mpsc::Sender<String>>,
  mut parse_data: F,
) -> Result<(String, usize), DomainError>
where
  F: FnMut(&str) -> (Option<String>, bool, Option<String>),
{
  let mut accumulated = String::new();
  let mut line_buf = Vec::new();
  let mut total_bytes = 0usize;
  let mut finished = false;
  let mut stream = response.bytes_stream();

  while let Some(chunk) = stream.next().await {
    let bytes = chunk.map_err(|e| {
      DomainError::Unavailable(format!(
        "{provider} stream interrupted: {}",
        sanitize_byok_error(&e.to_string(), Some(api_key))
      ))
    })?;
    total_bytes = total_bytes.saturating_add(bytes.len());
    if total_bytes > max_body {
      return Err(DomainError::Validation(format!(
        "{provider} response exceeded maximum body size"
      )));
    }
    line_buf.extend_from_slice(&bytes);

    let mut pending_deltas = Vec::new();
    finished = drain_bounded_sse_lines(&mut line_buf, PROVIDER_MAX_SSE_LINE_BYTES, |line| {
      let Some(data) = line.strip_prefix("data:").map(str::trim) else {
        return Ok(false);
      };
      let (delta, done, error) = parse_data(data);
      if let Some(err) = error {
        return Err(DomainError::Unavailable(err));
      }
      if let Some(delta) = delta {
        accumulated.push_str(&delta);
        pending_deltas.push(delta);
      }
      Ok(done)
    })?;

    if let Some(tx) = delta_tx {
      for delta in pending_deltas {
        if tx.send(delta).await.is_err() {
          return Err(DomainError::Unavailable(format!("{provider} stream receiver closed")));
        }
      }
    }
    if finished {
      break;
    }
  }

  if !finished && !line_buf.is_empty() {
    if line_buf.len() > PROVIDER_MAX_SSE_LINE_BYTES {
      return Err(DomainError::Validation(
        "upstream SSE line exceeded maximum allowed size".into(),
      ));
    }
    let tail = String::from_utf8_lossy(&line_buf);
    if let Some(data) = tail.trim().strip_prefix("data:").map(str::trim) {
      let (delta, done, error) = parse_data(data);
      if let Some(err) = error {
        return Err(DomainError::Unavailable(err));
      }
      if let Some(delta) = delta {
        accumulated.push_str(&delta);
        if let Some(tx) = delta_tx {
          let _ = tx.send(delta).await;
        }
      }
      finished = done;
    }
  }

  if !finished {
    return Err(DomainError::Unavailable(format!(
      "{provider} stream ended without terminal event"
    )));
  }
  Ok((accumulated, total_bytes))
}

fn core_usage_to_token_usage(usage: &CoreUsage) -> Option<TokenUsage> {
  let u = TokenUsage {
    prompt_tokens: i32::try_from(usage.prompt_tokens).unwrap_or(i32::MAX),
    completion_tokens: i32::try_from(usage.completion_tokens).unwrap_or(i32::MAX),
    total_tokens: i32::try_from(usage.total_tokens).unwrap_or(i32::MAX),
  };
  if u.has_any() {
    let mut out = TokenUsage::default();
    out.update_in_round(u);
    Some(out)
  } else {
    None
  }
}

fn parse_token_count(val: Option<&Value>) -> i32 {
  val
    .and_then(Value::as_i64)
    .filter(|&n| n > 0)
    .map(|n| i32::try_from(n).unwrap_or(i32::MAX))
    .unwrap_or(0)
}

fn parse_raw_usage(obj: &Value, p_key: &str, c_key: &str, t_key: &str) -> Option<TokenUsage> {
  let usage = TokenUsage {
    prompt_tokens: parse_token_count(obj.get(p_key)),
    completion_tokens: parse_token_count(obj.get(c_key)),
    total_tokens: parse_token_count(obj.get(t_key)),
  };
  if usage.has_any() {
    let mut out = TokenUsage::default();
    out.update_in_round(usage);
    Some(out)
  } else {
    None
  }
}

fn extract_openai_citations(parsed: &Value) -> Vec<(usize, String)> {
  let mut citations = Vec::new();
  let sources = parsed
    .get("citations")
    .or_else(|| parsed.pointer("/choices/0/delta/citations"))
    .and_then(Value::as_array);
  if let Some(items) = sources {
    for (idx, item) in items.iter().enumerate() {
      let url = item
        .as_str()
        .or_else(|| item.get("url").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
      if let Some(u) = url {
        let cite_idx = item
          .get("index")
          .and_then(Value::as_u64)
          .and_then(|n| usize::try_from(n).ok())
          .unwrap_or(idx + 1);
        citations.push((cite_idx, u.to_owned()));
      }
    }
  }
  citations
}

/// Stateful four-protocol incremental SSE decoder: Responses and Anthropic
/// delegate to `llm_adapter::backend::IncrementalStreamParser`, while Chat
/// Completions and Gemini project directly from the parsed JSON frame so each
/// protocol has exactly one state machine.
pub struct UpstreamStreamDecoder {
  protocol: UpstreamProtocol,
  parser: Option<IncrementalStreamParser>,
  call_slots: HashMap<String, usize>,
  used_slots: HashSet<usize>,
  next_call_slot: usize,
  chat_slot_by_wire_index: HashMap<usize, (usize, Option<String>)>,
  chat_slot_by_explicit_id: HashMap<String, usize>,
  last_chat_tool_slot: Option<usize>,
  responses_item_to_output: HashMap<String, u64>,
  responses_raw_arg_bytes: HashMap<String, usize>,
  responses_raw_round_arg_bytes: usize,
  done: bool,
}

impl UpstreamStreamDecoder {
  pub fn new(protocol: UpstreamProtocol) -> Self {
    let parser = matches!(
      protocol,
      UpstreamProtocol::OpenAiResponses | UpstreamProtocol::AnthropicMessages
    )
    .then(|| IncrementalStreamParser::new(&to_chat_protocol(protocol)));
    Self {
      protocol,
      parser,
      call_slots: HashMap::new(),
      used_slots: HashSet::new(),
      next_call_slot: 0,
      chat_slot_by_wire_index: HashMap::new(),
      chat_slot_by_explicit_id: HashMap::new(),
      last_chat_tool_slot: None,
      responses_item_to_output: HashMap::new(),
      responses_raw_arg_bytes: HashMap::new(),
      responses_raw_round_arg_bytes: 0,
      done: false,
    }
  }

  fn alloc_unused_slot(&mut self, wire_hint: Option<usize>) -> usize {
    let slot = if let Some(hint) = wire_hint
      && !self.used_slots.contains(&hint)
    {
      self.next_call_slot = self.next_call_slot.max(hint.saturating_add(1));
      hint
    } else {
      while self.used_slots.contains(&self.next_call_slot) {
        self.next_call_slot += 1;
      }
      let assigned = self.next_call_slot;
      self.next_call_slot += 1;
      assigned
    };
    self.used_slots.insert(slot);
    slot
  }

  /// Allocates a globally unique slot per `call_id`, never colliding between
  /// wire indices and monotonically allocated slots.
  fn alloc_slot_for(&mut self, call_id: &str, wire_hint: Option<usize>) -> usize {
    if let Some(&slot) = self.call_slots.get(call_id) {
      return slot;
    }
    let slot = self.alloc_unused_slot(wire_hint);
    self.call_slots.insert(call_id.to_owned(), slot);
    slot
  }

  fn extract_chat_tool_calls(&mut self, parsed: &Value, out: &mut Vec<UpstreamToolCall>) {
    let Some(calls) = parsed.pointer("/choices/0/delta/tool_calls").and_then(Value::as_array) else {
      return;
    };
    for call in calls {
      let explicit_idx = call
        .get("index")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok());
      let explicit_id = call
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
      let name = call
        .pointer("/function/name")
        .and_then(Value::as_str)
        .unwrap_or_default();
      let arguments = call
        .pointer("/function/arguments")
        .and_then(Value::as_str)
        .unwrap_or_default();
      if explicit_id.is_none() && name.is_empty() && arguments.is_empty() {
        continue;
      }

      let slot = if let Some(eid) = explicit_id
        && let Some(&existing_slot) = self.chat_slot_by_explicit_id.get(eid)
      {
        if let Some(widx) = explicit_idx {
          self
            .chat_slot_by_wire_index
            .insert(widx, (existing_slot, Some(eid.to_owned())));
        }
        existing_slot
      } else if let Some(widx) = explicit_idx {
        if let Some(&(existing_slot, ref existing_id)) = self.chat_slot_by_wire_index.get(&widx) {
          match (existing_id.as_deref(), explicit_id) {
            (Some(_), Some(new_id)) => {
              let fresh = self.alloc_unused_slot(None);
              self.chat_slot_by_explicit_id.insert(new_id.to_owned(), fresh);
              self
                .chat_slot_by_wire_index
                .insert(widx, (fresh, Some(new_id.to_owned())));
              fresh
            }
            (None, Some(new_id)) => {
              self.chat_slot_by_explicit_id.insert(new_id.to_owned(), existing_slot);
              self
                .chat_slot_by_wire_index
                .insert(widx, (existing_slot, Some(new_id.to_owned())));
              existing_slot
            }
            _ => existing_slot,
          }
        } else {
          let fresh = self.alloc_unused_slot(Some(widx));
          if let Some(eid) = explicit_id {
            self.chat_slot_by_explicit_id.insert(eid.to_owned(), fresh);
          }
          self
            .chat_slot_by_wire_index
            .insert(widx, (fresh, explicit_id.map(str::to_owned)));
          fresh
        }
      } else if let Some(eid) = explicit_id {
        let fresh = self.alloc_unused_slot(None);
        self.chat_slot_by_explicit_id.insert(eid.to_owned(), fresh);
        fresh
      } else if !name.is_empty() {
        self.alloc_unused_slot(None)
      } else if let Some(last_slot) = self.last_chat_tool_slot {
        last_slot
      } else {
        self.alloc_unused_slot(None)
      };

      self.last_chat_tool_slot = Some(slot);
      out.push(UpstreamToolCall {
        index: Some(slot),
        id: explicit_id.unwrap_or_default().to_owned(),
        name: name.to_owned(),
        arguments: arguments.to_owned(),
      });
    }
  }

  fn responses_budget_key(&mut self, parsed: &Value) -> String {
    let output_index = parsed.get("output_index").and_then(Value::as_u64);
    let item_id = parsed
      .get("item_id")
      .or_else(|| parsed.pointer("/item/id"))
      .and_then(Value::as_str)
      .filter(|s| !s.is_empty());
    if let (Some(id), Some(idx)) = (item_id, output_index) {
      self.responses_item_to_output.insert(id.to_owned(), idx);
      let out_key = format!("out:{idx}");
      let item_key = format!("item:{id}");
      if let Some(migrated) = self.responses_raw_arg_bytes.remove(&item_key) {
        let entry = self.responses_raw_arg_bytes.entry(out_key.clone()).or_insert(0);
        *entry = entry.saturating_add(migrated);
      }
      return out_key;
    }
    if let Some(idx) = output_index {
      return format!("out:{idx}");
    }
    if let Some(id) = item_id {
      if let Some(&idx) = self.responses_item_to_output.get(id) {
        return format!("out:{idx}");
      }
      return format!("item:{id}");
    }
    "default".to_owned()
  }

  fn check_responses_raw_budget(&mut self, parsed: &Value) -> bool {
    let key = self.responses_budget_key(parsed);
    match parsed.get("type").and_then(Value::as_str) {
      Some("response.function_call_arguments.delta" | "response.function_call.delta") => {
        let delta_len = [
          parsed.get("delta"),
          parsed.get("arguments_delta"),
          parsed.get("arguments"),
        ]
        .into_iter()
        .flatten()
        .find_map(Value::as_str)
        .map_or(0, str::len);
        let entry = self.responses_raw_arg_bytes.entry(key).or_insert(0);
        *entry = entry.saturating_add(delta_len);
        self.responses_raw_round_arg_bytes = self.responses_raw_round_arg_bytes.saturating_add(delta_len);
        *entry <= MAX_TOOL_ARGS_BYTES && self.responses_raw_round_arg_bytes <= MAX_ROUND_TOOL_ARGS_BYTES
      }
      Some("response.function_call_arguments.done" | "response.function_call.done" | "response.output_item.done") => {
        let Some(args) = [parsed.get("arguments"), parsed.pointer("/item/arguments")]
          .into_iter()
          .flatten()
          .find_map(Value::as_str)
        else {
          return true;
        };
        let len = args.len();
        let prev = self.responses_raw_arg_bytes.insert(key, len).unwrap_or(0);
        self.responses_raw_round_arg_bytes = self
          .responses_raw_round_arg_bytes
          .saturating_sub(prev)
          .saturating_add(len);
        len <= MAX_TOOL_ARGS_BYTES && self.responses_raw_round_arg_bytes <= MAX_ROUND_TOOL_ARGS_BYTES
      }
      _ => true,
    }
  }

  pub fn push_data(&mut self, data: &str) -> ParsedSseChunk {
    if self.done {
      return ParsedSseChunk::default();
    }
    if data == "[DONE]" {
      if self.protocol != UpstreamProtocol::OpenAiChatCompletions {
        return ParsedSseChunk::default();
      }
      self.done = true;
      return ParsedSseChunk {
        done: true,
        ..ParsedSseChunk::default()
      };
    }

    let Ok(parsed) = serde_json::from_str::<Value>(data) else {
      return ParsedSseChunk::default();
    };

    let mut chunk = ParsedSseChunk::default();
    let mut wire_indices: VecDeque<Option<usize>> = VecDeque::new();

    match self.protocol {
      UpstreamProtocol::OpenAiChatCompletions => {
        if parsed.get("error").is_some_and(|e| !e.is_null()) {
          self.done = true;
          chunk.error = Some("upstream provider stream error".to_owned());
          return chunk;
        }
        chunk.delta = parsed
          .pointer("/choices/0/delta/content")
          .and_then(Value::as_str)
          .filter(|s| !s.is_empty())
          .map(str::to_owned);
        chunk.reasoning = parsed
          .pointer("/choices/0/delta/reasoning_content")
          .or_else(|| parsed.pointer("/choices/0/delta/reasoning"))
          .and_then(Value::as_str)
          .filter(|s| !s.is_empty())
          .map(str::to_owned);
        chunk.citations = extract_openai_citations(&parsed);
        chunk.usage = parsed
          .get("usage")
          .and_then(|u| parse_raw_usage(u, "prompt_tokens", "completion_tokens", "total_tokens"));
        self.extract_chat_tool_calls(&parsed, &mut chunk.tool_calls);
        return chunk;
      }
      UpstreamProtocol::OpenAiResponses => {
        if let Some(idx) = parsed
          .get("output_index")
          .and_then(Value::as_u64)
          .and_then(|n| usize::try_from(n).ok())
        {
          wire_indices.push_back(Some(idx));
        }
        if let Some("response.failed" | "response.incomplete" | "response.cancelled" | "error") =
          parsed.get("type").and_then(Value::as_str)
        {
          self.done = true;
          chunk.error = Some("upstream provider stream incomplete or failed".to_owned());
          return chunk;
        }
        if !self.check_responses_raw_budget(&parsed) {
          self.done = true;
          chunk.budget_exceeded = true;
          return chunk;
        }
      }
      UpstreamProtocol::AnthropicMessages => {
        if let Some(idx) = parsed
          .get("index")
          .and_then(Value::as_u64)
          .and_then(|n| usize::try_from(n).ok())
        {
          wire_indices.push_back(Some(idx));
        }
        match parsed.get("type").and_then(Value::as_str) {
          Some("message_delta") if parsed.pointer("/delta/stop_reason").and_then(Value::as_str) == Some("refusal") => {
            self.done = true;
            chunk.error = Some("upstream provider stream refused".to_owned());
            return chunk;
          }
          Some("error") => {
            self.done = true;
            chunk.error = Some("upstream provider stream error".to_owned());
            return chunk;
          }
          Some("message_start") => {
            chunk.usage = parsed
              .pointer("/message/usage")
              .and_then(|u| parse_raw_usage(u, "input_tokens", "output_tokens", "total_tokens"));
          }
          Some("message_delta") => {
            chunk.usage = parsed
              .get("usage")
              .and_then(|u| parse_raw_usage(u, "input_tokens", "output_tokens", "total_tokens"));
          }
          _ => {}
        }
      }
      UpstreamProtocol::GeminiStreamGenerateContent => {
        if parsed.get("error").is_some_and(|e| !e.is_null()) {
          self.done = true;
          chunk.error = Some("upstream provider stream error".to_owned());
          return chunk;
        }
        let finish_reason = parsed
          .pointer("/candidates/0/finishReason")
          .and_then(Value::as_str)
          .filter(|r| !r.is_empty());
        match finish_reason {
          Some("STOP" | "MAX_TOKENS") => {
            self.done = true;
            chunk.done = true;
          }
          Some(other) => {
            self.done = true;
            chunk.error = Some(format!("upstream provider stopped with reason: {other}"));
            return chunk;
          }
          None => {}
        }
        let mut text = String::new();
        let mut reasoning = String::new();
        if let Some(parts) = parsed.pointer("/candidates/0/content/parts").and_then(Value::as_array) {
          for part in parts {
            if let Some(piece) = part.get("text").and_then(Value::as_str) {
              if part.get("thought").and_then(Value::as_bool) == Some(true) {
                reasoning.push_str(piece);
              } else {
                text.push_str(piece);
              }
            }
            if let Some(fc) = part.get("functionCall").and_then(Value::as_object)
              && let Some(name) = fc.get("name").and_then(Value::as_str)
            {
              let args = fc.get("args").map(Value::to_string).unwrap_or_else(|| "{}".to_owned());
              let seq = GEMINI_CALL_SEQ.fetch_add(1, Ordering::Relaxed);
              chunk.tool_calls.push(UpstreamToolCall {
                index: None,
                id: format!("gemini-{name}-{seq}"),
                name: name.to_owned(),
                arguments: args,
              });
            }
          }
        }
        if !text.is_empty() {
          chunk.delta = Some(text);
        }
        if !reasoning.is_empty() {
          chunk.reasoning = Some(reasoning);
        }
        if let Some(chunks) = parsed
          .pointer("/candidates/0/groundingMetadata/groundingChunks")
          .and_then(Value::as_array)
        {
          for (idx, item) in chunks.iter().enumerate() {
            if let Some(uri) = item.pointer("/web/uri").and_then(Value::as_str) {
              chunk.citations.push((idx + 1, uri.to_owned()));
            }
          }
        }
        chunk.usage = parsed
          .get("usageMetadata")
          .and_then(|u| parse_raw_usage(u, "promptTokenCount", "candidatesTokenCount", "totalTokenCount"));
        return chunk;
      }
    }

    let Some(parser) = self.parser.as_mut() else {
      return chunk;
    };
    match parser.push_frame(SseFrame {
      event: None,
      data: data.to_owned(),
    }) {
      Ok(events) => self.project_events(events, &mut wire_indices, &mut chunk),
      Err(err) => {
        self.done = true;
        chunk.error = Some(err.to_string());
        return chunk;
      }
    }
    chunk
  }

  fn project_events(
    &mut self,
    events: Vec<StreamEvent>,
    wire_indices: &mut VecDeque<Option<usize>>,
    chunk: &mut ParsedSseChunk,
  ) {
    let mut text = String::new();
    let mut reasoning = String::new();

    for event in events {
      match event {
        StreamEvent::TextDelta { text: piece } => text.push_str(&piece),
        StreamEvent::ReasoningDelta { text: piece } => reasoning.push_str(&piece),
        StreamEvent::ToolCallDelta {
          call_id,
          name,
          arguments_delta,
        } => {
          let wire_hint = wire_indices.pop_front().flatten();
          let slot = self.alloc_slot_for(&call_id, wire_hint);
          let name_str = name.unwrap_or_default();
          if !call_id.is_empty() || !name_str.is_empty() || !arguments_delta.is_empty() {
            chunk.tool_calls.push(UpstreamToolCall {
              index: Some(slot),
              id: call_id,
              name: name_str,
              arguments: arguments_delta,
            });
          }
        }
        StreamEvent::ToolCall {
          call_id,
          name,
          arguments,
          ..
        } => {
          let args_str = arguments.to_string();
          if args_str.len() > MAX_TOOL_ARGS_BYTES {
            self.done = true;
            chunk.budget_exceeded = true;
            return;
          }
          let wire_hint = wire_indices.pop_front().flatten();
          let slot = self.alloc_slot_for(&call_id, wire_hint);
          chunk.final_tool_calls.push(UpstreamToolCall {
            index: Some(slot),
            id: call_id,
            name,
            arguments: args_str,
          });
        }
        StreamEvent::Citation { index, url } => {
          chunk.citations.push((index, url));
        }
        StreamEvent::Usage { usage } if self.protocol != UpstreamProtocol::AnthropicMessages => {
          if let Some(u) = core_usage_to_token_usage(&usage) {
            chunk.usage.get_or_insert_with(TokenUsage::default).update_in_round(u);
          }
        }
        StreamEvent::Done { usage, .. } => {
          if self.protocol != UpstreamProtocol::AnthropicMessages
            && let Some(raw) = usage
            && let Some(u) = core_usage_to_token_usage(&raw)
          {
            chunk.usage.get_or_insert_with(TokenUsage::default).update_in_round(u);
          }
          self.done = true;
          chunk.done = true;
        }
        StreamEvent::Error { message, .. } => {
          self.done = true;
          chunk.done = false;
          chunk.error = Some(message);
        }
        StreamEvent::Usage { .. }
        | StreamEvent::MessageStart { .. }
        | StreamEvent::ReasoningSignature { .. }
        | StreamEvent::RefusalDelta { .. }
        | StreamEvent::ToolResult { .. } => {}
      }
    }

    if !text.is_empty() {
      chunk.delta = Some(text);
    }
    if !reasoning.is_empty() {
      chunk.reasoning = Some(reasoning);
    }
  }
}

#[derive(Debug)]
pub(super) enum UpstreamStreamError {
  Transport(String),
  LineTooLong,
  BudgetExceeded,
  ProviderError(String),
}

/// Bounded, byte-safe SSE stream reader that decodes an upstream HTTP response
/// into `ParsedSseChunk`s via `UpstreamStreamDecoder`.
pub(super) struct UpstreamSseReader {
  stream: Pin<Box<dyn Stream<Item = Result<axum::body::Bytes, String>> + Send>>,
  decoder: UpstreamStreamDecoder,
  api_key: String,
  line_buf: Vec<u8>,
  pending: VecDeque<ParsedSseChunk>,
  finished: bool,
  eof_flushed: bool,
}

impl UpstreamSseReader {
  pub(super) fn new(response: reqwest::Response, protocol: UpstreamProtocol, api_key: &str) -> Self {
    Self::from_stream(
      response.bytes_stream().map(|res| res.map_err(|err| err.to_string())),
      protocol,
      api_key,
    )
  }

  pub(super) fn from_stream<S>(stream: S, protocol: UpstreamProtocol, api_key: &str) -> Self
  where
    S: Stream<Item = Result<axum::body::Bytes, String>> + Send + 'static,
  {
    Self {
      stream: Box::pin(stream),
      decoder: UpstreamStreamDecoder::new(protocol),
      api_key: api_key.to_owned(),
      line_buf: Vec::new(),
      pending: VecDeque::new(),
      finished: false,
      eof_flushed: false,
    }
  }

  pub(super) fn is_finished(&self) -> bool {
    self.finished
  }

  /// Waits for the next decoded SSE chunk while waking immediately if the
  /// downstream receiver closes; returns `None` when downstream closed.
  pub(super) async fn next_chunk_until_closed(
    &mut self,
    closed: impl Future<Output = ()>,
    is_closed: impl Fn() -> bool,
  ) -> Option<Result<Option<ParsedSseChunk>, UpstreamStreamError>> {
    let next = tokio::select! {
      biased;
      _ = closed => return None,
      res = self.next_chunk() => res,
    };
    if is_closed() {
      return None;
    }
    Some(next)
  }

  pub(super) async fn next_chunk(&mut self) -> Result<Option<ParsedSseChunk>, UpstreamStreamError> {
    loop {
      if let Some(parsed) = self.pending.pop_front() {
        if parsed.budget_exceeded {
          return Err(UpstreamStreamError::BudgetExceeded);
        }
        if let Some(err_msg) = parsed.error {
          return Err(UpstreamStreamError::ProviderError(sanitize_byok_error(
            &err_msg,
            Some(&self.api_key),
          )));
        }
        if parsed.done {
          self.finished = true;
        }
        return Ok(Some(parsed));
      }
      if self.finished || self.eof_flushed {
        return Ok(None);
      }

      match self.stream.next().await {
        Some(Ok(bytes)) => {
          self.line_buf.extend_from_slice(&bytes);
          let decoder = &mut self.decoder;
          let pending = &mut self.pending;
          drain_bounded_sse_lines(&mut self.line_buf, PROVIDER_MAX_SSE_LINE_BYTES, |line| {
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
              return Ok(false);
            };
            let parsed = decoder.push_data(data);
            let stop = parsed.done || parsed.error.is_some() || parsed.budget_exceeded;
            pending.push_back(parsed);
            Ok(stop)
          })
          .map_err(|_| UpstreamStreamError::LineTooLong)?;
        }
        Some(Err(err)) => {
          return Err(UpstreamStreamError::Transport(sanitize_byok_error(
            &err,
            Some(&self.api_key),
          )));
        }
        None => {
          self.eof_flushed = true;
          if !self.line_buf.is_empty() {
            if self.line_buf.len() > PROVIDER_MAX_SSE_LINE_BYTES {
              return Err(UpstreamStreamError::LineTooLong);
            }
            let tail = String::from_utf8_lossy(&self.line_buf);
            if let Some(data) = tail.trim().strip_prefix("data:").map(str::trim) {
              self.pending.push_back(self.decoder.push_data(data));
            }
            self.line_buf.clear();
          }
        }
      }
    }
  }
}
