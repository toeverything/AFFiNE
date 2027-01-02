use std::ops::Range;

use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use crate::read::{BlockContent, BlockNode};

/// The inline comment attribute recognized by the BlockSuite Web editor.
pub fn inline_comment_key(id: &str) -> String {
    format!("comment-{id}")
}

/// Read open and resolved anchors without changing the text delta.
pub fn inline_comments(attrs: &TextAttributes) -> impl Iterator<Item = (&str, bool)> {
    attrs.iter().filter_map(|(key, value)| {
        let id = key.strip_prefix("comment-").filter(|id| !id.is_empty())?;
        match value {
            Any::True => Some((id, true)),
            Any::False => Some((id, false)),
            _ => None,
        }
    })
}

fn insert_utf16_len(insert: &TextInsert) -> u64 {
    match insert {
        TextInsert::Text(text) => text.encode_utf16().count() as u64,
        TextInsert::Embed(embed) => embed.len() as u64,
    }
}

/// Extract the visible text inside physical `Y.Text` UTF-16 `range` from `delta`.
/// `TextInsert::Embed` items advance the physical offset without contributing
/// characters, so the quote aligns with `Y.Text` comment marks.
pub fn comment_quote(delta: &[TextDeltaOp], range: Range<u64>) -> String {
    if range.start >= range.end {
        return String::new();
    }
    let mut quote = String::new();
    let mut offset = 0u64;
    for operation in delta {
        let TextDeltaOp::Insert { insert, .. } = operation else {
            continue;
        };
        let length = insert_utf16_len(insert);
        let end = offset + length;
        if let TextInsert::Text(text) = insert
            && end > range.start
            && offset < range.end
        {
            let slice_start = range.start.saturating_sub(offset) as usize;
            let slice_end = (range.end.min(end) - offset) as usize;
            append_utf16_slice(&mut quote, text, slice_start..slice_end);
        }
        offset = end;
        if offset >= range.end {
            break;
        }
    }
    quote
}

fn append_utf16_slice(out: &mut String, text: &str, range: Range<usize>) {
    if range.start >= range.end {
        return;
    }
    let mut pos = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        let next = pos + len;
        if next <= range.start {
            pos = next;
            continue;
        }
        if pos >= range.end {
            break;
        }
        if pos >= range.start && next <= range.end {
            out.push(ch);
        } else {
            out.push('\u{FFFD}');
        }
        pos = next;
    }
}

/// Collect `(block_id, utf16_offset, utf16_length)` spans in `block` and its descendants
/// where inline attribute `key` exists, is not `Any::Null`, and differs from `value`.
pub fn comment_spans(block: &BlockNode, key: &str, value: &Any) -> Vec<(String, u64, u64)> {
    let mut spans = Vec::new();
    collect_comment_spans(block, key, value, &mut spans);
    spans
}

