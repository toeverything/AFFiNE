use std::net::IpAddr;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

use super::{
  crypto::CredentialEnvelopeKey,
  image_stream_helpers::{build_upstream_messages, parse_sse_line_bounded},
  *,
};

#[test]
fn byok_v2_authenticated_kid_rotation_and_v1_compat() {
  let old_secret = URL_SAFE_NO_PAD.encode(b"master-secret-k1-0123456789abcdef");
  let new_secret = URL_SAFE_NO_PAD.encode(b"master-secret-k2-fedcba9876543210");
  let legacy_key = CredentialEnvelopeKey::derive(b"master-secret-k1-0123456789abcdef").unwrap();
  let aad = server_aad("workspace", "profile", "openai", "default");
  let cred = b"sk-live-secret";

  let v1_ct = legacy_key.encrypt(cred, &aad).unwrap();
  assert!(v1_ct.starts_with("byok:v1:"));
  let v2_default_ct = legacy_key.encrypt_v2("default", cred, &aad).unwrap();
  assert!(v2_default_ct.starts_with("byok:v2:default:"));
  assert_eq!(legacy_key.decrypt(&v2_default_ct, &aad).unwrap(), cred);

  let keyring_spec = format!("byokring:v2:active=k2,legacy=k1;k1={old_secret},k2={new_secret}");
  let rotated = CredentialEnvelopeKey::derive(keyring_spec.as_bytes()).unwrap();
  assert_eq!(rotated.decrypt(&v1_ct, &aad).unwrap(), cred);

  let k1_only = CredentialEnvelopeKey::derive(format!("byokring:v2:active=k1;k1={old_secret}").as_bytes()).unwrap();
  let k1_ct = k1_only.encrypt(cred, &aad).unwrap();
  assert!(k1_ct.starts_with("byok:v2:k1:"));
  assert_eq!(rotated.decrypt(&k1_ct, &aad).unwrap(), cred);

  let k2_ct = rotated.encrypt(cred, &aad).unwrap();
  assert!(k2_ct.starts_with("byok:v2:k2:"));
  assert_eq!(rotated.decrypt(&k2_ct, &aad).unwrap(), cred);

  // Tampering kid prefix or cross-keyring ciphertext fails authenticated AAD & HKDF separation
  let forged_kid = k1_ct.replacen("byok:v2:k1:", "byok:v2:k2:", 1);
  assert!(rotated.decrypt(&forged_kid, &aad).is_err());
  assert!(k1_only.decrypt(&k2_ct, &aad).is_err());
  assert!(
    rotated
      .decrypt(&v1_ct.replacen("byok:v1:", "byok:v2:k2:", 1), &aad)
      .is_err()
  );
  assert!(CredentialEnvelopeKey::derive(b"byokring:v2:active=missing;k1=AAAA").is_err());

  // derive_with_keyring keeps instance_private_key as v1 decryption fallback when header omits `legacy=`
  let raw_instance_key = b"instance-private-key-v1-compat-32b";
  let instance_v1_key = CredentialEnvelopeKey::derive(raw_instance_key).unwrap();
  let instance_v1_ct = instance_v1_key.encrypt(cred, &aad).unwrap();
  assert!(instance_v1_ct.starts_with("byok:v1:"));

  let override_spec = format!("byokring:v2:active=k2;k2={new_secret}");
  let with_override = CredentialEnvelopeKey::derive_with_keyring(raw_instance_key, Some(&override_spec)).unwrap();
  let override_v2_ct = with_override.encrypt(cred, &aad).unwrap();
  assert!(override_v2_ct.starts_with("byok:v2:k2:"));
  assert_eq!(with_override.decrypt(&override_v2_ct, &aad).unwrap(), cred);
  assert_eq!(with_override.decrypt(&instance_v1_ct, &aad).unwrap(), cred);
  assert!(CredentialEnvelopeKey::derive_with_keyring(raw_instance_key, Some("not-a-keyring")).is_err());
}

