//! Pure read-only extraction of outbound document references from a [`DocSnapshot`].
//!
//! Matches Web `reader.ts`: covers inline `@` mentions (`attributes.reference.pageId`,
//! including both `"LinkedPage"` and `"Subpage"`), `affine:embed-linked-doc`,
//! `affine:embed-synced-doc`, and rich-text references in tables and databases
//! while stripping self-references, empty IDs, and in-page `affine:surface-ref` blocks.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use y_octo::{Any, TextDeltaOp};

use crate::read::{BlockContent, BlockNode, PageSnapshot, RichText};

/// Read-only document snapshot alias accepted by [`extract_outbound_doc_refs`].
pub type DocSnapshot = PageSnapshot;

/// Edge keys already emitted, borrowed from the snapshot.
type Seen<'a> = HashSet<(&'a str, &'a str, OutboundRefKind)>;

/// Structural source of an outbound document reference edge.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutboundRefKind {
    InlineMention,
    EmbedLinkedDoc,
    EmbedSyncedDoc,
    DatabaseCell,
}

/// One deduplicated outbound link from a block inside `source_doc_id` to `target_doc_id`.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocRefEdge {
    pub source_doc_id: String,
    pub target_doc_id: String,
    pub source_block_id: String,
    pub kind: OutboundRefKind,
}

/// Extract all outbound document references from `snapshot` without mutating any CRDT state.
///
/// Self-references (`target_doc_id == source_doc_id`), empty `pageId` values, and
/// `affine:surface-ref` blocks are excluded. Duplicate `(source_block_id, target_doc_id, kind)`
/// edges are removed while preserving first-seen document traversal order.
pub fn extract_outbound_doc_refs<'a>(snapshot: &'a DocSnapshot) -> Vec<DocRefEdge> {
    let source_doc_id = snapshot.doc_id.as_str();
    let mut edges = Vec::new();
    let mut seen: Seen<'a> = HashSet::new();

    for root in snapshot.root.iter().chain(snapshot.detached.iter()) {
        for node in root.walk() {
            extract_block_refs(source_doc_id, node, &mut edges, &mut seen);
        }
    }

    edges
}

fn push_edge<'a>(
    source_doc_id: &str,
    source_block_id: &'a str,
    target_doc_id: &'a str,
    kind: OutboundRefKind,
    edges: &mut Vec<DocRefEdge>,
    seen: &mut Seen<'a>,
) {
    let target = target_doc_id
        .trim()
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if target.is_empty() || target == source_doc_id {
        return;
    }
    if seen.insert((source_block_id, target, kind)) {
        edges.push(DocRefEdge {
            source_doc_id: source_doc_id.to_string(),
            target_doc_id: target.to_string(),
            source_block_id: source_block_id.to_string(),
            kind,
        });
    }
}

fn extract_block_refs<'a>(
    source_doc_id: &str,
    node: &'a BlockNode,
    edges: &mut Vec<DocRefEdge>,
    seen: &mut Seen<'a>,
) {
    match node.flavour.as_str() {
        // In-page canvas element reference, never an inter-document link.
        "affine:surface-ref" => {}
        "affine:embed-linked-doc" => {
            if let Some(page_id) = node.props.get("prop:pageId").and_then(JsonValue::as_str) {
                push_edge(
                    source_doc_id,
                    &node.id,
                    page_id,
                    OutboundRefKind::EmbedLinkedDoc,
                    edges,
                    seen,
                );
            }
        }
        "affine:embed-synced-doc" => {
            if let Some(page_id) = node.props.get("prop:pageId").and_then(JsonValue::as_str) {
                push_edge(
                    source_doc_id,
                    &node.id,
                    page_id,
                    OutboundRefKind::EmbedSyncedDoc,
                    edges,
                    seen,
                );
            }
        }
        "affine:table" => {
            if let BlockContent::Table(table) = &node.content {
                for cell in table.cells.values() {
                    extract_rich_text_refs(
                        source_doc_id,
                        &node.id,
                        &cell.text,
                        OutboundRefKind::InlineMention,
                        edges,
                        seen,
                    );
                }
            }
        }
        "affine:database" => {
            if let Some(title_val) = node.props.get("prop:title") {
                extract_json_text_refs(
                    source_doc_id,
                    &node.id,
                    title_val,
                    OutboundRefKind::InlineMention,
                    edges,
                    seen,
                );
            }
            if let Some(cells_val) = node.props.get("prop:cells") {
                extract_database_cells_refs(source_doc_id, &node.id, cells_val, edges, seen);
            }
        }
        _ => {
            let mut scanned_typed_text = false;
            match &node.content {
                BlockContent::Page { title } | BlockContent::Frame { title, .. } => {
                    extract_rich_text_refs(
                        source_doc_id,
                        &node.id,
                        title,
                        OutboundRefKind::InlineMention,
                        edges,
                        seen,
                    );
                    scanned_typed_text = true;
                }
                BlockContent::Paragraph { text, .. }
                | BlockContent::List { text, .. }
                | BlockContent::Callout { text, .. } => {
                    extract_rich_text_refs(
                        source_doc_id,
                        &node.id,
                        text,
                        OutboundRefKind::InlineMention,
                        edges,
                        seen,
                    );
                    scanned_typed_text = true;
                }
                _ => {}
            }

            if !scanned_typed_text {
                for key in ["prop:text", "prop:title", "prop:caption"] {
                    if let Some(val) = node.props.get(key) {
                        extract_json_text_refs(
                            source_doc_id,
                            &node.id,
                            val,
                            OutboundRefKind::InlineMention,
                            edges,
                            seen,
                        );
                    }
                }
            }
        }
    }
}

