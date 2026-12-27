use std::collections::{BTreeMap, BTreeSet};

use blocksuite_playground_doc::{
    DocError,
    crdt_v1::read_validated_snapshot_v1,
    read::{BlockContent, BlockNode, PageSnapshot},
    session::PageDocSession,
};
use serde_json::Value;

use crate::remote::DocHistorySnapshot;

#[derive(Default)]
pub struct HistoryPreviewSession {
    current: Option<PageSnapshot>,
}

impl HistoryPreviewSession {
    /// Replace the current preview. If the new snapshot fails to open, the preview is empty.
    pub fn open(
        &mut self,
        doc_id: &str,
        snapshot: &DocHistorySnapshot,
    ) -> Result<&PageSnapshot, DocError> {
        self.close();
        let page = read_validated_snapshot_v1(doc_id, &snapshot.update_v1)?;
        Ok(self.current.insert(page))
    }

    pub fn current(&self) -> Option<&PageSnapshot> {
        self.current.as_ref()
    }

    pub fn close(&mut self) {
        self.current = None;
    }

    /// Compare the live page to the selected version. Changes run from live to historical.
    pub fn diff(&self, live: &PageDocSession) -> Result<Option<HistoryDiff>, DocError> {
        let Some(target) = self.current() else {
            return Ok(None);
        };
        if target.doc_id != live.guid() {
            return Err(DocError::InvalidState(
                "The preview belongs to another document".into(),
            ));
        }
        Ok(Some(HistoryDiff::between(
            &live.read_page_snapshot()?,
            target,
        )))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryBlockSummary {
    pub id: String,
    pub flavour: String,
    pub version: Option<i64>,
    pub parent_id: Option<String>,
    pub children: Vec<String>,
    pub text: String,
    /// Normalized block properties. For a modification, includes only keys that changed.
    pub properties: BTreeMap<String, Value>,
}

impl HistoryBlockSummary {
    fn new(
        snapshot: &PageSnapshot,
        block: &BlockNode,
        parent_id: Option<&str>,
        other: Option<(&PageSnapshot, &BlockNode)>,
    ) -> Self {
        let mut properties = snapshot.materialized_props(block);
        if let Some((other_snap, node)) = other {
            let other_props = other_snap.materialized_props(node);
            properties.retain(|key, value| other_props.get(key) != Some(value));
        }
        Self {
            id: block.id.clone(),
            flavour: block.flavour.clone(),
            version: block.version,
            parent_id: parent_id.map(str::to_owned),
            children: child_ids(block).map(str::to_owned).collect(),
            text: block_text(block).to_owned(),
            properties,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryBlockChange {
    Added(HistoryBlockSummary),
    Removed(HistoryBlockSummary),
    Modified {
        before: HistoryBlockSummary,
        after: HistoryBlockSummary,
        lines: Vec<HistoryLineChange>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryLineChange {
    Unchanged(String),
    Removed(String),
    Added(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryDiff {
    pub before_title: String,
    pub after_title: String,
    /// Changes in block ID order.
    pub blocks: Vec<HistoryBlockChange>,
}

impl HistoryDiff {
    fn between(live: &PageSnapshot, target: &PageSnapshot) -> Self {
        let before = index_blocks(live);
        let after = index_blocks(target);
        let ids: BTreeSet<_> = before.keys().chain(after.keys()).copied().collect();
        let blocks = ids
            .into_iter()
            .filter_map(|id| match (before.get(id), after.get(id)) {
                (None, Some(&(block, parent))) => Some(HistoryBlockChange::Added(
                    HistoryBlockSummary::new(target, block, parent, None),
                )),
                (Some(&(block, parent)), None) => Some(HistoryBlockChange::Removed(
                    HistoryBlockSummary::new(live, block, parent, None),
                )),
                (Some(&(old, old_parent)), Some(&(new, new_parent))) => {
                    let structural = old_parent != new_parent
                        || old.flavour != new.flavour
                        || old.version != new.version
                        || child_ids(old).ne(child_ids(new));
                    if !structural
                        && old.content == new.content
                        && old.props == new.props
                        && live.has_same_trimmed_keys(target, old)
                    {
                        return None;
                    }
                    let before =
                        HistoryBlockSummary::new(live, old, old_parent, Some((target, new)));
                    let after =
                        HistoryBlockSummary::new(target, new, new_parent, Some((live, old)));
                    if !structural
                        && before.properties.is_empty()
                        && after.properties.is_empty()
                        && before.text == after.text
                    {
                        return None;
                    }
                    let lines = line_diff(&before.text, &after.text);
                    Some(HistoryBlockChange::Modified {
                        before,
                        after,
                        lines,
                    })
                }
                _ => None,
            })
            .collect();

        Self {
            before_title: live.title().into(),
            after_title: target.title().into(),
            blocks,
        }
    }
}

fn index_blocks(page: &PageSnapshot) -> BTreeMap<&str, (&BlockNode, Option<&str>)> {
    let roots = page.root.iter().chain(&page.detached);
    let mut index = BTreeMap::new();
    for node in roots {
        index.insert(node.id.as_str(), (node, None));
        for parent in node.walk() {
            for child in &parent.children {
                index.insert(child.id.as_str(), (child, Some(parent.id.as_str())));
            }
        }
    }
    index
}

fn child_ids(block: &BlockNode) -> impl Iterator<Item = &str> {
    block.children.iter().map(|child| child.id.as_str())
}

fn block_text(block: &BlockNode) -> &str {
    match &block.content {
        BlockContent::Page { title } | BlockContent::Frame { title, .. } => &title.plain,
        BlockContent::Paragraph { text, .. }
        | BlockContent::List { text, .. }
        | BlockContent::Callout { text, .. } => &text.plain,
        BlockContent::Code { text, .. } => text,
        BlockContent::Latex { latex } => latex,
        BlockContent::Image { caption, .. }
        | BlockContent::Attachment { caption, .. }
        | BlockContent::Bookmark { caption, .. }
        | BlockContent::EmbedLinkedDoc { caption, .. }
        | BlockContent::EmbedSyncedDoc { caption, .. }
        | BlockContent::ExternalEmbed { caption, .. }
        | BlockContent::SurfaceRef { caption, .. } => caption,
        _ => "",
    }
}

fn line_diff(before: &str, after: &str) -> Vec<HistoryLineChange> {
    if before == after {
        return Vec::new();
    }
    use HistoryLineChange::{Added, Removed, Unchanged};

    let before: Vec<_> = before.split_inclusive('\n').collect();
    let after: Vec<_> = after.split_inclusive('\n').collect();
    let prefix = before
        .iter()
        .zip(&after)
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = before[prefix..]
        .iter()
        .rev()
        .zip(after[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();

    let mut lines: Vec<_> = before[..prefix]
        .iter()
        .map(|line| Unchanged((*line).into()))
        .collect();
    let old = &before[prefix..before.len() - suffix];
    let new = &after[prefix..after.len() - suffix];
    let width = new.len() + 1;
    let cells = (old.len() + 1).saturating_mul(width);

    // Bound work on large text replacements. Keep matching edges in both cases.
    if old.is_empty() || new.is_empty() || cells > 1_000_000 {
        lines.extend(old.iter().map(|line| Removed((*line).into())));
        lines.extend(new.iter().map(|line| Added((*line).into())));
    } else {
        // The shorter middle has at most 999 lines at this limit.
        let mut common = vec![0u16; cells];
        for (i, a) in old.iter().enumerate().rev() {
            for (j, b) in new.iter().enumerate().rev() {
                common[i * width + j] = if a == b {
                    common[(i + 1) * width + j + 1].saturating_add(1)
                } else {
                    common[(i + 1) * width + j].max(common[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < old.len() && j < new.len() {
            if old[i] == new[j] {
                lines.push(Unchanged(old[i].into()));
                i += 1;
                j += 1;
            } else if common[(i + 1) * width + j] >= common[i * width + j + 1] {
                lines.push(Removed(old[i].into()));
                i += 1;
            } else {
                lines.push(Added(new[j].into()));
                j += 1;
            }
        }
        lines.extend(old[i..].iter().map(|line| Removed((*line).into())));
        lines.extend(new[j..].iter().map(|line| Added((*line).into())));
    }
    lines.extend(
        before[before.len() - suffix..]
            .iter()
            .map(|line| Unchanged((*line).into())),
    );
    lines
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ListType, ParagraphType},
        session::PageDocSession,
    };
    use serde_json::json;
    use y_octo::{Any, SessionValue};

    use super::{HistoryBlockChange, HistoryDiff};

    #[test]
    fn history_diff_detects_trimmed_pure_text_and_typed_property_changes() {
        let mut live = PageDocSession::new("doc:hist-trim", 1).unwrap();
        live.add_block(
            "root",
            BlockSpec::Page { title: "V1".into() },
            None,
            None,
            1,
        )
        .unwrap();
        live.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        live.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H1,
                text: "Hello".into(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        live.add_block(
            "l1",
            BlockSpec::List {
                list_type: ListType::Todo,
                text: "Task".into(),
                checked: false,
                order: None,
            },
            Some("note"),
            None,
            4,
        )
        .unwrap();
        live.add_block(
            "lx",
            BlockSpec::Latex {
                latex: "x^2".into(),
            },
            Some("note"),
            None,
            5,
        )
        .unwrap();
        let before = live.read_page_snapshot().unwrap();

        live.insert_text("root", "prop:title", 2, "!", 10).unwrap();
        live.insert_text("p1", "prop:text", 5, " world", 11)
            .unwrap();
        live.set_block_prop("p1", "prop:collapsed", SessionValue::Any(Any::True), 12)
            .unwrap();
        live.set_block_prop("l1", "prop:checked", SessionValue::Any(Any::True), 13)
            .unwrap();
        live.set_block_prop(
            "lx",
            "prop:latex",
            SessionValue::Any(Any::String("x^3".into())),
            14,
        )
        .unwrap();
        let after = live.read_page_snapshot().unwrap();

        let diff = HistoryDiff::between(&before, &after);
        let modified: std::collections::BTreeMap<_, _> = diff
            .blocks
            .iter()
            .filter_map(|c| match c {
                HistoryBlockChange::Modified { before, after, .. } => {
                    Some((before.id.as_str(), (before, after)))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            modified.keys().copied().collect::<Vec<_>>(),
            ["l1", "lx", "p1", "root"]
        );
        assert_eq!(
            modified["root"].1.properties["prop:title"],
            json!([{ "insert": "V1!" }])
        );
        assert_eq!(
            modified["p1"].1.properties["prop:text"],
            json!([{ "insert": "Hello world" }])
        );
        assert_eq!(modified["p1"].1.properties["prop:collapsed"], json!(true));
        assert!(!modified["p1"].1.properties.contains_key("prop:type"));
        assert_eq!(modified["l1"].1.properties["prop:checked"], json!(true));
        assert_eq!(modified["lx"].1.properties["prop:latex"], json!("x^3"));
    }

    #[test]
    fn history_diff_ignores_derived_numbered_index_and_tracks_legacy_missing_keys_and_code_attrs() {
        let mut live = PageDocSession::new("doc:hist-r2", 2).unwrap();
        live.add_block(
            "root",
            BlockSpec::Page { title: "R2".into() },
            None,
            None,
            1,
        )
        .unwrap();
        live.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        live.add_block(
            "n1",
            BlockSpec::List {
                list_type: ListType::Numbered,
                text: "First".into(),
                checked: false,
                order: None,
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        live.add_block(
            "n2",
            BlockSpec::List {
                list_type: ListType::Numbered,
                text: "Second".into(),
                checked: false,
                order: None,
            },
            Some("note"),
            None,
            4,
        )
        .unwrap();
        // Legacy paragraph missing `prop:collapsed`.
        live.add_raw_block(
            "legacy-p",
            "affine:paragraph",
            1,
            vec![
                (
                    "prop:type".into(),
                    SessionValue::Any(Any::String("text".into())),
                ),
                (
                    "prop:text".into(),
                    SessionValue::Text(vec![y_octo::TextDeltaOp::Insert {
                        insert: y_octo::TextInsert::Text("Old".into()),
                        format: None,
                    }]),
                ),
            ],
            Some("note"),
            None,
            5,
        )
        .unwrap();
        live.add_block(
            "code-ref",
            BlockSpec::Code {
                text: "x ".into(),
                language: Some("rust".into()),
                caption: String::new(),
            },
            Some("note"),
            None,
            6,
        )
        .unwrap();
        let before = live.read_page_snapshot().unwrap();
        assert!(
            !before
                .materialized_props(before.block("legacy-p").unwrap())
                .contains_key("prop:collapsed")
        );

        // 1) Changing n1 order to 5 updates n2's derived numbered_index (2 -> 6) without modifying n2.
        live.set_block_prop("n1", "prop:order", SessionValue::Any(Any::Integer(5)), 10)
            .unwrap();
        // 2) Explicitly writing `prop:collapsed = false` onto legacy-p must be detected as Modified.
        live.set_block_prop(
            "legacy-p",
            "prop:collapsed",
            SessionValue::Any(Any::False),
            11,
        )
        .unwrap();
        // 3) Formatting code-ref with a reference attribute keeps doc_backlinks + HistoryDiff intact.
        let delta: [y_octo::TextDeltaOp; 1] = serde_json::from_value(json!([{
            "insert": " ",
            "format": { "reference": { "type": "LinkedPage", "pageId": "doc-target" } },
        }]))
        .unwrap();
        live.apply_text_delta("code-ref", "prop:text", &delta, 12)
            .unwrap();
        let after = live.read_page_snapshot().unwrap();

        assert!(crate::doc_backlinks::row_references(
            after.block("code-ref").unwrap(),
            "doc-target"
        ));
        assert!(
            after
                .materialized_props(after.block("legacy-p").unwrap())
                .get("prop:collapsed")
                == Some(&json!(false))
        );

        let diff = HistoryDiff::between(&before, &after);
        let modified: std::collections::BTreeMap<_, _> = diff
            .blocks
            .iter()
            .filter_map(|c| match c {
                HistoryBlockChange::Modified { before, after, .. } => {
                    Some((before.id.as_str(), (before, after)))
                }
                _ => None,
            })
            .collect();
        assert!(
            !modified.contains_key("n2"),
            "derived numbered_index must not mark n2 Modified"
        );
        assert_eq!(
            modified.keys().copied().collect::<Vec<_>>(),
            ["code-ref", "legacy-p", "n1"]
        );
        assert_eq!(modified["n1"].1.properties["prop:order"], json!(5));
        assert!(
            !modified["legacy-p"]
                .0
                .properties
                .contains_key("prop:collapsed")
        );
        assert_eq!(
            modified["legacy-p"].1.properties["prop:collapsed"],
            json!(false)
        );
        assert!(modified["code-ref"].1.properties.contains_key("prop:text"));

        // 4) Surface prop:elements missing -> empty Y.Map {} is detected as Modified in HistoryDiff.
        let mut s_doc = PageDocSession::new("doc:hist-surf", 3).unwrap();
        s_doc
            .add_block("root", BlockSpec::Page { title: "S".into() }, None, None, 1)
            .unwrap();
        s_doc
            .add_raw_block("surf", "affine:surface", 5, vec![], Some("root"), None, 2)
            .unwrap();
        let s_before = s_doc.read_page_snapshot().unwrap();
        s_doc
            .set_block_prop("surf", "prop:elements", SessionValue::Map(vec![]), 3)
            .unwrap();
        let s_after = s_doc.read_page_snapshot().unwrap();
        let s_diff = HistoryDiff::between(&s_before, &s_after);
        assert!(matches!(
            s_diff.blocks.as_slice(),
            [HistoryBlockChange::Modified { before, after, .. }]
                if before.id == "surf"
                    && !before.properties.contains_key("prop:elements")
                    && after.properties.get("prop:elements") == Some(&json!({}))
        ));
    }
}
