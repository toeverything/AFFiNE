mod lz_string;

use std::{borrow::Cow, collections::BTreeMap, fmt::Write};

pub use lz_string::{decode_html_snapshot, encode_html_snapshot};
use serde_json::json;
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::{
    BlockSpec, ListType, ParagraphType, Slice, SliceBlock, escape,
    html_entities::{decode_html_entities, decode_html_entities_attr},
    sanitize::{sanitize_url, split_html_tag, strip_dangerous_html},
    table_html::TableBlock,
    text_value,
};

fn inline_delta_html(block: &SliceBlock) -> String {
    let mut inner = String::new();
    for op in block.delta() {
        let TextDeltaOp::Insert {
            insert: TextInsert::Text(s),
            format,
        } = op
        else {
            continue;
        };
        let mut s = escape(&s);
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

fn list_container_tag(block: &SliceBlock) -> Option<&'static str> {
    match block.spec() {
        BlockSpec::List { list_type, .. } => Some(if list_type == ListType::Numbered {
            "ol"
        } else {
            "ul"
        }),
        _ => None,
    }
}

/// Serialize a tree of `SliceBlock`s into HTML, grouping consecutive sibling list items
/// of the same type into one `<ul>`/`<ol>` and nesting child lists inside their parent `<li>`.
pub(super) fn blocks_html(blocks: &[SliceBlock]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < blocks.len() {
        if let Some(tag) = list_container_tag(&blocks[i]) {
            let _ = write!(out, "<{tag}>");
            while i < blocks.len() && list_container_tag(&blocks[i]) == Some(tag) {
                let inner = inline_delta_html(&blocks[i]);
                let children = blocks_html(&blocks[i].children);
                let _ = write!(out, "<li>{inner}{children}</li>");
                i += 1;
            }
            let _ = write!(out, "</{tag}>");
            continue;
        }
        let block = &blocks[i];
        let inner = inline_delta_html(block);
        let rendered = match block.spec() {
            BlockSpec::Code { .. } => format!("<pre><code>{inner}</code></pre>"),
            BlockSpec::Divider => "<hr>".into(),
            BlockSpec::Paragraph { paragraph_type, .. } => {
                let tag = match paragraph_type {
                    ParagraphType::Text => "p",
                    ParagraphType::Quote => "blockquote",
                    h => h.as_str(),
                };
                format!("<{tag}>{inner}</{tag}>")
            }
            _ => inner,
        };
        out.push_str(&rendered);
        if !block.children.is_empty() {
            out.push_str(&blocks_html(&block.children));
        }
        i += 1;
    }
    out
}

fn attr<'a>(mut attrs: &'a str, key: &str) -> Option<Cow<'a, str>> {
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
    let mut table = TableBlock::default();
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
            if raw.trim().is_empty()
                && (current.is_none()
                    || (li_has_p
                        && !in_li_p
                        && current.as_ref().is_some_and(|b| b.flavour == "affine:list")))
            {
                continue;
            }
            current.get_or_insert_with(|| SliceBlock::plain_block("", blocks.len()));
            delta.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(decode_html_entities(raw).into_owned()),
                format: (!marks.is_empty())
                    .then(|| marks.iter().cloned().collect::<TextAttributes>()),
            });
            continue;
        };
        html = rest;
        let close = head.starts_with('/');
        let head = head.trim_start_matches('/').trim().trim_end_matches('/');
        let (tag, attrs) = head.split_once(char::is_whitespace).unwrap_or((head, ""));
        let tag = tag.to_ascii_lowercase();
        if tag == "table" {
            flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
            if let Some(block) = table.boundary(close, blocks.len()) {
                push_finished(block, &mut li_stack, &mut blocks);
            }
            continue;
        }
        if table.read_tag(&tag, close) {
            continue;
        }
        match tag.as_str() {
            "input" if !close => {
                if let Some(cur) = current.as_mut()
                    && cur.flavour == "affine:list"
                    && attr(attrs, "type").is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
                {
                    cur.props.insert("type".into(), json!("todo"));
                    let checked = attrs.to_ascii_lowercase().contains("checked");
                    cur.props.insert("checked".into(), json!(checked));
                }
            }
            "li" => {
                li_has_p = false;
                in_li_p = false;
                if close {
                    if current.is_some() {
                        flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                    } else if let Some(done_li) = li_stack.pop() {
                        push_finished(done_li, &mut li_stack, &mut blocks);
                    }
                    continue;
                }
                if current.is_some() {
                    if lists.len() > li_stack.len() + 1 {
                        li_stack.extend(finalize_current(&mut current, &mut delta));
                    } else {
                        flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                    }
                }
                let mut b = SliceBlock::plain_block("", blocks.len());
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
                        id: blocks.len().to_string(),
                        flavour: "affine:latex".into(),
                        version: Some(1),
                        props: BTreeMap::new(),
                        children: Vec::new(),
                    };
                    b.props.insert("latex".into(), json!(latex));
                    push_finished(b, &mut li_stack, &mut blocks);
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
                let mut b = SliceBlock::plain_block("", blocks.len());
                match tag.as_str() {
                    "pre" => {
                        b.flavour = "affine:code".into();
                        pre = true;
                    }
                    "hr" => b.flavour = "affine:divider".into(),
                    "aside" => {
                        b = super::callout_slice_block("💡", "grey", &[], Vec::new(), blocks.len())
                    }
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
                    while li_stack.len() > lists.len() {
                        if let Some(done_li) = li_stack.pop() {
                            push_finished(done_li, &mut li_stack, &mut blocks);
                        }
                    }
                } else {
                    lists.push(tag == "ol");
                }
            }
            "br" => {
                current.get_or_insert_with(|| SliceBlock::plain_block("", blocks.len()));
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
}
