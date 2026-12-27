use std::{collections::HashMap, sync::OnceLock};

use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};

use serde::Deserialize;
use server_types::DomainError;

const BUILTIN_PROMPTS_JSON: &str = include_str!("../../native/src/llm/assets/prompts/built-in.json");
const COMMON_PARTIALS_JSON: &str = include_str!("../../native/src/llm/assets/partials/common.json");

#[derive(Deserialize)]
struct PromptMessage {
  role: String,
  template: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PromptConfig {
  reasoning_effort: Option<String>,
  #[serde(default)]
  tools: Vec<String>,
}

#[derive(Deserialize)]
struct Prompt {
  name: String,
  action: Option<String>,
  config: Option<PromptConfig>,
  #[serde(default)]
  params: Map<String, Value>,
  messages: Vec<PromptMessage>,
}

struct PromptCatalog {
  prompts: Vec<Prompt>,
  partials: HashMap<String, String>,
}

fn catalog() -> &'static PromptCatalog {
  static CATALOG: OnceLock<PromptCatalog> = OnceLock::new();
  CATALOG.get_or_init(|| PromptCatalog {
    prompts: serde_json::from_str(BUILTIN_PROMPTS_JSON).expect("valid public Copilot prompts"),
    partials: serde_json::from_str(COMMON_PARTIALS_JSON).expect("valid public Copilot partials"),
  })
}

fn prompt(name: &str) -> Option<&'static Prompt> {
  let prompts = &catalog().prompts;
  prompts.iter().find(|prompt| prompt.name == name).or_else(|| {
    prompts.iter().find(|prompt| {
      prompt
        .action
        .as_deref()
        .is_some_and(|action| action.eq_ignore_ascii_case(name))
    })
  })
}

pub(super) fn builtin_prompt_action(name: &str) -> Option<Option<&'static str>> {
  let prompt = prompt(name)?;
  if prompt.messages.is_empty()
    || matches!(
      prompt.name.as_str(),
      "Transcript audio structured" | "debug:action:fal-teed"
    )
  {
    return None;
  }
  Some(prompt.action.as_deref())
}

pub(super) fn has_builtin_template(name: &str) -> bool {
  prompt(name).is_some_and(|item| !item.messages.is_empty())
}

pub(super) fn has_builtin_prompt(name: &str) -> bool {
  builtin_prompt_action(name).is_some()
}

pub(super) fn builtin_reasoning_effort(name: &str) -> Option<&'static str> {
  prompt(name)?.config.as_ref()?.reasoning_effort.as_deref()
}

pub(super) fn builtin_tools(name: &str) -> Option<&'static [String]> {
  Some(prompt(name)?.config.as_ref()?.tools.as_slice())
}

fn render_params(prompt: &Prompt, params: &Map<String, Value>, now: DateTime<Utc>) -> Map<String, Value> {
  let mut context = params.clone();
  context.retain(|key, _| key != "attachments" && !key.starts_with("affine::"));
  for (key, rules) in &prompt.params {
    let values = rules.get("enum").and_then(Value::as_array);
    let valid = context
      .get(key)
      .and_then(Value::as_str)
      .is_some_and(|value| values.is_none_or(|choices| choices.iter().any(|choice| choice.as_str() == Some(value))));
    if !valid && let Some(default) = rules.get("default") {
      context.insert(key.clone(), default.clone());
    }
  }
  let has_array = |key| {
    params
      .get(key)
      .and_then(Value::as_array)
      .is_some_and(|entries| !entries.is_empty())
  };
  let has_string = |key| {
    params
      .get(key)
      .and_then(Value::as_str)
      .is_some_and(|value| !value.trim().is_empty())
  };
  let configured_text = |key, default: &str| {
    params
      .get(key)
      .and_then(Value::as_str)
      .filter(|value| !value.trim().is_empty())
      .unwrap_or(default)
      .to_owned()
  };
  context.extend([
    ("affine::date".into(), json!(now.format("%-m/%-d/%Y").to_string())),
    (
      "affine::language".into(),
      json!(configured_text("language", "same language as the user query")),
    ),
    (
      "affine::timezone".into(),
      json!(configured_text("timezone", "no preference")),
    ),
    ("affine::hasDocsRef".into(), json!(has_array("docs"))),
    ("affine::hasFilesRef".into(), json!(has_array("contextFiles"))),
    ("affine::hasCurrentDoc".into(), json!(has_string("currentDocId"))),
    (
      "affine::hasSelected".into(),
      json!(
        ["selectedMarkdown", "selectedSnapshot", "html"]
          .iter()
          .any(|key| is_truthy(params.get(*key)))
      ),
    ),
  ]);
  context
}

fn value_to_template_str(val: &Value) -> String {
  match val {
    Value::Null => String::new(),
    Value::String(s) => s.clone(),
    Value::Bool(b) => b.to_string(),
    Value::Number(n) => n.to_string(),
    other => other.to_string(),
  }
}

