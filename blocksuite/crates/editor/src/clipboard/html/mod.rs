mod lz_string;

use std::{borrow::Cow, collections::BTreeMap, fmt::Write};

pub use lz_string::{decode_html_snapshot, encode_html_snapshot};
use serde_json::{Value, json};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::{
    BlockSpec, ListType, ParagraphType, Slice, SliceBlock, escape,
    html_entities::{decode_html_entities, decode_html_entities_attr},
    sanitize::{sanitize_url, split_html_tag, strip_dangerous_html},
    table_html::{TableBlock, table_area_rich_html},
    text_value,
};

fn delta_to_html(delta: &[TextDeltaOp]) -> String {
    let mut inner = String::new();
    for op in delta {
        let TextDeltaOp::Insert {
            insert: TextInsert::Text(raw),
            format,
        } = op
        else {
            continue;
        };
        if let Some(attrs) = format {
            if let Some(Any::String(tex)) = attrs.get("latex") {
                let escaped = escape(tex);
                let _ = write!(inner, "<span data-latex=\"{escaped}\">{escaped}</span>");
                continue;
            }
            if let Some(mention) = crate::rich_text::mention::parse_mention_attr(attrs) {
                let member = escape(&mention.member);
                let label = if raw.trim().is_empty() {
                    format!("@{member}")
                } else {
                    escape(raw)
                };
                let _ = write!(
                    inner,
                    "<span data-mention-member=\"{member}\">{label}</span>"
                );
                continue;
            }
            if let Some(Any::Object(reference)) = attrs.get("reference")
                && let Some(Any::String(page_id)) = reference.get("pageId")
            {
                let pid = escape(page_id);
                let label = match reference.get("title") {
                    Some(Any::String(t)) if !t.trim().is_empty() => escape(t),
                    _ if !raw.trim().is_empty() => escape(raw),
                    _ => pid.clone(),
                };
                let _ = write!(
                    inner,
                    "<span data-reference-page-id=\"{pid}\">{label}</span>"
                );
                continue;
            }
        }
        let mut s = escape(raw);
        if let Some(attrs) = format {
            for (mark, tag) in [
                ("bold", "strong"),
                ("italic", "em"),
                ("underline", "u"),
                ("strike", "s"),
                ("code", "code"),
            ] {
                if attrs.get(mark) == Some(&Any::True) {
                    s = format!("<{tag}>{s}</{tag}>");
                }
            }
            if let Some(Any::String(link)) = attrs.get("link")
                && let Some(clean) = sanitize_url(link)
            {
                s = format!("<a href=\"{}\">{s}</a>", escape(&clean));
            }
        }
        inner += &s;
    }
    inner
}

fn inline_delta_html(block: &SliceBlock) -> String {
    delta_to_html(&block.delta())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListGroup {
    Ordered,
    Bulleted,
    Todo,
}

impl ListGroup {
    fn tag(self) -> &'static str {
        match self {
            Self::Ordered => "ol",
            Self::Bulleted | Self::Todo => "ul",
        }
    }
}

fn list_container_group(block: &SliceBlock) -> Option<ListGroup> {
    match block.spec() {
        BlockSpec::List { list_type, .. } => Some(match list_type {
            ListType::Numbered => ListGroup::Ordered,
            ListType::Todo => ListGroup::Todo,
            _ => ListGroup::Bulleted,
        }),
        _ => None,
    }
}

fn table_block_html(block: &SliceBlock) -> Option<String> {
    let mut row_ids: Vec<(String, String)> = Vec::new();
    let mut col_ids: Vec<(String, String)> = Vec::new();
    for (k, v) in &block.props {
        if let Some(id) = k
            .strip_prefix("rows.")
            .and_then(|rest| rest.strip_suffix(".order"))
        {
            row_ids.push((v.as_str().unwrap_or("").to_string(), id.to_string()));
        } else if let Some(id) = k
            .strip_prefix("columns.")
            .and_then(|rest| rest.strip_suffix(".order"))
        {
            col_ids.push((v.as_str().unwrap_or("").to_string(), id.to_string()));
        }
    }
    if row_ids.is_empty()
        && let Some(rows) = block.props.get("rows").and_then(Value::as_object)
    {
        for (k, v) in rows {
            let order = v.get("order").and_then(Value::as_str).unwrap_or("");
            row_ids.push((order.to_string(), k.clone()));
        }
    }
    if col_ids.is_empty()
        && let Some(cols) = block.props.get("columns").and_then(Value::as_object)
    {
        for (k, v) in cols {
            let order = v.get("order").and_then(Value::as_str).unwrap_or("");
            col_ids.push((order.to_string(), k.clone()));
        }
    }
    blocksuite_playground_doc::wasm_sort::sort(&mut row_ids);
    blocksuite_playground_doc::wasm_sort::sort(&mut col_ids);
    if row_ids.is_empty() || col_ids.is_empty() {
        return None;
    }
    let cells = block.props.get("cells").and_then(Value::as_object);
    let extract_html = |value: &Value| {
        value.as_str().map(escape).or_else(|| {
            super::decode_text_value(value)
                .ok()
                .map(|d| delta_to_html(&d))
        })
    };
    let rows: Vec<Vec<String>> = row_ids
        .iter()
        .map(|(_, row_id)| {
            col_ids
                .iter()
                .map(|(_, col_id)| {
                    let key = format!("{row_id}:{col_id}");
                    let flat_key = format!("cells.{key}.text");
                    block
                        .props
                        .get(&flat_key)
                        .and_then(extract_html)
                        .or_else(|| {
                            cells
                                .and_then(|c| c.get(&key))
                                .and_then(|cell| cell.get("text"))
                                .and_then(extract_html)
                        })
                        .unwrap_or_default()
                })
                .collect()
        })
        .collect();
    Some(table_area_rich_html(&rows))
}

