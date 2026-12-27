use std::{
  sync::{Arc, OnceLock},
  time::Duration,
};

use futures_util::StreamExt;
use llm_adapter::backend::{
  BackendError, BackendHttpClient, HttpBody, HttpFailureContext, HttpFailureKind, HttpFailureStage, HttpRawRequest,
  HttpRawResponse, HttpRequest, HttpResponse,
};
use reqwest::Client;
use serde_json::Value;
use zeroize::Zeroizing;

use super::sanitize_byok_error;

pub(super) const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const PROBE_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_PROBE_ERROR_BODY_BYTES: usize = 16 * 1024;
const MAX_PROBE_ERROR_LOG_BYTES: usize = 512;
const MAX_PROBE_OK_BODY_BYTES: usize = 1024 * 1024;
const MAX_CONCURRENT_PROBE_TASKS: usize = 8;

static PROBE_BLOCKING_SEMAPHORE: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();

pub(super) fn probe_blocking_semaphore() -> &'static Arc<tokio::sync::Semaphore> {
  PROBE_BLOCKING_SEMAPHORE.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PROBE_TASKS)))
}

pub(super) async fn run_bounded_probe_blocking<F, R>(
  semaphore: &Arc<tokio::sync::Semaphore>,
  deadline: tokio::time::Instant,
  f: F,
) -> Option<R>
where
  F: FnOnce() -> R + Send + 'static,
  R: Send + 'static,
{
  let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
  if remaining.is_zero() {
    return None;
  }
  let permit = tokio::time::timeout(remaining, Arc::clone(semaphore).acquire_owned())
    .await
    .ok()?
    .ok()?;
  let remaining_after = deadline.saturating_duration_since(tokio::time::Instant::now());
  if remaining_after.is_zero() {
    drop(permit);
    return None;
  }
  tokio::time::timeout(
    remaining_after,
    tokio::task::spawn_blocking(move || {
      let _permit = permit;
      f()
    }),
  )
  .await
  .ok()?
  .ok()
}

enum ReadBodyError {
  Io(reqwest::Error),
  Overflow,
}

pub(super) struct SsrfPinnedProbeHttpClient {
  pub(super) client: Client,
  pub(super) handle: tokio::runtime::Handle,
  pub(super) deadline: tokio::time::Instant,
  pub(super) credential: Zeroizing<String>,
  pub(super) provider: String,
  pub(super) operation: String,
}

impl SsrfPinnedProbeHttpClient {
  fn effective_timeout(&self, request_timeout_ms: Option<u64>) -> Result<Duration, BackendError> {
    let remaining = self.deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
      return Err(BackendError::Timeout {
        message: "BYOK probe total budget exhausted".to_string(),
        context: Some(HttpFailureContext {
          stage: HttpFailureStage::Send,
          kind: HttpFailureKind::Timeout,
          received_bytes: None,
        }),
      });
    }
    let mut cap = remaining.min(PROBE_REQUEST_TIMEOUT);
    if let Some(ms) = request_timeout_ms {
      cap = cap.min(Duration::from_millis(ms));
    }
    Ok(cap)
  }

  fn map_reqwest_err(&self, err: reqwest::Error, stage: HttpFailureStage) -> BackendError {
    let sanitized = sanitize_byok_error(&err.to_string(), Some(self.credential.as_str()));
    tracing::warn!(
      provider = %self.provider,
      operation = %self.operation,
      error = %sanitized,
      "BYOK probe request failed"
    );
    if err.is_timeout() {
      BackendError::Timeout {
        message: sanitized,
        context: Some(HttpFailureContext {
          stage,
          kind: HttpFailureKind::Timeout,
          received_bytes: None,
        }),
      }
    } else {
      let kind = if stage == HttpFailureStage::BodyRead {
        HttpFailureKind::Body
      } else {
        HttpFailureKind::Connect
      };
      BackendError::Transport {
        message: sanitized,
        context: Some(HttpFailureContext {
          stage,
          kind,
          received_bytes: None,
        }),
      }
    }
  }
}

