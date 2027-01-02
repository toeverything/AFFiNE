use std::{collections::HashSet, time::Duration};

use chrono::Utc;
use llm_adapter::{
  backend::{BackendHttpClient, BackendProvider},
  capability::{
    AttachmentKind, AttachmentSource, DeclaredModelCapability, ModelFeature, ModelInput, ModelOutput,
    ModelRequirements, declared_model_matches,
  },
  core::{
    CoreContent, CoreMessage, CoreRequest, CoreRole, CoreToolChoice, CoreToolDefinition, EmbeddingRequest,
    ImageOptions, ImageProviderOptions, ImageRequest, ReasoningConfig, RerankCandidate, RerankRequest,
    StructuredRequest,
  },
  router::{ExecutableRequest, ExecutableResponse, dispatch_prepared_route},
  target::{BackendCredential, BackendOperation, EgressPolicy, OpenAiDialect, prepare_backend_target},
};
use reqwest::{Client, redirect::Policy};
use serde_json::json;
use zeroize::Zeroizing;

use super::{
  ByokEndpoint, ByokPolicy, ByokProfileDefinition,
  byok_probe_http::{
    PROBE_CONNECT_TIMEOUT, PROBE_REQUEST_TIMEOUT, SsrfPinnedProbeHttpClient, backend_error_kind,
    probe_blocking_semaphore, run_bounded_probe_blocking,
  },
  definition_fingerprint, parse_declared_capability,
};
use server_spi::{
  ByokModelProbeCheckDto, ByokModelProbeDto, ByokProbeCheckSpiInput, ByokProbeResultDto, ByokProbeStatusDto,
};
use server_types::DomainError;

const PROBE_TOTAL_BUDGET: Duration = Duration::from_secs(60);
const MAX_PROBE_CHECKS: usize = 32;
const PROBE_MAX_TOKENS: u32 = 1024;