/// Serialize a tree of `SliceBlock`s into HTML, grouping consecutive sibling list items
/// of the same type into one `<ul>`/`<ol>` and nesting child lists inside their parent `<li>`.
pub(super) fn blocks_html(blocks: &[SliceBlock]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < blocks.len() {
        if let Some(group) = list_container_group(&blocks[i]) {
            let tag = group.tag();
            let _ = write!(out, "<{tag}>");
            while i < blocks.len() && list_container_group(&blocks[i]) == Some(group) {
                let checkbox = if group == ListGroup::Todo {
                    if matches!(blocks[i].spec(), BlockSpec::List { checked: true, .. }) {
                        "<input type=\"checkbox\" checked>"
                    } else {
                        "<input type=\"checkbox\">"
                    }
                } else {
                    ""
                };
                let inner = inline_delta_html(&blocks[i]);
                let children = blocks_html(&blocks[i].children);
                let _ = write!(out, "<li>{checkbox}{inner}{children}</li>");
                i += 1;
            }
            let _ = write!(out, "</{tag}>");
            continue;
        }
        let block = &blocks[i];
        if block.flavour == "affine:table"
            && let Some(table_html) = table_block_html(block)
        {
            out.push_str(&table_html);
            if !block.children.is_empty() {
                out.push_str(&blocks_html(&block.children));
            }
            i += 1;
            continue;
        }
        let inner = inline_delta_html(block);
        let mut children_rendered = false;
        let rendered = match block.flavour.as_str() {
            "affine:code" => {
                let lang = block
                    .props
                    .get("language")
                    .and_then(Value::as_str)
                    .and_then(|l| l.split_ascii_whitespace().next())
                    .filter(|s| !s.is_empty());
                match lang {
                    Some(lang) => format!(
                        "<pre><code class=\"language-{}\">{inner}</code></pre>",
                        escape(lang)
                    ),
                    None => format!("<pre><code>{inner}</code></pre>"),
                }
            }
            "affine:latex" => {
                let latex = block
                    .props
                    .get("latex")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let escaped = escape(latex);
                format!("<div data-latex=\"{escaped}\">{escaped}</div>")
            }
            "affine:callout" => {
                children_rendered = true;
                let children = blocks_html(&block.children);
                let icon = block
                    .props
                    .get("icon")
                    .and_then(|v| {
                        v.as_str()
                            .or_else(|| v.get("unicode").and_then(Value::as_str))
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or("💡");
                let bg_attr = block
                    .props
                    .get("backgroundColorName")
                    .or_else(|| block.props.get("backgroundColor"))
                    .and_then(Value::as_str)
                    .filter(|b| !b.is_empty())
                    .map(|b| format!(" data-callout-background=\"{}\"", escape(b)))
                    .unwrap_or_default();
                format!(
                    "<aside data-callout-icon=\"{}\"{bg_attr}>{inner}{children}</aside>",
                    escape(icon)
                )
            }
            "affine:bookmark" => {
                let url = block.props.get("url").and_then(Value::as_str).unwrap_or("");
                if let Some(clean) = sanitize_url(url) {
                    let label = block
                        .props
                        .get("title")
                        .and_then(Value::as_str)
                        .filter(|t| !t.trim().is_empty())
                        .unwrap_or(&clean);
                    format!(
                        "<p><a href=\"{}\">{}</a></p>",
                        escape(&clean),
                        escape(label)
                    )
                } else {
                    String::new()
                }
            }
            "affine:divider" => "<hr>".into(),
            _ => match block.spec() {
                BlockSpec::Paragraph { paragraph_type, .. } => {
                    let tag = match paragraph_type {
                        ParagraphType::Text => "p",
                        ParagraphType::Quote => "blockquote",
                        h => h.as_str(),
                    };
                    format!("<{tag}>{inner}</{tag}>")
                }
                _ => inner,
            },
        };
        out.push_str(&rendered);
        if !children_rendered && !block.children.is_empty() {
            out.push_str(&blocks_html(&block.children));
        }
        i += 1;
    }
    out
}

pub(super) fn attr<'a>(mut attrs: &'a str, key: &str) -> Option<Cow<'a, str>> {
    while !attrs.trim().is_empty() {
        attrs = attrs.trim_start();
        let end = attrs
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(attrs.len());
        let name = &attrs[..end];
        attrs = attrs[end..].trim_start();
        let Some(after) = attrs.strip_prefix('=') else {
            continue;
        };
        attrs = after.trim_start();
        let quote = attrs.chars().next()?;
        let (value, rest) = if matches!(quote, '\'' | '"') {
            attrs[1..].split_once(quote)?
        } else {
            let end = attrs.find(char::is_whitespace).unwrap_or(attrs.len());
            attrs.split_at(end)
        };
        if name.eq_ignore_ascii_case(key) {
            return Some(decode_html_entities_attr(value));
        }
        attrs = rest;
    }
    None
}

