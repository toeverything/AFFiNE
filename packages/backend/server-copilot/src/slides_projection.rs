use std::collections::HashMap;

use serde_json::{Map, Value};

const MAX_NESTING_DEPTH: usize = 8;

#[derive(Default)]
struct SlideSection {
  title: String,
  keywords: Vec<String>,
  body: Vec<String>,
  legacy_content: Vec<String>,
}

struct SlidePage {
  label: String,
  numeric_key: Option<i64>,
  name: Option<String>,
  sections: Vec<SlideSection>,
}

impl SlidePage {
  fn open_section(&mut self, title: String) {
    self.sections.push(SlideSection {
      title,
      ..Default::default()
    });
  }

  fn current_section_mut(&mut self) -> &mut SlideSection {
    if self.sections.is_empty() {
      let title = self.name.clone().unwrap_or_else(|| {
        if self.numeric_key.is_some() {
          format!("Slide {}", self.label)
        } else {
          self.label.clone()
        }
      });
      self.open_section(title);
    }
    self.sections.last_mut().expect("section ensured above")
  }
}

struct PageStore {
  pages: Vec<SlidePage>,
  index: HashMap<String, usize>,
  all_numeric: bool,
}

impl PageStore {
  fn entry(&mut self, key: String, label: String, numeric_key: Option<i64>) -> &mut SlidePage {
    self.all_numeric &= numeric_key.is_some();
    let idx = *self.index.entry(key).or_insert_with(|| {
      let next = self.pages.len();
      self.pages.push(SlidePage {
        label,
        numeric_key,
        name: None,
        sections: Vec::new(),
      });
      next
    });
    &mut self.pages[idx]
  }

  fn into_ordered_pages(mut self) -> Vec<SlidePage> {
    for page in &mut self.pages {
      if page.sections.is_empty()
        && let Some(name) = page.name.clone()
      {
        page.open_section(name);
      }
    }
    self.pages.retain(|page| !page.sections.is_empty());
    if self.all_numeric {
      self.pages.sort_by_key(|page| page.numeric_key.unwrap_or(i64::MAX));
    }
    self.pages
  }
}

fn clean_text(raw: &str) -> String {
  raw
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ")
    .trim_start_matches(['-', '*', '+', '#', ' '])
    .trim()
    .to_owned()
}

fn extract_fenced_body(raw: &str) -> Option<&str> {
  let rest = raw.strip_prefix("```")?;
  let after_header = &rest[rest.find('\n')? + 1..];
  let body = after_header
    .find("\n```")
    .map_or(after_header, |idx| &after_header[..idx])
    .trim_end();
  Some(body.strip_suffix("```").unwrap_or(body).trim())
}

fn parse_ndjson_object(line: &str) -> Option<Map<String, Value>> {
  let line = line
    .trim_end_matches("\\n")
    .trim_end_matches("\\r")
    .trim()
    .trim_end_matches(',')
    .trim();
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

fn is_wrapper_key(key: &str) -> bool {
  matches!(key.to_ascii_lowercase().as_str(), "slides" | "pages" | "outline")
}

fn skip_wrapper_header(input: &str) -> Option<&str> {
  let rest = input.strip_prefix('{')?.trim_start().strip_prefix('"')?;
  let end = rest.find('"')?;
  if !is_wrapper_key(&rest[..end]) {
    return None;
  }
  rest[end + 1..]
    .trim_start()
    .strip_prefix(':')?
    .trim_start()
    .strip_prefix('[')
}

fn skip_separators(mut s: &str) -> &str {
  loop {
    s = s.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ']' | '}'));
    if let Some(rest) = s.strip_prefix("\\r").or_else(|| s.strip_prefix("\\n")) {
      s = rest;
    } else {
      return s;
    }
  }
}

fn extract_objects(values: Vec<Value>) -> Vec<Map<String, Value>> {
  values
    .into_iter()
    .filter_map(|v| if let Value::Object(obj) = v { Some(obj) } else { None })
    .collect()
}