impl BackendHttpClient for SsrfPinnedProbeHttpClient {
  fn post_json(&self, request: HttpRequest) -> Result<HttpResponse, BackendError> {
    let timeout = self.effective_timeout(request.timeout_ms)?;
    let HttpBody::Json(payload) = &request.body else {
      return Err(BackendError::InvalidConfig {
        message: "BYOK probe only supports JSON request bodies".to_string(),
      });
    };
    let mut builder = self.client.post(&request.url).json(payload);
    for (name, value) in &request.headers {
      builder = builder.header(name, value);
    }
    self.handle.block_on(async move {
      let resp = tokio::time::timeout(timeout, builder.send())
        .await
        .map_err(|_| BackendError::Timeout {
          message: "BYOK probe request timed out".to_string(),
          context: Some(HttpFailureContext {
            stage: HttpFailureStage::Send,
            kind: HttpFailureKind::Timeout,
            received_bytes: None,
          }),
        })?
        .map_err(|err| self.map_reqwest_err(err, HttpFailureStage::Send))?;

      let status = resp.status();
      if !status.is_success() {
        let raw_bytes = tokio::time::timeout(timeout, read_bounded_body(resp, MAX_PROBE_ERROR_BODY_BYTES, false))
          .await
          .map_err(|_| BackendError::Timeout {
            message: "BYOK probe error response body timed out".to_string(),
            context: Some(HttpFailureContext {
              stage: HttpFailureStage::BodyRead,
              kind: HttpFailureKind::Timeout,
              received_bytes: None,
            }),
          })?
          .map_err(|err| match err {
            ReadBodyError::Io(io_err) => self.map_reqwest_err(io_err, HttpFailureStage::BodyRead),
            ReadBodyError::Overflow => BackendError::InvalidResponse {
              field: "body",
              message: "BYOK probe error response body exceeded limit".to_string(),
            },
          })?;
        let raw = String::from_utf8_lossy(&raw_bytes);
        let sanitized = sanitize_byok_error(&raw, Some(self.credential.as_str()));
        let logged = truncate_utf8(&sanitized, MAX_PROBE_ERROR_LOG_BYTES).to_string();
        tracing::debug!(
          provider = %self.provider,
          operation = %self.operation,
          status = %status.as_u16(),
          body = %logged,
          "BYOK probe non-2xx"
        );
        return Err(BackendError::UpstreamStatus {
          status: status.as_u16(),
          body: logged,
        });
      }

      let bytes = tokio::time::timeout(timeout, read_bounded_body(resp, MAX_PROBE_OK_BODY_BYTES, true))
        .await
        .map_err(|_| BackendError::Timeout {
          message: "BYOK probe response body timed out".to_string(),
          context: Some(HttpFailureContext {
            stage: HttpFailureStage::BodyRead,
            kind: HttpFailureKind::Timeout,
            received_bytes: None,
          }),
        })?
        .map_err(|err| match err {
          ReadBodyError::Io(io_err) => self.map_reqwest_err(io_err, HttpFailureStage::BodyRead),
          ReadBodyError::Overflow => BackendError::InvalidResponse {
            field: "body",
            message: "BYOK probe response body exceeded 1 MiB limit".to_string(),
          },
        })?;
      let body = serde_json::from_slice::<Value>(&bytes).map_err(BackendError::Json)?;
      Ok(HttpResponse {
        status: status.as_u16(),
        body,
      })
    })
  }

  fn execute(&self, _request: HttpRawRequest) -> Result<HttpRawResponse, BackendError> {
    Err(BackendError::InvalidConfig {
      message: "BYOK probe only supports JSON requests".to_string(),
    })
  }

  fn post_sse(
    &self,
    _request: HttpRequest,
    _on_chunk: &mut dyn FnMut(&str) -> Result<(), BackendError>,
  ) -> Result<(), BackendError> {
    Err(BackendError::InvalidConfig {
      message: "BYOK probe does not support SSE streaming".to_string(),
    })
  }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
  if s.len() <= max_bytes {
    return s;
  }
  let mut idx = max_bytes;
  while idx > 0 && !s.is_char_boundary(idx) {
    idx -= 1;
  }
  &s[..idx]
}

async fn read_bounded_body(
  response: reqwest::Response,
  max_bytes: usize,
  fail_on_overflow: bool,
) -> Result<Vec<u8>, ReadBodyError> {
  let mut stream = response.bytes_stream();
  let mut buf = Vec::new();
  while let Some(chunk) = stream.next().await {
    let chunk = chunk.map_err(ReadBodyError::Io)?;
    if fail_on_overflow {
      if buf.len().saturating_add(chunk.len()) > max_bytes {
        return Err(ReadBodyError::Overflow);
      }
      buf.extend_from_slice(&chunk);
    } else if buf.len() < max_bytes {
      let remain = (max_bytes - buf.len()).min(chunk.len());
      buf.extend_from_slice(&chunk[..remain]);
    }
  }
  Ok(buf)
}

pub(super) fn backend_error_kind(error: &BackendError) -> &'static str {
  match error {
    BackendError::UpstreamStatus { status, .. } => match *status {
      401 => "authentication",
      403 => "permission",
      404 => "not_found",
      429 => "rate_limited",
      500..=599 => "unavailable",
      _ => "rejected",
    },
    BackendError::Transport { .. } => "transport",
    BackendError::Timeout { .. } => "timeout",
    BackendError::InvalidConfig { .. } | BackendError::InvalidRequest { .. } => "unsupported_operation",
    BackendError::InvalidResponse { .. }
    | BackendError::InvalidStructuredOutput { .. }
    | BackendError::Json(_)
    | BackendError::Stream(_) => "invalid_response",
    BackendError::NoBackendAvailable => "unavailable",
  }
}
