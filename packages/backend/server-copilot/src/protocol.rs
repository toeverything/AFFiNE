#[cfg(any(test, feature = "test-support"))]
use super::upstream_stream::UpstreamStreamDecoder;

pub(super) use super::protocol_build::{
  build_upstream_request, build_upstream_request_with_schema, build_upstream_request_with_tools, resolve_protocol,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpstreamProtocol {
  OpenAiChatCompletions,
  OpenAiResponses,
  AnthropicMessages,
  GeminiStreamGenerateContent,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UpstreamToolCall {
  pub index: Option<usize>,
  pub id: String,
  pub name: String,
  pub arguments: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TokenUsage {
  pub prompt_tokens: i32,
  pub completion_tokens: i32,
  pub total_tokens: i32,
}

impl TokenUsage {
  pub fn update_in_round(&mut self, other: Self) {
    self.prompt_tokens = self.prompt_tokens.max(other.prompt_tokens);
    self.completion_tokens = self.completion_tokens.max(other.completion_tokens);
    let derived = self.prompt_tokens.saturating_add(self.completion_tokens);
    self.total_tokens = self.total_tokens.max(other.total_tokens).max(derived);
  }

  pub fn accumulate_round(&mut self, round: Self) {
    self.prompt_tokens = self.prompt_tokens.saturating_add(round.prompt_tokens);
    self.completion_tokens = self.completion_tokens.saturating_add(round.completion_tokens);
    self.total_tokens = self
      .total_tokens
      .saturating_add(round.total_tokens)
      .max(self.prompt_tokens.saturating_add(self.completion_tokens));
  }

  pub fn has_any(self) -> bool {
    self.prompt_tokens > 0 || self.completion_tokens > 0 || self.total_tokens > 0
  }
}

#[derive(Default)]
pub struct ParsedSseChunk {
  pub delta: Option<String>,
  pub reasoning: Option<String>,
  pub tool_calls: Vec<UpstreamToolCall>,
  pub final_tool_calls: Vec<UpstreamToolCall>,
  pub citations: Vec<(usize, String)>,
  pub usage: Option<TokenUsage>,
  pub done: bool,
  pub budget_exceeded: bool,
  pub error: Option<String>,
}

#[cfg(any(test, feature = "test-support"))]
pub fn parse_sse_data(protocol: UpstreamProtocol, data: &str) -> ParsedSseChunk {
  UpstreamStreamDecoder::new(protocol).push_data(data)
}