fn extract_slide_objects(stripped: &str) -> (Vec<Map<String, Value>>, bool) {
  let candidate = if stripped.starts_with('[') || stripped.starts_with('{') {
    stripped
  } else {
    stripped
      .find("```")
      .and_then(|idx| extract_fenced_body(&stripped[idx..]))
      .unwrap_or(stripped)
  };

  if let Ok(parsed) = serde_json::from_str::<Value>(candidate) {
    return match parsed {
      Value::Array(items) => (extract_objects(items), true),
      Value::Object(mut map) => {
        let key = (!map.contains_key("page"))
          .then(|| {
            map
              .iter()
              .find(|(k, v)| v.is_array() && is_wrapper_key(k))
              .map(|(k, _)| k.clone())
          })
          .flatten();
        if let Some(Value::Array(items)) = key.and_then(|k| map.remove(&k)) {
          (extract_objects(items), true)
        } else {
          (vec![map], false)
        }
      }
      _ => (Vec::new(), false),
    };
  }

  let trimmed = candidate.trim_start();
  let (mut rest, from_array) = match trimmed.strip_prefix('[').or_else(|| skip_wrapper_header(trimmed)) {
    Some(after) => (after, true),
    None => (trimmed, false),
  };

  let mut objects = Vec::new();
  loop {
    rest = skip_separators(rest);
    if rest.is_empty() {
      break;
    }
    let mut iter = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
    match iter.next() {
      Some(Ok(val)) if iter.byte_offset() > 0 => {
        if let Value::Object(obj) = val {
          objects.push(obj);
        }
        rest = &rest[iter.byte_offset()..];
      }
      Some(Err(_)) => {
        let (line, tail) = rest.find('\n').map_or((rest, ""), |i| (&rest[..i], &rest[i + 1..]));
        let lt = line.trim();
        if lt.starts_with('{') {
          if let Some(obj) = parse_ndjson_object(lt) {
            objects.push(obj);
            rest = tail;
            continue;
          }
          if lt.contains("\\\"") && (lt.contains("}{") || lt.contains("}\\n{") || lt.contains("}\\r\\n{")) {
            let split = lt
              .replace("}\\r\\n{", "}\n{")
              .replace("}\\n{", "}\n{")
              .replace("}{", "}\n{");
            objects.extend(
              split
                .lines()
                .map(str::trim)
                .filter(|p| p.starts_with('{'))
                .filter_map(parse_ndjson_object),
            );
            rest = tail;
            continue;
          }
        }
        break;
      }
      _ => break,
    }
  }
  (objects, from_array)
}

fn parse_page_meta(value: &Value) -> Option<(String, String, Option<i64>)> {
  match value {
    Value::Number(num) => num.as_i64().map(|n| (n.to_string(), n.to_string(), Some(n))),
    Value::String(raw) => {
      let clean = clean_text(raw);
      if clean.is_empty() {
        return None;
      }
      match clean.parse::<i64>() {
        Ok(n) => Some((n.to_string(), n.to_string(), Some(n))),
        Err(_) => Some((clean.to_lowercase(), clean, None)),
      }
    }
    _ => None,
  }
}

fn push_keywords(page: &mut SlidePage, value: &Value, depth: usize) {
  if depth >= MAX_NESTING_DEPTH {
    return;
  }
  match value {
    Value::String(s) => {
      let clean = clean_text(s);
      if !clean.is_empty() {
        page.current_section_mut().keywords.push(clean);
      }
    }
    Value::Array(items) => {
      let mut words = Vec::new();
      for item in items {
        match item {
          Value::String(s) => {
            let clean = clean_text(s);
            if !clean.is_empty() {
              words.push(clean);
            }
          }
          Value::Object(map) => apply_object(page, map, false, false, depth + 1),
          _ => {}
        }
      }
      if !words.is_empty() {
        page.current_section_mut().keywords.push(words.join(", "));
      }
    }
    Value::Object(map) => apply_object(page, map, false, false, depth + 1),
    _ => {}
  }
}

fn apply_value(page: &mut SlidePage, value: &Value, depth: usize) {
  if depth >= MAX_NESTING_DEPTH {
    return;
  }
  match value {
    Value::String(s) => {
      let clean = clean_text(s);
      if !clean.is_empty() {
        page.current_section_mut().body.push(clean);
      }
    }
    Value::Array(items) => items.iter().for_each(|v| apply_value(page, v, depth + 1)),
    Value::Object(map) => apply_object(page, map, false, false, depth + 1),
    _ => {}
  }
}

