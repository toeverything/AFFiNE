//! The BlockSuite snapshot body of a comment or a reply: build one from plain text, read its
//! text and quote, and replace the text of a plain body without loss.

use serde_json::{Value, json};

use super::CommentDocMode;

pub fn comment_quote(content: &Value) -> Option<&str> {
    content
        .get("preview")
        .and_then(Value::as_str)
        .filter(|quote| !quote.is_empty())
}

pub fn comment_text(content: &Value) -> String {
    fn read(block: &Value, lines: &mut Vec<String>) {
        if let Some(delta) = block.pointer("/props/text/delta").and_then(Value::as_array) {
            lines.push(
                delta
                    .iter()
                    .filter_map(|op| op.get("insert")?.as_str())
                    .collect(),
            );
        }
        if let Some(children) = block.get("children").and_then(Value::as_array) {
            for child in children {
                read(child, lines);
            }
        }
    }
    let mut lines = Vec::new();
    if let Some(blocks) = content.pointer("/snapshot/blocks") {
        read(blocks, &mut lines);
    }
    lines.join("\n")
}

/// Extract deduplicated user IDs mentioned in a comment or reply body, in first-seen order.
///
/// Mirrors JS `findMentions` (`packages/frontend/core/src/modules/comment/entities/utils.ts`):
/// recursively walks `content.snapshot.blocks` and collects `op.attributes.mention.member`
/// from blocks with `props.type == "text"`.
pub fn comment_mentions(content: &Value) -> Vec<String> {
    fn visit<'a>(block: &'a Value, out: &mut Vec<&'a str>) {
        if block.pointer("/props/type").and_then(Value::as_str) == Some("text")
            && let Some(delta) = block.pointer("/props/text/delta").and_then(Value::as_array)
        {
            for op in delta {
                if let Some(member) = op
                    .pointer("/attributes/mention/member")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    && !out.contains(&member)
                {
                    out.push(member);
                }
            }
        }
        if let Some(children) = block.get("children").and_then(Value::as_array) {
            for child in children {
                visit(child, out);
            }
        }
    }
    let mut found = Vec::new();
    if let Some(blocks) = content.pointer("/snapshot/blocks") {
        visit(blocks, &mut found);
    }
    found.into_iter().map(str::to_owned).collect()
}

/// Zero-allocation check for whether a comment or reply body mentions `user_id`.
pub fn comment_mentions_user(content: &Value, user_id: &str) -> bool {
    fn visit(block: &Value, user_id: &str) -> bool {
        if block.pointer("/props/type").and_then(Value::as_str) == Some("text")
            && let Some(delta) = block.pointer("/props/text/delta").and_then(Value::as_array)
            && delta.iter().any(|op| {
                op.pointer("/attributes/mention/member")
                    .and_then(Value::as_str)
                    == Some(user_id)
            })
        {
            return true;
        }
        block
            .get("children")
            .and_then(Value::as_array)
            .is_some_and(|children| children.iter().any(|child| visit(child, user_id)))
    }
    !user_id.is_empty()
        && content
            .pointer("/snapshot/blocks")
            .is_some_and(|blocks| visit(blocks, user_id))
}

/// Find the delta of a body that a plain text edit can replace without loss: exactly one
/// `affine:paragraph` of type `text` with no children and unformatted text, inside only
/// `affine:page` and `affine:note` blocks. Other bodies keep links, marks, lists, embeds, and
/// further blocks that a plain text editor cannot show.
fn plain_delta_pointer(content: &Value) -> Option<String> {
    fn visit(block: &Value, path: &str, found: &mut Option<String>) -> Option<()> {
        let children = block.get("children")?.as_array()?;
        match block.get("flavour")?.as_str()? {
            "affine:page" | "affine:note" => {}
            "affine:paragraph"
                if found.is_none()
                    && children.is_empty()
                    && block.pointer("/props/type").and_then(Value::as_str) == Some("text") =>
            {
                let plain = block
                    .pointer("/props/text/delta")?
                    .as_array()?
                    .iter()
                    .all(|op| {
                        op.as_object().is_some_and(|op| {
                            op.len() == 1 && op.get("insert").is_some_and(Value::is_string)
                        })
                    });
                if !plain {
                    return None;
                }
                *found = Some(format!("{path}/props/text/delta"));
            }
            _ => return None,
        }
        for (index, child) in children.iter().enumerate() {
            visit(child, &format!("{path}/children/{index}"), found)?;
        }
        Some(())
    }
    let mut found = None;
    visit(
        content.pointer("/snapshot/blocks")?,
        "/snapshot/blocks",
        &mut found,
    )?;
    found
}

/// The text of a body that a plain text edit can replace without loss.
pub fn comment_plain_text(content: &Value) -> Option<String> {
    let delta = content
        .pointer(&plain_delta_pointer(content)?)?
        .as_array()?;
    Some(
        delta
            .iter()
            .filter_map(|op| op.get("insert")?.as_str())
            .collect(),
    )
}

/// Replace the text of a plain body. Keeps the block IDs and every other field.
pub fn with_comment_plain_text(content: &Value, text: &str) -> Option<Value> {
    let pointer = plain_delta_pointer(content)?;
    let mut edited = content.clone();
    *edited.pointer_mut(&pointer)? = json!([{ "insert": text }]);
    Some(edited)
}

