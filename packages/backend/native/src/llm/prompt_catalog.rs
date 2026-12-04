use std::{
  collections::{BTreeMap, BTreeSet, HashMap},
  sync::LazyLock,
};

use llm_adapter::core::prompt_template::{TemplateToken, parse_template};
use napi_derive::napi;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

mod managed;
use managed::{BuiltInManagedRouteSpec, resolve_managed_models, valid_managed_route};
pub(crate) use managed::{BuiltInManagedTargetSpec, ManagedTarget, llm_get_built_in_route_options, managed_model};
pub use managed::{BuiltInManagedTargetTier, BuiltInRouteOptions};

static PROMPT_PARTIALS_SOURCE: &str = include_str!("assets/partials/common.json");
static PROMPT_SPECS_SOURCE: &str = include_str!("assets/prompts/built-in.json");

static BUILTIN_PROMPT_CATALOG: LazyLock<PromptCatalog> = LazyLock::new(|| {
  PromptCatalog::load().unwrap_or_else(|error| panic!("Failed to load built-in prompt catalog: {error}"))
});

#[napi(string_enum)]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptBuiltin {
  Date,
  Language,
  Timezone,
  HasDocs,
  HasFiles,
  HasSelected,
  HasCurrentDoc,
}

#[napi(object)]
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PromptParamSpec {
  #[serde(default)]
  pub default: Option<String>,
  #[serde(default, rename = "enum")]
  pub enum_values: Option<Vec<String>>,
}

#[napi(object)]
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PromptSpecMessage {
  #[napi(ts_type = "'system' | 'assistant' | 'user'")]
  pub role: String,
  pub template: String,
}

#[napi(object)]
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltInPromptSpec {
  pub name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub action: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub config: Option<Value>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub params: Option<BTreeMap<String, PromptParamSpec>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub builtins: Option<Vec<PromptBuiltin>>,
  pub messages: Vec<PromptSpecMessage>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PromptCatalogSpec {
  name: String,
  #[serde(default)]
  action: Option<String>,
  #[serde(default)]
  managed_route: Option<BuiltInManagedRouteSpec>,
  #[serde(default)]
  config: Option<Value>,
  #[serde(default)]
  params: Option<BTreeMap<String, PromptParamSpec>>,
  #[serde(default)]
  builtins: Option<Vec<PromptBuiltin>>,
  messages: Vec<PromptSpecMessage>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BuiltInPromptMessage {
  pub(crate) role: String,
  pub(crate) content: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) params: Option<Map<String, Value>>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BuiltInPrompt {
  pub(crate) name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) action: Option<String>,
  #[serde(skip)]
  pub(crate) managed_operations: Vec<llm_adapter::target::BackendOperation>,
  pub(crate) managed_targets: Vec<ManagedTarget>,
  pub(crate) managed_premium_targets: Option<Vec<ManagedTarget>>,
  #[serde(skip)]
  pub(crate) managed_selectable_targets: Vec<BuiltInManagedTargetSpec<ManagedTarget>>,
  #[serde(skip)]
  pub(crate) default_reasoning_effort: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) config: Option<Value>,
  pub(crate) messages: Vec<BuiltInPromptMessage>,
}

struct PromptCatalog {
  specs: Vec<BuiltInPromptSpec>,
  prompts: Vec<BuiltInPrompt>,
  specs_by_name: HashMap<String, usize>,
  prompts_by_name: HashMap<String, usize>,
}

pub(crate) fn built_in_prompt_specs() -> &'static [BuiltInPromptSpec] {
  &BUILTIN_PROMPT_CATALOG.specs
}

pub(crate) fn built_in_prompt_spec(name: &str) -> Option<&'static BuiltInPromptSpec> {
  BUILTIN_PROMPT_CATALOG
    .specs_by_name
    .get(name)
    .and_then(|index| BUILTIN_PROMPT_CATALOG.specs.get(*index))
}

pub(crate) fn built_in_prompt(name: &str) -> Option<&'static BuiltInPrompt> {
  BUILTIN_PROMPT_CATALOG
    .prompts_by_name
    .get(name)
    .and_then(|index| BUILTIN_PROMPT_CATALOG.prompts.get(*index))
}

