//! Document, attachment, and URL citation footnote formatters aligned with
//! `v0.27.5` `plugins/copilot/runtime/tool/footnotes.ts` and
//! `plugins/copilot/providers/utils.ts`.

use std::collections::BTreeMap;

use serde_json::{Value, json};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AttachmentFootnote {
  pub artifact_id: String,
  pub file_name: String,
  pub file_type: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocFootnote {
  pub workspace_id: String,
  pub doc_id: String,
  pub title: String,
}

fn pick_attachment_footnote(value: &Value) -> Option<AttachmentFootnote> {
  let obj = value.as_object()?;
  if let Some(source) = obj.get("source").filter(|v| v.is_object())
    && let Some(found) = pick_attachment_footnote(source)
  {
    return Some(found);
  }
  let artifact_id = obj
    .get("artifactId")
    .or_else(|| obj.get("artifact_id"))
    .and_then(Value::as_str)?;
  let file_name = obj
    .get("fileName")
    .or_else(|| obj.get("name"))
    .and_then(Value::as_str)
    .unwrap_or("Attachment");
  let file_type = obj
    .get("fileType")
    .or_else(|| obj.get("mimeType"))
    .or_else(|| obj.get("mime_type"))
    .and_then(Value::as_str)
    .unwrap_or("application/octet-stream");
  Some(AttachmentFootnote {
    artifact_id: artifact_id.to_owned(),
    file_name: file_name.to_owned(),
    file_type: file_type.to_owned(),
  })
}

pub fn collect_attachment_footnotes(tool_name: &str, output: &Value) -> Vec<AttachmentFootnote> {
  if !matches!(tool_name, "artifact_read" | "artifact_search") {
    return Vec::new();
  }
  let Some(obj) = output.as_object() else {
    return Vec::new();
  };
  if tool_name == "artifact_search"
    && let Some(hits) = obj.get("hits").and_then(Value::as_array)
  {
    return hits.iter().filter_map(pick_attachment_footnote).collect();
  }
  pick_attachment_footnote(output).into_iter().collect()
}

pub fn format_attachment_footnotes(attachments: &[AttachmentFootnote], include_references: bool) -> String {
  if attachments.is_empty() {
    return String::new();
  }
  let mut unique: Vec<&AttachmentFootnote> = Vec::new();
  for att in attachments {
    if let Some(slot) = unique
      .iter_mut()
      .find(|existing| existing.artifact_id == att.artifact_id)
    {
      *slot = att;
    } else {
      unique.push(att);
    }
  }
  let references = if include_references {
    (1..=unique.len())
      .map(|idx| format!("[^attachment-{idx}]"))
      .collect::<String>()
  } else {
    String::new()
  };
  let definitions = unique
    .iter()
    .enumerate()
    .map(|(i, att)| {
      let body = json!({
        "type": "attachment",
        "artifactId": att.artifact_id,
        "fileName": att.file_name,
        "fileType": att.file_type,
      });
      format!("[^attachment-{}]: {body}", i + 1)
    })
    .collect::<Vec<_>>()
    .join("\n");
  if references.is_empty() {
    format!("\n\n{definitions}")
  } else {
    format!("\n\n{references}\n\n{definitions}")
  }
}

fn pick_document_footnote(value: &Value) -> Option<DocFootnote> {
  let obj = value.as_object()?;
  if obj.get("type").and_then(Value::as_str) != Some("document") {
    return None;
  }
  let workspace_id = obj
    .get("workspace_id")
    .or_else(|| obj.get("workspaceId"))
    .and_then(Value::as_str)?;
  let doc_id = obj.get("doc_id").or_else(|| obj.get("docId")).and_then(Value::as_str)?;
  let title = obj.get("title").and_then(Value::as_str).unwrap_or("");
  Some(DocFootnote {
    workspace_id: workspace_id.to_owned(),
    doc_id: doc_id.to_owned(),
    title: title.to_owned(),
  })
}

pub fn collect_document_footnotes(tool_name: &str, output: &Value) -> Vec<DocFootnote> {
  if !matches!(
    tool_name,
    "doc_read"
      | "doc_canvas_read"
      | "doc_search"
      | "frontend_read_selection"
      | "frontend_read_nodes"
      | "frontend_snapshot_document"
  ) {
    return Vec::new();
  }
  let Some(obj) = output.as_object() else {
    return Vec::new();
  };
  if let Some(source) = obj.get("source")
    && let Some(direct) = pick_document_footnote(source)
  {
    return vec![direct];
  }
  obj
    .get("hits")
    .and_then(Value::as_array)
    .map(|hits| {
      hits
        .iter()
        .filter_map(|hit| hit.get("source").and_then(pick_document_footnote))
        .collect()
    })
    .unwrap_or_default()
}

pub fn format_document_footnotes(documents: &[DocFootnote]) -> String {
  if documents.is_empty() {
    return String::new();
  }
  let mut unique: Vec<&DocFootnote> = Vec::new();
  for doc in documents {
    if let Some(slot) = unique.iter_mut().find(|existing| existing.doc_id == doc.doc_id) {
      *slot = doc;
    } else {
      unique.push(doc);
    }
  }
  let references = (1..=unique.len())
    .map(|idx| format!("[^doc-{idx}]"))
    .collect::<String>();
  let definitions = unique
    .iter()
    .enumerate()
    .map(|(i, doc)| {
      let mut body = serde_json::Map::new();
      body.insert("type".to_owned(), Value::String("doc".to_owned()));
      body.insert("docId".to_owned(), Value::String(doc.doc_id.clone()));
      if !doc.title.is_empty() {
        body.insert("title".to_owned(), Value::String(doc.title.clone()));
      }
      format!("[^doc-{}]: {}", i + 1, Value::Object(body))
    })
    .collect::<Vec<_>>()
    .join("\n");
  format!("\n\n{references}\n\n{definitions}")
}

const MAX_CITATIONS: usize = 128;
const MAX_CITATION_URL_BYTES: usize = 4_096;

/// Formats URL citation footnotes (`[^N]: {"type":"url","url":"..."}`), sorted
/// by ascending index with later same-index entries overwriting earlier ones.
#[derive(Clone, Debug, Default)]
pub struct CitationFootnoteFormatter {
  citations: BTreeMap<usize, String>,
}

impl CitationFootnoteFormatter {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn consume(&mut self, index: usize, url: impl Into<String>) -> &'static str {
    let url = url.into();
    if url.is_empty() || url.len() > MAX_CITATION_URL_BYTES {
      return "";
    }
    if !self.citations.contains_key(&index) && self.citations.len() >= MAX_CITATIONS {
      return "";
    }
    self.citations.insert(index, url);
    ""
  }

  pub fn is_empty(&self) -> bool {
    self.citations.is_empty()
  }

  pub fn end(&self) -> String {
    self
      .citations
      .iter()
      .map(|(index, citation)| {
        let encoded = encode_uri_component(citation);
        format!("[^{index}]: {{\"type\":\"url\",\"url\":\"{encoded}\"}}")
      })
      .collect::<Vec<_>>()
      .join("\n")
  }
}

