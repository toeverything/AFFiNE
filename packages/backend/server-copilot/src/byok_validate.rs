use std::collections::BTreeSet;

use llm_adapter::capability::{
  AttachmentKind, AttachmentSource, DeclaredModelCapability, ModelFeature, ModelInput, ModelOutput,
  provider_default_capability_upper_bound, validate_capability_upper_bound, validate_declared_capability,
};

use super::{ByokCapability, ByokEndpoint, ByokProfileDefinition};
use server_types::DomainError;

const VALID_PROVIDERS: &[&str] = &["openai", "anthropic", "gemini", "fal"];
const MAX_MODEL_ID_LEN: usize = 512;
const MAX_BYOK_MODELS: usize = 64;
const MAX_BYOK_CAPABILITIES: usize = 16;
const MAX_BYOK_CAPABILITY_ENUMS: usize = 16;
const MAX_BYOK_ENDPOINT_URL_LEN: usize = 2048;

pub(super) fn validate_byok_profile(provider: &str, definition: &mut ByokProfileDefinition) -> Result<(), DomainError> {
  if !VALID_PROVIDERS.contains(&provider) {
    return Err(DomainError::Validation(format!(
      "unsupported BYOK provider: {provider}"
    )));
  }
  if let ByokEndpoint::OpenAiCompatible { ref url, .. } = definition.endpoint {
    if provider != "openai" {
      return Err(DomainError::Validation(
        "openai_compatible endpoint is only allowed for openai provider".to_string(),
      ));
    }
    if url.trim().is_empty() || url.len() > MAX_BYOK_ENDPOINT_URL_LEN {
      return Err(DomainError::Validation(
        "openai_compatible endpoint url must be non-empty and at most 2048 characters".to_string(),
      ));
    }
  }
  if definition.models.is_empty() || definition.models.len() > MAX_BYOK_MODELS {
    return Err(DomainError::Validation(
      "BYOK profile must declare between 1 and 64 models".to_string(),
    ));
  }
  let mut seen_models = BTreeSet::new();
  for model in &mut definition.models {
    let trimmed = model.model_id.trim().to_string();
    if trimmed.is_empty() || trimmed.len() > MAX_MODEL_ID_LEN {
      return Err(DomainError::Validation(
        "BYOK modelId must be non-empty and at most 512 characters".to_string(),
      ));
    }
    if provider == "gemini" && trimmed.chars().any(|c| matches!(c, '/' | '?' | '#')) {
      return Err(DomainError::Validation(
        "gemini BYOK modelId must not contain '/', '?' or '#'".to_string(),
      ));
    }
    if !seen_models.insert(trimmed.clone()) {
      return Err(DomainError::Validation(format!("duplicate BYOK modelId: {trimmed}")));
    }
    model.model_id = trimmed;
    if model.capabilities.is_empty() || model.capabilities.len() > MAX_BYOK_CAPABILITIES {
      return Err(DomainError::Validation(format!(
        "BYOK model `{}` must declare between 1 and 16 capabilities",
        model.model_id
      )));
    }
    let declared: Vec<DeclaredModelCapability> = model
      .capabilities
      .iter()
      .map(parse_declared_capability)
      .collect::<Result<Vec<_>, _>>()?;
    validate_upper_bound(provider, &definition.endpoint, &model.model_id, &declared)?;
  }
  Ok(())
}

pub(super) fn parse_declared_capability(cap: &ByokCapability) -> Result<DeclaredModelCapability, DomainError> {
  let declared = DeclaredModelCapability {
    input: parse_enum_list(&cap.input, "input", |v| match v {
      "text" => Some(ModelInput::Text),
      "image" => Some(ModelInput::Image),
      "audio" => Some(ModelInput::Audio),
      "file" => Some(ModelInput::File),
      _ => None,
    })?,
    output: parse_enum_list(&cap.output, "output", |v| match v {
      "text" => Some(ModelOutput::Text),
      "object" => Some(ModelOutput::Object),
      "structured" => Some(ModelOutput::Structured),
      "embedding" => Some(ModelOutput::Embedding),
      "rerank" => Some(ModelOutput::Rerank),
      "image" => Some(ModelOutput::Image),
      _ => None,
    })?,
    features: parse_enum_list(&cap.features, "features", |v| match v {
      "tool_calling" => Some(ModelFeature::ToolCalling),
      "reasoning" => Some(ModelFeature::Reasoning),
      "web_search" => Some(ModelFeature::WebSearch),
      _ => None,
    })?,
    attachment_kinds: parse_enum_list(&cap.attachment_kinds, "attachmentKinds", |v| match v {
      "image" => Some(AttachmentKind::Image),
      "audio" => Some(AttachmentKind::Audio),
      "file" => Some(AttachmentKind::File),
      _ => None,
    })?,
    attachment_sources: parse_enum_list(&cap.attachment_sources, "attachmentSources", |v| match v {
      "url" => Some(AttachmentSource::Url),
      "data" => Some(AttachmentSource::Data),
      "bytes" => Some(AttachmentSource::Bytes),
      "file_handle" => Some(AttachmentSource::FileHandle),
      _ => None,
    })?,
  };
  validate_declared_capability(&declared)
    .map_err(|err| DomainError::Validation(format!("invalid BYOK capability: {err}")))?;
  Ok(declared)
}

fn parse_enum_list<T>(
  values: &[String],
  field: &str,
  parse: impl Fn(&str) -> Option<T>,
) -> Result<Vec<T>, DomainError> {
  if values.len() > MAX_BYOK_CAPABILITY_ENUMS {
    return Err(DomainError::Validation(format!(
      "too many BYOK capability {field} values"
    )));
  }
  values
    .iter()
    .map(|value| {
      parse(value).ok_or_else(|| DomainError::Validation(format!("invalid BYOK capability {field} value: {value}")))
    })
    .collect()
}

fn validate_upper_bound(
  provider: &str,
  endpoint: &ByokEndpoint,
  model_id: &str,
  capabilities: &[DeclaredModelCapability],
) -> Result<(), DomainError> {
  if provider == "fal"
    && capabilities.iter().any(|cap| {
      cap.output.iter().any(|o| *o != ModelOutput::Image)
        || cap
          .input
          .iter()
          .any(|i| !matches!(i, ModelInput::Text | ModelInput::Image))
    })
  {
    return Err(DomainError::Validation(
      "fal BYOK capability output must be [\"image\"] and input subset of [\"text\", \"image\"]".to_string(),
    ));
  }
  if matches!(endpoint, ByokEndpoint::OpenAiCompatible { .. }) {
    return Ok(());
  }
  let upper_bound = provider_default_capability_upper_bound(provider, model_id).ok_or_else(|| {
    DomainError::Validation(format!(
      "BYOK model `{model_id}` is not supported on {provider} provider_default endpoint"
    ))
  })?;
  for capability in capabilities {
    validate_capability_upper_bound(capability, &upper_bound).map_err(|err| {
      DomainError::Validation(format!(
        "BYOK capability exceeds {provider}/{model_id} upper bound: {err}"
      ))
    })?;
  }
  Ok(())
}