pub(crate) fn built_in_default_reasoning_effort(name: &str) -> Option<&'static str> {
  built_in_prompt(name).and_then(|prompt| prompt.default_reasoning_effort.as_deref())
}

pub(crate) fn built_in_managed_operations(name: &str) -> Option<&'static [llm_adapter::target::BackendOperation]> {
  built_in_prompt(name).map(|prompt| prompt.managed_operations.as_slice())
}

pub(crate) fn built_in_managed_catalog() -> Vec<(ManagedTarget, llm_adapter::target::BackendOperation)> {
  BUILTIN_PROMPT_CATALOG
    .prompts
    .iter()
    .flat_map(|prompt| {
      prompt
        .managed_targets
        .iter()
        .chain(prompt.managed_premium_targets.iter().flatten())
        .chain(prompt.managed_selectable_targets.iter().map(|choice| &choice.target))
        .flat_map(|target| {
          prompt
            .managed_operations
            .iter()
            .map(move |operation| (target.clone(), *operation))
        })
    })
    .collect()
}

pub(crate) fn built_in_managed_targets(name: &str, premium: bool) -> Option<&'static [ManagedTarget]> {
  built_in_prompt(name).and_then(|prompt| {
    let targets = if premium {
      prompt
        .managed_premium_targets
        .as_deref()
        .unwrap_or(prompt.managed_targets.as_slice())
    } else {
      prompt.managed_targets.as_slice()
    };
    (!targets.is_empty()).then_some(targets)
  })
}

pub(crate) fn built_in_managed_target(
  name: &str,
  target_id: &str,
  premium: bool,
) -> Option<&'static BuiltInManagedTargetSpec<ManagedTarget>> {
  built_in_prompt(name)?
    .managed_selectable_targets
    .iter()
    .find(|target| target.id == target_id && (premium || target.minimum_tier == BuiltInManagedTargetTier::Standard))
}

impl PromptCatalog {
  fn load() -> Result<Self, String> {
    let partials: BTreeMap<String, String> =
      serde_json::from_str(PROMPT_PARTIALS_SOURCE).map_err(|error| format!("invalid prompt partials JSON: {error}"))?;
    let catalog_specs: Vec<PromptCatalogSpec> =
      serde_json::from_str(PROMPT_SPECS_SOURCE).map_err(|error| format!("invalid prompt spec JSON: {error}"))?;
    let prompts = catalog_specs
      .iter()
      .map(|spec| compile_prompt_spec(spec, &partials))
      .collect::<Result<Vec<_>, _>>()?;
    let specs = catalog_specs
      .into_iter()
      .zip(&prompts)
      .map(|(spec, prompt)| BuiltInPromptSpec {
        name: spec.name,
        action: spec.action,
        config: prompt.config.clone(),
        params: spec.params,
        builtins: spec.builtins,
        messages: spec.messages,
      })
      .collect::<Vec<_>>();

    Ok(Self {
      specs_by_name: specs
        .iter()
        .enumerate()
        .map(|(index, spec)| (spec.name.clone(), index))
        .collect(),
      prompts_by_name: prompts
        .iter()
        .enumerate()
        .map(|(index, prompt)| (prompt.name.clone(), index))
        .collect(),
      specs,
      prompts,
    })
  }
}

