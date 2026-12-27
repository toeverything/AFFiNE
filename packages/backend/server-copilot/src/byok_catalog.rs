use std::collections::{BTreeMap, BTreeSet};

use llm_adapter::capability::{
  AttachmentKind, AttachmentSource, DeclaredModelCapability, ModelFeature, ModelInput, ModelOutput,
  provider_default_capability_upper_bound,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{ByokCapability, ByokEndpoint, ByokModelDeclaration, ByokProfileDefinition};
use server_spi::{
  ByokCapabilityDto, ByokCatalogDto, ByokCatalogModelDto, ByokCatalogProviderDto, ByokEndpointDto,
  ByokModelDeclarationDto, ByokModelProbeCheckDto, ByokModelProbeDto, ByokProbeStatusDto, ByokProfileDefinitionDto,
  ByokValidationDto,
};
use server_types::DomainError;

fn status_to_json(s: &ByokProbeStatusDto) -> Value {
  json!({ "kind": s.kind, "testedAtMs": s.tested_at_ms, "errorKind": s.error_kind })
}

fn status_from_json(v: &Value) -> Result<ByokProbeStatusDto, DomainError> {
  let kind = v
    .get("kind")
    .and_then(Value::as_str)
    .ok_or_else(|| DomainError::Internal("invalid stored BYOK probe status".to_string()))?
    .to_string();
  Ok(ByokProbeStatusDto {
    kind,
    tested_at_ms: v.get("testedAtMs").and_then(Value::as_i64),
    error_kind: v.get("errorKind").and_then(Value::as_str).map(str::to_string),
  })
}

pub(super) fn validation_to_json(v: &ByokValidationDto) -> Value {
  let models: Vec<Value> = v
    .models
    .iter()
    .map(|m| {
      let checks: Vec<Value> = m
        .checks
        .iter()
        .map(|c| json!({ "operation": c.operation, "status": status_to_json(&c.status) }))
        .collect();
      json!({ "modelId": m.model_id, "checks": checks })
    })
    .collect();
  json!({
    "definitionFingerprint": v.definition_fingerprint,
    "credentialGeneration": v.credential_generation,
    "connection": status_to_json(&v.connection),
    "models": models,
  })
}

pub(super) fn validation_from_json(v: &Value) -> Result<ByokValidationDto, DomainError> {
  let fp = v
    .get("definitionFingerprint")
    .and_then(Value::as_str)
    .ok_or_else(|| DomainError::Internal("invalid stored BYOK validation".to_string()))?
    .to_string();
  let cred_gen = v
    .get("credentialGeneration")
    .and_then(Value::as_i64)
    .ok_or_else(|| DomainError::Internal("invalid stored BYOK validation".to_string()))?;
  let conn = status_from_json(
    v.get("connection")
      .ok_or_else(|| DomainError::Internal("invalid stored BYOK validation".to_string()))?,
  )?;
  let mut models = Vec::new();
  for m in v.get("models").and_then(Value::as_array).into_iter().flatten() {
    let model_id = m
      .get("modelId")
      .and_then(Value::as_str)
      .ok_or_else(|| DomainError::Internal("invalid stored BYOK validation model".to_string()))?
      .to_string();
    let mut checks = Vec::new();
    for c in m.get("checks").and_then(Value::as_array).into_iter().flatten() {
      let operation = c
        .get("operation")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::Internal("invalid stored BYOK validation check".to_string()))?
        .to_string();
      let status = status_from_json(
        c.get("status")
          .ok_or_else(|| DomainError::Internal("invalid stored BYOK validation check".to_string()))?,
      )?;
      checks.push(ByokModelProbeCheckDto { operation, status });
    }
    models.push(ByokModelProbeDto { model_id, checks });
  }
  Ok(ByokValidationDto {
    definition_fingerprint: fp,
    credential_generation: cred_gen,
    connection: conn,
    models,
  })
}

