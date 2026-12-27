use std::collections::BTreeMap;

use serde_json::Value;

type SlideOutlinePage = (Option<String>, Vec<(String, Vec<String>)>);

fn strip_code_fence(raw: &str) -> &str {
  let trimmed = raw.trim();
  let Some(rest) = trimmed.strip_prefix("```") else {
    return trimmed;
  };
  let Some(after_header) = rest.find('\n').map(|idx| &rest[idx + 1..]) else {
    return trimmed;
  };
  let Some(body) = after_header.trim_end().strip_suffix("```") else {
    return trimmed;
  };
  body.trim()
}

fn parse_ndjson_object(line: &str) -> Option<serde_json::Map<String, Value>> {
  let line = line.trim_end_matches("\\n").trim_end_matches("\\r").trim();
  let parsed = serde_json::from_str::<Value>(line).or_else(|err| {
    if line.contains("\\\"") {
      serde_json::from_str::<Value>(&line.replace("\\\"", "\""))
    } else {
      Err(err)
    }
  });
  match parsed {
    Ok(Value::Object(obj)) => Some(obj),
    _ => None,
  }
}

pub(super) fn project_slides_outline_markdown(raw: &str) -> String {
  let stripped = strip_code_fence(raw);
  if stripped.starts_with("- ") {
    return stripped.to_owned();
  }
  let normalized = stripped
    .replace("}\\r\\n{", "}\n{")
    .replace("}\\n{", "}\n{")
    .replace("}{", "}\n{");
  let mut pages: BTreeMap<i64, SlideOutlinePage> = BTreeMap::new();
  for line in normalized.lines().map(str::trim).filter(|l| l.starts_with('{')) {
    let Some(obj) = parse_ndjson_object(line) else {
      continue;
    };
    let Some(page_num) = obj
      .get("page")
      .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
    else {
      continue;
    };
    let (Some(kind), Some(content)) = (
      obj.get("type").and_then(Value::as_str).map(str::trim),
      obj.get("content").and_then(Value::as_str),
    ) else {
      continue;
    };
    let collapsed = content.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = collapsed.trim_start_matches(['-', '*', '+', '#', ' ']).trim();
    if clean.is_empty() {
      continue;
    }
    let clean = clean.to_owned();
    let (name, sections) = pages.entry(page_num).or_default();
    match kind {
      "name" => *name = Some(clean),
      "title" => sections.push((clean, Vec::new())),
      "content" => match sections.last_mut() {
        Some((_, items)) => items.push(clean),
        None => sections.push((name.clone().unwrap_or_else(|| format!("Slide {page_num}")), vec![clean])),
      },
      _ => {}
    }
  }
  for (_, sections) in pages.values_mut() {
    sections.retain(|(_, items)| !items.is_empty());
  }
  pages.retain(|_, (_, sections)| !sections.is_empty());
  if pages.is_empty() {
    return stripped.to_owned();
  }
  let deck_title = pages
    .values()
    .next()
    .and_then(|(name, secs)| name.as_deref().or_else(|| secs.first().map(|(t, _)| t.as_str())))
    .unwrap_or("Presentation");
  let mut out = format!("- {deck_title}");
  for (page_num, (name, sections)) in &pages {
    let fallback = format!("Slide {page_num}");
    let title = name
      .as_deref()
      .or_else(|| sections.first().map(|(t, _)| t.as_str()))
      .unwrap_or(&fallback);
    out.push_str("\n  - ");
    out.push_str(title);
    for (sec_title, items) in sections {
      out.push_str("\n    - ");
      out.push_str(sec_title);
      if items.len() == 1 {
        out.push_str("\n      - ");
        out.push_str(sec_title);
        out.push_str("\n      - ");
        out.push_str(&items[0]);
      } else {
        out.push_str("\n      - ");
        out.push_str(&items[0]);
        out.push_str("\n      - ");
        out.push_str(&items[1..].join(" "));
      }
    }
  }
  out
}