const MAX_TEMPLATE_STEPS: usize = 2_048;
const MAX_SECTION_ITEMS: usize = 256;
const MAX_TEMPLATE_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_TEMPLATE_DEPTH: u8 = 6;

struct ExpandBudget {
  steps_left: usize,
  max_output_bytes: usize,
}

impl ExpandBudget {
  fn new() -> Self {
    Self {
      steps_left: MAX_TEMPLATE_STEPS,
      max_output_bytes: MAX_TEMPLATE_OUTPUT_BYTES,
    }
  }

  fn consume_step(&mut self) -> bool {
    if self.steps_left == 0 {
      return false;
    }
    self.steps_left -= 1;
    true
  }
}

fn push_capped(out: &mut String, text: &str, max_bytes: usize) -> bool {
  let rem = max_bytes.saturating_sub(out.len());
  if rem == 0 {
    return false;
  }
  if text.len() <= rem {
    out.push_str(text);
    return true;
  }
  let mut cut = rem;
  while cut > 0 && !text.is_char_boundary(cut) {
    cut -= 1;
  }
  out.push_str(&text[..cut]);
  false
}

fn lookup_scope<'a>(scopes: &[&'a Map<String, Value>], key: &str) -> Option<&'a Value> {
  scopes.iter().rev().find_map(|m| m.get(key))
}

fn is_truthy(val: Option<&Value>) -> bool {
  match val {
    None | Some(Value::Null) | Some(Value::Bool(false)) => false,
    Some(Value::String(s)) => !s.is_empty(),
    Some(Value::Array(a)) => !a.is_empty(),
    _ => true,
  }
}

fn expand_into(
  out: &mut String,
  tpl: &str,
  scopes: &[&Map<String, Value>],
  partials: &HashMap<String, String>,
  depth: u8,
  budget: &mut ExpandBudget,
) {
  if depth > MAX_TEMPLATE_DEPTH || out.len() >= budget.max_output_bytes || budget.steps_left == 0 {
    return;
  }
  let mut rest = tpl;
  while let Some(start) = rest.find("{{") {
    if !push_capped(out, &rest[..start], budget.max_output_bytes) {
      return;
    }
    let after = &rest[start + 2..];
    let Some(end) = after.find("}}") else {
      let _ = push_capped(out, &rest[start..], budget.max_output_bytes);
      return;
    };
    let expr = after[..end].trim();
    rest = &after[end + 2..];
    if !budget.consume_step() {
      return;
    }
    if let Some(partial_name) = expr.strip_prefix('>').map(str::trim) {
      if let Some(body) = partials.get(partial_name) {
        expand_into(out, body, scopes, partials, depth + 1, budget);
      }
    } else if let Some(section) = expr.strip_prefix('#').map(str::trim) {
      let close_tag = format!("{{{{/{section}}}}}");
      if let Some(close_pos) = rest.find(&close_tag) {
        let inner = &rest[..close_pos];
        rest = &rest[close_pos + close_tag.len()..];
        match lookup_scope(scopes, section) {
          Some(Value::Array(items)) => {
            for item in items.iter().take(MAX_SECTION_ITEMS) {
              if !budget.consume_step() || out.len() >= budget.max_output_bytes {
                return;
              }
              if let Some(obj) = item.as_object() {
                let mut child_scopes = Vec::with_capacity(scopes.len() + 1);
                child_scopes.extend_from_slice(scopes);
                child_scopes.push(obj);
                expand_into(out, inner, &child_scopes, partials, depth + 1, budget);
              } else {
                expand_into(out, inner, scopes, partials, depth + 1, budget);
              }
            }
          }
          val if is_truthy(val) => {
            expand_into(out, inner, scopes, partials, depth + 1, budget);
          }
          _ => {}
        }
      }
    } else if let Some(section) = expr.strip_prefix('^').map(str::trim) {
      let close_tag = format!("{{{{/{section}}}}}");
      if let Some(close_pos) = rest.find(&close_tag) {
        let inner = &rest[..close_pos];
        rest = &rest[close_pos + close_tag.len()..];
        if !is_truthy(lookup_scope(scopes, section)) {
          expand_into(out, inner, scopes, partials, depth + 1, budget);
        }
      }
    } else if let Some(val) = lookup_scope(scopes, expr)
      && !push_capped(out, &value_to_template_str(val), budget.max_output_bytes)
    {
      return;
    }
    if out.len() >= budget.max_output_bytes || budget.steps_left == 0 {
      return;
    }
  }
  let _ = push_capped(out, rest, budget.max_output_bytes);
}

fn expand_template(tpl: &str, params: &Map<String, Value>, partials: &HashMap<String, String>) -> String {
  let mut out = String::with_capacity(tpl.len().min(MAX_TEMPLATE_OUTPUT_BYTES));
  let mut budget = ExpandBudget::new();
  expand_into(&mut out, tpl, &[params], partials, 0, &mut budget);
  out
}