fn extract_rich_text_refs<'a>(
    source_doc_id: &str,
    source_block_id: &'a str,
    rich: &'a RichText,
    kind: OutboundRefKind,
    edges: &mut Vec<DocRefEdge>,
    seen: &mut Seen<'a>,
) {
    for op in &rich.delta {
        let TextDeltaOp::Insert {
            format: Some(attrs),
            ..
        } = op
        else {
            continue;
        };
        let Some(Any::Object(reference)) = attrs.get("reference") else {
            continue;
        };
        if let Some(Any::String(page_id)) = reference.get("pageId") {
            push_edge(source_doc_id, source_block_id, page_id, kind, edges, seen);
        }
    }
}

fn extract_database_cells_refs<'a>(
    source_doc_id: &str,
    source_block_id: &'a str,
    cells_val: &'a JsonValue,
    edges: &mut Vec<DocRefEdge>,
    seen: &mut Seen<'a>,
) {
    let Some(rows) = cells_val.as_object() else {
        return;
    };
    for row in rows.values() {
        let Some(cols) = row.as_object() else {
            continue;
        };
        for cell in cols.values() {
            if let Some(cell_val) = cell.get("value") {
                extract_json_text_refs(
                    source_doc_id,
                    source_block_id,
                    cell_val,
                    OutboundRefKind::DatabaseCell,
                    edges,
                    seen,
                );
            } else {
                extract_json_text_refs(
                    source_doc_id,
                    source_block_id,
                    cell,
                    OutboundRefKind::DatabaseCell,
                    edges,
                    seen,
                );
            }
        }
    }
}

fn extract_json_text_refs<'a>(
    source_doc_id: &str,
    source_block_id: &'a str,
    value: &'a JsonValue,
    kind: OutboundRefKind,
    edges: &mut Vec<DocRefEdge>,
    seen: &mut Seen<'a>,
) {
    match value {
        JsonValue::Array(ops) => {
            for op in ops {
                extract_json_delta_op_ref(source_doc_id, source_block_id, op, kind, edges, seen);
            }
        }
        JsonValue::Object(map) => {
            if let Some(delta) = map.get("delta") {
                extract_json_text_refs(source_doc_id, source_block_id, delta, kind, edges, seen);
            }
            if let Some(y_text) = map.get("yText") {
                extract_json_text_refs(source_doc_id, source_block_id, y_text, kind, edges, seen);
            }
        }
        _ => {}
    }
}

