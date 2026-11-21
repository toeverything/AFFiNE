//! What a Page composition shows: the preedit in one leaf block ([`TextPreedit`]) or a
//! patched copy of the page, and which blocks a layout pass marks when that changes.

use std::sync::Arc;

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot, RichText},
    session::split_delta,
};
use y_octo::{TextDeltaOp, TextInsert};

use super::composition::clone_inline_preedit_snapshot;
use super::*;
use crate::PlaygroundMode;
use crate::block_flow::TextPreedit;

/// What the last Page layout pass showed of the composition.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum ShownPreedit {
    #[default]
    None,
    /// The preedit in one block, through [`crate::block_flow::TextPreedit`].
    Block(String),
    /// A patched copy of the page.
    Page,
}

impl ShownPreedit {
    /// Moves `shown` from `before` to `after` and marks in `dirty` the blocks that showed and
    /// that will show the preedit, so a pass over the changed blocks lays them out. A patched
    /// page copy before or after lays every block out.
    pub(crate) fn advance(
        shown: &mut Self,
        after: Self,
        dirty: &mut Option<std::collections::BTreeSet<String>>,
    ) {
        let before = std::mem::replace(shown, after);
        match (before, &*shown) {
            (Self::Page, _) | (_, Self::Page) => *dirty = None,
            (before, after) => {
                if let Some(set) = dirty {
                    for shown in [before, after.clone()] {
                        if let Self::Block(block_id) = shown {
                            set.insert(block_id);
                        }
                    }
                }
            }
        }
    }
}

/// Cached body-preedit snapshot keyed by exact identity of the base snapshot, revisions,
/// active content scope, replacement endpoints, and preedit text (zero hash collisions,
/// strong `Arc` prevents ABA pointer reuse).
pub(crate) struct CachedPreeditSnapshot {
    base: Arc<PageSnapshot>,
    doc_rev: u64,
    page_rev: u64,
    scope_root: Option<String>,
    start: DocPoint,
    end: DocPoint,
    text: String,
    patched: Arc<PageSnapshot>,
}

impl PlaygroundView {
    /// Drop all internal strong and weak references to the cached [`PageSnapshot`] before
    /// reading from `SnapshotReadCache`, so exclusive `Arc::get_mut` patching succeeds
    /// without cloning the page tree.
    pub(crate) fn drop_snapshot_holders_before_refresh(&mut self) {
        self.snapshot = None;
        self.preedit_snapshot_cache.borrow_mut().take();
        self.external_drop_gaps.clear();
        self.edgeless.note_headers.drop_snapshot_weak();
        self.table_empty_tail_cache.clear();
    }
    /// The text of the block where the composition starts: the stored text before the start,
    /// the preedit, and the stored text after the end.
    fn composed_text(&self, start: &DocPoint, end: &DocPoint) -> Option<RichText> {
        let pre = self.editor.preedit.as_ref()?;
        let plain = self.display_text()?.into_owned();
        let rich = |p: &DocPoint| {
            self.page()?
                .read_editable_text(&p.block_id)
                .ok()
                .map(|(r, _)| r)
        };
        let (mut delta, _) = split_delta(&rich(start)?.delta, start.offset()).ok()?;
        let (_, right) = split_delta(&rich(end)?.delta, end.offset()).ok()?;
        delta.push(TextDeltaOp::Insert {
            insert: TextInsert::Text(pre.text.clone()),
            format: None,
        });
        delta.extend(right);
        Some(RichText { delta, plain })
    }

    /// The block of a composition that the Page pass shows with [`TextPreedit`]: one shown
    /// paragraph, list item or code block without children, outside the title and outside
    /// table and database cells. Other compositions show a patched copy of the page.
    pub(crate) fn body_preedit_block(&self) -> Option<&str> {
        if self.mode != PlaygroundMode::Page
            || self.inline_preedit_needs_snapshot()
            || !matches!(self.active_content_scope(), ContentScope::Page)
            || self.editor.preedit.is_none()
        {
            return None;
        }
        let (start, end) = self.composition_endpoints()?;
        if start.block_id != end.block_id {
            return None;
        }
        let node = self.page_snapshot()?.block(&start.block_id)?;
        let leaf_text = matches!(
            node.content,
            BlockContent::Paragraph { .. } | BlockContent::List { .. } | BlockContent::Code { .. }
        ) && node.children.is_empty();
        // A block inside a collapsed section has no laid-out block to show the preedit in.
        let (_, layout) = self.layout.as_ref()?;
        let block = layout.block(&start.block_id).filter(|_| leaf_text)?;
        Some(block.block_id.as_str())
    }

    pub(crate) fn body_text_preedit(&self) -> Option<TextPreedit> {
        let block_id = self.body_preedit_block()?.to_owned();
        let (start, end) = self.composition_endpoints()?;
        let text = self.composed_text(&start, &end)?;
        Some(TextPreedit { block_id, text })
    }