#[test]
fn byok_ssrf_blocks_embedded_ipv4_and_sanitizes_multi_secrets() {
  // NAT64 (64:ff9b::169.254.169.254) and 6to4 (2002:0a00:0001::1) must be rejected
  assert!(!is_public("64:ff9b::a9fe:a9fe".parse::<IpAddr>().unwrap()));
  assert!(!is_public("2002:0a00:0001::1".parse::<IpAddr>().unwrap()));
  assert!(!is_public("::ffff:127.0.0.1".parse::<IpAddr>().unwrap()));
  assert!(is_public("93.184.216.34".parse::<IpAddr>().unwrap()));

  // Multi-secret, case-insensitive redaction without knowing the exact secret (including JSON quoted values)
  let sanitized = sanitize_byok_error(
    r#"Authorization: Bearer tok_abc123, {"X-Api-Key": "tok_xyz789", "api_key": "tok_qwe"}, key=sk-live999"#,
    None,
  );
  assert!(!sanitized.contains("tok_abc123"), "got: {sanitized}");
  assert!(!sanitized.contains("tok_xyz789"), "got: {sanitized}");
  assert!(!sanitized.contains("tok_qwe"), "got: {sanitized}");
  assert!(!sanitized.contains("sk-live999"), "got: {sanitized}");
  assert!(sanitized.contains("Bearer [REDACTED]"));
  assert!(sanitized.contains(r#""X-Api-Key": "[REDACTED]""#), "got: {sanitized}");

  // Debug output of ByokLocalLeaseProviderInput must never leak credential
  let input = ByokLocalLeaseProviderInput {
    provider: "openai".to_string(),
    name: "Test".to_string(),
    description: None,
    credential: "sk-super-secret-debug-leak".to_string(),
    definition: ByokProfileDefinition {
      endpoint: ByokEndpoint::ProviderDefault,
      models: Vec::new(),
    },
    enabled: true,
  };
  let dbg = format!("{input:?}");
  assert!(!dbg.contains("sk-super-secret-debug-leak"));
  assert!(dbg.contains("[REDACTED]"));
}

#[test]
fn byok_profile_validation_enforces_models_and_capabilities() {
  let valid_cap = ByokCapability {
    input: vec!["text".to_string()],
    output: vec!["text".to_string()],
    ..ByokCapability::default()
  };
  // Empty models rejected
  let mut empty_models = ByokProfileDefinition {
    endpoint: ByokEndpoint::ProviderDefault,
    models: Vec::new(),
  };
  assert!(matches!(
    validate_byok_profile("openai", &mut empty_models),
    Err(DomainError::Validation(_))
  ));

  // Duplicate modelId rejected
  let mut dup_models = ByokProfileDefinition {
    endpoint: ByokEndpoint::ProviderDefault,
    models: vec![
      ByokModelDeclaration {
        model_id: "gpt-4o".to_string(),
        enabled: true,
        capabilities: vec![valid_cap.clone()],
      },
      ByokModelDeclaration {
        model_id: " gpt-4o ".to_string(),
        enabled: true,
        capabilities: vec![valid_cap.clone()],
      },
    ],
  };
  assert!(matches!(
    validate_byok_profile("openai", &mut dup_models),
    Err(DomainError::Validation(_))
  ));

  // Invalid capabilities (empty output / attachmentSources without attachmentKinds / fal text output) rejected
  let mut bad_cap = ByokProfileDefinition {
    endpoint: ByokEndpoint::ProviderDefault,
    models: vec![ByokModelDeclaration {
      model_id: "gpt-4o".to_string(),
      enabled: true,
      capabilities: vec![ByokCapability {
        input: vec!["text".to_string()],
        output: vec!["text".to_string()],
        attachment_sources: vec!["url".to_string()],
        ..ByokCapability::default()
      }],
    }],
  };
  assert!(matches!(
    validate_byok_profile("openai", &mut bad_cap),
    Err(DomainError::Validation(_))
  ));

  let mut bad_fal = ByokProfileDefinition {
    endpoint: ByokEndpoint::ProviderDefault,
    models: vec![ByokModelDeclaration {
      model_id: "flux".to_string(),
      enabled: true,
      capabilities: vec![valid_cap.clone()],
    }],
  };
  assert!(matches!(
    validate_byok_profile("fal", &mut bad_fal),
    Err(DomainError::Validation(_))
  ));

  // ProviderDefault enforces llm_adapter per-model upper bounds; OpenAiCompatible allows custom models
  let mut valid_openai = ByokProfileDefinition {
    endpoint: ByokEndpoint::ProviderDefault,
    models: vec![ByokModelDeclaration {
      model_id: "gpt-4o-mini".to_string(),
      enabled: true,
      capabilities: vec![valid_cap.clone()],
    }],
  };
  assert!(validate_byok_profile("openai", &mut valid_openai).is_ok());

  let mut unknown_official = ByokProfileDefinition {
    endpoint: ByokEndpoint::ProviderDefault,
    models: vec![ByokModelDeclaration {
      model_id: "unknown-official-model".to_string(),
      enabled: true,
      capabilities: vec![valid_cap.clone()],
    }],
  };
  assert!(matches!(
    validate_byok_profile("openai", &mut unknown_official),
    Err(DomainError::Validation(_))
  ));

  let mut over_bound = ByokProfileDefinition {
    endpoint: ByokEndpoint::ProviderDefault,
    models: vec![ByokModelDeclaration {
      model_id: "gpt-4o-mini".to_string(),
      enabled: true,
      capabilities: vec![ByokCapability {
        input: vec!["text".to_string()],
        output: vec!["embedding".to_string()],
        ..ByokCapability::default()
      }],
    }],
  };
  assert!(matches!(
    validate_byok_profile("openai", &mut over_bound),
    Err(DomainError::Validation(_))
  ));

  let mut custom_compatible = ByokProfileDefinition {
    endpoint: ByokEndpoint::OpenAiCompatible {
      url: "https://llm.example.com".to_string(),
      dialect: Some("chat_completions".to_string()),
    },
    models: vec![ByokModelDeclaration {
      model_id: "my-custom-vllm-model".to_string(),
      enabled: true,
      capabilities: vec![valid_cap],
    }],
  };
  assert!(validate_byok_profile("openai", &mut custom_compatible).is_ok());
}

#[tokio::test]
async fn upstream_protocol_adapters_cover_all_four_providers_and_dialects() {
  use axum::{
    Router,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
  };
  use serde_json::json;
  use tokio::net::TcpListener;

  let app = Router::new()
    .route(
      "/v1/chat/completions",
      post(|headers: HeaderMap| async move {
        assert_eq!(headers.get("authorization").unwrap(), "Bearer sk-chat");
        "data: {\"choices\":[{\"delta\":{\"content\":\"chat-ok\"}}]}\n\ndata: [DONE]\n\n"
      }),
    )
    .route(
      "/v1/responses",
      post(|headers: HeaderMap| async move {
        assert_eq!(headers.get("authorization").unwrap(), "Bearer sk-resp");
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"resp-ok\"}\n\ndata: {\"type\":\"response.completed\"}\n\n"
      }),
    )
    .route(
      "/v1/messages",
      post(|headers: HeaderMap| async move {
        assert_eq!(headers.get("x-api-key").unwrap(), "sk-anth");
        assert_eq!(headers.get("anthropic-version").unwrap(), "2023-06-01");
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"anth-ok\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n"
      }),
    )
    .route(
      "/v1beta/models/gemini-2.5-pro:streamGenerateContent",
      post(|headers: HeaderMap| async move {
        assert_eq!(headers.get("x-goog-api-key").unwrap(), "sk-gem");
        (
          StatusCode::OK,
          "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"gem-ok\"}]},\"finishReason\":\"STOP\"}]}\n\n",
        )
          .into_response()
      }),
    );

  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let base = format!("http://{}", listener.local_addr().unwrap());
  let handle = tokio::spawn(async move {
    let _ = axum::serve(listener, app).await;
  });

  let client = reqwest::Client::new();
  let messages = vec![
    json!({ "role": "system", "content": "You are helpful." }),
    json!({ "role": "user", "content": "Hello" }),
  ];

  let cases = [
    ("openai", None, "sk-chat", "gpt-4o-mini", "chat-ok"),
    (
      "openai",
      Some(ByokEndpoint::OpenAiCompatible {
        url: base.clone(),
        dialect: Some("responses".to_string()),
      }),
      "sk-resp",
      "gpt-4o-mini",
      "resp-ok",
    ),
    (
      "anthropic",
      Some(ByokEndpoint::ProviderDefault),
      "sk-anth",
      "claude-3-5-sonnet",
      "anth-ok",
    ),
    (
      "gemini",
      Some(ByokEndpoint::ProviderDefault),
      "sk-gem",
      "gemini-2.5-pro",
      "gem-ok",
    ),
  ];

  for (provider, byok_endpoint, api_key, model, expected_delta) in cases {
    let protocol = resolve_protocol(provider, byok_endpoint.as_ref(), model).unwrap();
    let target = StreamTarget {
      base_url: base.clone(),
      byok_endpoint,
      api_key: Zeroizing::new(api_key.to_string()),
      provider: provider.to_string(),
      model: model.to_string(),
      using_byok: true,
      provider_source: "byok_local",
      requires_unlimited_copilot: false,
      prompt_reasoning_effort: None,
    };
    let body = build_upstream_request(&client, &target, protocol, &messages)
      .unwrap()
      .send()
      .await
      .unwrap()
      .text()
      .await
      .unwrap();
    let mut got_text = String::new();
    let mut got_done = false;
    for line in body.lines() {
      if let Some(data) = line.strip_prefix("data:").map(str::trim) {
        let parsed = parse_sse_data(protocol, data);
        assert!(parsed.error.is_none());
        if let Some(d) = parsed.delta {
          got_text.push_str(&d);
        }
        if parsed.done {
          got_done = true;
        }
      }
    }
    assert_eq!(got_text, expected_delta, "provider={provider}");
    assert!(got_done, "provider={provider} must emit done");
  }

  // Incomplete / refused / safety-stopped / invalid-model frames must return errors or done=false
  assert!(
    parse_sse_data(
      protocol::UpstreamProtocol::OpenAiResponses,
      r#"{"type":"response.incomplete"}"#
    )
    .error
    .is_some()
  );
  assert!(
    parse_sse_data(
      protocol::UpstreamProtocol::AnthropicMessages,
      r#"{"type":"message_delta","delta":{"stop_reason":"refusal"}}"#
    )
    .error
    .is_some()
  );
  assert!(
    parse_sse_data(
      protocol::UpstreamProtocol::GeminiStreamGenerateContent,
      r#"{"candidates":[{"finishReason":"SAFETY"}]}"#
    )
    .error
    .is_some()
  );
  assert!(
    !parse_sse_data(
      protocol::UpstreamProtocol::GeminiStreamGenerateContent,
      r#"{"candidates":[{"content":{"parts":[{"text":"partial"}]}}]}"#
    )
    .done
  );
  assert!(matches!(
    resolve_protocol("gemini", Some(&ByokEndpoint::ProviderDefault), "models/../../evil"),
    Err(DomainError::Validation(_))
  ));
  // [DONE] only terminates OpenAiChatCompletions, never Responses/Anthropic/Gemini; Chat Completions top-level error aborts
  assert!(
    !parse_sse_data(protocol::UpstreamProtocol::OpenAiResponses, "[DONE]").done
      && !parse_sse_data(protocol::UpstreamProtocol::AnthropicMessages, "[DONE]").done
      && !parse_sse_data(protocol::UpstreamProtocol::GeminiStreamGenerateContent, "[DONE]").done
  );
  assert!(
    parse_sse_data(
      protocol::UpstreamProtocol::OpenAiChatCompletions,
      r#"{"error":{"message":"boom"}}"#
    )
    .error
    .is_some()
  );

  handle.abort();
}

#[test]
fn oversized_sse_line_rejected_for_single_and_split_chunks() {
  let oversized_payload = "x".repeat(256 * 1024 + 32);
  let full_line = format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{oversized_payload}\"}}}}]}}\n");
  // Single chunk check.
  let single = parse_sse_line_bounded(
    full_line.as_bytes(),
    protocol::UpstreamProtocol::OpenAiChatCompletions,
    "openai",
    "sk-secret",
  );
  assert!(matches!(single, Err(DomainError::Internal(_))));

  // Split across two chunks into a line_buf, then drained at '\n'.
  let mid = full_line.len() / 2;
  let mut line_buf = Vec::new();
  line_buf.extend_from_slice(&full_line.as_bytes()[..mid]);
  line_buf.extend_from_slice(&full_line.as_bytes()[mid..]);
  let pos = line_buf.iter().position(|b| *b == b'\n').unwrap();
  let drained: Vec<u8> = line_buf.drain(..=pos).collect();
  let split = parse_sse_line_bounded(
    &drained,
    protocol::UpstreamProtocol::OpenAiChatCompletions,
    "openai",
    "sk-secret",
  );
  assert!(matches!(split, Err(DomainError::Internal(_))));
}

#[test]
fn byok_catalog_version_matches_frozen_json_sha256_and_ignores_allowed_provider_filter() {
  use std::collections::BTreeSet;

  use serde::Serialize;
  use sha2::{Digest, Sha256};

  #[derive(Serialize)]
  #[serde(rename_all = "camelCase")]
  struct FrozenCapability<'a> {
    input: &'a [String],
    output: &'a [String],
    features: &'a [String],
    attachment_kinds: &'a [String],
    attachment_sources: &'a [String],
  }

  #[derive(Serialize)]
  #[serde(rename_all = "camelCase")]
  struct FrozenModel<'a> {
    model_id: &'a str,
    display_name: &'a str,
    recommended: bool,
    capabilities: Vec<FrozenCapability<'a>>,
  }

  #[derive(Serialize)]
  #[serde(rename_all = "camelCase")]
  struct FrozenProvider<'a> {
    provider: &'a str,
    models: Vec<FrozenModel<'a>>,
  }

  let all: BTreeSet<String> = ["openai", "anthropic", "gemini", "fal"]
    .into_iter()
    .map(str::to_string)
    .collect();
  let full = super::byok_catalog(&all);
  assert_eq!(full.version.len(), 16);
  assert!(
    full
      .version
      .chars()
      .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
  );

  // Recompute independently using exact frozen camelCase struct field order
  // (matching packages/backend/native/src/llm/byok/{catalog.rs,contract.rs}).
  let frozen_providers: Vec<FrozenProvider<'_>> = full
    .providers
    .iter()
    .map(|p| FrozenProvider {
      provider: p.provider.as_str(),
      models: p
        .models
        .iter()
        .map(|m| FrozenModel {
          model_id: m.model_id.as_str(),
          display_name: m.display_name.as_str(),
          recommended: m.recommended,
          capabilities: m
            .capabilities
            .iter()
            .map(|c| FrozenCapability {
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
  let encoded = serde_json::to_vec(&frozen_providers).unwrap();
  let expected: String = Sha256::digest(encoded)
    .iter()
    .take(8)
    .map(|b| format!("{b:02x}"))
    .collect();
  assert_eq!(full.version, expected);
  assert_eq!(full.version, "15303684e63df8bd");

  let restricted: BTreeSet<String> = ["openai"].into_iter().map(str::to_string).collect();
  let filtered = super::byok_catalog(&restricted);
  assert_eq!(filtered.providers.len(), 1);
  assert_eq!(filtered.version, full.version);
}

#[test]
fn byok_endpoint_canonicalize_and_dto_reject_oversized_idna_and_numeric_urls_at_length_bound() {
  use server_spi::{ByokEndpointDto, ByokProfileDefinitionDto};

  const LENGTH_BOUND_ERROR: &str = "openai_compatible endpoint url must be non-empty and at most 2048 characters";
  let idna_url = format!("https://{}example.com/v1", "汉字.".repeat(40_000));
  let numeric_url = format!("https://{}1/v1", "12345678.".repeat(30_000));
  assert!(idna_url.len() >= 256 * 1024);
  assert!(numeric_url.len() >= 256 * 1024);

  // The length bound rejects these inputs before URL parsing runs IDNA or numeric host processing.
  for raw in [&idna_url, &numeric_url] {
    let err = ByokEndpoint::OpenAiCompatible {
      url: raw.clone(),
      dialect: Some("chat_completions".to_string()),
    }
    .canonicalize()
    .unwrap_err();
    assert!(
      matches!(err, DomainError::Validation(ref message) if message == LENGTH_BOUND_ERROR),
      "got {err:?}"
    );

    let dto_err = super::definition_from_dto(ByokProfileDefinitionDto {
      endpoint: ByokEndpointDto {
        kind: "openai_compatible".to_string(),
        url: Some(raw.clone()),
        dialect: Some("chat_completions".to_string()),
      },
      models: vec![],
    })
    .unwrap_err();
    assert!(
      matches!(dto_err, DomainError::Validation(ref message) if message == LENGTH_BOUND_ERROR),
      "got {dto_err:?}"
    );
  }
}

#[test]
fn byok_structured_operation_requires_explicit_structured_output() {
  use llm_adapter::capability::{DeclaredModelCapability, ModelInput, ModelOutput};

  let object_only = vec![DeclaredModelCapability {
    input: vec![ModelInput::Text],
    output: vec![ModelOutput::Text, ModelOutput::Object],
    features: vec![],
    attachment_kinds: vec![],
    attachment_sources: vec![],
  }];
  assert!(!super::byok_probe::operation_declared(&object_only, "structured"));

  let structured_cap = vec![DeclaredModelCapability {
    input: vec![ModelInput::Text],
    output: vec![ModelOutput::Text, ModelOutput::Structured],
    features: vec![],
    attachment_kinds: vec![],
    attachment_sources: vec![],
  }];
  assert!(super::byok_probe::operation_declared(&structured_cap, "structured"));
}

#[test]
fn byok_probe_dispatch_via_llm_adapter_matches_frozen_protocol_rules() {
  use llm_adapter::{
    backend::{BackendError, BackendHttpClient, HttpRequest, HttpResponse},
    target::EgressPolicy,
  };
  use serde_json::{Value, json};

  struct StubHttp {
    response: Value,
    request: std::sync::Mutex<Option<Value>>,
  }

  impl BackendHttpClient for StubHttp {
    fn post_json(&self, request: HttpRequest) -> Result<HttpResponse, BackendError> {
      *self.request.lock().unwrap() = request.body.as_json().cloned();
      Ok(HttpResponse {
        status: 200,
        body: self.response.clone(),
      })
    }

    fn post_sse(
      &self,
      _request: HttpRequest,
      _on_chunk: &mut dyn FnMut(&str) -> Result<(), BackendError>,
    ) -> Result<(), BackendError> {
      unreachable!()
    }
  }

  let run = |provider: &str, endpoint: &ByokEndpoint, model: &str, op: &str, body: Value| {
    let http = StubHttp {
      response: body,
      request: std::sync::Mutex::new(None),
    };
    let status = super::byok_probe::dispatch_check(
      &http,
      provider,
      endpoint,
      None,
      model,
      "sk-test".to_string(),
      op,
      EgressPolicy::PublicOnly,
    );
    let request = http.request.into_inner().unwrap().expect("probe must send a request");
    let budget_field = match (provider, endpoint) {
      ("gemini", _) => "/generationConfig/maxOutputTokens",
      (
        "openai",
        ByokEndpoint::OpenAiCompatible {
          dialect: Some(dialect), ..
        },
      ) if dialect == "responses" => "/max_output_tokens",
      ("openai", _) => "/max_completion_tokens",
      (_, _) => "/max_tokens",
    };
    assert_eq!(request.pointer(budget_field), Some(&json!(1024)), "{provider} {op}");
    let expected = match (provider, endpoint, model) {
      ("gemini", ByokEndpoint::ProviderDefault, "gemini-4-hydrogen") => Some(json!("low")),
      _ => None,
    };
    assert_eq!(
      request.pointer("/generationConfig/thinkingConfig/thinkingLevel"),
      expected.as_ref()
    );
    assert!(request.get("reasoning_effort").is_none());
    assert!(request.get("reasoning").is_none());
    assert!(request.get("thinking").is_none());
    status
  };
  let openai_responses = ByokEndpoint::OpenAiCompatible {
    url: "https://api.example.com/v1".to_string(),
    dialect: Some("responses".to_string()),
  };
  let openai_chat = ByokEndpoint::OpenAiCompatible {
    url: "https://api.example.com/v1".to_string(),
    dialect: Some("chat_completions".to_string()),
  };
  let default_ep = ByokEndpoint::ProviderDefault;

  let anthropic_response = json!({
    "id": "msg_fixture", "type": "message", "role": "assistant", "model": "claude-sonnet-4-6",
    "content": [{"type": "text", "text": "OK"}], "stop_reason": "end_turn",
    "usage": {"input_tokens": 1, "output_tokens": 1}
  });
  assert_eq!(
    run(
      "anthropic",
      &default_ep,
      "claude-sonnet-4-6",
      "chat",
      anthropic_response
    )
    .kind,
    "verified"
  );

  // 1. OpenAI Responses: incomplete status, missing id/model fail; top-level output_text/text & reasoning+message pass.
  let incomplete = json!({
    "id": "resp_1",
    "model": "gpt-5-mini",
    "status": "incomplete",
    "output": [{ "type": "message", "content": [{ "type": "output_text", "text": "{\"ok\":true}" }] }]
  });
  let r_inc = run("openai", &openai_responses, "gpt-5-mini", "structured", incomplete);
  assert_eq!(r_inc.kind, "failed");
  assert_eq!(r_inc.error_kind.as_deref(), Some("invalid_response"));

  let missing_id = json!({
    "model": "gpt-5-mini",
    "status": "completed",
    "output_text": "{\"ok\":true}"
  });
  assert_eq!(
    run("openai", &openai_responses, "gpt-5-mini", "structured", missing_id).kind,
    "failed"
  );

  let missing_model = json!({
    "id": "resp_1",
    "status": "completed",
    "output_text": "{\"ok\":true}"
  });
  assert_eq!(
    run("openai", &openai_responses, "gpt-5-mini", "structured", missing_model).kind,
    "failed"
  );

  let top_output_text = json!({
    "id": "resp_2",
    "model": "gpt-5-mini",
    "status": "completed",
    "output": [],
    "output_text": "{\"ok\":true}"
  });
  assert_eq!(
    run("openai", &openai_responses, "gpt-5-mini", "structured", top_output_text).kind,
    "verified"
  );

  let top_text = json!({
    "id": "resp_3",
    "model": "gpt-5-mini",
    "status": "completed",
    "output": [],
    "text": "{\"ok\":true}"
  });
  assert_eq!(
    run("openai", &openai_responses, "gpt-5-mini", "structured", top_text).kind,
    "verified"
  );

  let reasoning_plus_msg = json!({
    "id": "resp_4",
    "model": "gpt-5-mini",
    "status": "completed",
    "output": [
      { "type": "reasoning", "summary": [] },
      { "type": "message", "content": [{ "type": "output_text", "text": "{\"ok\":true}" }] }
    ]
  });
  assert_eq!(
    run(
      "openai",
      &openai_responses,
      "gpt-5-mini",
      "chat",
      reasoning_plus_msg.clone()
    )
    .kind,
    "verified"
  );
  assert_eq!(
    run(
      "openai",
      &openai_responses,
      "gpt-5-mini",
      "structured",
      reasoning_plus_msg
    )
    .kind,
    "verified"
  );

  // 2. Gemini: thought:true part is reasoning only (fails chat & structured); only candidates[0] inspected; split parts pass.
  let gemini_thought_only = json!({
    "candidates": [{ "content": { "parts": [{ "thought": true, "text": "{\"ok\":true}" }] } }]
  });
  let g_thought_chat = run(
    "gemini",
    &default_ep,
    "gemini-4-hydrogen",
    "chat",
    gemini_thought_only.clone(),
  );
  assert_eq!(g_thought_chat.kind, "failed");
  assert_eq!(g_thought_chat.error_kind.as_deref(), Some("invalid_response"));
  let g_thought_struct = run(
    "gemini",
    &default_ep,
    "gemini-4-hydrogen",
    "structured",
    gemini_thought_only,
  );
  assert_eq!(g_thought_struct.kind, "failed");
  assert_eq!(g_thought_struct.error_kind.as_deref(), Some("invalid_response"));

  let gemini_second_cand = json!({
    "candidates": [
      { "content": { "parts": [{ "text": "OK" }] } },
      { "content": { "parts": [{ "text": "{\"ok\":true}" }] } }
    ]
  });
  let g_second = run(
    "gemini",
    &default_ep,
    "gemini-4-hydrogen",
    "structured",
    gemini_second_cand,
  );
  assert_eq!(g_second.kind, "failed");
  assert_eq!(g_second.error_kind.as_deref(), Some("invalid_response"));

  let gemini_empty = json!({ "candidates": [] });
  for op in ["chat", "structured", "tool_calling"] {
    let r = run("gemini", &default_ep, "gemini-4-hydrogen", op, gemini_empty.clone());
    assert_eq!(r.kind, "failed");
    assert_eq!(r.error_kind.as_deref(), Some("invalid_response"));
  }

  let gemini_split_parts = json!({
    "candidates": [{ "content": { "parts": [{ "text": "{\"ok\":" }, { "text": "true}" }] } }]
  });
  assert_eq!(
    run(
      "gemini",
      &default_ep,
      "gemini-4-hydrogen",
      "structured",
      gemini_split_parts
    )
    .kind,
    "verified"
  );

  // 3. Structured with surrounding prose + Markdown code fence pass; plain "OK" fails.
  for text in ["Result: {\"ok\":true}.", "```json\n{\"ok\":true}\n```"] {
    let g_resp = json!({
      "candidates": [{ "content": { "parts": [{ "text": text }] } }]
    });
    assert_eq!(
      run("gemini", &default_ep, "gemini-4-hydrogen", "structured", g_resp).kind,
      "verified",
      "gemini structured failed for {text}"
    );
    let o_resp = json!({
      "id": "chat_1",
      "model": "gpt-4o-mini",
      "choices": [{ "index": 0, "message": { "role": "assistant", "content": text }, "finish_reason": "stop" }]
    });
    assert_eq!(
      run("openai", &openai_chat, "gpt-4o-mini", "structured", o_resp).kind,
      "verified",
      "openai structured failed for {text}"
    );
  }
  let plain_ok = json!({
    "id": "chat_2",
    "model": "gpt-4o-mini",
    "choices": [{ "index": 0, "message": { "role": "assistant", "content": "OK" }, "finish_reason": "stop" }]
  });
  let r_plain = run("openai", &openai_chat, "gpt-4o-mini", "structured", plain_ok);
  assert_eq!(r_plain.kind, "failed");
  assert_eq!(r_plain.error_kind.as_deref(), Some("invalid_response"));
}

#[test]
#[should_panic(expected = "loopback")]
fn byok_provider_base_url_override_rejects_non_loopback() {
  let _ = ByokPolicy::from_deployment(server_types::DeploymentMode::Selfhosted, &ByokPolicyConfig::default())
    .with_provider_base_url_override("anthropic", "https://api.evil.example.com");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn byok_probe_http_body_read_disconnect_and_overflow_classification() {
  use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
  };
  use zeroize::Zeroizing;

  use server_spi::ByokProbeCheckSpiInput;

  async fn run_raw_http_case(raw_response: Vec<u8>) -> server_spi::ByokProbeStatusDto {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
      let (mut socket, _) = listener.accept().await.unwrap();
      let mut req_buf = [0u8; 4096];
      let _ = socket.read(&mut req_buf).await;
      let _ = socket.write_all(&raw_response).await;
      let _ = socket.shutdown().await;
    });

    let policy = ByokPolicy::from_deployment(
      server_types::DeploymentMode::Selfhosted,
      &ByokPolicyConfig {
        allow_custom_endpoint: true,
        allow_private_endpoint: true,
        ..ByokPolicyConfig::default()
      },
    );
    let definition = ByokProfileDefinition {
      endpoint: ByokEndpoint::OpenAiCompatible {
        url: format!("http://{addr}/v1"),
        dialect: Some("chat_completions".to_string()),
      },
      models: vec![ByokModelDeclaration {
        model_id: "custom-chat".to_string(),
        enabled: true,
        capabilities: vec![ByokCapability {
          input: vec!["text".to_string()],
          output: vec!["text".to_string()],
          ..ByokCapability::default()
        }],
      }],
    };
    let result = super::execute_probe(
      "openai",
      &definition,
      Zeroizing::new("sk-raw-tcp-probe".to_string()),
      &policy,
      vec![ByokProbeCheckSpiInput {
        model_id: "custom-chat".to_string(),
        operation: "chat".to_string(),
      }],
    )
    .await
    .unwrap();
    let _ = server.await;
    result.models[0].checks[0].status.clone()
  }

  // 1. 200 OK with truncated body + abrupt disconnect -> transport
  let r_200_eof = run_raw_http_case(
    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{\"ok\":"
      .to_vec(),
  )
  .await;
  assert_eq!(r_200_eof.kind, "failed");
  assert_eq!(r_200_eof.error_kind.as_deref(), Some("transport"));

  // 2. 401 Unauthorized with truncated body + abrupt disconnect -> transport
  let r_401_eof =
    run_raw_http_case(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 100\r\nConnection: close\r\n\r\nerr".to_vec())
      .await;
  assert_eq!(r_401_eof.kind, "failed");
  assert_eq!(r_401_eof.error_kind.as_deref(), Some("transport"));

  // 3. 200 OK with complete body but invalid JSON -> invalid_response
  let r_200_bad_json = run_raw_http_case(
    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 8\r\nConnection: close\r\n\r\nnot-json"
      .to_vec(),
  )
  .await;
  assert_eq!(r_200_bad_json.kind, "failed");
  assert_eq!(r_200_bad_json.error_kind.as_deref(), Some("invalid_response"));

  // 4. 401 Unauthorized with complete body -> authentication
  let r_401_complete =
    run_raw_http_case(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 3\r\nConnection: close\r\n\r\nerr".to_vec()).await;
  assert_eq!(r_401_complete.kind, "failed");
  assert_eq!(r_401_complete.error_kind.as_deref(), Some("authentication"));

  // 5. 200 OK with body > 1 MiB -> invalid_response
  let huge_body = format!("{{\"padding\":\"{}\"}}", "x".repeat(1_100_000));
  let huge_resp = format!(
    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
    huge_body.len(),
    huge_body
  )
  .into_bytes();
  let r_200_overflow = run_raw_http_case(huge_resp).await;
  assert_eq!(r_200_overflow.kind, "failed");
  assert_eq!(r_200_overflow.error_kind.as_deref(), Some("invalid_response"));

  // 6. 401 Unauthorized with >16 KiB (20 KiB) complete body -> authentication
  let err_20k = "e".repeat(20_480);
  let r_401_20k_complete = run_raw_http_case(
    format!("HTTP/1.1 401 Unauthorized\r\nContent-Length: 20480\r\nConnection: close\r\n\r\n{err_20k}").into_bytes(),
  )
  .await;
  assert_eq!(r_401_20k_complete.kind, "failed");
  assert_eq!(r_401_20k_complete.error_kind.as_deref(), Some("authentication"));

  // 7. 401 Unauthorized declaring 32 KiB but disconnecting after 20 KiB (>16 KiB) -> transport
  let r_401_20k_truncated = run_raw_http_case(
    format!("HTTP/1.1 401 Unauthorized\r\nContent-Length: 32768\r\nConnection: close\r\n\r\n{err_20k}").into_bytes(),
  )
  .await;
  assert_eq!(r_401_20k_truncated.kind, "failed");
  assert_eq!(r_401_20k_truncated.error_kind.as_deref(), Some("transport"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn byok_probe_blocking_permit_held_across_future_cancellation() {
  use std::{
    sync::{
      Arc, Condvar, Mutex,
      atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
  };

  struct ReleaseGuard(Arc<(Mutex<bool>, Condvar)>);

  impl Drop for ReleaseGuard {
    fn drop(&mut self) {
      let (lock, cvar) = &*self.0;
      *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
      cvar.notify_all();
    }
  }

  let sem = Arc::new(tokio::sync::Semaphore::new(8));
  let active = Arc::new(AtomicUsize::new(0));
  let peak = Arc::new(AtomicUsize::new(0));
  let release = Arc::new((Mutex::new(false), Condvar::new()));
  let release_guard = ReleaseGuard(Arc::clone(&release));
  let (entered_tx, mut entered_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(30);

  let mut handles = Vec::with_capacity(8);
  for _ in 0..8 {
    let sem_c = Arc::clone(&sem);
    let active_c = Arc::clone(&active);
    let peak_c = Arc::clone(&peak);
    let release_c = Arc::clone(&release);
    let entered_tx_c = entered_tx.clone();
    handles.push(tokio::spawn(async move {
      super::byok_probe_http::run_bounded_probe_blocking(&sem_c, deadline, move || {
        let cur = active_c.fetch_add(1, Ordering::SeqCst) + 1;
        peak_c.fetch_max(cur, Ordering::SeqCst);
        let _ = entered_tx_c.send(());
        let (lock, cvar) = &*release_c;
        let mut released = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*released {
          released = cvar.wait(released).unwrap_or_else(|e| e.into_inner());
        }
        active_c.fetch_sub(1, Ordering::SeqCst);
      })
      .await
    }));
  }

  for _ in 0..8 {
    entered_rx.recv().await.unwrap();
  }
  assert_eq!(active.load(Ordering::SeqCst), 8);
  assert_eq!(peak.load(Ordering::SeqCst), 8);
  assert_eq!(sem.available_permits(), 0);

  for handle in &handles {
    handle.abort();
  }
  for handle in handles {
    assert!(handle.await.unwrap_err().is_cancelled());
  }

  // Deterministic post-cancellation check: owned permits remain held inside the blocking closures.
  assert_eq!(sem.available_permits(), 0);
  assert!(sem.try_acquire().is_err());

  let entered_9th = Arc::new(AtomicBool::new(false));
  let sem_9 = Arc::clone(&sem);
  let active_9 = Arc::clone(&active);
  let peak_9 = Arc::clone(&peak);
  let entered_9th_c = Arc::clone(&entered_9th);
  let task_9 = tokio::spawn(async move {
    super::byok_probe_http::run_bounded_probe_blocking(&sem_9, deadline, move || {
      entered_9th_c.store(true, Ordering::SeqCst);
      let cur = active_9.fetch_add(1, Ordering::SeqCst) + 1;
      peak_9.fetch_max(cur, Ordering::SeqCst);
      active_9.fetch_sub(1, Ordering::SeqCst);
      9usize
    })
    .await
  });

  tokio::task::yield_now().await;
  assert!(!entered_9th.load(Ordering::SeqCst));
  assert_eq!(sem.available_permits(), 0);

  drop(release_guard);

  assert_eq!(task_9.await.unwrap(), Some(9));
  assert!(entered_9th.load(Ordering::SeqCst));
  assert!(peak.load(Ordering::SeqCst) <= 8);

  // Negative control: if a permit is held in the outer async future instead of moved into
  // spawn_blocking, aborting the 8 outer tasks immediately leaks all 8 permits while blocking
  // work is still running, and ReleaseGuard still unblocks the threads cleanly.
  let neg_sem = Arc::new(tokio::sync::Semaphore::new(8));
  let neg_release = Arc::new((Mutex::new(false), Condvar::new()));
  let neg_guard = ReleaseGuard(Arc::clone(&neg_release));
  let (neg_tx, mut neg_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
  let mut neg_handles = Vec::with_capacity(8);
  for _ in 0..8 {
    let sem_c = Arc::clone(&neg_sem);
    let release_c = Arc::clone(&neg_release);
    let tx_c = neg_tx.clone();
    neg_handles.push(tokio::spawn(async move {
      let _outer_permit = sem_c.acquire().await.unwrap();
      let _ = tokio::task::spawn_blocking(move || {
        let _ = tx_c.send(());
        let (lock, cvar) = &*release_c;
        let mut released = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*released {
          released = cvar.wait(released).unwrap_or_else(|e| e.into_inner());
        }
      })
      .await;
    }));
  }
  for _ in 0..8 {
    neg_rx.recv().await.unwrap();
  }
  assert_eq!(neg_sem.available_permits(), 0);
  for handle in &neg_handles {
    handle.abort();
  }
  for handle in neg_handles {
    assert!(handle.await.unwrap_err().is_cancelled());
  }
  assert_eq!(neg_sem.available_permits(), 8);
  assert!(neg_sem.try_acquire().is_ok());
  drop(neg_guard);
}

#[test]
fn citation_and_document_attachment_footnotes_match_v0275() {
  use serde_json::json;

  let mut formatter = CitationFootnoteFormatter::new();
  assert_eq!(formatter.consume(2, "https://example.com/a?x=1&y=\"q\""), "");
  assert_eq!(formatter.consume(1, "https://example.com/first"), "");
  assert_eq!(formatter.consume(2, "https://example.com/b?k=v"), "");
  assert_eq!(
    formatter.end(),
    "[^1]: {\"type\":\"url\",\"url\":\"https%3A%2F%2Fexample.com%2Ffirst\"}\n\
     [^2]: {\"type\":\"url\",\"url\":\"https%3A%2F%2Fexample.com%2Fb%3Fk%3Dv\"}"
  );

  let docs = collect_document_footnotes(
    "doc_search",
    &json!({
      "hits": [
        { "source": { "type": "document", "workspace_id": "ws-1", "doc_id": "d1", "title": "Spec" } },
        { "source": { "type": "document", "workspace_id": "ws-1", "doc_id": "d1", "title": "Spec" } },
        { "source": { "type": "document", "workspace_id": "ws-1", "doc_id": "d2", "title": "" } }
      ]
    }),
  );
  assert_eq!(docs.len(), 3);
  let doc_md = format_document_footnotes(&docs);
  assert!(doc_md.contains("[^doc-1][^doc-2]"));
  assert!(doc_md.contains("\"docId\":\"d1\""));
  assert!(doc_md.contains("\"title\":\"Spec\""));
  assert!(doc_md.contains("\"docId\":\"d2\""));

  let atts = collect_attachment_footnotes(
    "artifact_read",
    &json!({ "artifactId": "a1", "fileName": "report.pdf", "fileType": "application/pdf" }),
  );
  let att_md = format_attachment_footnotes(&atts, true);
  assert!(att_md.contains("[^attachment-1]"));
  assert!(att_md.contains("\"artifactId\":\"a1\""));

  let combined = append_all_footnotes("Answer text", &docs, &atts, &formatter);
  let pos_url = combined.find("[^1]:").unwrap();
  let pos_att = combined.find("[^attachment-1]:").unwrap();
  let pos_doc = combined.find("[^doc-1]:").unwrap();
  assert!(pos_url < pos_att && pos_att < pos_doc);
  assert!(combined.starts_with('\n'));
  assert!(combined.contains("[^attachment-1]\n"));

  let empty_citations = CitationFootnoteFormatter::new();
  let with_existing_ref = append_all_footnotes("See [^attachment-1] for details", &[], &atts, &empty_citations);
  assert!(with_existing_ref.contains("[^attachment-1]:"));
  assert!(!with_existing_ref.contains("[^attachment-1]\n"));
  assert_eq!(with_existing_ref.matches("[^attachment-1]").count(), 1);
}

#[test]
fn protocol_multi_provider_tools_indexed_merge_citations_and_no_nonstandard_keys() {
  use super::protocol::{UpstreamProtocol, UpstreamToolCall, parse_sse_data};
  use super::tool_loop::{MAX_TOOL_CALLS_PER_ROUND, copilot_tool_definitions, merge_tool_calls};
  use serde_json::{Value, json};

  let history = vec![CopilotMessage {
    id: "m1".to_owned(),
    session_id: "s1".to_owned(),
    role: CopilotMessageRole::User,
    content: "Hello".to_owned(),
    attachments: Some(json!(["/api/copilot/chat/s1/attachments/k1"])),
    params: Some(json!({ "internal": true })),
    scope_snapshot: None,
    created_at: chrono::Utc::now(),
    updated_at: chrono::Utc::now(),
  }];
  let msgs = build_upstream_messages(Some("Sys"), &history);
  assert_eq!(msgs.len(), 2);
  assert!(msgs[1].get("attachments").is_none());
  assert!(msgs[1].get("params").is_none());

  // Interleaved parallel tool call chunks aggregated by `index` without IDs on deltas.
  let c1 = parse_sse_data(
    UpstreamProtocol::OpenAiChatCompletions,
    r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_0","function":{"name":"doc_read","arguments":"{\"doc_id\":"}},{"index":1,"id":"call_1","function":{"name":"doc_search","arguments":"{\"query\":"}}]}}]}"#,
  );
  let c2 = parse_sse_data(
    UpstreamProtocol::OpenAiChatCompletions,
    r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"\"abc\"}"}},{"index":0,"function":{"arguments":"\"d1\"}"}}]}}]}"#,
  );
  let mut acc = Vec::new();
  merge_tool_calls(&mut acc, c1.tool_calls).unwrap();
  merge_tool_calls(&mut acc, c2.tool_calls).unwrap();
  assert_eq!(acc.len(), 2);
  assert_eq!(acc[0].id, "call_0");
  assert_eq!(acc[0].arguments, r#"{"doc_id":"d1"}"#);
  assert_eq!(acc[1].id, "call_1");
  assert_eq!(acc[1].arguments, r#"{"query":"abc"}"#);

  // Enforce MAX_TOOL_CALLS_PER_ROUND cap.
  let mut capped = Vec::new();
  let too_many: Vec<UpstreamToolCall> = (0..=MAX_TOOL_CALLS_PER_ROUND)
    .map(|i| UpstreamToolCall {
      index: Some(i),
      id: format!("c{i}"),
      name: "doc_read".to_owned(),
      arguments: "{}".to_owned(),
    })
    .collect();
  assert!(merge_tool_calls(&mut capped, too_many).is_err());

  // OpenAI citations parsing + CitationFootnoteFormatter 128-entry cap.
  let cited = parse_sse_data(
    UpstreamProtocol::OpenAiChatCompletions,
    r#"{"citations":["https://example.com/a","https://example.com/b"]}"#,
  );
  assert_eq!(cited.citations.len(), 2);
  let mut fmt = CitationFootnoteFormatter::new();
  for i in 1..=140 {
    fmt.consume(i, format!("https://example.com/{i}"));
  }
  assert_eq!(fmt.end().lines().count(), 128);

  // Enabled tools filter.
  let filtered = copilot_tool_definitions(&["doc_read".to_owned()]);
  assert_eq!(filtered.len(), 1);
  assert_eq!(
    filtered[0].pointer("/function/name").and_then(Value::as_str),
    Some("doc_read")
  );
}

#[tokio::test]
async fn delegated_lease_focus_cross_instance_sync_and_disconnect() {
  use std::sync::{Arc, Mutex};

  use serde_json::{Value, json};
  use server_domain::events::{EventBusEnvelopeV1, EventBusPublisher};
  use server_spi::CopilotRealtimeSpi;
  use uuid::Uuid;

  use super::realtime_delegated::{DelegatedEditorLease, PendingDelegatedRequest};
  use super::realtime_spi::DelegatedEditorService;

  #[derive(Default)]
  struct RecordingBus {
    events: Mutex<Vec<(String, Value)>>,
  }

  #[async_trait::async_trait]
  impl EventBusPublisher for RecordingBus {
    async fn publish_event(
      &self,
      event: &str,
      payload: Value,
      request_id: Option<&str>,
    ) -> Result<EventBusEnvelopeV1, DomainError> {
      self.events.lock().unwrap().push((event.to_owned(), payload.clone()));
      Ok(EventBusEnvelopeV1 {
        v: 1,
        id: format!("eb_{}", Uuid::new_v4()),
        event: event.to_owned(),
        origin_id: "test".to_owned(),
        origin_channel: "test".to_owned(),
        request_id: request_id.map(str::to_owned),
        payload,
      })
    }
  }

  let bus_a = Arc::new(RecordingBus::default());
  let bus_b = Arc::new(RecordingBus::default());
  let spi_a = DelegatedEditorService::new();
  let spi_b = DelegatedEditorService::new();
  spi_a.bind_test_event_bus(bus_a.clone());
  spi_b.bind_test_event_bus(bus_b.clone());

  let now_ms = chrono::Utc::now().timestamp_millis();
  let unfocused = DelegatedEditorLease {
    user_id: "u1".into(),
    connection_id: "conn-unfocused".into(),
    client_id: "client-unfocused".into(),
    session_id: "sess-1".into(),
    workspace_id: "ws-1".into(),
    doc_id: "doc-1".into(),
    editor_state_id: "state-1".into(),
    mode: "page".into(),
    readonly: false,
    focused: false,
    capabilities: vec!["frontend_get_editor_state".into()],
    expires_at: now_ms + 60_000,
  };
  spi_b.handle_remote_delegated_lease_upserted(serde_json::to_value(&unfocused).unwrap());
  assert!(
    spi_b
      .select_active_lease("u1", "sess-1", "ws-1", Some("doc-1"), "frontend_get_editor_state")
      .is_none(),
    "unfocused lease must never be selected"
  );

  let focused = DelegatedEditorLease {
    connection_id: "conn-focused".into(),
    client_id: "client-focused".into(),
    focused: true,
    expires_at: now_ms + 30_000,
    ..unfocused.clone()
  };
  spi_b.handle_remote_delegated_lease_upserted(serde_json::to_value(&focused).unwrap());
  let picked = spi_b
    .select_active_lease("u1", "sess-1", "ws-1", Some("doc-1"), "frontend_get_editor_state")
    .expect("focused lease must be selected");
  assert_eq!(picked.client_id, "client-focused");

  // Pending request lives on instance B; response arrives on instance A (no local pending)
  // and must unconditionally broadcast to wake instance B.
  let req_id = Uuid::new_v4().to_string();
  let run_id = Uuid::new_v4().to_string();
  let (tx, rx) = tokio::sync::oneshot::channel();
  spi_b.insert_pending_request(
    req_id.clone(),
    PendingDelegatedRequest {
      user_id: "u1".into(),
      connection_id: "conn-focused".into(),
      run_id: run_id.clone(),
      tool_call_id: "tc-1".into(),
      session_id: "sess-1".into(),
      workspace_id: "ws-1".into(),
      doc_id: "doc-1".into(),
      client_id: "client-focused".into(),
      editor_state_id: "state-1".into(),
      tx,
    },
  );

  // Mismatched nested result.editor_state_id must not resolve the pending request.
  let bad_payload = json!({
    "requestId": req_id,
    "runId": run_id,
    "toolCallId": "tc-1",
    "sessionId": "sess-1",
    "workspaceId": "ws-1",
    "docId": "doc-1",
    "clientId": "client-focused",
    "editorStateId": "state-1",
    "result": { "editor_state_id": "state-wrong", "mode": "page" }
  });
  let bad_ack = spi_a.delegated_tool_respond("u1", bad_payload).await.unwrap();
  assert_eq!(bad_ack["accepted"], false);
  let (_, bad_event) = bus_a.events.lock().unwrap().pop().expect("must broadcast event");
  spi_b.handle_remote_delegated_tool_responded(bad_event);

  // Result without editor_state_id must be accepted via cross-instance broadcast.
  let ok_payload = json!({
    "requestId": req_id,
    "runId": run_id,
    "toolCallId": "tc-1",
    "sessionId": "sess-1",
    "workspaceId": "ws-1",
    "docId": "doc-1",
    "clientId": "client-focused",
    "editorStateId": "state-1",
    "result": { "mode": "page", "title": "Doc" }
  });
  let ack = spi_a.delegated_tool_respond("u1", ok_payload).await.unwrap();
  assert_eq!(ack["accepted"], false);
  let (ev_name, ev_payload) = bus_a.events.lock().unwrap().pop().expect("must broadcast event");
  assert_eq!(ev_name, "copilot.delegated.tool.responded");
  spi_b.handle_remote_delegated_tool_responded(ev_payload);
  let delivered = rx.await.expect("remote response must wake pending oneshot");
  assert_eq!(delivered["result"]["title"], "Doc");

  // Connection disconnect removes leases and fails pending requests immediately.
  let req_id2 = Uuid::new_v4().to_string();
  let (tx2, rx2) = tokio::sync::oneshot::channel();
  spi_b.insert_pending_request(
    req_id2,
    PendingDelegatedRequest {
      user_id: "u1".into(),
      connection_id: "conn-focused".into(),
      run_id,
      tool_call_id: "tc-2".into(),
      session_id: "sess-1".into(),
      workspace_id: "ws-1".into(),
      doc_id: "doc-1".into(),
      client_id: "client-focused".into(),
      editor_state_id: "state-1".into(),
      tx: tx2,
    },
  );
  spi_b.on_connection_disconnected("conn-focused");
  let disc = rx2.await.expect("disconnect must resolve pending request");
  assert_eq!(disc["error"]["code"], "FRONTEND_DISCONNECTED");
  assert!(
    spi_b
      .select_active_lease("u1", "sess-1", "ws-1", Some("doc-1"), "frontend_get_editor_state")
      .is_none()
  );

  // Delayed lease_upserted arriving after disconnect must not resurrect the dead connection.
  spi_b.on_remote_delegated_lease_upserted(serde_json::to_value(&focused).unwrap());
  assert!(
    spi_b
      .select_active_lease("u1", "sess-1", "ws-1", Some("doc-1"), "frontend_get_editor_state")
      .is_none(),
    "tombstoned connection must not resurrect lease"
  );
}

#[test]
fn public_catalog_preserves_all_messages_and_excludes_route_metadata() {
  let raw: Vec<serde_json::Value> =
    serde_json::from_str(include_str!("../../../native/src/llm/assets/prompts/built-in.json")).unwrap();
  assert_eq!(raw.len(), 64);
  let mut systems = 0;
  for prompt in raw {
    let name = prompt["name"].as_str().unwrap();
    let expected: Vec<_> = prompt["messages"]
      .as_array()
      .unwrap()
      .iter()
      .map(|message| message["role"].as_str().unwrap())
      .collect();
    let actual = render_builtin_prompt(name, &serde_json::Map::new());
    if expected.is_empty() {
      assert!(actual.is_none(), "{name}");
    } else {
      let rendered = actual.expect(name);
      let roles: Vec<_> = rendered.iter().map(|(role, _)| role.as_str()).collect();
      assert_eq!(roles, expected, "{name}");
      systems += roles.iter().filter(|role| **role == "system").count();
    }
  }
  assert_eq!(systems, 42);
}

#[tokio::test]
async fn hydrate_upstream_messages_handles_custom_system_and_legacy_action_templates() {
  use std::sync::Arc;

  use chrono::DateTime;
  use serde_json::json;
  use server_spi::{CommunityCopilotPolicySpi, CommunityQuotaGate};
  use server_types::DeploymentMode;

  let runtime = CopilotRuntime::new(
    Arc::new(CommunityCopilotPolicySpi),
    Arc::new(CommunityQuotaGate::new()),
    "test-root-secret-0123456789abcdef",
    DeploymentMode::Selfhosted,
    CopilotHooks::default(),
  )
  .unwrap();
  let fixed_at = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
  let history = vec![CopilotMessage {
    id: "m1".to_owned(),
    session_id: "s1".to_owned(),
    role: CopilotMessageRole::User,
    content: "Expand node topic".to_owned(),
    attachments: None,
    params: Some(json!({
      "node": "Core Architecture",
      "mindmap": "- Root\n  - Core Architecture"
    })),
    scope_snapshot: None,
    created_at: fixed_at,
    updated_at: fixed_at,
  }];

  struct Case {
    label: &'static str,
    public_prompt: Option<&'static str>,
    system_prompt: Option<&'static str>,
    expected_system: Option<&'static str>,
    expect_rendered_params: bool,
    expect_invalid: bool,
  }

  let cases = [
    Case {
      label: "managed legacy action keeps official system and renders template",
      public_prompt: Some("Expand mind map"),
      system_prompt: Some("Official system prompt"),
      expected_system: Some("Official system prompt"),
      expect_rendered_params: true,
      expect_invalid: false,
    },
    Case {
      label: "empty system prompt keeps built-in system and renders template",
      public_prompt: Some("Expand mind map"),
      system_prompt: Some(""),
      expected_system: Some("You are a professional writer."),
      expect_rendered_params: true,
      expect_invalid: false,
    },
    Case {
      label: "unknown prompt with custom system falls back to plain history",
      public_prompt: Some("Unknown custom prompt"),
      system_prompt: Some("Official system prompt"),
      expected_system: Some("Official system prompt"),
      expect_rendered_params: false,
      expect_invalid: false,
    },
    Case {
      label: "unknown prompt without custom system returns invalid prompt error",
      public_prompt: Some("Unknown custom prompt"),
      system_prompt: Some(""),
      expected_system: None,
      expect_rendered_params: false,
      expect_invalid: true,
    },
  ];

  for case in cases {
    let result = hydrate_upstream_messages(
      &runtime,
      "u1",
      "ws1",
      case.public_prompt,
      case.system_prompt,
      &history,
      Some("m1"),
      None,
    )
    .await;
    if case.expect_invalid {
      let err = result.expect_err(case.label);
      assert!(
        matches!(err, DomainError::Validation(ref msg) if msg == "copilot_prompt_invalid"),
        "{}: unexpected error {err:?}",
        case.label
      );
      continue;
    }

    let messages = result.expect(case.label);
    let systems: Vec<_> = messages
      .iter()
      .filter(|m| m["role"].as_str() == Some("system"))
      .filter_map(|m| m["content"].as_str())
      .collect();
    assert_eq!(systems.len(), 1, "{}: expected exactly one system message", case.label);
    let expected = case.expected_system.unwrap();
    assert!(
      systems[0].starts_with(expected),
      "{}: expected system starting with {expected:?}, got {:?}",
      case.label,
      systems[0]
    );

    let joined_users = messages
      .iter()
      .filter(|m| m["role"].as_str() == Some("user"))
      .filter_map(|m| m["content"].as_str())
      .collect::<Vec<_>>()
      .join("\n");
    if case.expect_rendered_params {
      assert!(
        joined_users.contains("Core Architecture") && joined_users.contains("- Root\n  - Core Architecture"),
        "{}: expected rendered mindmap and node params, got {joined_users:?}",
        case.label
      );
    } else {
      assert_eq!(joined_users, "Expand node topic", "{}", case.label);
    }
  }
}

#[tokio::test]
async fn provider_prompt_source_routes_text_structured_and_image_requests() {
  use std::sync::Arc;

  use chrono::DateTime;
  use serde_json::json;
  use server_spi::{CommunityCopilotPolicySpi, CommunityQuotaGate, CopilotRouteOptionsRecord};

  struct FixedRouting(Option<&'static str>);

  #[async_trait::async_trait]
  impl OfficialRouting for FixedRouting {
    async fn resolve(
      &self,
      _: &CopilotRuntime,
      _: &str,
      _: &str,
      _: StreamRouteRequest<'_>,
    ) -> Result<StreamTarget, DomainError> {
      unreachable!()
    }

    fn prompt_source(&self, name: &str) -> Result<PromptSource, DomainError> {
      match self.0 {
        Some(_) if matches!(name, "Missing" | "Generate image" | "image.filter.sketch") => {
          Err(DomainError::NotFound(name.to_owned()))
        }
        Some(system) => Ok(PromptSource::ExternalSystemPrompt(system.to_owned())),
        None => Ok(PromptSource::UseBuiltinCatalog),
      }
    }

    async fn options(
      &self,
      _: &CopilotRuntime,
      _: &str,
      _: DeploymentMode,
      _: bool,
      _: &str,
    ) -> Result<Option<CopilotRouteOptionsRecord>, DomainError> {
      Ok(None)
    }

    fn prompt_action(&self, _: &str) -> Option<Option<String>> {
      None
    }
  }

  let mut target = StreamTarget {
    base_url: "https://example.com".into(),
    byok_endpoint: None,
    api_key: Zeroizing::new("test-key".into()),
    provider: "openai".into(),
    model: "test-model".into(),
    using_byok: false,
    provider_source: "test",
    requires_unlimited_copilot: false,
    prompt_reasoning_effort: None,
  };
  let fixed_at = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
  let history = [CopilotMessage {
    id: "m1".into(),
    session_id: "s1".into(),
    role: CopilotMessageRole::User,
    content: "Text to process".into(),
    attachments: None,
    params: Some(json!({"language": "French", "tone": "friendly", "currentDocId": "doc-1"})),
    scope_snapshot: None,
    created_at: fixed_at,
    updated_at: fixed_at,
  }];
  let external = "External template override";

  for (configured, using_byok) in [(None, false), (Some(external), false), (Some(external), true)] {
    target.using_byok = using_byok;
    let runtime = CopilotRuntime::new(
      Arc::new(CommunityCopilotPolicySpi),
      Arc::new(CommunityQuotaGate::new()),
      "test-root-secret-0123456789abcdef",
      DeploymentMode::Selfhosted,
      CopilotHooks {
        routing: Some(Arc::new(FixedRouting(configured))),
        ..CopilotHooks::default()
      },
    )
    .unwrap();
    let expected_override = configured.filter(|_| !using_byok);

    for (name, legacy, marker) in [
      (
        "Chat With AFFiNE AI",
        false,
        "The active persisted document id is doc-1.",
      ),
      ("Translate to", true, "Translate to French"),
      ("Change tone to", true, "Change tone to friendly"),
    ] {
      let mode = if legacy { StreamMode::Object } else { StreamMode::Text };
      let (public, system) = runtime.stream_text_prompt(mode, &target, name, legacy).unwrap();
      assert_eq!(public, (expected_override.is_none() || legacy).then_some(name));
      assert_eq!(system.as_deref(), expected_override);
      let messages = hydrate_upstream_messages(&runtime, "u1", "ws1", public, system.as_deref(), &history, None, None)
        .await
        .unwrap();
      let rendered = messages
        .iter()
        .filter_map(|message| message["content"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
      assert_eq!(rendered.contains(external), expected_override.is_some());
      assert_eq!(
        rendered.contains(marker),
        expected_override.is_none() || legacy,
        "{name}"
      );
      assert!(!rendered.contains("{{"), "{name}: {rendered}");
    }

    for (name, marker) in [
      ("slides.outline", "Output Language: French"),
      ("Change tone to", "Change tone to friendly"),
      ("Chat With AFFiNE AI", "The active persisted document id is doc-1."),
    ] {
      let messages = runtime
        .render_provider_action(&target, name, &history[0].content, history[0].params.as_ref())
        .unwrap();
      let rendered = messages
        .iter()
        .filter_map(|message| message["content"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
      assert_eq!(rendered.contains(external), expected_override.is_some());
      assert_eq!(
        rendered.contains(marker),
        expected_override.is_none() || name != "Chat With AFFiNE AI",
        "{name}"
      );
      assert!(!rendered.contains("{{"), "{name}: {rendered}");
    }

    for (mode, name) in [
      (StreamMode::Images, "Generate image"),
      (StreamMode::Action, "image.filter.sketch"),
    ] {
      assert_eq!(
        runtime.stream_text_prompt(mode, &target, name, false).unwrap(),
        (None, None)
      );
    }
    assert_eq!(
      render_image_prompt("image.filter.sketch", "An image", None),
      "An image\n\nRestyle the referenced image as sketch for art examination, monochrome."
    );

    if expected_override.is_some() {
      assert!(matches!(
        runtime.stream_text_prompt(StreamMode::Text, &target, "Missing", false),
        Err(DomainError::NotFound(name)) if name == "Missing"
      ));
      assert!(matches!(
        runtime.render_provider_action(&target, "Missing", "", None),
        Err(DomainError::NotFound(name)) if name == "Missing"
      ));
    }
  }
}

#[test]
fn four_protocol_request_building_preserves_v0275_contracts() {
  use serde_json::json;

  let client = reqwest::Client::new();
  let schema = json!({
    "type": "object",
    "properties": { "answer": { "type": "string" } },
    "required": ["answer"]
  });
  let tools = vec![json!({
    "type": "function",
    "function": {
      "name": "doc_read",
      "description": "Read a doc",
      "parameters": { "type": "object", "properties": { "doc_id": { "type": "string" } }, "required": ["doc_id"] }
    }
  })];
  let messages = vec![
    json!({ "role": "system", "content": "Be concise." }),
    json!({
      "role": "user",
      "content": "Inspect",
      "media_parts": [
        { "mime": "image/png", "data": "iVBORw0KGgo=" },
        { "mime": "application/pdf", "filename": "spec.pdf", "data": "JVBERi0=" }
      ]
    }),
    json!({
      "role": "assistant",
      "content": "Reading both.",
      "tool_calls": [
        { "id": "call_1", "type": "function", "function": { "name": "doc_read", "arguments": "{\"doc_id\":\"d1\"}" } },
        { "id": "call_2", "type": "function", "function": { "name": "doc_read", "arguments": "{\"doc_id\":\"d2\"}" } }
      ]
    }),
    json!({ "role": "tool", "tool_call_id": "call_1", "tool_name": "doc_read", "content": "{\"ok\":1}" }),
    json!({ "role": "tool", "tool_call_id": "call_2", "tool_name": "doc_read", "content": "{\"ok\":2}" }),
  ];

  // 1. URL normalization with reverse-proxy subpaths, headers, tools, schema, and PDF/image preservation.
  let url_cases = [
    (
      protocol::UpstreamProtocol::OpenAiChatCompletions,
      "openai",
      "gpt-4o-mini",
      "https://proxy.example.com/custom",
      "https://proxy.example.com/custom/v1/chat/completions",
      "authorization",
      "Bearer sk-test",
    ),
    (
      protocol::UpstreamProtocol::OpenAiChatCompletions,
      "openai",
      "gpt-4o-mini",
      "https://proxy.example.com/custom/v1/",
      "https://proxy.example.com/custom/v1/chat/completions",
      "authorization",
      "Bearer sk-test",
    ),
    (
      protocol::UpstreamProtocol::OpenAiResponses,
      "openai",
      "gpt-4o-mini",
      "https://proxy.example.com/custom",
      "https://proxy.example.com/custom/v1/responses",
      "authorization",
      "Bearer sk-test",
    ),
    (
      protocol::UpstreamProtocol::AnthropicMessages,
      "anthropic",
      "claude-sonnet-4-5",
      "https://proxy.example.com/anth/v1",
      "https://proxy.example.com/anth/v1/messages",
      "x-api-key",
      "sk-test",
    ),
    (
      protocol::UpstreamProtocol::AnthropicMessages,
      "anthropic",
      "claude-sonnet-4-5",
      "https://proxy.example.com/anth",
      "https://proxy.example.com/anth/v1/messages",
      "x-api-key",
      "sk-test",
    ),
    (
      protocol::UpstreamProtocol::GeminiStreamGenerateContent,
      "google",
      "gemini-2.5-flash",
      "https://proxy.example.com/gem",
      "https://proxy.example.com/gem/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse",
      "x-goog-api-key",
      "sk-test",
    ),
    (
      protocol::UpstreamProtocol::GeminiStreamGenerateContent,
      "google",
      "gemini-2.5-flash",
      "https://proxy.example.com/gem/v1beta/",
      "https://proxy.example.com/gem/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse",
      "x-goog-api-key",
      "sk-test",
    ),
  ];

  for (proto, provider, model, base_url, expected_url, auth_header, auth_val) in url_cases {
    let target = StreamTarget {
      base_url: base_url.to_string(),
      byok_endpoint: Some(ByokEndpoint::ProviderDefault),
      api_key: Zeroizing::new("sk-test".to_string()),
      provider: provider.to_string(),
      model: model.to_string(),
      using_byok: true,
      provider_source: "byok_server",
      requires_unlimited_copilot: false,
      prompt_reasoning_effort: None,
    };
    let req = build_upstream_request_with_tools(&client, &target, proto, &messages, Some(&schema), Some(&tools))
      .unwrap()
      .build()
      .unwrap();
    assert_eq!(req.url().as_str(), expected_url, "{proto:?} {base_url}");
    assert_eq!(
      req.headers().get(auth_header).and_then(|v| v.to_str().ok()),
      Some(auth_val),
      "{proto:?} auth header"
    );
    let body: serde_json::Value = serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
    let body_text = body.to_string();
    assert!(body_text.contains("iVBORw0KGgo="), "{proto:?} missing image");
    assert!(body_text.contains("JVBERi0="), "{proto:?} missing PDF");
    assert!(body_text.contains("doc_read"), "{proto:?} missing tool");
    match proto {
      protocol::UpstreamProtocol::OpenAiChatCompletions => {
        assert_eq!(
          body.pointer("/response_format/type").and_then(|v| v.as_str()),
          Some("json_schema")
        );
      }
      protocol::UpstreamProtocol::OpenAiResponses => {
        assert_eq!(
          body.pointer("/text/format/type").and_then(|v| v.as_str()),
          Some("json_schema")
        );
      }
      protocol::UpstreamProtocol::AnthropicMessages => {
        assert_eq!(
          req.headers().get("anthropic-version").and_then(|v| v.to_str().ok()),
          Some("2023-06-01")
        );
        assert!(
          body["system"]
            .to_string()
            .contains("Respond ONLY with a valid JSON object matching schema:"),
          "Anthropic must keep explicit schema system instruction"
        );
        // Two consecutive tool results must merge into one user message.
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3, "Anthropic messages: {msgs:?}");
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"].as_array().unwrap().len(), 2);
      }
      protocol::UpstreamProtocol::GeminiStreamGenerateContent => {
        assert_eq!(
          body
            .pointer("/generationConfig/responseMimeType")
            .and_then(|v| v.as_str()),
          Some("application/json")
        );
        let contents = body["contents"].as_array().unwrap();
        assert_eq!(contents.len(), 3, "Gemini contents: {contents:?}");
        assert_eq!(contents[2]["role"], "user");
        assert_eq!(contents[2]["parts"].as_array().unwrap().len(), 2);
      }
    }
  }

  // 2. Reasoning gating: OpenAiCompatible suppresses default effort; managed/ProviderDefault emits for AlwaysOn even on custom host.
  let simple_msg = [json!({ "role": "user", "content": "hi" })];
  let compat_target = StreamTarget {
    base_url: "https://compat.example.com".to_string(),
    byok_endpoint: Some(ByokEndpoint::OpenAiCompatible {
      url: "https://compat.example.com".to_string(),
      dialect: Some("chat_completions".to_string()),
    }),
    api_key: Zeroizing::new("sk-test".to_string()),
    provider: "openai".to_string(),
    model: "o3".to_string(),
    using_byok: true,
    provider_source: "byok_server",
    requires_unlimited_copilot: false,
    prompt_reasoning_effort: Some("low"),
  };
  let compat_req = build_upstream_request_with_tools(
    &client,
    &compat_target,
    protocol::UpstreamProtocol::OpenAiChatCompletions,
    &simple_msg,
    None,
    None,
  )
  .unwrap()
  .build()
  .unwrap();
  let compat_body: serde_json::Value = serde_json::from_slice(compat_req.body().unwrap().as_bytes().unwrap()).unwrap();
  assert!(compat_body.get("reasoning_effort").is_none());
  assert!(compat_body.get("reasoning").is_none());

  let managed_gemini = StreamTarget {
    base_url: "https://gemini.example.com".to_string(),
    byok_endpoint: None,
    api_key: Zeroizing::new("sk-test".to_string()),
    provider: "google".to_string(),
    model: "gemini-4-hydrogen".to_string(),
    using_byok: false,
    provider_source: "official",
    requires_unlimited_copilot: false,
    prompt_reasoning_effort: Some("low"),
  };
  let gem_req = build_upstream_request_with_tools(
    &client,
    &managed_gemini,
    protocol::UpstreamProtocol::GeminiStreamGenerateContent,
    &simple_msg,
    None,
    None,
  )
  .unwrap()
  .build()
  .unwrap();
  let gem_body: serde_json::Value = serde_json::from_slice(gem_req.body().unwrap().as_bytes().unwrap()).unwrap();
  assert_eq!(
    gem_body
      .pointer("/generationConfig/thinkingConfig/thinkingLevel")
      .and_then(|v| v.as_str()),
    Some("low")
  );
}

#[tokio::test]
async fn four_protocol_streaming_utf8_split_and_eof_semantics() {
  use futures_util::stream;
  use serde_json::json;
  use tokio::io::AsyncWriteExt;
  use tokio::net::TcpListener;

  use super::upstream_stream::{UpstreamSseReader, UpstreamStreamDecoder};

  // 1. Deterministic mid-character UTF-8 split across chunks on production UpstreamSseReader (zero sleep).
  let full_sse = "data: {\"choices\":[{\"delta\":{\"content\":\"你好世界\"}}]}\n\ndata: [DONE]\n\n";
  let split_at = full_sse.find("好").unwrap() + 1;
  let (part1, part2) = full_sse.as_bytes().split_at(split_at);
  let chunks: Vec<Result<axum::body::Bytes, String>> = vec![
    Ok(axum::body::Bytes::copy_from_slice(part1)),
    Ok(axum::body::Bytes::copy_from_slice(part2)),
  ];
  let mut reader = UpstreamSseReader::from_stream(
    stream::iter(chunks),
    protocol::UpstreamProtocol::OpenAiChatCompletions,
    "sk-test",
  );
  let mut decoded = String::new();
  while let Some(chunk) = reader.next_chunk().await.unwrap() {
    if let Some(d) = chunk.delta {
      decoded.push_str(&d);
    }
  }
  assert_eq!(decoded, "你好世界");
  assert!(reader.is_finished());

  // 2. EOF without [DONE]: collect_action_text returns accumulated text, legacy chat rejects as premature.
  let eof_sse = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"你好世界\"}}]}\n\n".as_bytes();
  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  let srv = tokio::spawn(async move {
    for _ in 0..2 {
      let Ok((mut sock, _)) = listener.accept().await else {
        break;
      };
      tokio::spawn(async move {
        let mut req_buf = [0u8; 4096];
        let _ = tokio::io::AsyncReadExt::read(&mut sock, &mut req_buf).await;
        let _ = sock.write_all(eof_sse).await;
        let _ = sock.shutdown().await;
      });
    }
  });

  let runtime = Arc::new(
    CopilotRuntime::new(
      Arc::new(server_spi::CommunityCopilotPolicySpi),
      Arc::new(server_spi::CommunityQuotaGate),
      "test-root-secret-32-bytes-minimum!!",
      server_types::DeploymentMode::Selfhosted,
      CopilotHooks::default(),
    )
    .unwrap(),
  );
  let target = StreamTarget {
    base_url: format!("http://{addr}"),
    byok_endpoint: None,
    api_key: Zeroizing::new("sk-test".to_string()),
    provider: "openai".to_string(),
    model: "gpt-4o-mini".to_string(),
    using_byok: false,
    provider_source: "official",
    requires_unlimited_copilot: false,
    prompt_reasoning_effort: None,
  };
  let messages = vec![json!({ "role": "user", "content": "hi" })];

  let (collected, _) = collect_action_text(&runtime, &target, &messages, None).await.unwrap();
  assert_eq!(collected, "你好世界");

  let (tx, mut rx) = tokio::sync::mpsc::channel(16);
  stream_upstream_completion(
    Arc::clone(&runtime),
    "sess-1".to_string(),
    "user-1".to_string(),
    target,
    messages,
    tx,
  )
  .await;
  let mut events = Vec::new();
  while let Some(Ok(ev)) = rx.recv().await {
    events.push(format!("{ev:?}"));
  }
  assert!(
    events
      .iter()
      .any(|e| e.contains("你好世界") || e.contains("\\xe4\\xbd\\xa0\\xe5\\xa5\\xbd\\xe4\\xb8\\x96\\xe7\\x95\\x8c")),
    "expected UTF-8 delta in {events:?}"
  );
  assert!(
    events.iter().any(|e| e.contains("ended prematurely")),
    "expected premature EOF error in {events:?}"
  );
  srv.abort();

  // 3. P1.1: Anthropic mixed delta + no-delta tool calls (forward and reverse order) on one decoder.
  let anthropic_sequences = [
    (
      "delta then no-delta",
      vec![
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"doc_read","input":{}}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"doc_id\":\"d1\"}"}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"b","name":"frontend_get_editor_state","input":{}}}"#,
        r#"{"type":"content_block_stop","index":1}"#,
        r#"{"type":"message_stop"}"#,
      ],
      [
        ("a", "doc_read", r#"{"doc_id":"d1"}"#),
        ("b", "frontend_get_editor_state", "{}"),
      ],
    ),
    (
      "no-delta then delta",
      vec![
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"b","name":"frontend_get_editor_state","input":{}}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"a","name":"doc_read","input":{}}}"#,
        r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"doc_id\":\"d1\"}"}}"#,
        r#"{"type":"content_block_stop","index":1}"#,
        r#"{"type":"message_stop"}"#,
      ],
      [
        ("b", "frontend_get_editor_state", "{}"),
        ("a", "doc_read", r#"{"doc_id":"d1"}"#),
      ],
    ),
  ];
  for (label, frames, expected) in anthropic_sequences {
    let mut dec = UpstreamStreamDecoder::new(protocol::UpstreamProtocol::AnthropicMessages);
    let mut calls = Vec::new();
    let mut done = false;
    for frame in frames {
      let c = dec.push_data(frame);
      assert!(c.error.is_none(), "{label}: unexpected error {:?}", c.error);
      if !c.tool_calls.is_empty() {
        super::tool_loop::merge_tool_calls(&mut calls, c.tool_calls).unwrap();
      }
      if !c.final_tool_calls.is_empty() {
        super::tool_loop::apply_final_tool_calls(&mut calls, c.final_tool_calls).unwrap();
      }
      if c.done {
        done = true;
      }
    }
    assert!(done, "{label}: expected done");
    assert_eq!(calls.len(), 2, "{label}: {calls:?}");
    for (idx, (eid, ename, eargs)) in expected.iter().enumerate() {
      assert_eq!(calls[idx].id, *eid, "{label} call[{idx}].id");
      assert_eq!(calls[idx].name, *ename, "{label} call[{idx}].name");
      assert_eq!(calls[idx].arguments, *eargs, "{label} call[{idx}].arguments");
    }
  }

  // 4. P1.1: Chat late-id upgrade on index 0, indexless repeated-id & anonymous continuations, and distinct-id split.
  {
    let chat_cases = [
      (
        "late real id on index 0 merges into one call",
        vec![
          r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"frontend_get_editor_state","arguments":""}}]}}]}"#,
          r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"real","function":{"name":"frontend_get_editor_state","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#,
          "[DONE]",
        ],
        vec![("real", "frontend_get_editor_state", "{}")],
      ),
      (
        "indexless repeated explicit id merges into one call",
        vec![
          r#"{"choices":[{"delta":{"tool_calls":[{"id":"call_r","function":{"name":"doc_read","arguments":"{\"doc_id\":"}}]}}]}"#,
          r#"{"choices":[{"delta":{"tool_calls":[{"id":"call_r","function":{"name":"doc_read","arguments":"\"d1\"}"}}]}}]}"#,
          "[DONE]",
        ],
        vec![("call_r", "doc_read", r#"{"doc_id":"d1"}"#)],
      ),
      (
        "indexless anonymous continuation merges onto prior call",
        vec![
          r#"{"choices":[{"delta":{"tool_calls":[{"id":"call_x","function":{"name":"doc_read","arguments":"{\"doc_id\":"}}]}}]}"#,
          r#"{"choices":[{"delta":{"tool_calls":[{"function":{"arguments":"\"d1\"}"}}]}}]}"#,
          "[DONE]",
        ],
        vec![("call_x", "doc_read", r#"{"doc_id":"d1"}"#)],
      ),
      (
        "two different explicit ids on same wire index stay separate",
        vec![
          r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"id_1","function":{"name":"doc_read","arguments":"{\"doc_id\":\"1\"}"}}]}}]}"#,
          r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"id_2","function":{"name":"doc_read","arguments":"{\"doc_id\":\"2\"}"}}]}}]}"#,
          "[DONE]",
        ],
        vec![
          ("id_1", "doc_read", r#"{"doc_id":"1"}"#),
          ("id_2", "doc_read", r#"{"doc_id":"2"}"#),
        ],
      ),
      (
        "explicit id first without index then with index 0 merges into one call",
        vec![
          r#"{"choices":[{"delta":{"tool_calls":[{"id":"call_r","function":{"name":"doc_read","arguments":"{\"doc_id\":"}}]}}]}"#,
          r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_r","function":{"name":"doc_read","arguments":"\"d1\"}"}}]}}]}"#,
          "[DONE]",
        ],
        vec![("call_r", "doc_read", r#"{"doc_id":"d1"}"#)],
      ),
      (
        "wire index 0 A -> B -> A reuses original A slot",
        vec![
          r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"A","function":{"name":"doc_read","arguments":"{\"doc_id\":"}}]}}]}"#,
          r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"B","function":{"name":"doc_search","arguments":"{\"query\":\"x\"}"}}]}}]}"#,
          r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"A","function":{"arguments":"\"d1\"}"}}]}}]}"#,
          "[DONE]",
        ],
        vec![
          ("A", "doc_read", r#"{"doc_id":"d1"}"#),
          ("B", "doc_search", r#"{"query":"x"}"#),
        ],
      ),
    ];
    for (label, frames, expected) in chat_cases {
      let mut dec = UpstreamStreamDecoder::new(protocol::UpstreamProtocol::OpenAiChatCompletions);
      let mut calls = Vec::new();
      let mut done = false;
      for frame in frames {
        let c = dec.push_data(frame);
        assert!(c.error.is_none(), "{label}: unexpected error {:?}", c.error);
        if !c.tool_calls.is_empty() {
          super::tool_loop::merge_tool_calls(&mut calls, c.tool_calls).unwrap();
        }
        if !c.final_tool_calls.is_empty() {
          super::tool_loop::apply_final_tool_calls(&mut calls, c.final_tool_calls).unwrap();
        }
        if c.done {
          done = true;
        }
      }
      assert!(done, "{label}: expected done");
      assert_eq!(calls.len(), expected.len(), "{label}: {calls:?}");
      for (i, (eid, ename, eargs)) in expected.iter().enumerate() {
        assert_eq!(calls[i].id, *eid, "{label} call[{i}].id");
        assert_eq!(calls[i].name, *ename, "{label} call[{i}].name");
        assert_eq!(calls[i].arguments, *eargs, "{label} call[{i}].arguments");
      }
    }
  }

  // 5. P1.1: Responses final arguments replacement + mixed output_index/item_id 64 KiB & 256 KiB budget enforcement.
  {
    let mut dec = UpstreamStreamDecoder::new(protocol::UpstreamProtocol::OpenAiResponses);
    let mut calls = Vec::new();
    for frame in [
      r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","id":"i","call_id":"c","name":"doc_read","arguments":""}}"#,
      r#"{"type":"response.function_call_arguments.delta","output_index":0,"item_id":"i","delta":"{"}"#,
      r#"{"type":"response.function_call_arguments.done","output_index":0,"item_id":"i","arguments":"{\"doc_id\":\"d1\"}"}"#,
      r#"{"type":"response.completed","response":{"status":"completed"}}"#,
    ] {
      let c = dec.push_data(frame);
      assert!(
        c.error.is_none() && !c.budget_exceeded,
        "unexpected failure: {:?}",
        c.error
      );
      if !c.tool_calls.is_empty() {
        super::tool_loop::merge_tool_calls(&mut calls, c.tool_calls).unwrap();
      }
      if !c.final_tool_calls.is_empty() {
        super::tool_loop::apply_final_tool_calls(&mut calls, c.final_tool_calls).unwrap();
      }
    }
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "c");
    assert_eq!(calls[0].name, "doc_read");
    assert_eq!(calls[0].arguments, r#"{"doc_id":"d1"}"#);

    let mut dec_single = UpstreamStreamDecoder::new(protocol::UpstreamProtocol::OpenAiResponses);
    let _ = dec_single.push_data(
      r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","id":"item_a","call_id":"c0","name":"doc_read","arguments":""}}"#,
    );
    let half = "a".repeat(33 * 1024);
    let f1 = format!(r#"{{"type":"response.function_call_arguments.delta","output_index":0,"delta":"{half}"}}"#);
    let f2 = format!(r#"{{"type":"response.function_call.delta","item_id":"item_a","arguments_delta":"{half}"}}"#);
    assert!(!dec_single.push_data(&f1).budget_exceeded);
    assert!(
      dec_single.push_data(&f2).budget_exceeded,
      "mixed output_index/item_id must share one 64 KiB bucket"
    );

    // Unbound item_id bucket migrates into out:0 when (item_id, output_index) appear together with delta:null.
    let mut dec_migrate = UpstreamStreamDecoder::new(protocol::UpstreamProtocol::OpenAiResponses);
    let m1 = format!(r#"{{"type":"response.function_call_arguments.delta","item_id":"i","delta":"{half}"}}"#);
    let m2 = format!(
      r#"{{"type":"response.function_call.delta","item_id":"i","output_index":0,"delta":null,"arguments_delta":"{half}"}}"#
    );
    assert!(!dec_migrate.push_data(&m1).budget_exceeded);
    assert!(
      dec_migrate.push_data(&m2).budget_exceeded,
      "migrated item_id bucket + delta:null/arguments_delta must exceed 64 KiB"
    );

    let mut dec_round = UpstreamStreamDecoder::new(protocol::UpstreamProtocol::OpenAiResponses);
    let chunk_56k = "b".repeat(56 * 1024);
    let mut hit_round_limit = false;
    for idx in 0..5 {
      let frame =
        format!(r#"{{"type":"response.function_call_arguments.delta","output_index":{idx},"delta":"{chunk_56k}"}}"#);
      if dec_round.push_data(&frame).budget_exceeded {
        hit_round_limit = true;
        break;
      }
    }
    assert!(hit_round_limit, "5x56 KiB must trigger 256 KiB round budget");
  }

  // 6. P1.2: Gemini repeated text ("哈"+"哈"), groundingChunks, and usageMetadata with/without totalTokenCount.
  {
    let mut dec = UpstreamStreamDecoder::new(protocol::UpstreamProtocol::GeminiStreamGenerateContent);
    let c1 = dec.push_data(r#"{"candidates":[{"content":{"parts":[{"text":"哈"}]}}]}"#);
    let c2 = dec.push_data(
      r#"{"candidates":[{"content":{"parts":[{"text":"哈"}]},"groundingMetadata":{"groundingChunks":[{"web":{"uri":"https://example.com/a"}}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":7,"candidatesTokenCount":9,"thoughtsTokenCount":5}}"#,
    );
    let combined = format!("{}{}", c1.delta.unwrap_or_default(), c2.delta.unwrap_or_default());
    assert_eq!(combined, "哈哈");
    assert_eq!(c2.citations, vec![(1, "https://example.com/a".to_owned())]);
    assert_eq!(
      c2.usage.map(|u| (u.prompt_tokens, u.completion_tokens, u.total_tokens)),
      Some((7, 9, 16))
    );
    assert!(c2.done);

    let mut dec_explicit = UpstreamStreamDecoder::new(protocol::UpstreamProtocol::GeminiStreamGenerateContent);
    let c3 = dec_explicit.push_data(
      r#"{"candidates":[{"content":{"parts":[{"text":"ok"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":7,"candidatesTokenCount":9,"totalTokenCount":21,"thoughtsTokenCount":5}}"#,
    );
    assert_eq!(
      c3.usage.map(|u| (u.prompt_tokens, u.completion_tokens, u.total_tokens)),
      Some((7, 9, 21))
    );
  }

  // 7. P1.3: Chat error:null / absent / real error three-state verification.
  for (label, frame, expect_ok) in [
    ("absent error", r#"{"choices":[{"delta":{"content":"ok"}}]}"#, true),
    (
      "null error",
      r#"{"error":null,"choices":[{"delta":{"content":"ok"}}]}"#,
      true,
    ),
    ("real error", r#"{"error":{"message":"boom"}}"#, false),
  ] {
    let mut dec = UpstreamStreamDecoder::new(protocol::UpstreamProtocol::OpenAiChatCompletions);
    let c = dec.push_data(frame);
    if expect_ok {
      assert!(c.error.is_none(), "{label}: unexpected error {:?}", c.error);
      assert_eq!(c.delta.as_deref(), Some("ok"), "{label}");
      let done = dec.push_data("[DONE]");
      assert!(done.done && done.error.is_none(), "{label}");
    } else {
      assert!(c.error.is_some(), "{label}: expected error");
    }
  }

  // 8. P1.4: Production next_chunk_until_closed wakes immediately once parked in Poll::Pending when downstream closes.
  for send_error in [true, false] {
    let (up_tx, mut up_rx) = tokio::sync::mpsc::channel::<Result<axum::body::Bytes, String>>(4);
    let polled_pending = Arc::new(tokio::sync::Notify::new());
    let pending_signal = Arc::clone(&polled_pending);
    let controlled = stream::poll_fn(move |cx| match up_rx.poll_recv(cx) {
      std::task::Poll::Pending => {
        pending_signal.notify_one();
        std::task::Poll::Pending
      }
      ready => ready,
    });
    let mut r =
      UpstreamSseReader::from_stream(controlled, protocol::UpstreamProtocol::OpenAiChatCompletions, "sk-test");
    up_tx
      .send(Ok(axum::body::Bytes::from_static(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
      )))
      .await
      .unwrap();
    let first = r.next_chunk().await.unwrap().unwrap();
    assert_eq!(first.delta.as_deref(), Some("hi"));

    let (down_tx, down_rx) = tokio::sync::mpsc::channel::<()>(1);
    let reader_task = tokio::spawn(async move {
      r.next_chunk_until_closed(down_tx.closed(), || down_tx.is_closed())
        .await
    });

    polled_pending.notified().await;
    drop(down_rx);
    if send_error {
      let _ = up_tx.send(Err("upstream reset".to_owned())).await;
    } else {
      let _ = up_tx
        .send(Ok(axum::body::Bytes::from_static(b": keep-alive\n\n")))
        .await;
    }
    let result = reader_task.await.unwrap();
    assert!(
      result.is_none(),
      "send_error={send_error}: production next_chunk_until_closed must return None on downstream close"
    );
  }

  // 9. Minor fixes: Chat mixed attachment order (PDF -> Image -> Text) and Gemini /models/team proxy URL.
  {
    let client = reqwest::Client::new();
    let chat_target = StreamTarget {
      base_url: "https://api.openai.com".to_string(),
      byok_endpoint: Some(ByokEndpoint::ProviderDefault),
      api_key: Zeroizing::new("sk-test".to_string()),
      provider: "openai".to_string(),
      model: "gpt-4o-mini".to_string(),
      using_byok: true,
      provider_source: "byok_server",
      requires_unlimited_copilot: false,
      prompt_reasoning_effort: None,
    };
    let mixed = vec![json!({
      "role": "user",
      "content": "",
      "media_parts": [
        { "mime": "application/pdf", "filename": "a.pdf", "data": "JVBERi0=" },
        { "mime": "image/png", "data": "iVBORw0KGgo=" },
        { "mime": "text/plain", "text": "trailing preview" }
      ]
    })];
    let req = build_upstream_request_with_tools(
      &client,
      &chat_target,
      protocol::UpstreamProtocol::OpenAiChatCompletions,
      &mixed,
      None,
      None,
    )
    .unwrap()
    .build()
    .unwrap();
    let body: serde_json::Value = serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
    let types: Vec<&str> = body["messages"][0]["content"]
      .as_array()
      .unwrap()
      .iter()
      .filter_map(|b| b.get("type").and_then(|v| v.as_str()))
      .collect();
    assert_eq!(types, vec!["file", "image_url", "text"]);

    let gem_proxy = StreamTarget {
      base_url: "https://proxy.example.com/models/team".to_string(),
      byok_endpoint: Some(ByokEndpoint::ProviderDefault),
      api_key: Zeroizing::new("sk-test".to_string()),
      provider: "google".to_string(),
      model: "gemini-2.5-flash".to_string(),
      using_byok: true,
      provider_source: "byok_server",
      requires_unlimited_copilot: false,
      prompt_reasoning_effort: None,
    };
    let gem_req = build_upstream_request_with_tools(
      &client,
      &gem_proxy,
      protocol::UpstreamProtocol::GeminiStreamGenerateContent,
      &[json!({ "role": "user", "content": "hi" })],
      None,
      None,
    )
    .unwrap()
    .build()
    .unwrap();
    assert_eq!(
      gem_req.url().as_str(),
      "https://proxy.example.com/models/team/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
    );
  }
}