pub fn comment_body(text: &str, preview: Option<&str>, mode: CommentDocMode) -> Value {
    let delta = |text| {
        json!({ "$blocksuite:internal:text$": true, "delta": [
        { "insert": text }
    ] })
    };
    let mut content = json!({
        "mode": match mode { CommentDocMode::Page => "page", CommentDocMode::Edgeless => "edgeless" },
        "snapshot": {
            "type": "page",
            "meta": { "id": "comment", "title": "", "createDate": 0, "tags": [] },
            "blocks": {
                "type": "block", "id": "root", "flavour": "affine:page", "version": 2,
                "props": { "title": delta("") },
                "children": [{
                    "type": "block", "id": "note", "flavour": "affine:note", "version": 1,
                    "props": { "displayMode": "both" },
                    "children": [{
                        "type": "block", "id": "text", "flavour": "affine:paragraph", "version": 1,
                        "props": { "type": "text", "text": delta(text) },
                        "children": []
                    }]
                }]
            }
        }
    });
    if let Some(preview) = preview {
        content["preview"] = json!(preview);
    }
    content
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_single_paragraph_bodies_take_a_lossless_text_edit() {
        let plain = comment_body("Ship it", Some("quote"), CommentDocMode::Page);
        let paragraph = "/snapshot/blocks/children/0/children/0";
        let with = |pointer: &str, value: Value| {
            let mut content = plain.clone();
            if let Some(slot) = content.pointer_mut(pointer) {
                *slot = value;
            }
            content
        };
        let delta = format!("{paragraph}/props/text/delta");
        let checklist = json!({
            "type": "block", "id": "checklist", "flavour": "affine:list", "version": 1,
            "props": { "type": "todo", "checked": true, "text": {
                "$blocksuite:internal:text$": true, "delta": [{ "insert": "Reviewed" }] } },
            "children": []
        });
        let cases = [
            (
                "link and bold",
                with(
                    &delta,
                    json!([{ "insert": "Links: " }, { "insert": "guide",
                        "attributes": { "bold": true, "link": "https://example.org" } }]),
                ),
            ),
            (
                "second block",
                with(
                    "/snapshot/blocks/children/0/children",
                    json!([plain.pointer(paragraph), checklist]),
                ),
            ),
            (
                "heading",
                with(&format!("{paragraph}/props/type"), json!("h1")),
            ),
            (
                "embed",
                with(&delta, json!([{ "insert": { "latex": "x" } }])),
            ),
            (
                "unknown block",
                with(
                    "/snapshot/blocks/children/0/flavour",
                    json!("affine:surface"),
                ),
            ),
            ("no snapshot", json!({ "preview": "quote" })),
        ];
        for (label, content) in cases {
            assert_eq!(comment_plain_text(&content), None, "{label}");
            assert_eq!(with_comment_plain_text(&content, "edited"), None, "{label}");
        }

        assert_eq!(comment_plain_text(&plain).as_deref(), Some("Ship it"));
        let edited = with_comment_plain_text(&plain, "Ship it today").expect("plain body");
        assert_eq!(
            comment_plain_text(&edited).as_deref(),
            Some("Ship it today")
        );
        assert_eq!(edited, with(&delta, json!([{ "insert": "Ship it today" }])));
    }

    #[test]
    fn comment_mentions_extracts_deduplicated_members_across_nested_text_blocks() {
        let content = json!({
            "mode": "page",
            "snapshot": {
                "type": "page",
                "blocks": {
                    "type": "block",
                    "id": "root",
                    "flavour": "affine:page",
                    "props": { "title": { "delta": [] } },
                    "children": [{
                        "type": "block",
                        "id": "note",
                        "flavour": "affine:note",
                        "props": { "displayMode": "both" },
                        "children": [
                            {
                                "type": "block",
                                "id": "p1",
                                "flavour": "affine:paragraph",
                                "props": {
                                    "type": "text",
                                    "text": {
                                        "delta": [
                                            { "insert": "Hi " },
                                            { "insert": " ", "attributes": { "mention": { "member": "u-alice" } } },
                                            { "insert": " and " },
                                            { "insert": " ", "attributes": { "mention": { "member": "u-bob" } } },
                                            { "insert": " again " },
                                            { "insert": " ", "attributes": { "mention": { "member": "u-alice" } } },
                                            { "insert": " empty " },
                                            { "insert": " ", "attributes": { "mention": { "member": "" } } }
                                        ]
                                    }
                                },
                                "children": [{
                                    "type": "block",
                                    "id": "p2",
                                    "flavour": "affine:paragraph",
                                    "props": {
                                        "type": "text",
                                        "text": {
                                            "delta": [
                                                { "insert": " ", "attributes": { "mention": { "member": "u-carol" } } }
                                            ]
                                        }
                                    },
                                    "children": []
                                }]
                            },
                            {
                                "type": "block",
                                "id": "h1",
                                "flavour": "affine:paragraph",
                                "props": {
                                    "type": "h1",
                                    "text": {
                                        "delta": [
                                            { "insert": " ", "attributes": { "mention": { "member": "u-ignored-heading" } } }
                                        ]
                                    }
                                },
                                "children": []
                            }
                        ]
                    }]
                }
            }
        });

        assert_eq!(
            comment_mentions(&content),
            vec!["u-alice", "u-bob", "u-carol"]
        );
        assert!(comment_mentions_user(&content, "u-alice"));
        assert!(comment_mentions_user(&content, "u-bob"));
        assert!(comment_mentions_user(&content, "u-carol"));
        assert!(!comment_mentions_user(&content, "u-ignored-heading"));
        assert!(!comment_mentions_user(&content, "u-al"));
        assert!(!comment_mentions_user(&content, ""));

        for missing in [
            Value::Null,
            json!({}),
            json!({ "preview": "only quote" }),
            comment_body("Plain text without mentions", None, CommentDocMode::Page),
        ] {
            assert!(comment_mentions(&missing).is_empty());
            assert!(!comment_mentions_user(&missing, "u-alice"));
        }
    }
}