fn compile_prompt_spec(spec: &PromptCatalogSpec, partials: &BTreeMap<String, String>) -> Result<BuiltInPrompt, String> {
  if spec
    .managed_route
    .as_ref()
    .is_some_and(|route| !valid_managed_route(route))
  {
    return Err(format!("Prompt \"{}\" has an invalid managed route", spec.name));
  }
  if !spec.messages.is_empty() && spec.managed_route.is_none() {
    return Err(format!("Executable prompt \"{}\" requires a managed route", spec.name));
  }
  let resolved_templates = spec
    .messages
    .iter()
    .map(|message| resolve_prompt_template(&message.template, partials))
    .collect::<Result<Vec<_>, _>>()?;

  validate_builtins(spec, &resolved_templates)?;

  let normalized_params = spec
    .params
    .clone()
    .unwrap_or_default()
    .into_iter()
    .map(|(key, value)| (key, normalize_prompt_param(&value)))
    .collect::<Map<_, _>>();

  let messages = spec
    .messages
    .iter()
    .enumerate()
    .map(|(index, message)| {
      let content = resolved_templates[index].clone();
      let tokens = parse_template(&content)?;
      let template_keys = collect_template_keys(&tokens)
        .into_iter()
        .filter(|key| normalized_params.contains_key(key))
        .collect::<Vec<_>>();
      let params = (!template_keys.is_empty()).then(|| {
        template_keys
          .into_iter()
          .filter_map(|key| normalized_params.get(&key).cloned().map(|value| (key, value)))
          .collect::<Map<_, _>>()
      });

      Ok(BuiltInPromptMessage {
        role: message.role.clone(),
        content,
        params,
      })
    })
    .collect::<Result<Vec<_>, String>>()?;

  let (default_reasoning_effort, config) = split_prompt_config(&spec.name, spec.config.as_ref())?;

  Ok(BuiltInPrompt {
    name: spec.name.clone(),
    action: spec.action.clone(),
    managed_operations: spec
      .managed_route
      .as_ref()
      .map(|route| route.operations.iter().copied().map(Into::into).collect())
      .unwrap_or_default(),
    managed_targets: spec
      .managed_route
      .as_ref()
      .map(|route| resolve_managed_models(&route.targets))
      .transpose()?
      .unwrap_or_default(),
    managed_premium_targets: spec
      .managed_route
      .as_ref()
      .and_then(|route| route.premium_targets.as_deref())
      .map(resolve_managed_models)
      .transpose()?,
    managed_selectable_targets: spec
      .managed_route
      .as_ref()
      .map(|route| {
        route
          .selectable_targets
          .iter()
          .map(|choice| {
            let target =
              managed_model(&choice.target).ok_or_else(|| format!("Unknown managed model route: {}", choice.target))?;
            Ok(BuiltInManagedTargetSpec {
              id: choice.id.clone(),
              target: target.clone(),
              display_name: choice.display_name.clone(),
              minimum_tier: choice.minimum_tier,
            })
          })
          .collect::<Result<Vec<_>, String>>()
      })
      .transpose()?
      .unwrap_or_default(),
    default_reasoning_effort,
    config,
    messages,
  })
}

fn split_prompt_config(name: &str, config: Option<&Value>) -> Result<(Option<String>, Option<Value>), String> {
  let Some(value) = config.filter(|value| !value.is_null()) else {
    return Ok((None, None));
  };
  let Some(object) = value.as_object() else {
    return Ok((None, Some(value.clone())));
  };
  let mut exported = object.clone();
  let default_reasoning_effort = match exported.remove("reasoningEffort") {
    None | Some(Value::Null) => None,
    Some(Value::String(effort)) if matches!(effort.as_str(), "minimal" | "low" | "medium" | "high") => Some(effort),
    Some(other) => {
      return Err(format!(
        "Prompt \"{name}\" has an invalid reasoningEffort config: {other}"
      ));
    }
  };
  let exported_config = (!exported.is_empty()).then_some(Value::Object(exported));
  Ok((default_reasoning_effort, exported_config))
}

fn normalize_prompt_param(spec: &PromptParamSpec) -> Value {
  match spec.enum_values.as_ref() {
    Some(values) if !values.is_empty() => {
      let values = values
        .iter()
        .filter(|value| !value.is_empty())
        .cloned()
        .collect::<Vec<_>>();
      if let Some(default) = spec.default.as_ref() {
        let ordered = std::iter::once(default.clone())
          .chain(values.into_iter().filter(|value| value != default))
          .collect::<Vec<_>>();
        Value::Array(ordered.into_iter().map(Value::String).collect())
      } else {
        Value::Array(values.into_iter().map(Value::String).collect())
      }
    }
    _ => Value::String(spec.default.clone().unwrap_or_default()),
  }
}

fn resolve_prompt_template(template: &str, partials: &BTreeMap<String, String>) -> Result<String, String> {
  let mut next = template.to_string();

  for _ in 0..10 {
    let mut cursor = 0usize;
    let mut resolved = String::new();
    let mut replaced = false;

    while let Some(open_offset) = next[cursor..].find("{{>") {
      let start = cursor + open_offset;
      resolved.push_str(&next[cursor..start]);
      let tag_start = start + 3;
      let Some(close_offset) = next[tag_start..].find("}}") else {
        return Err("Unclosed prompt partial tag".to_string());
      };
      let close = tag_start + close_offset;
      let partial_name = next[tag_start..close].trim();
      let partial = partials
        .get(partial_name)
        .ok_or_else(|| format!("Unknown prompt partial \"{partial_name}\""))?;
      resolved.push_str(partial);
      cursor = close + 2;
      replaced = true;
    }

    if !replaced {
      return Ok(next);
    }

    resolved.push_str(&next[cursor..]);
    next = resolved;
  }

  Err("Prompt partial expansion exceeded maximum depth".to_string())
}

