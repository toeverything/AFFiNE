//! Model fields for the elements in a `dump_ids` frame.

use std::collections::{BTreeMap, HashMap};

use blocksuite_editor::edgeless::{EDGELESS_VIEWPORT_ID, EdgelessTool};
use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot},
    schema::ListType,
};
use serde_json::{Map, Value, json};
use ui::SnapshotRect;

use crate::PlaygroundView;

impl PlaygroundView {
    /// Add model fields to the frame elements that belong to this editor.
    pub fn extend_dump_fields(
        &self,
        element_bounds: impl Fn(&str) -> Option<(SnapshotRect, SnapshotRect)>,
        fields: &mut BTreeMap<String, Map<String, Value>>,
    ) {
        let Some(page) = self.shared_page_snapshot() else {
            return;
        };
        let (origin, size) = self.canvas_rect_cached();
        let viewport = SnapshotRect::new(
            origin.x.into(),
            origin.y.into(),
            size.width.into(),
            size.height.into(),
        );
        let belongs_here = |id: &str| {
            element_bounds(id).is_some_and(|(bounds, mask)| {
                bounds.x.max(mask.x).max(viewport.x)
                    < bounds.right().min(mask.right()).min(viewport.right())
                    && bounds.y.max(mask.y).max(viewport.y)
                        < bounds.bottom().min(mask.bottom()).min(viewport.bottom())
            })
        };
        if let Some(layout) = self.flow_layout() {
            let mut roots: HashMap<_, _> = layout
                .blocks
                .iter()
                .filter_map(|block| {
                    let id = block.snapshot_id().to_string();
                    (id.starts_with("page.block.") && belongs_here(&id))
                        .then_some((block.block_id.as_str(), id))
                })
                .collect();
            for node in page
                .root
                .iter()
                .chain(&page.detached)
                .flat_map(BlockNode::walk)
            {
                if let Some(id) = roots.remove(node.id.as_str()) {
                    let view = self
                        .flow
                        .database_state
                        .ui_state(&node.id)
                        .and_then(|state| state.active_view_id.as_deref());
                    fields.insert(id, block_fields(Some(&page), node, view));
                }
                if roots.is_empty() {
                    break;
                }
            }
        }
        if belongs_here(EDGELESS_VIEWPORT_ID)
            && let Some([x, y, width, height]) = self.edgeless_viewport_bounds()
        {
            fields.insert(
                EDGELESS_VIEWPORT_ID.into(),
                Map::from_iter([
                    (
                        "tool".into(),
                        json!(tool_name(self.edgeless.authoring.tool)),
                    ),
                    (
                        "viewport_center".into(),
                        json!([x + width / 2.0, y + height / 2.0]),
                    ),
                    ("zoom".into(), json!(self.edgeless_camera().zoom)),
                ]),
            );
        }
    }
}

fn block_fields(
    snapshot: Option<&PageSnapshot>,
    block: &BlockNode,
    active_view: Option<&str>,
) -> Map<String, Value> {
    let flavour = block
        .flavour
        .strip_prefix("affine:")
        .unwrap_or(&block.flavour);
    let prop_type = block.props.get("prop:type").and_then(Value::as_str);
    let mut fields = Map::from_iter([("flavour".into(), json!(block.flavour))]);
    let subtype = match &block.content {
        BlockContent::Paragraph { kind, .. } => Some(prop_type.unwrap_or(kind.as_str())),
        BlockContent::List { kind, checked, .. } => {
            if *kind == ListType::Todo {
                fields.insert("checked".into(), json!(checked));
            }
            Some(prop_type.unwrap_or(kind.as_str()))
        }
        BlockContent::Code { language, .. } => {
            fields.insert("language".into(), json!(language));
            Some(language.as_str())
        }
        BlockContent::Database(data) => {
            let mode = active_view
                .and_then(|id| data.views.iter().find(|view| view.id == id))
                .or_else(|| data.views.first())
                .map_or("table", |view| view.mode.as_str());
            fields.insert("view".into(), json!(mode));
            Some(mode)
        }
        _ => None,
    };
    fields.insert(
        "type".into(),
        json!(subtype.map_or_else(
            || flavour.to_owned(),
            |subtype| format!("{flavour}:{subtype}")
        )),
    );
    if let Some(delta) = block.props.get("prop:text").and_then(Value::as_array) {
        fields.insert("marks".into(), Value::Array(mark_runs(delta)));
    } else if let BlockContent::Paragraph { text, .. }
    | BlockContent::List { text, .. }
    | BlockContent::Callout { text, .. } = &block.content
    {
        let has_trimmed = snapshot.is_some_and(|s| s.has_trimmed_text(&block.id));
        if (has_trimmed || !text.delta.is_empty())
            && let Value::Array(delta) = text.to_delta_json()
        {
            fields.insert("marks".into(), Value::Array(mark_runs(&delta)));
        }
    }
    fields
}