fn encode_uri_component(input: &str) -> String {
  let mut out = String::with_capacity(input.len());
  for &b in input.as_bytes() {
    let unescaped =
      b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
    if unescaped {
      out.push(b as char);
    } else {
      use std::fmt::Write as _;
      let _ = write!(out, "%{b:02X}");
    }
  }
  out
}

pub fn append_all_footnotes(
  assistant_text: &str,
  docs: &[DocFootnote],
  attachments: &[AttachmentFootnote],
  citations: &CitationFootnoteFormatter,
) -> String {
  let citation_tail = if citations.is_empty() {
    String::new()
  } else {
    citations.end()
  };
  let include_attachment_refs = !assistant_text.contains("[^attachment-");
  let attachment_tail = if attachments.is_empty() {
    String::new()
  } else {
    format_attachment_footnotes(attachments, include_attachment_refs)
  };
  let document_tail = if docs.is_empty() {
    String::new()
  } else {
    format_document_footnotes(docs)
  };
  let tails: Vec<&str> = [citation_tail.as_str(), attachment_tail.as_str(), document_tail.as_str()]
    .into_iter()
    .map(|s| s.trim_start_matches('\n'))
    .filter(|s| !s.is_empty())
    .collect();
  if tails.is_empty() {
    String::new()
  } else {
    format!("\n\n{}", tails.join("\n\n"))
  }
}
