use std::collections::{BTreeMap, BTreeSet};

use blocksuite_playground_doc::{
    DocError,
    crdt_v1::validate_crdt_snapshot_v1,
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
        validate_crdt_snapshot_v1(&snapshot.update_v1)?;
        let mut page = PageDocSession::new(doc_id, 1)?;
        page.apply_remote_update_v1(&snapshot.update_v1)?;
        Ok(self.current.insert(page.read_page_snapshot()?))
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
    fn new(block: &BlockNode, parent_id: Option<&str>, other: Option<&BlockNode>) -> Self {
        Self {
            id: block.id.clone(),
            flavour: block.flavour.clone(),
            version: block.version,
            parent_id: parent_id.map(str::to_owned),
            children: child_ids(block).map(str::to_owned).collect(),
            text: block_text(block).to_owned(),
            properties: block
                .props
                .iter()
                .filter(|(key, value)| {
                    other.is_none_or(|node| node.props.get(*key) != Some(*value))
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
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
                    HistoryBlockSummary::new(block, parent, None),
                )),
                (Some(&(block, parent)), None) => Some(HistoryBlockChange::Removed(
                    HistoryBlockSummary::new(block, parent, None),
                )),
                (Some(&(old, old_parent)), Some(&(new, new_parent)))
                    if old_parent != new_parent
                        || old.flavour != new.flavour
                        || old.version != new.version
                        || old.props != new.props
                        || child_ids(old).ne(child_ids(new)) =>
                {
                    let before = HistoryBlockSummary::new(old, old_parent, Some(new));
                    let after = HistoryBlockSummary::new(new, new_parent, Some(old));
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
        let mut common = vec![0u32; cells];
        for (i, a) in old.iter().enumerate().rev() {
            for (j, b) in new.iter().enumerate().rev() {
                common[i * width + j] = if a == b {
                    common[(i + 1) * width + j + 1] + 1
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