fn apply_object(page: &mut SlidePage, map: &Map<String, Value>, top_level: bool, page_root: bool, depth: usize) {
  if depth >= MAX_NESTING_DEPTH {
    return;
  }
  let mut kw_vals = Vec::new();
  let mut body_vals = Vec::new();
  let mut child_vals = Vec::new();
  let mut other_vals = Vec::new();
  let mut content_val = None;
  let mut has_explicit_title = false;
  let mut has_sibling_fields = false;

  for (key, value) in map {
    match key.to_ascii_lowercase().as_str() {
      "page" | "type" if top_level => {}
      "content" => content_val = Some(value),
      "name" | "page_name" | "pagename" => {
        if let Some(clean) = value.as_str().map(clean_text).filter(|s| !s.is_empty()) {
          has_sibling_fields = true;
          if page_root {
            page.name = Some(clean);
          } else {
            page.open_section(clean);
            has_explicit_title = true;
          }
        }
      }
      "title" | "heading" => {
        if let Some(clean) = value.as_str().map(clean_text).filter(|s| !s.is_empty()) {
          has_sibling_fields = true;
          if page_root && page.name.is_none() {
            page.name = Some(clean.clone());
          }
          page.open_section(clean);
          has_explicit_title = true;
        }
      }
      "keywords" | "keyword" | "image_keywords" => {
        has_sibling_fields = true;
        kw_vals.push(value);
      }
      "description" | "body" | "text" | "subtitle" | "bullet" | "bullets" => {
        has_sibling_fields = true;
        body_vals.push(value);
      }
      "sections" | "items" => {
        has_sibling_fields = true;
        child_vals.push(value);
      }
      _ => {
        has_sibling_fields = true;
        other_vals.push(value);
      }
    }
  }

  for val in kw_vals {
    push_keywords(page, val, depth + 1);
  }
  for val in body_vals {
    apply_value(page, val, depth + 1);
  }

  let kind = top_level
    .then(|| {
      map
        .get("type")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
    })
    .flatten()
    .filter(|s| !s.is_empty());
  if let Some(content) = content_val.filter(|v| !v.is_null()) {
    match content {
      Value::String(raw) => {
        let clean = clean_text(raw);
        if !clean.is_empty() {
          match kind.as_deref() {
            Some("name" | "page_name" | "pagename") => page.name = Some(clean),
            Some("title" | "section" | "section_title" | "heading" | "subtitle") if !has_explicit_title => {
              page.open_section(clean);
            }
            Some("keywords" | "keyword" | "image_keywords") => page.current_section_mut().keywords.push(clean),
            Some("content") if !has_sibling_fields => page.current_section_mut().legacy_content.push(clean),
            Some(k)
              if !has_explicit_title
                && !matches!(
                  k,
                  "title"
                    | "section"
                    | "section_title"
                    | "heading"
                    | "subtitle"
                    | "content"
                    | "description"
                    | "body"
                    | "text"
                    | "bullet"
                    | "bullets"
                ) =>
            {
              page.name.get_or_insert_with(|| clean.clone());
              page.open_section(clean);
            }
            _ => page.current_section_mut().body.push(clean),
          }
        }
      }
      Value::Array(_) if matches!(kind.as_deref(), Some("keywords" | "keyword" | "image_keywords")) => {
        push_keywords(page, content, depth + 1);
      }
      Value::Object(sub) => {
        apply_object(
          page,
          sub,
          false,
          top_level && !has_explicit_title && page.name.is_none(),
          depth + 1,
        );
      }
      _ => apply_value(page, content, depth + 1),
    }
  }

  for val in child_vals.into_iter().chain(other_vals) {
    apply_value(page, val, depth + 1);
  }
}