    pub(crate) fn preedit_snapshot(&self) -> Option<PageSnapshot> {
        if self.inline_preedit_needs_snapshot()
            && let Some(snapshot) = self.page_snapshot()
        {
            let mut snapshot = clone_inline_preedit_snapshot(snapshot);
            if self.apply_table_cell_preedit_to_snapshot(&mut snapshot)
                || self.apply_database_cell_preedit_to_snapshot(&mut snapshot)
            {
                return Some(snapshot);
            }
        }
        let (start, end) = self.composition_endpoints()?;
        let RichText { delta, plain } = self.composed_text(&start, &end)?;
        let mut snapshot = clone_page_preedit_snapshot(self.page_snapshot()?);
        if start.block_id != end.block_id {
            let scope = self.active_content_scope();
            let blocks =
                RangeBlocks::between_in_scope(&snapshot, &scope, &start.block_id, &end.block_id)?;
            let leaf_parent = if blocksuite_playground_doc::schema::is_leaf_flavour(
                &snapshot.block(&start.block_id)?.flavour,
            ) {
                Some(parent_of(&snapshot, &start.block_id)?.0.id.clone())
            } else {
                None
            };
            let root = snapshot.root.as_mut()?;
            let children: Vec<_> = blocks
                .survivors
                .iter()
                .filter_map(|id| root.walk().find(|node| node.id == *id).cloned())
                .collect();
            fn prune(node: &mut BlockNode, hidden: &[String], end: &str) {
                node.children.retain_mut(|child| {
                    if child.id == end || hidden.contains(&child.id) {
                        return false;
                    }
                    prune(child, hidden, end);
                    true
                });
            }
            prune(root, &blocks.intermediate, &end.block_id);
            if root.id == start.block_id {
                if let Some(note) = root.children.iter_mut().find(|n| n.is_page_visible_note()) {
                    note.children.splice(0..0, children);
                }
            } else if let Some(parent_id) = leaf_parent {
                let parent = node_mut(root, &parent_id)?;
                let slot = parent
                    .children
                    .iter()
                    .position(|child| child.id == start.block_id)?
                    + 1;
                parent.children.splice(slot..slot, children);
            } else {
                node_mut(root, &start.block_id)?.children.extend(children);
            }
        }
        match &mut node_mut(snapshot.root.as_mut()?, &start.block_id)?.content {
            BlockContent::Code { text, .. } => *text = plain,
            BlockContent::Page { title: rich }
            | BlockContent::Paragraph { text: rich, .. }
            | BlockContent::List { text: rich, .. } => *rich = RichText { delta, plain },
            _ => return None,
        }
        Some(snapshot)
    }
    /// Cached body-preedit snapshot shared across frames while base snapshot, revisions,
    /// content scope, replacement endpoints, and preedit text remain identical.
    /// Inline table/database preedit and non-composing states clear the cache immediately.
    pub(crate) fn preedit_snapshot_rc(&self) -> Option<Arc<PageSnapshot>> {
        if self.has_inline_preedit() {
            self.preedit_snapshot_cache.borrow_mut().take();
            return self.preedit_snapshot().map(Arc::new);
        }
        let Some(pre) = self
            .editor
            .preedit
            .as_ref()
            .filter(|_| self.body_preedit_block().is_none())
        else {
            self.preedit_snapshot_cache.borrow_mut().take();
            return None;
        };
        let (Some(base), Some(page), Some((start, end))) = (
            self.snapshot.as_ref(),
            self.page(),
            self.composition_endpoints(),
        ) else {
            self.preedit_snapshot_cache.borrow_mut().take();
            return None;
        };
        let page_rev = page.revision();
        let scope_root = match self.active_content_scope() {
            ContentScope::Page => None,
            ContentScope::SpatialBlock(id) => Some(id),
        };
        if let Some(cached) = self.preedit_snapshot_cache.borrow().as_ref()
            && Arc::ptr_eq(&cached.base, base)
            && cached.doc_rev == self.doc_rev
            && cached.page_rev == page_rev
            && cached.scope_root.as_deref() == scope_root
            && cached.start == start
            && cached.end == end
            && cached.text == pre.text
        {
            return Some(Arc::clone(&cached.patched));
        }
        let Some(patched) = self.preedit_snapshot().map(Arc::new) else {
            self.preedit_snapshot_cache.borrow_mut().take();
            return None;
        };
        *self.preedit_snapshot_cache.borrow_mut() = Some(CachedPreeditSnapshot {
            base: Arc::clone(base),
            doc_rev: self.doc_rev,
            page_rev,
            scope_root: scope_root.map(str::to_owned),
            start,
            end,
            text: pre.text.clone(),
            patched: Arc::clone(&patched),
        });
        Some(patched)
    }
}

fn clone_page_preedit_snapshot(snapshot: &PageSnapshot) -> PageSnapshot {
    #[cfg(test)]
    super::tests_preedit_block::PAGE_SNAPSHOT_CLONES.with(|count| count.set(count.get() + 1));
    snapshot.clone()
}