fn collect_comment_spans(
    block: &BlockNode,
    key: &str,
    value: &Any,
    spans: &mut Vec<(String, u64, u64)>,
) {
    if let BlockContent::Paragraph { text, .. }
    | BlockContent::List { text, .. }
    | BlockContent::Callout { text, .. } = &block.content
    {
        let mut offset = 0;
        for operation in &text.delta {
            if let TextDeltaOp::Insert { insert, format } = operation {
                let length = insert_utf16_len(insert);
                if let Some(old) = format.as_ref().and_then(|format| format.get(key))
                    && *old != Any::Null
                    && old != value
                {
                    spans.push((block.id.clone(), offset, length));
                }
                offset += length;
            }
        }
    }
    for child in &block.children {
        collect_comment_spans(child, key, value, spans);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::{
        read::RichText,
        schema::{ListType, ParagraphType},
    };

    use super::*;

    #[test]
    fn inline_comments_read_web_anchors_with_resolution() {
        let web_key = inline_comment_key("open");
        assert_eq!(web_key, "comment-open");
        let attrs = TextAttributes::from([
            (web_key, Any::True),
            ("comment-resolved".into(), Any::False),
            ("comment-".into(), Any::True),
            ("comment-invalid".into(), Any::Null),
            ("bold".into(), Any::True),
        ]);
        let mut anchors: Vec<_> = inline_comments(&attrs).collect();
        anchors.sort_unstable();
        assert_eq!(anchors, [("open", true), ("resolved", false)]);
    }

    #[test]
    fn comment_spans_skips_null_and_matching_values_across_children() {
        let key = inline_comment_key("t1");
        let node = BlockNode {
            id: "root-para".into(),
            flavour: "affine:paragraph".into(),
            version: Some(1),
            props: BTreeMap::new(),
            content: BlockContent::Paragraph {
                kind: ParagraphType::Text,
                collapsed: false,
                text_align: None,
                text: RichText {
                    plain: String::new(),
                    delta: vec![
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text("a".into()),
                            format: Some(TextAttributes::from([
                                (key.clone(), Any::Null),
                                ("bold".into(), Any::True),
                            ])),
                        },
                        TextDeltaOp::Insert {
                            insert: TextInsert::Embed(vec![Any::Object(Default::default())]),
                            format: Some(TextAttributes::from([(key.clone(), Any::False)])),
                        },
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text("😀".into()),
                            format: Some(TextAttributes::from([(key.clone(), Any::True)])),
                        },
                    ],
                },
            },
            children: vec![BlockNode {
                id: "child-list".into(),
                flavour: "affine:list".into(),
                version: Some(1),
                props: BTreeMap::new(),
                content: BlockContent::List {
                    kind: ListType::Bulleted,
                    checked: false,
                    collapsed: false,
                    order: None,
                    numbered_index: None,
                    text_align: None,
                    text: RichText {
                        plain: "item".into(),
                        delta: vec![TextDeltaOp::Insert {
                            insert: TextInsert::Text("item".into()),
                            format: Some(TextAttributes::from([(key.clone(), Any::True)])),
                        }],
                    },
                },
                children: Vec::new(),
            }],
        };

        let cases = [
            (
                Any::False,
                vec![
                    ("root-para".to_string(), 2_u64, 2_u64),
                    ("child-list".to_string(), 0, 4),
                ],
            ),
            (Any::True, vec![("root-para".to_string(), 1_u64, 1_u64)]),
            (
                Any::Null,
                vec![
                    ("root-para".to_string(), 1_u64, 1_u64),
                    ("root-para".to_string(), 2, 2),
                    ("child-list".to_string(), 0, 4),
                ],
            ),
        ];

        for (target, expected) in cases {
            assert_eq!(
                comment_spans(&node, &key, &target),
                expected,
                "target={target:?}"
            );
        }
    }

    #[test]
    fn comment_quote_aligns_utf16_ranges_across_embeds_references_and_surrogates() {
        let reference = Any::Object(Box::new(
            [
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String("doc-target".into())),
                ("title".into(), Any::String("Architecture Spec".into())),
            ]
            .into_iter()
            .collect(),
        ));
        let cases: [(&str, Vec<TextDeltaOp>, Range<u64>, &str); 9] = [
            (
                "leading_embed_tail_slice",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Embed(vec![Any::True]),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("alpha beta".into()),
                        format: None,
                    },
                ],
                6..10,
                " bet",
            ),
            (
                "leading_embed_spanning_embed",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Embed(vec![Any::True]),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("alpha beta".into()),
                        format: None,
                    },
                ],
                0..6,
                "alpha",
            ),
            (
                "embed_only_slice",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Embed(vec![Any::True]),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("alpha".into()),
                        format: None,
                    },
                ],
                0..1,
                "",
            ),
            (
                "multi_item_embed",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Embed(vec![Any::True, Any::True]),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("alpha beta".into()),
                        format: None,
                    },
                ],
                7..11,
                " bet",
            ),
            (
                "leading_reference",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(TextAttributes::from([("reference".into(), reference)])),
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("alpha beta".into()),
                        format: None,
                    },
                ],
                6..10,
                " bet",
            ),
            (
                "surrogate_after_embed",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Embed(vec![Any::True]),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("a😀b".into()),
                        format: None,
                    },
                ],
                2..4,
                "😀",
            ),
            (
                "split_surrogate_lead",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Embed(vec![Any::True]),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("a😀b".into()),
                        format: None,
                    },
                ],
                2..3,
                "\u{FFFD}",
            ),
            (
                "split_surrogate_trail",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Embed(vec![Any::True]),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("a😀b".into()),
                        format: None,
                    },
                ],
                3..5,
                "\u{FFFD}b",
            ),
            (
                "multi_run_across_boundary",
                vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Embed(vec![Any::True]),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("alpha ".into()),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("beta".into()),
                        format: None,
                    },
                ],
                6..10,
                " bet",
            ),
        ];

        for (name, delta, range, expected) in cases {
            assert_eq!(comment_quote(&delta, range), expected, "case={name}");
        }
    }

    #[test]
    fn comment_spans_collects_callout_text_spans() {
        let key = inline_comment_key("c-callout");
        let callout = BlockNode {
            id: "callout-1".into(),
            flavour: "affine:callout".into(),
            version: Some(1),
            props: BTreeMap::new(),
            content: BlockContent::Callout {
                icon: "💡".into(),
                background_color: None,
                text: RichText {
                    plain: "Note".into(),
                    delta: vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text("Note".into()),
                        format: Some(TextAttributes::from([(key.clone(), Any::True)])),
                    }],
                },
            },
            children: Vec::new(),
        };
        assert_eq!(
            comment_spans(&callout, &key, &Any::False),
            vec![("callout-1".into(), 0, 4)]
        );
    }
}