pub(super) fn byok_catalog(allowed_providers: &BTreeSet<String>) -> ByokCatalogDto {
  let variants = llm_adapter::core::default_model_registry_variants();
  let mut providers = ["openai", "anthropic", "gemini", "fal"]
    .into_iter()
    .map(|provider| (provider, BTreeMap::new()))
    .collect::<BTreeMap<_, BTreeMap<String, ByokCatalogModelDto>>>();

  for variant in variants {
    let Some(provider) = provider_for_backend(&variant.backend_kind) else {
      continue;
    };
    let Some(capabilities) = provider_default_capability_upper_bound(provider, &variant.raw_model_id) else {
      continue;
    };
    providers
      .entry(provider)
      .or_default()
      .entry(variant.raw_model_id.clone())
      .or_insert_with(|| ByokCatalogModelDto {
        model_id: variant.raw_model_id.clone(),
        display_name: variant.display_name.unwrap_or_else(|| variant.raw_model_id.clone()),
        recommended: variant
          .capabilities
          .iter()
          .any(|capability| capability.default_for_output_type == Some(true)),
        capabilities: capabilities.into_iter().map(capability_to_dto).collect(),
      });
  }

  let all_providers: Vec<ByokCatalogProviderDto> = providers
    .into_iter()
    .map(|(provider, models)| ByokCatalogProviderDto {
      provider: provider.to_string(),
      models: models.into_values().collect(),
    })
    .collect();
  let version = catalog_version(&all_providers);
  let filtered_providers = all_providers
    .into_iter()
    .filter(|p| allowed_providers.contains(&p.provider))
    .collect();
  ByokCatalogDto {
    version,
    providers: filtered_providers,
  }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HashCatalogCapability<'a> {
  input: &'a [String],
  output: &'a [String],
  features: &'a [String],
  attachment_kinds: &'a [String],
  attachment_sources: &'a [String],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HashCatalogModel<'a> {
  model_id: &'a str,
  display_name: &'a str,
  recommended: bool,
  capabilities: Vec<HashCatalogCapability<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HashCatalogProvider<'a> {
  provider: &'a str,
  models: Vec<HashCatalogModel<'a>>,
}

fn catalog_version(providers: &[ByokCatalogProviderDto]) -> String {
  let serializable: Vec<HashCatalogProvider<'_>> = providers
    .iter()
    .map(|p| HashCatalogProvider {
      provider: &p.provider,
      models: p
        .models
        .iter()
        .map(|m| HashCatalogModel {
          model_id: &m.model_id,
          display_name: &m.display_name,
          recommended: m.recommended,
          capabilities: m
            .capabilities
            .iter()
            .map(|c| HashCatalogCapability {
              input: &c.input,
              output: &c.output,
              features: &c.features,
              attachment_kinds: &c.attachment_kinds,
              attachment_sources: &c.attachment_sources,
            })
            .collect(),
        })
        .collect(),
    })
    .collect();
  let encoded = serde_json::to_vec(&serializable).expect("BYOK catalog must serialize");
  Sha256::digest(encoded)
    .iter()
    .take(8)
    .map(|byte| format!("{byte:02x}"))
    .collect()
}

fn provider_for_backend(backend: &str) -> Option<&'static str> {
  match backend {
    "openai_responses" => Some("openai"),
    "anthropic" => Some("anthropic"),
    "gemini_api" => Some("gemini"),
    "fal" => Some("fal"),
    _ => None,
  }
}

fn capability_to_dto(cap: DeclaredModelCapability) -> ByokCapabilityDto {
  ByokCapabilityDto {
    input: cap
      .input
      .iter()
      .map(|v| match v {
        ModelInput::Text => "text",
        ModelInput::Image => "image",
        ModelInput::Audio => "audio",
        ModelInput::File => "file",
      })
      .map(str::to_string)
      .collect(),
    output: cap
      .output
      .iter()
      .map(|v| match v {
        ModelOutput::Text => "text",
        ModelOutput::Object => "object",
        ModelOutput::Structured => "structured",
        ModelOutput::Embedding => "embedding",
        ModelOutput::Rerank => "rerank",
        ModelOutput::Image => "image",
      })
      .map(str::to_string)
      .collect(),
    features: cap
      .features
      .iter()
      .map(|v| match v {
        ModelFeature::ToolCalling => "tool_calling",
        ModelFeature::Reasoning => "reasoning",
        ModelFeature::WebSearch => "web_search",
      })
      .map(str::to_string)
      .collect(),
    attachment_kinds: cap
      .attachment_kinds
      .iter()
      .map(|v| match v {
        AttachmentKind::Image => "image",
        AttachmentKind::Audio => "audio",
        AttachmentKind::File => "file",
      })
      .map(str::to_string)
      .collect(),
    attachment_sources: cap
      .attachment_sources
      .iter()
      .map(|v| match v {
        AttachmentSource::Url => "url",
        AttachmentSource::Data => "data",
        AttachmentSource::Bytes => "bytes",
        AttachmentSource::FileHandle => "file_handle",
      })
      .map(str::to_string)
      .collect(),
  }
}