fn validate_builtins(spec: &PromptCatalogSpec, templates: &[String]) -> Result<(), String> {
  let declared = spec
    .builtins
    .clone()
    .unwrap_or_default()
    .into_iter()
    .collect::<BTreeSet<_>>();
  let mut used = BTreeSet::new();

  for template in templates {
    let tokens = parse_template(template)?;
    collect_builtins(&tokens, &mut used);
  }

  for builtin in used {
    if !declared.contains(&builtin) {
      return Err(format!(
        "Prompt \"{}\" uses builtin \"{:?}\" without declaring it",
        spec.name, builtin
      ));
    }
  }

  Ok(())
}

fn collect_template_keys(tokens: &[TemplateToken]) -> BTreeSet<String> {
  let mut keys = BTreeSet::new();
  collect_template_keys_into(tokens, &mut keys);
  keys
}

fn collect_template_keys_into(tokens: &[TemplateToken], keys: &mut BTreeSet<String>) {
  for token in tokens {
    match token {
      TemplateToken::Variable(name) => {
        if name != "." {
          keys.insert(name.clone());
        }
      }
      TemplateToken::Section { name, children } => {
        if name != "." {
          keys.insert(name.clone());
        }
        collect_template_keys_into(children, keys);
      }
      TemplateToken::Text(_) => {}
    }
  }
}

fn collect_builtins(tokens: &[TemplateToken], builtins: &mut BTreeSet<PromptBuiltin>) {
  for token in tokens {
    match token {
      TemplateToken::Variable(name) | TemplateToken::Section { name, .. } => {
        if let Some(builtin) = builtin_from_token(name) {
          builtins.insert(builtin);
        }
        if let TemplateToken::Section { children, .. } = token {
          collect_builtins(children, builtins);
        }
      }
      TemplateToken::Text(_) => {}
    }
  }
}