fn has_boolean_attr(mut attrs: &str, key: &str) -> bool {
    attrs = attrs.trim().trim_end_matches('/');
    while !attrs.trim().is_empty() {
        attrs = attrs.trim_start();
        let end = attrs
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(attrs.len());
        let name = &attrs[..end];
        attrs = attrs[end..].trim_start();
        if let Some(after) = attrs.strip_prefix('=') {
            attrs = after.trim_start();
            let Some(quote) = attrs.chars().next() else {
                return name.eq_ignore_ascii_case(key);
            };
            let (value, rest) = if matches!(quote, '\'' | '"') {
                let Some((val, tail)) = attrs[1..].split_once(quote) else {
                    return false;
                };
                (val, tail)
            } else {
                let end = attrs.find(char::is_whitespace).unwrap_or(attrs.len());
                attrs.split_at(end)
            };
            if name.eq_ignore_ascii_case(key) {
                return !value.eq_ignore_ascii_case("false");
            }
            attrs = rest;
        } else if name.eq_ignore_ascii_case(key) {
            return true;
        }
    }
    false
}

fn delta_is_whitespace_only(delta: &[TextDeltaOp]) -> bool {
    delta.iter().all(|op| match op {
        TextDeltaOp::Insert {
            insert: TextInsert::Text(t),
            ..
        } => t.chars().all(char::is_whitespace),
        _ => false,
    })
}