fn mark_runs(delta: &[Value]) -> Vec<Value> {
    delta
        .iter()
        .filter_map(|op| {
            let mut run = Map::from_iter([("insert".into(), op.get("insert")?.clone())]);
            if let Some(attributes) = op.get("attributes").and_then(Value::as_object) {
                let mut attributes = attributes.clone();
                attributes.sort_keys();
                run.insert("attributes".into(), Value::Object(attributes));
            }
            Some(Value::Object(run))
        })
        .collect()
}

fn tool_name(tool: EdgelessTool) -> &'static str {
    match tool {
        EdgelessTool::Select | EdgelessTool::Mindmap(_) | EdgelessTool::Link => "default",
        EdgelessTool::Hand => "pan",
        EdgelessTool::Note => "affine:note",
        EdgelessTool::Shape(_) => "shape",
        EdgelessTool::Connector => "connector",
        EdgelessTool::Brush => "brush",
        EdgelessTool::Highlighter => "highlighter",
        EdgelessTool::Eraser => "eraser",
        EdgelessTool::Text => "text",
        EdgelessTool::Frame => "frame",
        EdgelessTool::Present => "frameNavigator",
        EdgelessTool::CustomRegion(id) => id,
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::{BlockContent, BlockNode, DatabaseData},
        schema::ParagraphType,
    };
    use serde_json::{Value, json};

    use super::block_fields;

    fn block(flavour: &str, content: BlockContent) -> BlockNode {
        BlockNode {
            id: "test".into(),
            flavour: flavour.into(),
            version: None,
            content,
            props: Default::default(),
            children: Vec::new(),
        }
    }

    #[test]
    fn block_types_use_wire_flavours_subtypes_and_relevant_fields() {
        use super::ListType;

        for (kind, expected) in [
            (ParagraphType::Text, "paragraph:text"),
            (ParagraphType::H1, "paragraph:h1"),
            (ParagraphType::H2, "paragraph:h2"),
            (ParagraphType::H3, "paragraph:h3"),
            (ParagraphType::H4, "paragraph:h4"),
            (ParagraphType::H5, "paragraph:h5"),
            (ParagraphType::H6, "paragraph:h6"),
            (ParagraphType::Quote, "paragraph:quote"),
        ] {
            let node = block(
                "affine:paragraph",
                BlockContent::Paragraph {
                    kind,
                    text: Default::default(),
                    collapsed: false,
                    text_align: None,
                },
            );
            assert_eq!(
                Value::Object(block_fields(None, &node, None)),
                json!({ "flavour": "affine:paragraph", "type": expected })
            );
        }
        for (kind, checked, expected) in [
            (
                ListType::Bulleted,
                false,
                json!({ "flavour": "affine:list", "type": "list:bulleted" }),
            ),
            (
                ListType::Numbered,
                false,
                json!({ "flavour": "affine:list", "type": "list:numbered" }),
            ),
            (
                ListType::Toggle,
                false,
                json!({ "flavour": "affine:list", "type": "list:toggle" }),
            ),
            (
                ListType::Todo,
                false,
                json!({ "flavour": "affine:list", "type": "list:todo", "checked": false }),
            ),
            (
                ListType::Todo,
                true,
                json!({ "flavour": "affine:list", "type": "list:todo", "checked": true }),
            ),
        ] {
            let node = block(
                "affine:list",
                BlockContent::List {
                    kind,
                    checked,
                    collapsed: false,
                    text: Default::default(),
                    order: None,
                    numbered_index: None,
                    text_align: None,
                },
            );
            assert_eq!(Value::Object(block_fields(None, &node, None)), expected);
        }
        let cases = [
            (
                block(
                    "affine:code",
                    BlockContent::Code {
                        language: "rust".into(),
                        wrap: false,
                        text: "fn run() {}".into(),
                        caption: String::new(),
                    },
                ),
                json!({ "flavour": "affine:code", "type": "code:rust", "language": "rust" }),
            ),
            (
                block("affine:divider", BlockContent::Divider),
                json!({ "flavour": "affine:divider", "type": "divider" }),
            ),
            (
                block(
                    "affine:image",
                    BlockContent::Image {
                        source_id: String::new(),
                        width: None,
                        height: None,
                        caption: String::new(),
                        text_align: None,
                    },
                ),
                json!({ "flavour": "affine:image", "type": "image" }),
            ),
            (
                block(
                    "affine:database",
                    BlockContent::Database(DatabaseData {
                        title: Default::default(),
                        columns: Vec::new(),
                        rows: Vec::new(),
                        cells: Default::default(),
                        views: Vec::new(),
                    }),
                ),
                json!({ "flavour": "affine:database", "type": "database:table", "view": "table" }),
            ),
        ];
        for (node, expected) in cases {
            assert_eq!(Value::Object(block_fields(None, &node, None)), expected);
        }
    }

    #[test]
    fn marks_keep_run_order_embeds_and_sort_wire_attribute_keys() {
        let mut node = block(
            "affine:paragraph",
            BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: Default::default(),
                collapsed: false,
                text_align: None,
            },
        );
        let cases = [
            (json!({"insert": "plain "}), json!({"insert": "plain "})),
            (
                json!({"insert": "styled", "attributes": {"bold": true, "italic": true, "underline": true, "strike": true, "code": true}}),
                json!({"insert": "styled", "attributes": {"bold": true, "italic": true, "underline": true, "strike": true, "code": true}}),
            ),
            (
                json!({"insert": "web", "attributes": {"link": "https://example.com"}}),
                json!({"insert": "web", "attributes": {"link": "https://example.com"}}),
            ),
            (
                json!({"insert": " ", "attributes": {"reference": {"type": "LinkedPage", "pageId": "doc-1"}}}),
                json!({"insert": " ", "attributes": {"reference": {"type": "LinkedPage", "pageId": "doc-1"}}}),
            ),
            (
                json!({"insert": {"example": true}}),
                json!({"insert": {"example": true}}),
            ),
        ];
        node.props.insert(
            "prop:text".into(),
            Value::Array(cases.iter().map(|(source, _)| source.clone()).collect()),
        );
        let expected = Value::Array(cases.into_iter().map(|(_, run)| run).collect());
        let fields = block_fields(None, &node, None);
        assert_eq!(fields["marks"], expected);
        let keys: Vec<_> = fields["marks"][1]["attributes"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["bold", "code", "italic", "strike", "underline"]);
    }

    #[test]
    fn marks_fall_back_to_typed_rich_text_when_prop_text_is_trimmed() {
        let mut page =
            blocksuite_playground_doc::session::PageDocSession::new("doc:marks", 1).unwrap();
        page.add_block(
            "root",
            blocksuite_playground_doc::schema::BlockSpec::Page {
                title: String::new(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            blocksuite_playground_doc::schema::BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "p1",
            blocksuite_playground_doc::schema::BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H2,
                text: "bold text".into(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        let mut attrs = y_octo::TextAttributes::new();
        attrs.insert("bold".into(), y_octo::Any::True);
        page.format_text("p1", "prop:text", 0, 4, attrs, 4).unwrap();
        let snap = page.read_page_snapshot().unwrap();
        let node = snap.block("p1").unwrap();
        assert!(node.props.is_empty());
        let fields = block_fields(Some(&snap), node, None);
        assert_eq!(fields["type"], "paragraph:h2");
        assert_eq!(
            fields["marks"],
            json!([
                { "insert": "bold", "attributes": { "bold": true } },
                { "insert": " text" }
            ])
        );

        // Empty paragraph and callout with trimmed prop:text still emit marks (including marks: []).
        page.add_block(
            "p-empty",
            blocksuite_playground_doc::schema::BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("note"),
            None,
            5,
        )
        .unwrap();
        page.add_block(
            "callout",
            blocksuite_playground_doc::schema::BlockSpec::Callout {
                icon: "\u{1F4A1}".into(),
                background_color: None,
            },
            Some("note"),
            None,
            6,
        )
        .unwrap();
        page.insert_text("callout", "prop:text", 0, "Tip", 7)
            .unwrap();
        let snap2 = page.read_page_snapshot().unwrap();
        let empty_node = snap2.block("p-empty").unwrap();
        assert!(empty_node.props.is_empty());
        assert_eq!(
            block_fields(Some(&snap2), empty_node, None)["marks"],
            json!([])
        );
        let callout_node = snap2.block("callout").unwrap();
        assert!(!callout_node.props.contains_key("prop:text"));
        assert_eq!(
            block_fields(Some(&snap2), callout_node, None)["marks"],
            json!([{ "insert": "Tip" }])
        );
    }
}