fn extract_json_delta_op_ref<'a>(
    source_doc_id: &str,
    source_block_id: &'a str,
    op: &'a JsonValue,
    kind: OutboundRefKind,
    edges: &mut Vec<DocRefEdge>,
    seen: &mut Seen<'a>,
) {
    let Some(reference) = op
        .get("attributes")
        .and_then(|attrs| attrs.get("reference"))
        .and_then(JsonValue::as_object)
    else {
        return;
    };
    if let Some(page_id) = reference.get("pageId").and_then(JsonValue::as_str) {
        push_edge(source_doc_id, source_block_id, page_id, kind, edges, seen);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{Value as JsonValue, json};

    use super::{DocRefEdge, DocSnapshot, OutboundRefKind, extract_outbound_doc_refs};
    use crate::read::{BlockContent, BlockNode, RichText};
    use crate::schema::UnknownBlock;

    fn block(id: &str, flavour: &str, props: JsonValue, children: Vec<BlockNode>) -> BlockNode {
        let props: BTreeMap<String, JsonValue> = serde_json::from_value(props).unwrap_or_default();
        BlockNode {
            id: id.into(),
            flavour: flavour.into(),
            version: Some(1),
            content: BlockContent::Unknown(UnknownBlock {
                id: id.into(),
                flavour: flavour.into(),
                version: Some(1),
                children: Vec::new(),
                prop_keys: props.keys().cloned().collect(),
            }),
            props,
            children,
        }
    }

    fn mentions(targets: &[&str]) -> JsonValue {
        let ops: Vec<JsonValue> = targets
            .iter()
            .map(|id| json!({ "insert": " ", "attributes": { "reference": { "pageId": id } } }))
            .collect();
        json!({ "prop:text": ops })
    }

    #[test]
    fn repeated_self_and_cross_block_refs_dedup_by_block_target_and_kind() {
        let embed = |id: &str, target: &str| {
            block(
                id,
                "affine:embed-linked-doc",
                json!({ "prop:pageId": target }),
                Vec::new(),
            )
        };
        let snapshot = DocSnapshot {
            doc_id: "src".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                ..block(
                    "page",
                    "affine:page",
                    json!({}),
                    vec![
                        block(
                            "a",
                            "affine:callout",
                            mentions(&["x", " x ", "src", " ", "x", "y", "x"]),
                            vec![embed("a-embed", "x"), embed("a-self", " src ")],
                        ),
                        block(
                            "b",
                            "affine:callout",
                            mentions(&["x", "y", "y"]),
                            Vec::new(),
                        ),
                        embed("a-embed", "x"),
                    ],
                )
            }),
            detached: vec![block(
                "d",
                "affine:callout",
                mentions(&["y", "src"]),
                Vec::new(),
            )],
            lookup: Default::default(),
        };
        let edge = |block: &str, target: &str, kind| DocRefEdge {
            source_doc_id: "src".into(),
            target_doc_id: target.into(),
            source_block_id: block.into(),
            kind,
        };
        assert_eq!(
            extract_outbound_doc_refs(&snapshot),
            vec![
                edge("a", "x", OutboundRefKind::InlineMention),
                edge("a", "y", OutboundRefKind::InlineMention),
                edge("a-embed", "x", OutboundRefKind::EmbedLinkedDoc),
                edge("b", "x", OutboundRefKind::InlineMention),
                edge("b", "y", OutboundRefKind::InlineMention),
                edge("d", "y", OutboundRefKind::InlineMention),
            ]
        );
    }

    #[test]
    fn ordinary_table_mentions_appear_in_live_and_reloaded_snapshots() -> crate::DocResult {
        use crate::{schema::BlockSpec, session::PageDocSession};

        let mut live = PageDocSession::new("src", 410)?;
        live.add_block(
            "page",
            BlockSpec::Page {
                title: String::new(),
            },
            None,
            None,
            1,
        )?;
        live.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )?;
        live.add_block(
            "table",
            BlockSpec::Table {
                rows: vec![vec![String::new(), String::new()]],
            },
            Some("note"),
            None,
            3,
        )?;
        for (column, targets) in [("col-0", ["other", "src"]), ("col-1", ["other", " "])] {
            let delta: [_; 2] = serde_json::from_value(json!(targets.map(|page_id| json!({
                "insert": " ",
                "format": { "reference": { "type": "LinkedPage", "pageId": page_id } },
            }))))?;
            live.apply_table_cell_text_delta("table", "row-0", column, &delta, 4)?;
        }
        let mut reloaded = PageDocSession::new("src", 411)?;
        reloaded.apply_remote_update_v1(&live.encode_update_v1()?)?;
        for (source, document) in [("live", live), ("reloaded", reloaded)] {
            assert_eq!(
                extract_outbound_doc_refs(&document.read_page_snapshot()?),
                [DocRefEdge {
                    source_doc_id: "src".into(),
                    source_block_id: "table".into(),
                    target_doc_id: "other".into(),
                    kind: OutboundRefKind::InlineMention,
                }],
                "{source}",
            );
        }
        Ok(())
    }

    #[test]
    fn callout_typed_text_extracts_inline_mention_without_prop_text() -> crate::DocResult {
        use crate::{schema::BlockSpec, session::PageDocSession};
        let mut page = PageDocSession::new("src", 412)?;
        page.add_block(
            "page",
            BlockSpec::Page {
                title: String::new(),
            },
            None,
            None,
            1,
        )?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )?;
        page.add_block(
            "callout",
            BlockSpec::Callout {
                icon: "\u{1F4A1}".into(),
                background_color: None,
            },
            Some("note"),
            None,
            3,
        )?;
        let delta: [_; 1] = serde_json::from_value(json!([{
            "insert": " ",
            "format": { "reference": { "type": "LinkedPage", "pageId": "target-doc" } },
        }]))?;
        page.apply_text_delta("callout", "prop:text", &delta, 4)?;
        let snap = page.read_page_snapshot()?;
        assert!(
            !snap
                .block("callout")
                .unwrap()
                .props
                .contains_key("prop:text")
        );
        assert_eq!(
            extract_outbound_doc_refs(&snap),
            [DocRefEdge {
                source_doc_id: "src".into(),
                source_block_id: "callout".into(),
                target_doc_id: "target-doc".into(),
                kind: OutboundRefKind::InlineMention,
            }]
        );

        // Code blocks keep raw prop:text so imported rich-text references stay intact.
        page.add_block(
            "code-ref",
            BlockSpec::Code {
                text: String::new(),
                language: Some("rust".into()),
                caption: String::new(),
            },
            Some("note"),
            None,
            5,
        )?;
        let code_delta: [_; 1] = serde_json::from_value(json!([{
            "insert": " ",
            "format": { "reference": { "type": "LinkedPage", "pageId": "target-code" } },
        }]))?;
        page.apply_text_delta("code-ref", "prop:text", &code_delta, 6)?;
        let snap2 = page.read_page_snapshot()?;
        assert!(
            snap2
                .block("code-ref")
                .unwrap()
                .props
                .contains_key("prop:text")
        );
        assert!(extract_outbound_doc_refs(&snap2).contains(&DocRefEdge {
            source_doc_id: "src".into(),
            source_block_id: "code-ref".into(),
            target_doc_id: "target-code".into(),
            kind: OutboundRefKind::InlineMention,
        }));
        Ok(())
    }

    #[test]
    fn extract_outbound_doc_refs_strips_query_and_fragment_and_filters_self_refs()
    -> crate::DocResult {
        use crate::{schema::BlockSpec, session::PageDocSession};

        let mut page = PageDocSession::new("doc-self", 1)?;
        page.add_block(
            "page",
            BlockSpec::Page {
                title: "Self".into(),
            },
            None,
            None,
            1,
        )?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )?;
        page.add_block(
            "link-self-q",
            BlockSpec::EmbedLinkedDoc {
                page_id: "doc-self?mode=edgeless".into(),
                style: "horizontalThin".into(),
                caption: String::new(),
            },
            Some("note"),
            None,
            3,
        )?;
        page.add_block(
            "link-self-frag",
            BlockSpec::EmbedLinkedDoc {
                page_id: "doc-self#block-1".into(),
                style: "horizontalThin".into(),
                caption: String::new(),
            },
            Some("note"),
            None,
            4,
        )?;
        page.add_block(
            "link-other-q",
            BlockSpec::EmbedLinkedDoc {
                page_id: "doc-other?mode=page#block-2".into(),
                style: "horizontalThin".into(),
                caption: String::new(),
            },
            Some("note"),
            None,
            5,
        )?;
        let snap = page.read_page_snapshot()?;
        assert_eq!(
            extract_outbound_doc_refs(&snap),
            vec![DocRefEdge {
                source_doc_id: "doc-self".into(),
                source_block_id: "link-other-q".into(),
                target_doc_id: "doc-other".into(),
                kind: OutboundRefKind::EmbedLinkedDoc,
            }]
        );
        Ok(())
    }
}