pub(super) fn parse_html_blocks(raw_html: &str) -> Option<Slice> {
    let cleaned = strip_dangerous_html(raw_html);
    let mut html = cleaned.as_str();
    let mut blocks = Vec::new();
    let mut li_stack: Vec<SliceBlock> = Vec::new();
    let mut current: Option<SliceBlock> = None;
    let mut li_has_p = false;
    let mut in_li_p = false;
    let mut delta = Vec::new();
    let mut marks: Vec<(String, Any)> = Vec::new();
    let mut lists = Vec::new();
    let mut pre = false;
    let mut skip_latex_div_depth = 0usize;
    let mut next_id = 0usize;
    let mut table = TableBlock::default();
    let alloc_id = |next_id: &mut usize| {
        let id = *next_id;
        *next_id += 1;
        id
    };
    let open_li_count = |li_stack: &[SliceBlock]| {
        li_stack
            .iter()
            .filter(|b| b.flavour == "affine:list")
            .count()
    };
    let finalize_current = |current: &mut Option<SliceBlock>, delta: &mut Vec<TextDeltaOp>| {
        let block = current.take().map(|mut b| {
            if !matches!(
                b.flavour.as_str(),
                "affine:divider" | "affine:latex" | "affine:table"
            ) {
                b.props.insert("text".into(), text_value(delta));
            }
            b
        });
        delta.clear();
        block
    };
    let push_finished =
        |b: SliceBlock, li_stack: &mut Vec<SliceBlock>, blocks: &mut Vec<SliceBlock>| {
            if let Some(parent_li) = li_stack.last_mut() {
                parent_li.children.push(b);
            } else {
                blocks.push(b);
            }
        };
    let flush = |current: &mut Option<SliceBlock>,
                 delta: &mut Vec<TextDeltaOp>,
                 li_stack: &mut Vec<SliceBlock>,
                 blocks: &mut Vec<SliceBlock>| {
        if let Some(b) = finalize_current(current, delta) {
            push_finished(b, li_stack, blocks);
        }
    };
    while !html.is_empty() {
        let Some((head, rest)) = html.strip_prefix('<').and_then(split_html_tag) else {
            let len = html.find('<').unwrap_or(html.len()).max(1);
            let (raw, rest) = html.split_at(len);
            html = rest;
            if table.push_text(raw) {
                continue;
            }
            if skip_latex_div_depth > 0 {
                continue;
            }
            if raw.trim().is_empty()
                && (current.is_none()
                    || (li_has_p
                        && !in_li_p
                        && current.as_ref().is_some_and(|b| b.flavour == "affine:list")))
            {
                continue;
            }
            current.get_or_insert_with(|| SliceBlock::plain_block("", alloc_id(&mut next_id)));
            delta.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(decode_html_entities(raw).into_owned()),
                format: (!marks.is_empty())
                    .then(|| marks.iter().cloned().collect::<TextAttributes>()),
            });
            continue;
        };
        html = rest;
        let close = head.starts_with('/');
        let self_closing = !close && head.trim_end().ends_with('/');
        let head = head.trim_start_matches('/').trim().trim_end_matches('/');
        let (tag, attrs) = head.split_once(char::is_whitespace).unwrap_or((head, ""));
        let tag = tag.to_ascii_lowercase();
        if skip_latex_div_depth > 0 {
            if tag == "div" {
                if close {
                    skip_latex_div_depth -= 1;
                } else if !self_closing {
                    skip_latex_div_depth += 1;
                }
            }
            continue;
        }
        if tag == "table" {
            flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
            if let Some(block) = table.boundary(close, alloc_id(&mut next_id)) {
                push_finished(block, &mut li_stack, &mut blocks);
            }
            continue;
        }
        if table.read_tag(&tag, attrs, close) {
            continue;
        }
        match tag.as_str() {
            "input" if !close => {
                if let Some(cur) = current.as_mut()
                    && cur.flavour == "affine:list"
                    && attr(attrs, "type").is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
                {
                    cur.props.insert("type".into(), json!("todo"));
                    let checked = has_boolean_attr(attrs, "checked");
                    cur.props.insert("checked".into(), json!(checked));
                }
            }
            "li" => {
                li_has_p = false;
                in_li_p = false;
                if close {
                    if current.is_some() {
                        flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                    } else if li_stack.last().is_some_and(|b| b.flavour == "affine:list")
                        && let Some(done_li) = li_stack.pop()
                    {
                        push_finished(done_li, &mut li_stack, &mut blocks);
                    }
                    continue;
                }
                if current.is_some() {
                    if lists.len() > open_li_count(&li_stack) + 1 {
                        li_stack.extend(finalize_current(&mut current, &mut delta));
                    } else {
                        flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                    }
                }
                let mut b = SliceBlock::plain_block("", alloc_id(&mut next_id));
                b.flavour = "affine:list".into();
                let list_type = if lists.last() == Some(&true) {
                    "numbered"
                } else {
                    "bulleted"
                };
                b.props.insert("type".into(), json!(list_type));
                current = Some(b);
            }
            "p" | "div" | "aside" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "pre"
            | "blockquote" | "hr" => {
                if tag == "p" && close && in_li_p {
                    in_li_p = false;
                    continue;
                }
                if tag == "p"
                    && !close
                    && current.as_ref().is_some_and(|b| b.flavour == "affine:list")
                {
                    if !li_has_p && delta_is_whitespace_only(&delta) {
                        delta.clear();
                        li_has_p = true;
                        in_li_p = true;
                        continue;
                    }
                    li_stack.extend(finalize_current(&mut current, &mut delta));
                }
                if tag == "div"
                    && !close
                    && let Some(latex) = attr(attrs, "data-latex")
                {
                    flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                    let mut b = SliceBlock {
                        kind: "block".into(),
                        id: alloc_id(&mut next_id).to_string(),
                        flavour: "affine:latex".into(),
                        version: Some(1),
                        props: BTreeMap::new(),
                        children: Vec::new(),
                    };
                    b.props.insert("latex".into(), json!(latex));
                    push_finished(b, &mut li_stack, &mut blocks);
                    if !self_closing {
                        skip_latex_div_depth = 1;
                    }
                    continue;
                }
                if tag == "aside" {
                    flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                    if close {
                        while li_stack.last().is_some_and(|b| b.flavour == "affine:list") {
                            if let Some(done_li) = li_stack.pop() {
                                push_finished(done_li, &mut li_stack, &mut blocks);
                            }
                        }
                        if li_stack
                            .last()
                            .is_some_and(|b| b.flavour == "affine:callout")
                            && let Some(done) = li_stack.pop()
                        {
                            push_finished(done, &mut li_stack, &mut blocks);
                        }
                    } else {
                        let icon = attr(attrs, "data-callout-icon")
                            .map(Cow::into_owned)
                            .unwrap_or_else(|| "💡".into());
                        let bg = attr(attrs, "data-callout-background")
                            .map(Cow::into_owned)
                            .unwrap_or_else(|| "grey".into());
                        let callout = super::callout_slice_block(
                            &icon,
                            &bg,
                            &[],
                            Vec::new(),
                            alloc_id(&mut next_id),
                        );
                        if self_closing {
                            push_finished(callout, &mut li_stack, &mut blocks);
                        } else {
                            li_stack.push(callout);
                        }
                    }
                    continue;
                }
                if tag == "div" && current.is_none() {
                    continue;
                }
                flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                if close {
                    if tag == "pre" {
                        pre = false;
                    }
                    continue;
                }
                let mut b = SliceBlock::plain_block("", alloc_id(&mut next_id));
                match tag.as_str() {
                    "pre" => {
                        b.flavour = "affine:code".into();
                        pre = true;
                    }
                    "hr" => b.flavour = "affine:divider".into(),
                    "blockquote" => {
                        b.props.insert("type".into(), json!("quote"));
                    }
                    h if h.starts_with('h') => {
                        b.props.insert("type".into(), json!(h));
                    }
                    _ => {}
                }
                current = Some(b);
            }
            "ol" | "ul" => {
                if !close && current.as_ref().is_some_and(|b| b.flavour == "affine:list") {
                    li_stack.extend(finalize_current(&mut current, &mut delta));
                } else {
                    flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                }
                if close {
                    lists.pop();
                    while open_li_count(&li_stack) > lists.len()
                        && li_stack.last().is_some_and(|b| b.flavour == "affine:list")
                    {
                        if let Some(done_li) = li_stack.pop() {
                            push_finished(done_li, &mut li_stack, &mut blocks);
                        }
                    }
                } else {
                    lists.push(tag == "ol");
                }
            }
            "br" => {
                current.get_or_insert_with(|| SliceBlock::plain_block("", alloc_id(&mut next_id)));
                delta.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text("\n".into()),
                    format: None,
                });
            }
            "code" if pre && !close => {
                if let Some(cur) = current.as_mut()
                    && let Some(class) = attr(attrs, "class")
                    && let Some(lang) = class
                        .split_whitespace()
                        .find_map(|c| c.strip_prefix("language-"))
                {
                    cur.props.insert("language".into(), json!(lang));
                }
            }
            _ => {
                let key = match tag.as_str() {
                    "b" | "strong" => "bold",
                    "em" | "i" => "italic",
                    "u" => "underline",
                    "s" | "del" => "strike",
                    "code" if !pre => "code",
                    "a" => "link",
                    _ => continue,
                };
                if close {
                    if let Some(i) = marks.iter().rposition(|(k, _)| k == key) {
                        marks.remove(i);
                    }
                } else if key == "link" {
                    if let Some(href) = attr(attrs, "href")
                        && let Some(clean) = sanitize_url(&href)
                    {
                        marks.push((key.into(), Any::String(clean)));
                    }
                } else {
                    marks.push((key.into(), Any::True));
                }
            }
        }
    }
    flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
    while let Some(done_li) = li_stack.pop() {
        push_finished(done_li, &mut li_stack, &mut blocks);
    }
    (!blocks.is_empty()).then(|| Slice::new("", "", blocks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_paste_decodes_text_and_keeps_legacy_link_parameters() {
        let html = concat!(
            "<p>&#0000000000233;clair &amp; &check; &notin; &notin text &#65 text</p>",
            "<ul><li>&copy=2 &amp;notin; &#9999999999999999999;</li></ul>",
            r#"<p><a href="https://example.com/?a=1&copy=2&notin=3&amp;b=4">link</a></p>"#,
        );
        let parsed = Slice::from_html(html).expect("HTML slice");
        assert_eq!(parsed.content.len(), 3);
        assert_eq!(parsed.content[0].plain(), "éclair & ✓ ∉ ¬in text A text");
        assert_eq!(parsed.content[1].plain(), "©=2 &notin; \u{FFFD}");
        assert_eq!(parsed.content[2].plain(), "link");
        assert_eq!(
            parsed.content[2].delta(),
            vec![TextDeltaOp::Insert {
                insert: TextInsert::Text("link".into()),
                format: Some(TextAttributes::from([(
                    "link".into(),
                    Any::String("https://example.com/?a=1&copy=2&notin=3&b=4".into()),
                )])),
            }]
        );
    }

    #[test]
    fn html_table_paste_uses_text_character_references() {
        let parsed = Slice::from_html(concat!(
            "<table><tr><td>&#00000000065;</td><td>&#65 text</td>",
            "<td>&notin text</td><td>&#0000000000233;clair</td>",
            "<td>&copy2026</td></tr></table>",
        ))
        .expect("table slice");
        assert_eq!(parsed.content.len(), 1);
        let table = &parsed.content[0];
        assert_eq!(table.flavour, "affine:table");
        for (key, expected) in [
            ("row-0:col-0", "A"),
            ("row-0:col-1", "A text"),
            ("row-0:col-2", "¬in text"),
            ("row-0:col-3", "éclair"),
            ("row-0:col-4", "©2026"),
        ] {
            let cell = &table.props["cells"][key];
            assert_eq!(cell["text"]["delta"][0]["insert"], expected, "{key}");
        }
    }

    #[test]
    fn html_nested_lists_group_siblings_and_roundtrip_hierarchy() {
        let html = concat!(
            "<ol><li>First</li><li>Second",
            "<ul><li>Nested A</li><li>Nested B</li></ul>",
            "</li><li>Third</li></ol>"
        );
        let parsed = parse_html_blocks(html).expect("nested list slice");
        assert_eq!(parsed.content.len(), 3);
        let p_wrapped = "<ol><li><p>First</p><ul><li><p>Nested</p></li></ul></li></ol>";
        let parsed_p = parse_html_blocks(p_wrapped).expect("p-wrapped nested list");
        assert_eq!(parsed_p.content.len(), 1);
        assert_eq!(parsed_p.content[0].flavour, "affine:list");
        assert_eq!(parsed_p.content[0].plain(), "First");
        assert_eq!(parsed_p.content[0].children.len(), 1);
        assert_eq!(parsed_p.content[0].children[0].flavour, "affine:list");
        assert_eq!(parsed_p.content[0].children[0].plain(), "Nested");

        let compact = "<ol><li><p>Parent</p><ul><li><p>Child</p></li></ul></li></ol>";
        let formatted = "<ol>\n  <li>\n    <p>Parent</p>\n    <ul>\n      <li>\n        <p>Child</p>\n      </li>\n    </ul>\n  </li>\n</ol>";
        let parsed_compact = parse_html_blocks(compact).expect("compact nested list");
        let parsed_fmt = parse_html_blocks(formatted).expect("formatted nested list");
        assert_eq!(parsed_fmt.content.len(), parsed_compact.content.len());
        assert_eq!(parsed_fmt.content[0].flavour, "affine:list");
        assert_eq!(parsed_fmt.content[0].plain(), "Parent");
        assert_eq!(parsed_fmt.content[0].children.len(), 1);
        assert_eq!(parsed_fmt.content[0].children[0].flavour, "affine:list");
        assert_eq!(parsed_fmt.content[0].children[0].plain(), "Child");
        assert_eq!(parsed.content[0].plain(), "First");
        assert_eq!(parsed.content[1].plain(), "Second");
        assert_eq!(parsed.content[1].children.len(), 2);
        assert_eq!(parsed.content[1].children[0].plain(), "Nested A");
        assert_eq!(parsed.content[1].children[1].plain(), "Nested B");
        assert_eq!(parsed.content[2].plain(), "Third");

        let exported = blocks_html(&parsed.content);
        assert_eq!(
            exported,
            "<ol><li>First</li><li>Second<ul><li>Nested A</li><li>Nested B</li></ul></li><li>Third</li></ol>"
        );
    }

    #[test]
    fn html_exports_tables_todo_checkboxes_inline_embeds_and_parses_checked_strictly() {
        let table = super::super::table_slice_block(
            vec![
                vec![
                    vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text("Col A".into()),
                        format: None,
                    }],
                    vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text("Col B".into()),
                        format: None,
                    }],
                ],
                vec![
                    vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text("1 & 2".into()),
                        format: None,
                    }],
                    vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text("Done".into()),
                        format: None,
                    }],
                ],
            ],
            0,
        );
        let mut todo_done = SliceBlock::plain_block("Ship", 1);
        todo_done.flavour = "affine:list".into();
        todo_done.props.insert("type".into(), json!("todo"));
        todo_done.props.insert("checked".into(), json!(true));

        let mut todo_open = SliceBlock::plain_block("Verify", 2);
        todo_open.flavour = "affine:list".into();
        todo_open.props.insert("type".into(), json!("todo"));
        todo_open.props.insert("checked".into(), json!(false));

        let mut bullet = SliceBlock::plain_block("Note", 3);
        bullet.flavour = "affine:list".into();
        bullet.props.insert("type".into(), json!("bulleted"));

        let mut rich = SliceBlock::plain_block("", 4);
        rich.props.insert(
            "text".into(),
            text_value(&[
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(TextAttributes::from([(
                        "latex".into(),
                        Any::String("x^2".into()),
                    )])),
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(TextAttributes::from([(
                        "mention".into(),
                        Any::Object(Box::new(
                            [("member".to_string(), Any::String("alice".into()))]
                                .into_iter()
                                .collect(),
                        )),
                    )])),
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(TextAttributes::from([(
                        "reference".into(),
                        Any::Object(Box::new(
                            [
                                ("pageId".to_string(), Any::String("doc-42".into())),
                                ("title".to_string(), Any::String("Spec".into())),
                            ]
                            .into_iter()
                            .collect(),
                        )),
                    )])),
                },
            ]),
        );

        let html = blocks_html(&[table, todo_done, todo_open, bullet, rich]);
        assert!(html.contains("<table "), "missing table HTML: {html}");
        assert!(html.contains("Col A") && html.contains("1 &amp; 2"));
        assert!(
            html.contains(
                "<ul><li><input type=\"checkbox\" checked>Ship</li><li><input type=\"checkbox\">Verify</li></ul><ul><li>Note</li></ul>"
            ),
            "todo list must split from bulleted list and emit checkboxes: {html}"
        );
        assert!(html.contains("<span data-latex=\"x^2\">x^2</span>"));
        assert!(html.contains("<span data-mention-member=\"alice\">@alice</span>"));
        assert!(html.contains("<span data-reference-page-id=\"doc-42\">Spec</span>"));

        // Strict checkbox `checked` attribute parsing (#990).
        let parsed = parse_html_blocks(concat!(
            "<ul>",
            "<li><input type=\"checkbox\" class=\"unchecked\">Class</li>",
            "<li><input type=\"checkbox\" aria-checked=\"false\" data-checked=\"true\">Aria</li>",
            "<li><input type=\"checkbox\" checked=\"false\">FalseAttr</li>",
            "<li><input type=\"checkbox\" checked>BoolAttr</li>",
            "<li><input type=\"checkbox\" checked/>SelfClosing</li>",
            "<li><input type=\"checkbox\" checked=\"checked\">ValueAttr</li>",
            "<li><input type=\"checkbox\" checked=\"\">EmptyAttr</li>",
            "</ul>",
        ))
        .expect("parsed todos");
        let states: Vec<_> = parsed
            .content
            .iter()
            .map(|b| (b.plain(), b.props.get("checked").and_then(Value::as_bool)))
            .collect();
        assert_eq!(
            states,
            vec![
                ("Class".into(), Some(false)),
                ("Aria".into(), Some(false)),
                ("FalseAttr".into(), Some(false)),
                ("BoolAttr".into(), Some(true)),
                ("SelfClosing".into(), Some(true)),
                ("ValueAttr".into(), Some(true)),
                ("EmptyAttr".into(), Some(true)),
            ]
        );
    }

    #[test]
    fn html_roundtrips_code_language_latex_callout_bookmark_and_rich_table_cells() {
        let mut code = SliceBlock::plain_block("fn main() {}", 0);
        code.flavour = "affine:code".into();
        code.props.insert("language".into(), json!("rust"));

        let mut latex = SliceBlock {
            kind: "block".into(),
            id: "1".into(),
            flavour: "affine:latex".into(),
            version: Some(1),
            props: BTreeMap::new(),
            children: Vec::new(),
        };
        latex.props.insert("latex".into(), json!("a^2 + b^2 = c^2"));

        let callout = super::super::callout_slice_block(
            "🔥",
            "orange",
            &[],
            vec![SliceBlock::plain_block("Callout child", 2)],
            3,
        );

        let mut bookmark = SliceBlock {
            kind: "block".into(),
            id: "4".into(),
            flavour: "affine:bookmark".into(),
            version: Some(1),
            props: BTreeMap::new(),
            children: Vec::new(),
        };
        bookmark
            .props
            .insert("url".into(), json!("https://example.com/docs"));
        bookmark.props.insert("title".into(), json!("Example Docs"));

        let table = super::super::table_slice_block(
            vec![vec![vec![
                TextDeltaOp::Insert {
                    insert: TextInsert::Text("Bold ".into()),
                    format: Some(TextAttributes::from([("bold".into(), Any::True)])),
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text("link".into()),
                    format: Some(TextAttributes::from([(
                        "link".into(),
                        Any::String("https://example.com".into()),
                    )])),
                },
            ]]],
            5,
        );

        let html = blocks_html(&[code, latex, callout, bookmark, table]);
        assert!(
            html.contains("<pre><code class=\"language-rust\">fn main() {}</code></pre>"),
            "{html}"
        );
        assert!(
            html.contains("<div data-latex=\"a^2 + b^2 = c^2\">a^2 + b^2 = c^2</div>"),
            "{html}"
        );
        assert!(html.contains("<aside data-callout-icon=\"🔥\" data-callout-background=\"orange\"><p>Callout child</p></aside>"), "{html}");
        assert!(
            html.contains("<p><a href=\"https://example.com/docs\">Example Docs</a></p>"),
            "{html}"
        );
        assert!(
            html.contains("<strong>Bold </strong><a href=\"https://example.com\">link</a>"),
            "{html}"
        );

        let reparsed = parse_html_blocks(&html).expect("roundtripped slice");
        assert_eq!(
            reparsed.content.len(),
            5,
            "no stray blocks from latex/callout: {reparsed:?}"
        );
        assert_eq!(reparsed.content[0].flavour, "affine:code");
        assert_eq!(reparsed.content[0].props["language"], json!("rust"));
        assert_eq!(reparsed.content[1].flavour, "affine:latex");
        assert_eq!(reparsed.content[1].props["latex"], json!("a^2 + b^2 = c^2"));
        assert_eq!(reparsed.content[2].flavour, "affine:callout");
        assert_eq!(reparsed.content[2].children.len(), 1);
        assert_eq!(reparsed.content[2].children[0].plain(), "Callout child");
        assert_eq!(reparsed.content[3].flavour, "affine:paragraph");
        assert_eq!(reparsed.content[3].plain(), "Example Docs");
        assert_eq!(reparsed.content[4].flavour, "affine:table");
        let cell_delta = &reparsed.content[4].props["cells"]["row-0:col-0"]["text"]["delta"];
        assert_eq!(cell_delta[0]["insert"], "Bold ");
        assert_eq!(cell_delta[0]["attributes"]["bold"], true);
        assert_eq!(cell_delta[1]["insert"], "link");
        assert_eq!(cell_delta[1]["attributes"]["link"], "https://example.com");

        // Nested <div> inside <div data-latex="..."> must not leak trailing text as orphan blocks.
        let nested_latex = parse_html_blocks(
            r#"<div data-latex="x^2"><div>inner</div>trailing</div><p>After</p>"#,
        )
        .expect("nested latex slice");
        assert_eq!(nested_latex.content.len(), 2, "{nested_latex:?}");
        assert_eq!(nested_latex.content[0].flavour, "affine:latex");
        assert_eq!(nested_latex.content[0].props["latex"], json!("x^2"));
        assert_eq!(nested_latex.content[1].plain(), "After");

        // Callout with list, nested list, unclosed <li>, self-closing <aside/>, and unique IDs.
        let callout_cases = parse_html_blocks(concat!(
            r#"<aside data-callout-icon="💡"><ul><li>item<ul><li>nested</li></ul></li></ul><p>After</p></aside>"#,
            r#"<aside data-callout-icon="🔥"><ul><li>unclosed</aside>"#,
            r#"<aside data-callout-icon="⚡" /><p>Sibling</p>"#,
        ))
        .expect("callout cases");
        assert_eq!(callout_cases.content.len(), 4, "{callout_cases:?}");
        assert_eq!(callout_cases.content[0].flavour, "affine:callout");
        assert_eq!(callout_cases.content[0].children.len(), 2);
        assert_eq!(callout_cases.content[0].children[0].plain(), "item");
        assert_eq!(
            callout_cases.content[0].children[0].children[0].plain(),
            "nested"
        );
        assert_eq!(callout_cases.content[0].children[1].plain(), "After");
        assert_eq!(callout_cases.content[1].flavour, "affine:callout");
        assert_eq!(callout_cases.content[1].children.len(), 1);
        assert_eq!(callout_cases.content[1].children[0].plain(), "unclosed");
        assert_eq!(callout_cases.content[2].flavour, "affine:callout");
        assert!(callout_cases.content[2].children.is_empty());
        assert_eq!(callout_cases.content[3].plain(), "Sibling");

        fn collect_ids(blocks: &[SliceBlock], out: &mut Vec<String>) {
            for block in blocks {
                out.push(block.id.clone());
                collect_ids(&block.children, out);
            }
        }
        let mut ids = Vec::new();
        collect_ids(&callout_cases.content, &mut ids);
        let unique: std::collections::BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), ids.len(), "duplicate HTML block IDs: {ids:?}");
    }
}