pub(super) fn project_slides_outline_markdown(raw: &str) -> String {
  let trimmed = raw.trim();
  let stripped = extract_fenced_body(trimmed).unwrap_or(trimmed);
  if stripped.starts_with("- ") {
    return stripped.to_owned();
  }
  let (objects, from_array) = extract_slide_objects(stripped);
  let mut store = PageStore {
    pages: Vec::new(),
    index: HashMap::new(),
    all_numeric: true,
  };
  for (idx, obj) in objects.iter().enumerate() {
    let page_meta = obj.get("page").and_then(parse_page_meta).or_else(|| {
      from_array.then(|| {
        let num = (idx + 1) as i64;
        (num.to_string(), num.to_string(), Some(num))
      })
    });
    let Some((key, label, numeric_key)) = page_meta else {
      continue;
    };
    apply_object(store.entry(key, label, numeric_key), obj, true, true, 0);
  }
  let pages = store.into_ordered_pages();
  if pages.is_empty() {
    return stripped.to_owned();
  }
  let deck_title = pages
    .first()
    .and_then(|p| {
      p.name
        .as_deref()
        .or_else(|| p.sections.first().map(|s| s.title.as_str()))
    })
    .unwrap_or("Presentation");
  let mut out = format!("- {deck_title}");
  for page in &pages {
    let fallback = format!("Slide {}", page.label);
    let title = page
      .name
      .as_deref()
      .or_else(|| page.sections.first().map(|s| s.title.as_str()))
      .unwrap_or(&fallback);
    out.push_str("\n  - ");
    out.push_str(title);
    for sec in &page.sections {
      out.push_str("\n    - ");
      out.push_str(&sec.title);
      if !sec.legacy_content.is_empty() && sec.keywords.is_empty() && sec.body.is_empty() {
        let (first, second) = if sec.legacy_content.len() == 1 {
          (sec.title.as_str(), sec.legacy_content[0].clone())
        } else {
          (sec.legacy_content[0].as_str(), sec.legacy_content[1..].join(" "))
        };
        out.push_str("\n      - ");
        out.push_str(first);
        out.push_str("\n      - ");
        out.push_str(&second);
        continue;
      }
      let body: Vec<&str> = sec.legacy_content.iter().chain(&sec.body).map(String::as_str).collect();
      if !body.is_empty() {
        let kw = if sec.keywords.is_empty() {
          sec.title.clone()
        } else {
          sec.keywords.join(", ")
        };
        out.push_str("\n      - ");
        out.push_str(&kw);
        out.push_str("\n      - ");
        out.push_str(&body.join(" "));
      }
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::project_slides_outline_markdown;

  const VALID_PREFIXES: [&str; 4] = ["- ", "  - ", "    - ", "      - "];

  #[derive(Debug, PartialEq, Eq)]
  struct ParsedSection {
    title: String,
    keywords: String,
    content: String,
    leaf_count: usize,
  }

  #[derive(Debug, PartialEq, Eq)]
  struct ParsedSlide {
    title: String,
    sections: Vec<ParsedSection>,
  }

  /// Mirrors `crates/affine-ai-shell/src/shared/slides_outline.rs::parse_slides_outline`
  /// on the 4-level markdown list contract (`- ` / `  - ` / `    - ` / `      - `).
  fn parse_outline_slots(output: &str) -> Result<(String, Vec<ParsedSlide>), String> {
    if output.trim().is_empty() {
      return Err("projected outline must not be empty".to_owned());
    }
    struct RawSection {
      title: String,
      leaves: Vec<String>,
    }
    struct RawSlide {
      title: String,
      sections: Vec<RawSection>,
    }
    let mut deck_title = String::new();
    let mut slides: Vec<RawSlide> = Vec::new();
    for (idx, line) in output.lines().enumerate() {
      let Some((level, text)) = VALID_PREFIXES
        .iter()
        .enumerate()
        .find_map(|(level, prefix)| line.strip_prefix(prefix).map(|t| (level, t)))
      else {
        return Err(format!("line {} is a non-list line: {:?}", idx + 1, line));
      };
      if text.trim().is_empty() {
        return Err(format!("line {} has empty list item text: {:?}", idx + 1, line));
      }
      match level {
        0 => deck_title = text.to_owned(),
        1 => slides.push(RawSlide {
          title: text.to_owned(),
          sections: Vec::new(),
        }),
        2 => slides
          .last_mut()
          .ok_or_else(|| format!("section before slide at line {}", idx + 1))?
          .sections
          .push(RawSection {
            title: text.to_owned(),
            leaves: Vec::new(),
          }),
        _ => slides
          .last_mut()
          .and_then(|s| s.sections.last_mut())
          .ok_or_else(|| format!("leaf before section at line {}", idx + 1))?
          .leaves
          .push(text.to_owned()),
      }
    }
    let parsed_slides = slides
      .into_iter()
      .map(|slide| ParsedSlide {
        title: slide.title,
        sections: slide
          .sections
          .into_iter()
          .map(|sec| {
            let leaf_count = sec.leaves.len();
            let (keywords, content) = match sec.leaves.as_slice() {
              [] => (String::new(), String::new()),
              [only] => (String::new(), only.clone()),
              [first, rest @ ..] => (first.clone(), rest.join(" ")),
            };
            ParsedSection {
              title: sec.title,
              keywords,
              content,
              leaf_count,
            }
          })
          .collect(),
      })
      .collect();
    Ok((deck_title, parsed_slides))
  }

  fn sec<'a>(slides: &'a [ParsedSlide], slide_title: &str, sec_title: &str) -> &'a ParsedSection {
    slides
      .iter()
      .find(|s| s.title == slide_title)
      .and_then(|s| s.sections.iter().find(|sec| sec.title == sec_title))
      .unwrap_or_else(|| panic!("missing ({slide_title:?}, {sec_title:?}) in {slides:#?}"))
  }

  const EXPECTED_LAUNCH_DECK: &str = "\
- Launch Deck
  - Launch Deck
    - AFFiNE Q4
      - product launch
      - Native AI milestones
  - Highlights
    - Performance
      - speed chart
      - Sub-50ms local sync";

  #[test]
  fn projects_passthrough_classic_and_fallback_formats() {
    let cases = [
      ("markdown passthrough", EXPECTED_LAUNCH_DECK, EXPECTED_LAUNCH_DECK),
      (
        "fenced markdown passthrough",
        "```markdown\n- Deck\n  - Slide 1\n    - Intro\n      - Hello\n```",
        "- Deck\n  - Slide 1\n    - Intro\n      - Hello",
      ),
      (
        "unclosed fenced markdown passthrough",
        "```markdown\n- Deck\n  - Slide 1\n    - Intro\n      - Hello",
        "- Deck\n  - Slide 1\n    - Intro\n      - Hello",
      ),
      (
        "classic numeric ndjson out of order",
        concat!(
          "{\"page\":2,\"type\":\"name\",\"content\":\"Highlights\"}\n",
          "{\"page\":2,\"type\":\"title\",\"content\":\"Performance\"}\n",
          "{\"page\":2,\"type\":\"content\",\"content\":\"speed chart\"}\n",
          "{\"page\":2,\"type\":\"content\",\"content\":\"Sub-50ms local sync\"}\n",
          "{\"page\":1,\"type\":\"name\",\"content\":\"Launch Deck\"}\n",
          "{\"page\":1,\"type\":\"title\",\"content\":\"AFFiNE Q4\"}\n",
          "{\"page\":1,\"type\":\"content\",\"content\":\"product launch\"}\n",
          "{\"page\":1,\"type\":\"content\",\"content\":\"Native AI milestones\"}",
        ),
        EXPECTED_LAUNCH_DECK,
      ),
      (
        "classic numeric ndjson glued objects and escaped quotes",
        concat!(
          "{\"page\":1,\"type\":\"name\",\"content\":\"Launch Deck\"}{",
          "\"page\":1,\"type\":\"title\",\"content\":\"AFFiNE Q4\"}\\n{",
          "\"page\":1,\"type\":\"content\",\"content\":\"product launch\"}\\r\\n{",
          "\"page\":1,\"type\":\"content\",\"content\":\"Native AI milestones\"}\n",
          "{\\\"page\\\":2,\\\"type\\\":\\\"name\\\",\\\"content\\\":\\\"Highlights\\\"}\\n\n",
          "{\\\"page\\\":2,\\\"type\\\":\\\"title\\\",\\\"content\\\":\\\"Performance\\\"}\\r\n",
          "{\"page\":2,\"type\":\"content\",\"content\":\"speed chart\"}{",
          "\"page\":2,\"type\":\"content\",\"content\":\"Sub-50ms local sync\"}",
        ),
        EXPECTED_LAUNCH_DECK,
      ),
      (
        "prose before markdown fence falls back untouched",
        "Launch plan\n\n```markdown\n- Launch deck\n```",
        "Launch plan\n\n```markdown\n- Launch deck\n```",
      ),
      (
        "invalid truncated json falls back to stripped",
        "```json\n[{\"page\":\"Cover\",\"type\":\"Cover",
        "[{\"page\":\"Cover\",\"type\":\"Cover",
      ),
      (
        "plain invalid text falls back to stripped",
        "not json at all",
        "not json at all",
      ),
    ];

    for (name, input, expected) in cases {
      let actual = project_slides_outline_markdown(input);
      assert_eq!(actual, expected, "case '{name}' mismatch");
    }
  }

  #[test]
  fn projects_structured_arrays_wrappers_and_preserves_slot_semantics() {
    let sample_a_str = concat!(
      "```json\n",
      "[{\"page\":\"Cover\",\"type\":\"Cover\",\"content\":\"AFFiNE AI Deck\"},",
      "{\"page\":\"Cover\",\"type\":\"description\",\"content\":\"Local-first workspace\"},",
      "{\"page\":\"Page 1\",\"type\":\"section_title\",\"content\":\"- Overview\\nSummary\"},",
      "{\"page\":\"Page 1\",\"type\":\"bullets\",\"content\":\"Fast sync\"}]\n",
      "```",
    );
    let (deck, slides) = parse_outline_slots(&project_slides_outline_markdown(sample_a_str)).unwrap();
    assert_eq!(deck, "AFFiNE AI Deck");
    assert_eq!(
      sec(&slides, "AFFiNE AI Deck", "AFFiNE AI Deck"),
      &ParsedSection {
        title: "AFFiNE AI Deck".into(),
        keywords: "AFFiNE AI Deck".into(),
        content: "Local-first workspace".into(),
        leaf_count: 2,
      }
    );
    assert_eq!(
      sec(&slides, "Overview Summary", "Overview Summary"),
      &ParsedSection {
        title: "Overview Summary".into(),
        keywords: "Overview Summary".into(),
        content: "Fast sync".into(),
        leaf_count: 2,
      }
    );

    let sample_a_obj = concat!(
      "```json\n",
      "[{\"page\":\"Cover\",\"type\":\"Cover\",\"content\":{",
      "\"title\":\"AI Roadmap\",",
      "\"description\":\"Plan for Q4\",",
      "\"keywords\":[\"workspace\",\"sync\"]",
      "}},",
      "{\"page\":\"Conclusion\",\"type\":\"summary\",\"content\":\"Ship cleanly\"}]",
    );
    let (deck, slides) = parse_outline_slots(&project_slides_outline_markdown(sample_a_obj)).unwrap();
    assert_eq!(deck, "AI Roadmap");
    assert_eq!(
      sec(&slides, "AI Roadmap", "AI Roadmap"),
      &ParsedSection {
        title: "AI Roadmap".into(),
        keywords: "workspace, sync".into(),
        content: "Plan for Q4".into(),
        leaf_count: 2,
      }
    );
    assert_eq!(
      sec(&slides, "Ship cleanly", "Ship cleanly"),
      &ParsedSection {
        title: "Ship cleanly".into(),
        keywords: "".into(),
        content: "".into(),
        leaf_count: 0,
      }
    );

    let sample_b = concat!(
      "[\n",
      "  {\"page\":\"Cover\",\"type\":\"cover\",\"content\":\"Product Keynote\"},\n",
      "  {\"page\":\"cover\",\"type\":\"keywords\",\"content\":[\"stage\",\"keynote\"]},\n",
      "  {\"page\":2,\"type\":\"name\",\"content\":\"Architecture\"},\n",
      "  {\"page\":\"2\",\"type\":\"content\",\"content\":{\n",
      "    \"sections\":[\n",
      "      {\"heading\":\"Storage\",\"description\":\"Local SQLite\",\"keywords\":[\"disk\",\"speed\"]},\n",
      "      {\"title\":\"Sync\",\"bullets\":[\"CRDT merge\",\"Offline ready\"]}\n",
      "    ]\n",
      "  }},\n",
      "  {\"page\":\"Slide 3\",\"type\":\"ending\",\"content\":\"Thank you\"}\n",
      "]",
    );
    let (deck, slides) = parse_outline_slots(&project_slides_outline_markdown(sample_b)).unwrap();
    assert_eq!(deck, "Product Keynote");
    assert_eq!(slides.len(), 3);
    assert_eq!(
      sec(&slides, "Product Keynote", "Product Keynote"),
      &ParsedSection {
        title: "Product Keynote".into(),
        keywords: "".into(),
        content: "".into(),
        leaf_count: 0,
      }
    );
    assert_eq!(
      sec(&slides, "Architecture", "Storage"),
      &ParsedSection {
        title: "Storage".into(),
        keywords: "disk, speed".into(),
        content: "Local SQLite".into(),
        leaf_count: 2,
      }
    );
    assert_eq!(
      sec(&slides, "Architecture", "Sync"),
      &ParsedSection {
        title: "Sync".into(),
        keywords: "Sync".into(),
        content: "CRDT merge Offline ready".into(),
        leaf_count: 2,
      }
    );
    assert_eq!(
      sec(&slides, "Thank you", "Thank you"),
      &ParsedSection {
        title: "Thank you".into(),
        keywords: "".into(),
        content: "".into(),
        leaf_count: 0,
      }
    );

    let wrapper = concat!(
      "Here is the outline:\n```json\n",
      "{\"slides\":[",
      "{\"page\":\"Cover\",\"title\":\"Deck Home\",\"subtitle\":\"Sub\",",
      "\"keywords\":[\"hero\"],\"note\":\"Speaker note\"},",
      "{\"page\":2,\"name\":\"Details\",\"items\":[",
      "{\"title\":\"Item A\",\"body\":\"Body A\"}]}",
      "]}\n```\nHope this helps!",
    );
    let (deck, slides) = parse_outline_slots(&project_slides_outline_markdown(wrapper)).unwrap();
    assert_eq!(deck, "Deck Home");
    assert_eq!(
      sec(&slides, "Deck Home", "Deck Home"),
      &ParsedSection {
        title: "Deck Home".into(),
        keywords: "hero".into(),
        content: "Sub Speaker note".into(),
        leaf_count: 2,
      }
    );
    assert_eq!(
      sec(&slides, "Details", "Item A"),
      &ParsedSection {
        title: "Item A".into(),
        keywords: "Item A".into(),
        content: "Body A".into(),
        leaf_count: 2,
      }
    );
  }

  #[test]
  fn recovers_truncated_and_trailing_comma_arrays_and_preserves_siblings() {
    let cases = [
      (
        "single-line truncated array keeps cover and complete pages",
        concat!(
          "[{\"page\":\"Cover\",\"type\":\"Cover\",\"content\":\"AFFiNE\"},",
          "{\"page\":2,\"type\":\"name\",\"content\":\"Sync\"},",
          "{\"page\":2,\"type\":\"content\",\"content\":\"Fast\"},",
          "{\"page\":3,\"ty",
        ),
        vec!["AFFiNE", "Sync"],
      ),
      (
        "multi-line truncated array keeps cover",
        concat!(
          "[\n  {\n    \"page\": \"Cover\",\n    \"type\": \"Cover\",\n    \"content\": \"AFFiNE\"\n  },\n",
          "  {\n    \"page\": 2",
        ),
        vec!["AFFiNE"],
      ),
      (
        "line-delimited truncated array keeps first line cover",
        concat!(
          "[{\"page\":\"Cover\",\"type\":\"Cover\",\"content\":\"AFFiNE\"},\n",
          "{\"page\":2,\"type\":\"name\",\"content\":\"Sync\"},\n",
          "{\"page\":2,\"type\":\"content\",\"content\":\"Fast\"},\n",
          "{\"page\":3",
        ),
        vec!["AFFiNE", "Sync"],
      ),
      (
        "truncated array without page keys synthesizes page order",
        "[{\"title\":\"Cover\",\"content\":\"A\"},{\"title\":\"S2\",\"content\":\"B\"},{\"trunc",
        vec!["Cover", "S2"],
      ),
      (
        "trailing comma array parses all elements",
        concat!(
          "[{\"page\":\"Cover\",\"type\":\"Cover\",\"content\":\"Deck\"},",
          "{\"page\":2,\"title\":\"End\",\"content\":\"Bye\"},]",
        ),
        vec!["Deck", "End"],
      ),
      (
        "truncated wrapper object keeps closed slides",
        "{\"slides\":[{\"title\":\"Cover\",\"content\":\"A\"},{\"title\":\"Body\",\"content\":\"B\"},{\"ti",
        vec!["Cover", "Body"],
      ),
    ];

    for (name, input, expected_titles) in cases {
      let output = project_slides_outline_markdown(input);
      let (_, slides) = parse_outline_slots(&output).unwrap_or_else(|e| panic!("case '{name}' failed: {e}\n{output}"));
      let titles: Vec<&str> = slides.iter().map(|s| s.title.as_str()).collect();
      assert_eq!(titles, expected_titles, "case '{name}' titles mismatch:\n{output}");
    }

    let siblings = concat!(
      "[{\"page\":\"Cover\",\"type\":\"Cover\",\"title\":\"AFFiNE AI\",\"content\":\"Local-first workspace\"},",
      "{\"page\":2,\"type\":\"section\",\"title\":\"Architecture\",\"content\":\"Zero-copy IPC\"},",
      "{\"page\":\"Ending\",\"type\":\"title\",\"content\":\"Questions?\"}]",
    );
    let (deck, slides) = parse_outline_slots(&project_slides_outline_markdown(siblings)).unwrap();
    assert_eq!(deck, "AFFiNE AI");
    assert_eq!(
      sec(&slides, "AFFiNE AI", "AFFiNE AI"),
      &ParsedSection {
        title: "AFFiNE AI".into(),
        keywords: "AFFiNE AI".into(),
        content: "Local-first workspace".into(),
        leaf_count: 2,
      }
    );
    assert_eq!(
      sec(&slides, "Architecture", "Architecture"),
      &ParsedSection {
        title: "Architecture".into(),
        keywords: "Architecture".into(),
        content: "Zero-copy IPC".into(),
        leaf_count: 2,
      }
    );
    assert_eq!(
      sec(&slides, "Questions?", "Questions?"),
      &ParsedSection {
        title: "Questions?".into(),
        keywords: "".into(),
        content: "".into(),
        leaf_count: 0,
      }
    );

    let title_only = "[{\"page\":\"Cover\",\"title\":\"Welcome\"}]";
    let (_, slides) = parse_outline_slots(&project_slides_outline_markdown(title_only)).unwrap();
    assert_eq!(slides.len(), 1);
    assert_eq!(slides[0].title, "Welcome");
    assert_eq!(slides[0].sections[0].leaf_count, 0);

    let literal_braces = "[{\"page\":1,\"type\":\"name\",\"content\":\"Code\"},{\"page\":1,\"type\":\"title\",\"content\":\"Snippet\"},{\"page\":1,\"type\":\"content\",\"content\":\"a}{b\"},{\"page\":2,\"tr";
    let (_, slides) = parse_outline_slots(&project_slides_outline_markdown(literal_braces)).unwrap();
    assert_eq!(sec(&slides, "Code", "Snippet").content, "a}{b");

    let deep_nested = concat!(
      "[{\"page\":1,\"title\":\"Depth\",\"meta\":{\"a\":{\"b\":{\"c\":{\"d\":",
      "{\"e\":{\"f\":{\"g\":{\"h\":{\"i\":\"too deep\"}}}}}}}}}}]",
    );
    let (_, slides) = parse_outline_slots(&project_slides_outline_markdown(deep_nested)).unwrap();
    assert!(
      !sec(&slides, "Depth", "Depth").content.contains("too deep"),
      "depth limit must ignore deeply nested values"
    );

    let mixed_ndjson = concat!(
      "{\n  \"page\": 1,\n  \"type\": \"name\",\n  \"content\": \"Pretty Deck\"\n}\n",
      "{\n  \"page\": 1,\n  \"type\": \"title\",\n  \"content\": \"Intro\"\n}\n",
      "{\n  \"page\": 1,\n  \"type\": \"content\",\n  \"content\": \"First point\"\n}",
    );
    let (_, slides) = parse_outline_slots(&project_slides_outline_markdown(mixed_ndjson)).unwrap();
    assert_eq!(sec(&slides, "Pretty Deck", "Intro").content, "First point");

    let comma_ndjson = concat!(
      "{\"page\":1,\"type\":\"name\",\"content\":\"Comma Deck\"},\n",
      "{\"page\":1,\"type\":\"title\",\"content\":\"Section\"},\n",
      "{\"page\":1,\"type\":\"content\",\"content\":\"Point one\"},",
    );
    let (_, slides) = parse_outline_slots(&project_slides_outline_markdown(comma_ndjson)).unwrap();
    assert_eq!(sec(&slides, "Comma Deck", "Section").content, "Point one");

    let cover_order = concat!(
      "[{\"page\":\"Cover\",\"type\":\"Cover\",\"content\":\"Welcome\"},",
      "{\"page\":\"cover\",\"type\":\"description\",\"content\":\"Opening slide\"},",
      "{\"page\":2,\"type\":\"name\",\"content\":\"Second\"},",
      "{\"page\":\"2\",\"type\":\"content\",\"content\":\"Body two\"},",
      "{\"page\":3,\"type\":\"name\",\"content\":\"Third\"},",
      "{\"page\":3,\"type\":\"content\",\"content\":\"Body three\"}]",
    );
    let (_, slides) = parse_outline_slots(&project_slides_outline_markdown(cover_order)).unwrap();
    let titles: Vec<&str> = slides.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, vec!["Welcome", "Second", "Third"]);
    assert_eq!(sec(&slides, "Welcome", "Welcome").content, "Opening slide");
  }
}