pub(super) fn definition_fingerprint(definition: &ByokProfileDefinition) -> String {
  let encoded = serde_json::to_vec(definition).expect("validated BYOK definition must serialize");
  Sha256::digest(encoded).iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn reconcile_validation(
  validation: Option<ByokValidationDto>,
  old_definition: &ByokProfileDefinition,
  definition: &ByokProfileDefinition,
  credential_generation: i64,
  credential_changed: bool,
) -> Option<ByokValidationDto> {
  let mut validation = validation?;
  if credential_changed || old_definition.endpoint != definition.endpoint {
    return None;
  }
  validation.models.retain(|evidence| {
    let old = old_definition
      .models
      .iter()
      .find(|model| model.model_id == evidence.model_id);
    let new = definition
      .models
      .iter()
      .find(|model| model.model_id == evidence.model_id);
    old.is_some() && old == new
  });
  validation.definition_fingerprint = definition_fingerprint(definition);
  validation.credential_generation = credential_generation;
  Some(validation)
}

pub(super) fn definition_from_dto(dto: ByokProfileDefinitionDto) -> Result<ByokProfileDefinition, DomainError> {
  let endpoint = match (
    dto.endpoint.kind.as_str(),
    dto.endpoint.url,
    dto.endpoint.dialect.as_deref(),
  ) {
    ("provider_default", None, None) => ByokEndpoint::ProviderDefault,
    ("openai_compatible", Some(url), Some(dialect)) => {
      let trimmed = url.trim();
      if trimmed.is_empty() || trimmed.len() > super::ssrf::MAX_BYOK_ENDPOINT_URL_LEN {
        return Err(DomainError::Validation(
          "openai_compatible endpoint url must be non-empty and at most 2048 characters".to_string(),
        ));
      }
      ByokEndpoint::OpenAiCompatible {
        url,
        dialect: Some(dialect.to_string()),
      }
      .canonicalize()?
    }
    _ => return Err(DomainError::Validation("invalid BYOK endpoint".to_string())),
  };
  let models = dto
    .models
    .into_iter()
    .map(|m| ByokModelDeclaration {
      model_id: m.model_id,
      enabled: m.enabled,
      capabilities: m
        .capabilities
        .into_iter()
        .map(|c| ByokCapability {
          input: c.input,
          output: c.output,
          features: c.features,
          attachment_kinds: c.attachment_kinds,
          attachment_sources: c.attachment_sources,
        })
        .collect(),
    })
    .collect();
  Ok(ByokProfileDefinition { endpoint, models })
}

pub(super) fn definition_to_dto(definition: &ByokProfileDefinition) -> ByokProfileDefinitionDto {
  ByokProfileDefinitionDto {
    endpoint: match &definition.endpoint {
      ByokEndpoint::ProviderDefault => ByokEndpointDto {
        kind: "provider_default".to_string(),
        url: None,
        dialect: None,
      },
      ByokEndpoint::OpenAiCompatible { url, dialect } => ByokEndpointDto {
        kind: "openai_compatible".to_string(),
        url: Some(url.clone()),
        dialect: dialect.clone(),
      },
    },
    models: definition
      .models
      .iter()
      .map(|m| ByokModelDeclarationDto {
        model_id: m.model_id.clone(),
        enabled: m.enabled,
        capabilities: m
          .capabilities
          .iter()
          .map(|c| ByokCapabilityDto {
            input: c.input.clone(),
            output: c.output.clone(),
            features: c.features.clone(),
            attachment_kinds: c.attachment_kinds.clone(),
            attachment_sources: c.attachment_sources.clone(),
          })
          .collect(),
      })
      .collect(),
  }
}