pub fn summarize_utf16(text: &str, max_units: usize) -> String {
  let units: Vec<u16> = text.encode_utf16().take(max_units).collect();
  String::from_utf16_lossy(&units)
}

pub fn render_builtin_prompt(prompt_name: &str, params: &Map<String, Value>) -> Option<Vec<(String, String)>> {
  render_builtin_prompt_at(prompt_name, params, Utc::now())
}

pub fn render_builtin_prompt_at(
  prompt_name: &str,
  params: &Map<String, Value>,
  now: DateTime<Utc>,
) -> Option<Vec<(String, String)>> {
  let prompt = prompt(prompt_name).filter(|prompt| !prompt.messages.is_empty())?;
  let params = render_params(prompt, params, now);
  Some(
    prompt
      .messages
      .iter()
      .map(|msg| {
        (
          msg.role.clone(),
          expand_template(&msg.template, &params, &catalog().partials),
        )
      })
      .collect(),
  )
}

pub(super) fn action_result_json_schema() -> Value {
  json!({
    "type": "object",
    "properties": {
      "result": { "type": "string", "minLength": 1 }
    },
    "required": ["result"],
    "additionalProperties": false
  })
}

pub(super) fn turn_params(content: &str, user_params: Option<&Value>) -> Map<String, Value> {
  let mut params = user_params.and_then(Value::as_object).cloned().unwrap_or_default();
  params.insert("content".to_owned(), Value::String(content.to_owned()));
  params
}

pub(super) fn render_action_messages(
  prompt_name: &str,
  user_content: &str,
  user_params: Option<&Value>,
  official_system_prompt: Option<&str>,
) -> Result<Vec<Value>, DomainError> {
  let mut params = turn_params(user_content, user_params);
  params
    .entry("language".to_owned())
    .or_insert_with(|| Value::String("English".into()));

  let mut messages = Vec::new();
  if let Some(system) = official_system_prompt {
    messages.push(json!({ "role": "system", "content": system }));
  }
  match render_builtin_prompt(prompt_name, &params) {
    Some(rendered) => messages.extend(
      rendered
        .into_iter()
        .filter(|(role, _)| official_system_prompt.is_none() || role != "system")
        .map(|(role, content)| json!({ "role": role, "content": content })),
    ),
    None if official_system_prompt.is_some() => messages.push(json!({ "role": "user", "content": user_content })),
    None => return Err(DomainError::Validation("copilot_prompt_invalid".into())),
  }
  Ok(messages)
}

pub(super) fn render_image_prompt(prompt_name: &str, user_content: &str, user_params: Option<&Value>) -> String {
  let rendered = render_action_messages(prompt_name, user_content, user_params, None);
  rendered
    .ok()
    .and_then(|messages| messages.into_iter().rfind(|msg| msg["role"] == "user"))
    .and_then(|msg| msg.get("content").and_then(Value::as_str).map(str::to_owned))
    .map_or_else(|| user_content.trim().to_owned(), |s| s.trim().to_owned())
}

pub(super) struct ProjectedActionResult {
  pub raw_json: Value,
  pub content: String,
  pub attachments: Option<Value>,
  pub metadata: Option<Value>,
  pub summary: String,
}

pub(super) fn extract_action_structured_result(
  action_id: &str,
  raw: &str,
) -> Result<ProjectedActionResult, DomainError> {
  let trimmed = raw.trim();
  let parsed: Value = serde_json::from_str(trimmed)
    .map_err(|_| DomainError::Internal("action_output_projection_failed:invalid json".to_owned()))?;
  let Some(obj) = parsed.as_object() else {
    return Err(DomainError::Internal(
      "action_output_projection_failed:result must be a JSON object".to_owned(),
    ));
  };
  let text = ["result", "content", "text"]
    .iter()
    .find_map(|k| obj.get(*k).and_then(Value::as_str))
    .filter(|s| !s.trim().is_empty())
    .ok_or_else(|| DomainError::Internal("action_output_projection_failed:missing non-empty result string".to_owned()))?
    .to_owned();
  let content = if action_id == "slides.outline" {
    super::project_slides_outline_markdown(&text)
  } else {
    text
  };

  let attachments = obj
    .get("attachments")
    .and_then(Value::as_array)
    .map(|arr| {
      arr
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| Value::String(s.to_owned()))
        .collect::<Vec<_>>()
    })
    .filter(|v| !v.is_empty())
    .map(Value::Array);
  let metadata = obj.get("params").filter(|v| v.is_object()).cloned();
  let serialized = serde_json::to_string(&parsed).unwrap_or_default();
  let summary = summarize_utf16(&serialized, 500);

  Ok(ProjectedActionResult {
    raw_json: parsed,
    content,
    attachments,
    metadata,
    summary,
  })
}