fn builtin_from_token(name: &str) -> Option<PromptBuiltin> {
  match name {
    "affine::date" => Some(PromptBuiltin::Date),
    "affine::language" => Some(PromptBuiltin::Language),
    "affine::timezone" => Some(PromptBuiltin::Timezone),
    "affine::hasDocsRef" => Some(PromptBuiltin::HasDocs),
    "affine::hasFilesRef" => Some(PromptBuiltin::HasFiles),
    "affine::hasSelected" => Some(PromptBuiltin::HasSelected),
    "affine::hasCurrentDoc" => Some(PromptBuiltin::HasCurrentDoc),
    _ => None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn should_load_prompt_catalog() {
    let prompt = built_in_prompt("Translate to").expect("translate prompt");
    let user_message = prompt
      .messages
      .iter()
      .find(|message| message.role == "user")
      .expect("translate user message");

    assert!(user_message.content.contains("Translate"));
    assert_eq!(
      user_message
        .params
        .as_ref()
        .and_then(|params| params.get("language"))
        .and_then(Value::as_array)
        .map(|values| values.len()),
      Some(11)
    );

    let chat = built_in_prompt("Chat With AFFiNE AI").expect("chat prompt");
    let chat_tools = chat
      .config
      .as_ref()
      .and_then(|config| config.get("tools"))
      .and_then(Value::as_array)
      .expect("chat tools");
    assert!(chat_tools.iter().any(|tool| tool == "artifactRead"));
    assert!(chat_tools.iter().any(|tool| tool == "artifactSearch"));
    assert!(!chat_tools.iter().any(|tool| tool == "contextSearch"));
    assert!(!chat_tools.iter().any(|tool| tool == "blobRead"));
    assert_eq!(
      chat.managed_targets,
      [ManagedTarget {
        api_shapes: vec![
          llm_adapter::backend::ApiShape::Responses,
          llm_adapter::backend::ApiShape::ChatCompletions
        ],
        model_id: "gpt-6-luna".into()
      }]
    );
    assert_eq!(
      chat.managed_premium_targets.as_deref().map(|targets| targets
        .iter()
        .map(|target| target.model_id.as_str())
        .collect::<Vec<_>>()),
      Some(vec!["gpt-6-luna"])
    );
    let options = llm_get_built_in_route_options(chat.name.clone()).expect("chat route options");
    assert_eq!(options.standard_default_target_id.as_deref(), Some("luna"));
    assert_eq!(options.premium_default_target_id.as_deref(), Some("luna"));
    assert_eq!(options.choices.len(), 5);
    for premium in [false, true] {
      let luna = built_in_managed_target(&chat.name, "luna", premium).unwrap();
      let haiku = built_in_managed_target(&chat.name, "haiku", premium).unwrap();
      assert!(haiku.minimum_tier == luna.minimum_tier);
      assert_eq!(haiku.target.model_id, "claude-haiku-5-5");
    }
    for (id, model) in [("claude", "claude-sonnet-5-5"), ("gemini", "gemini-4-hydrogen")] {
      assert!(built_in_managed_target(&chat.name, id, false).is_none());
      assert_eq!(
        built_in_managed_target(&chat.name, id, true).unwrap().target.model_id,
        model
      );
    }
    assert_eq!(
      built_in_managed_target(&chat.name, "terra", false).map(|target| target.target.model_id.as_str()),
      None
    );
    assert_eq!(
      built_in_managed_target(&chat.name, "terra", true).map(|target| target.target.model_id.as_str()),
      Some("gpt-6.1-terra")
    );

    let hydrogen_actions = built_in_prompt_specs()
      .iter()
      .filter_map(|spec| built_in_prompt(&spec.name))
      .filter(|prompt| {
        prompt
          .managed_targets
          .iter()
          .any(|target| target.model_id == "gemini-4-hydrogen")
      })
      .collect::<Vec<_>>();
    assert_eq!(hydrogen_actions.len(), 15);
    // Actions that edit the user's text keep their quality at a low thinking
    // level. Actions that write new text stay on the model default.
    let low_effort_actions = [
      "Improve writing for it",
      "Fix spelling for it",
      "Translate to",
      "Change tone to",
      "Make it shorter",
      "Create headings",
      "Generate a caption",
      "Write a twitter about this",
    ];
    for prompt in hydrogen_actions {
      let effort = built_in_default_reasoning_effort(&prompt.name);
      if low_effort_actions.contains(&prompt.name.as_str()) {
        assert_eq!(
          effort,
          Some("low"),
          "{} should configure a low default reasoning effort",
          prompt.name
        );
      } else {
        assert_eq!(effort, None, "{} should keep the model default", prompt.name);
      }
      let exported_spec = built_in_prompt_spec(&prompt.name).expect("exported prompt spec");
      assert!(
        exported_spec
          .config
          .as_ref()
          .and_then(|config| config.get("reasoningEffort"))
          .is_none(),
        "{} must not leak reasoningEffort into exported TS prompt config",
        prompt.name
      );
    }
    let caption_config = built_in_prompt_spec("Generate a caption")
      .and_then(|spec| spec.config.as_ref())
      .expect("caption exported config");
    assert_eq!(caption_config.get("requireContent"), Some(&Value::Bool(false)));
    assert_eq!(caption_config.get("requireAttachment"), Some(&Value::Bool(true)));
    assert!(
      built_in_prompt_spec("Improve writing for it")
        .expect("improve writing spec")
        .config
        .is_none()
    );

    for name in ["Transcript audio", "Transcript audio structured"] {
      let transcript = built_in_prompt(name).expect("transcript prompt");
      assert_eq!(
        transcript.managed_targets,
        [ManagedTarget {
          api_shapes: vec![
            llm_adapter::backend::ApiShape::GeminiApi,
            llm_adapter::backend::ApiShape::GeminiVertex
          ],
          model_id: "gemini-3.5-flash-lite".into()
        }]
      );
      assert_eq!(
        transcript.managed_premium_targets.as_deref().map(|targets| targets
          .iter()
          .map(|target| target.model_id.as_str())
          .collect::<Vec<_>>()),
        Some(vec!["gemini-3.8-flash"])
      );
    }
  }
}