pub(super) async fn execute_probe(
  provider: &str,
  definition: &ByokProfileDefinition,
  credential: Zeroizing<String>,
  policy: &ByokPolicy,
  checks: Vec<ByokProbeCheckSpiInput>,
) -> Result<ByokProbeResultDto, DomainError> {
  if checks.len() > MAX_PROBE_CHECKS {
    return Err(DomainError::Validation("too many BYOK probe checks".to_string()));
  }
  let verified_endpoint = policy.admit_and_resolve(provider, &definition.endpoint).await?;

  let tested_at_ms = Utc::now().timestamp_millis();
  let mut requested = Vec::with_capacity(checks.len());
  let mut requested_set = HashSet::new();
  for check in checks {
    let key = (check.model_id, check.operation);
    if !requested_set.insert(key.clone()) {
      return Err(DomainError::Validation("duplicate BYOK probe check".to_string()));
    }
    if !matches!(
      key.1.as_str(),
      "chat" | "structured" | "tool_calling" | "vision" | "embedding" | "rerank" | "image" | "transcript"
    ) {
      return Err(DomainError::Validation("unknown BYOK probe operation".to_string()));
    }
    requested.push(key);
  }
  if requested
    .iter()
    .any(|(model_id, _)| !definition.models.iter().any(|model| &model.model_id == model_id))
  {
    return Err(DomainError::Validation("BYOK probe model not found".to_string()));
  }

  let mut builder = Client::builder()
    .redirect(Policy::none())
    .no_proxy()
    .connect_timeout(PROBE_CONNECT_TIMEOUT)
    .timeout(PROBE_REQUEST_TIMEOUT);
  if let Some(verified) = &verified_endpoint {
    builder = builder.resolve_to_addrs(&verified.host, &verified.addrs);
  }
  let client = builder
    .build()
    .map_err(|_| DomainError::Internal("initialize BYOK probe HTTP client failed".to_string()))?;

  let handle = tokio::runtime::Handle::current();
  let deadline = tokio::time::Instant::now() + PROBE_TOTAL_BUDGET;
  let allow_private = policy.project().private_endpoint_supported
    || (matches!(definition.endpoint, ByokEndpoint::ProviderDefault)
      && policy.provider_base_url_override(provider).is_some());
  let egress_policy = if allow_private {
    EgressPolicy::AllowPrivate
  } else {
    EgressPolicy::PublicOnly
  };
  let override_url = policy.provider_base_url_override(provider).map(str::to_string);

  let mut models = Vec::new();
  for model in &definition.models {
    let model_checks: Vec<String> = requested
      .iter()
      .filter(|(model_id, _)| model_id == &model.model_id)
      .map(|(_, operation)| operation.clone())
      .collect();
    if model_checks.is_empty() {
      continue;
    }
    let declared = model
      .capabilities
      .iter()
      .map(parse_declared_capability)
      .collect::<Result<Vec<_>, _>>()?;
    let mut outputs = Vec::with_capacity(model_checks.len());
    for operation in model_checks {
      let status = if !model.enabled {
        failed(tested_at_ms, "model_disabled")
      } else if !operation_declared(&declared, &operation) {
        failed(tested_at_ms, "capability_not_declared")
      } else if matches!(operation.as_str(), "vision" | "transcript") {
        not_tested()
      } else {
        let http_client = SsrfPinnedProbeHttpClient {
          client: client.clone(),
          handle: handle.clone(),
          deadline,
          credential: credential.clone(),
          provider: provider.to_string(),
          operation: operation.clone(),
        };
        let provider_owned = provider.to_string();
        let endpoint_owned = definition.endpoint.clone();
        let model_owned = model.model_id.clone();
        let cred_owned = credential.clone();
        let op_owned = operation.clone();
        let override_owned = override_url.clone();
        run_bounded_probe_blocking(probe_blocking_semaphore(), deadline, move || {
          dispatch_check(
            &http_client,
            &provider_owned,
            &endpoint_owned,
            override_owned.as_deref(),
            &model_owned,
            cred_owned.as_str().to_string(),
            &op_owned,
            egress_policy,
          )
        })
        .await
        .unwrap_or_else(|| failed(Utc::now().timestamp_millis(), "timeout"))
      };
      outputs.push(ByokModelProbeCheckDto { operation, status });
    }
    models.push(ByokModelProbeDto {
      model_id: model.model_id.clone(),
      checks: outputs,
    });
  }

  let connection = connection_status(tested_at_ms, &models);
  Ok(ByokProbeResultDto {
    definition_fingerprint: definition_fingerprint(definition),
    stale: false,
    connection,
    models,
  })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_check(
  http_client: &dyn BackendHttpClient,
  provider_str: &str,
  endpoint: &ByokEndpoint,
  provider_override_url: Option<&str>,
  model_id: &str,
  credential: String,
  operation: &str,
  egress_policy: EgressPolicy,
) -> ByokProbeStatusDto {
  let checked_at = Utc::now().timestamp_millis();
  let operation_kind = match operation {
    "chat" | "tool_calling" => BackendOperation::Chat,
    "structured" => BackendOperation::Structured,
    "embedding" => BackendOperation::Embedding,
    "rerank" => BackendOperation::Rerank,
    "image" => BackendOperation::Image,
    _ => return not_tested(),
  };
  let provider = match provider_str.parse::<BackendProvider>() {
    Ok(provider) => provider,
    Err(_) => return failed(checked_at, "unsupported_provider"),
  };
  let dialect = match endpoint {
    ByokEndpoint::ProviderDefault => None,
    ByokEndpoint::OpenAiCompatible { dialect, .. } => match dialect.as_deref() {
      Some("responses") => Some(OpenAiDialect::Responses),
      _ => Some(OpenAiDialect::ChatCompletions),
    },
  };
  let target = (|| {
    let layer = provider.default_request_layer(operation_kind, dialect)?;
    let endpoint_url = match endpoint {
      ByokEndpoint::ProviderDefault => match provider_override_url {
        Some(override_url) => normalize_override_endpoint(provider_str, override_url),
        None => provider.endpoint(&json!({}))?,
      },
      ByokEndpoint::OpenAiCompatible { url, .. } => url.clone(),
    };
    prepare_backend_target(
      layer,
      operation_kind,
      model_id.to_string(),
      &endpoint_url,
      Some(PROBE_REQUEST_TIMEOUT.as_millis() as u64),
      egress_policy,
    )
  })();
  let target = match target {
    Ok(target) => target,
    Err(_) => return failed(checked_at, "unsupported_operation"),
  };
  let route = match target.bind(
    BackendCredential::new(credential),
    probe_request_for_operation(operation, endpoint),
  ) {
    Ok(route) => route,
    Err(_) => return failed(checked_at, "invalid_probe_request"),
  };
  match dispatch_prepared_route(http_client, &route) {
    Ok(ExecutableResponse::Chat(response)) => {
      let valid = if operation == "tool_calling" {
        response
          .message
          .content
          .iter()
          .any(|content| matches!(content, CoreContent::ToolCall { name, .. } if name == "byok_probe"))
      } else {
        response
          .message
          .content
          .iter()
          .any(|content| matches!(content, CoreContent::Text { text } if !text.trim().is_empty()))
      };
      if valid {
        verified(checked_at)
      } else {
        failed(checked_at, "invalid_response")
      }
    }
    Ok(ExecutableResponse::Structured(response)) => {
      // Matches the exact probe schema: { type: "object", properties: { ok: { type: "boolean" } }, required: ["ok"], additionalProperties: false }.
      let valid = response.output_json.as_ref().is_some_and(|output| {
        output
          .as_object()
          .is_some_and(|obj| obj.len() == 1 && obj.get("ok").and_then(serde_json::Value::as_bool).is_some())
      });
      if valid {
        verified(checked_at)
      } else {
        failed(checked_at, "invalid_response")
      }
    }
    Ok(ExecutableResponse::Embedding(response)) if operation == "embedding" && !response.embeddings.is_empty() => {
      verified(checked_at)
    }
    Ok(ExecutableResponse::Rerank(response)) if operation == "rerank" && !response.scores.is_empty() => {
      verified(checked_at)
    }
    Ok(ExecutableResponse::Image(response)) if operation == "image" && !response.images.is_empty() => {
      verified(checked_at)
    }
    Ok(_) => failed(checked_at, "invalid_response"),
    Err(error) => failed(checked_at, backend_error_kind(&error)),
  }
}

fn normalize_override_endpoint(provider: &str, base: &str) -> String {
  let trimmed = base.trim_end_matches('/');
  match provider {
    "openai" if !trimmed.ends_with("/v1") => format!("{trimmed}/v1"),
    "gemini" if !trimmed.ends_with("/v1beta") => format!("{trimmed}/v1beta"),
    _ => trimmed.to_string(),
  }
}

fn probe_request_for_operation(operation: &str, endpoint: &ByokEndpoint) -> ExecutableRequest {
  let reasoning = || {
    matches!(endpoint, ByokEndpoint::ProviderDefault)
      .then(|| ReasoningConfig::default_only_effort("minimal").to_value())
  };
  let message = CoreMessage {
    role: CoreRole::User,
    content: vec![CoreContent::Text {
      text: match operation {
        "tool_calling" => "Call the byok_probe tool.".to_string(),
        "structured" => "Return exactly {\"ok\":true}.".to_string(),
        _ => "Reply with OK.".to_string(),
      },
    }],
  };
  match operation {
    "chat" | "tool_calling" => ExecutableRequest::Chat(CoreRequest {
      model: String::new(),
      messages: vec![message],
      stream: false,
      max_tokens: Some(PROBE_MAX_TOKENS),
      temperature: None,
      tools: if operation == "tool_calling" {
        vec![CoreToolDefinition {
          name: "byok_probe".to_string(),
          description: Some("Probe tool compatibility".to_string()),
          parameters: json!({ "type": "object", "properties": {} }),
        }]
      } else {
        vec![]
      },
      tool_choice: (operation == "tool_calling").then_some(CoreToolChoice::Specific {
        name: "byok_probe".to_string(),
      }),
      include: None,
      reasoning: reasoning(),
      response_schema: None,
      prompt_cache: None,
      parallel_tool_calls: None,
    }),
    "structured" => ExecutableRequest::Structured(StructuredRequest {
      model: String::new(),
      messages: vec![message],
      schema: json!({
        "type": "object",
        "properties": { "ok": { "type": "boolean" } },
        "required": ["ok"],
        "additionalProperties": false
      }),
      max_tokens: Some(PROBE_MAX_TOKENS),
      temperature: None,
      reasoning: reasoning(),
      strict: Some(true),
      response_mime_type: Some("application/json".to_string()),
    }),
    "embedding" => ExecutableRequest::Embedding(EmbeddingRequest {
      model: String::new(),
      inputs: vec!["BYOK probe".to_string()],
      dimensions: None,
      task_type: None,
    }),
    "rerank" => ExecutableRequest::Rerank(RerankRequest {
      model: String::new(),
      query: "probe".to_string(),
      candidates: vec![RerankCandidate {
        id: None,
        text: "probe".to_string(),
      }],
      top_n: Some(1),
    }),
    "image" => ExecutableRequest::Image(Box::new(ImageRequest::generate(
      String::new(),
      "A single black pixel".to_string(),
      ImageOptions::default(),
      ImageProviderOptions::default(),
    ))),
    _ => unreachable!("validated probe operation"),
  }
}

pub(super) fn operation_declared(declared: &[DeclaredModelCapability], operation: &str) -> bool {
  declared_model_matches(declared, &requirements(operation))
}

fn requirements(operation: &str) -> ModelRequirements {
  let (input, output, features, attachment_kinds, attachment_sources) = match operation {
    "chat" => (vec![ModelInput::Text], vec![ModelOutput::Text], vec![], vec![], vec![]),
    "structured" => (
      vec![ModelInput::Text],
      vec![ModelOutput::Structured],
      vec![],
      vec![],
      vec![],
    ),
    "tool_calling" => (
      vec![ModelInput::Text],
      vec![ModelOutput::Text],
      vec![ModelFeature::ToolCalling],
      vec![],
      vec![],
    ),
    "vision" => (
      vec![ModelInput::Text, ModelInput::Image],
      vec![ModelOutput::Text],
      vec![],
      vec![AttachmentKind::Image],
      vec![AttachmentSource::Data],
    ),
    "embedding" => (
      vec![ModelInput::Text],
      vec![ModelOutput::Embedding],
      vec![],
      vec![],
      vec![],
    ),
    "rerank" => (
      vec![ModelInput::Text],
      vec![ModelOutput::Rerank],
      vec![],
      vec![],
      vec![],
    ),
    "image" => (vec![ModelInput::Text], vec![ModelOutput::Image], vec![], vec![], vec![]),
    "transcript" => (
      vec![ModelInput::Audio],
      vec![ModelOutput::Structured],
      vec![],
      vec![AttachmentKind::Audio],
      vec![AttachmentSource::Data],
    ),
    _ => (vec![], vec![], vec![], vec![], vec![]),
  };
  ModelRequirements {
    input,
    output,
    features,
    attachment_kinds,
    attachment_sources,
  }
}

fn connection_status(tested_at_ms: i64, models: &[ByokModelProbeDto]) -> ByokProbeStatusDto {
  let statuses = models
    .iter()
    .flat_map(|model| model.checks.iter().map(|check| &check.status));
  if statuses.clone().any(|status| status.kind == "verified") {
    return verified(tested_at_ms);
  }
  if let Some(error) = statuses
    .filter(|status| status.kind == "failed")
    .filter_map(|status| status.error_kind.as_deref())
    .find(|error| is_connection_error(error))
  {
    return failed(tested_at_ms, error);
  }
  not_tested()
}

fn is_connection_error(error: &str) -> bool {
  matches!(
    error,
    "authentication"
      | "permission"
      | "not_found"
      | "rate_limited"
      | "unavailable"
      | "rejected"
      | "transport"
      | "timeout"
      | "invalid_response"
  )
}

fn status_dto(kind: &str, tested_at_ms: Option<i64>, error_kind: Option<&str>) -> ByokProbeStatusDto {
  ByokProbeStatusDto {
    kind: kind.to_string(),
    tested_at_ms,
    error_kind: error_kind.map(str::to_string),
  }
}

fn verified(tested_at_ms: i64) -> ByokProbeStatusDto {
  status_dto("verified", Some(tested_at_ms), None)
}

fn failed(tested_at_ms: i64, error: &str) -> ByokProbeStatusDto {
  status_dto("failed", Some(tested_at_ms), Some(error))
}

fn not_tested() -> ByokProbeStatusDto {
  status_dto("not_tested", None, None)
}
