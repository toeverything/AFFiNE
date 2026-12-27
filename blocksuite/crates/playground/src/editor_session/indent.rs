use std::collections::HashSet;

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot},
    session::SelectionSnapshot,
};
use ui::{Context, Window};
use y_octo::SessionCommit;

use super::block_selection::{MovedTree, SnapshotParentIndex};
use super::{DocResult, DocumentSelection, PlaygroundView};

/// Filter `ids` (in document order) to top-level non-root blocks whose ancestor is not also listed.
pub(super) fn top_level_block_ids(
    snapshot: &PageSnapshot,
    index: &SnapshotParentIndex,
    ids: &[String],
) -> Vec<String> {
    let root_id = snapshot.root.as_ref().map(|r| r.id.as_str());
    let set: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    ids.iter()
        .filter(|id| Some(id.as_str()) != root_id && seen.insert(id.as_str()))
        .filter(|id| !index.ancestors(id).any(|a| set.contains(a.id.as_str())))
        .cloned()
        .collect()
}

pub(in crate::editor_session) fn nests(node: &BlockNode) -> bool {
    matches!(
        node.content,
        BlockContent::Paragraph { .. } | BlockContent::List { .. }
    )
}

fn is_note(node: &BlockNode) -> bool {
    matches!(node.content, BlockContent::Note { .. })
}

/// One edit of `dedent_selection_to_note`: `(id, None)` is `dedent_block(id)`, and
/// `(id, Some((from, to, slot)))` is `reparent_block(id, from, to, slot)`.
type DedentStep<'a> = (&'a str, Option<(&'a str, &'a str, u64)>);

/// Plans the edits that lift each selected block whose parents up to its note are paragraphs or
/// lists to the note, last block first. The plan moves its own copy of the touched child lists
/// and parents and expands each new parent as `reparent_block` does, so applying it reads no
/// snapshot. A step that `dedent_block` refuses ends the plan.
pub(super) fn plan_dedent_to_note<'a>(
    snapshot: &'a PageSnapshot,
    ids: &[String],
) -> Vec<DedentStep<'a>> {
    let index = SnapshotParentIndex::new(snapshot);
    let ids: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let targets: Vec<&str> = (snapshot.root.iter().flat_map(BlockNode::walk))
        .filter(|block| ids.contains(block.id.as_str()))
        .filter(|block| {
            index.parent_of(&block.id).is_some_and(|(parent, _)| {
                nests(parent)
                    && index
                        .ancestors(&parent.id)
                        .find(|a| !nests(a))
                        .is_some_and(is_note)
            })
        })
        .map(|block| block.id.as_str())
        .collect();
    let mut tree = MovedTree::new(&index);
    let mut steps = Vec::new();
    for &id in targets.iter().rev() {
        while let Some(parent) = tree.parent(id) {
            let Some(grandparent) =
                (tree.parent(parent)).filter(|_| index.block(parent).is_some_and(|p| !is_note(p)))
            else {
                break;
            };
            let (Some(slot), Some(parent_slot)) = (
                tree.children(parent).iter().position(|c| *c == id),
                tree.children(grandparent).iter().position(|c| *c == parent),
            ) else {
                break;
            };
            if let Some(level) = tree.collapsed_heading(id) {
                let below = |sib: &&str| {
                    let level_of = index.block(sib).and_then(BlockNode::heading_level);
                    level_of.is_none_or(|next| next > level)
                };
                let siblings = tree.children(parent);
                let end = slot + 1 + siblings[slot + 1..].iter().take_while(|s| below(s)).count();
                let moved: Vec<&str> = siblings.drain(slot..end).collect();
                for (offset, &block) in moved.iter().enumerate() {
                    let to = (parent_slot + 1 + offset) as u64;
                    steps.push((block, Some((parent, grandparent, to))));
                    tree.parents.insert(block, grandparent);
                }
                let at = parent_slot + 1;
                tree.children(grandparent).splice(at..at, moved);
            } else {
                steps.push((id, None));
                if !index.block(parent).is_some_and(nests) {
                    return steps;
                }
                let tail = tree.children(parent).split_off(slot);
                for &adopted in &tail[1..] {
                    tree.parents.insert(adopted, id);
                }
                tree.children(id).extend_from_slice(&tail[1..]);
                tree.children(grandparent).insert(parent_slot + 1, id);
                tree.parents.insert(id, grandparent);
            }
            tree.expanded.insert(grandparent);
        }
    }
    steps
}

/// Whether `run`, a run of siblings, may move into `dest` (Tab indent): the same answer as
/// `is_valid_reparent_target` on a tree with unique IDs, from the nodes in hand. As BlockSuite's
/// `indentBlock` checks only the flavour schema, a heading takes children here, unlike a drop.
pub(super) fn can_indent_run_into(dest: &BlockNode, run: &[BlockNode]) -> bool {
    use BlockContent as C;
    let note = dest.is_page_visible_note();
    let fits = |b: &BlockNode| match &b.content {
        C::Page { .. } | C::Note { .. } | C::Surface { .. } => false,
        _ if note => true,
        C::Paragraph {
            kind,
            collapsed: true,
            ..
        } if kind.heading_level().is_some() => false,
        content => match dest.content {
            C::Callout { .. } => matches!(content, C::Paragraph { .. } | C::List { .. }),
            C::List { .. } | C::Paragraph { .. } => {
                !matches!(content, C::Database(_) | C::Table(_) | C::Divider)
            }
            _ => false,
        },
    };
    (note || crate::overlays::can_hold_children(dest))
        && run
            .iter()
            .all(|b| b.id != dest.id && fits(b) && !b.walk().any(|sub| sub.id == dest.id))
}

fn find_parent<'a>(
    node: &'a BlockNode,
    grandparent: Option<&'a BlockNode>,
    id: &str,
) -> Option<(&'a BlockNode, Option<&'a BlockNode>, usize)> {
    for (slot, child) in node.children.iter().enumerate() {
        if child.id == id {
            return Some((node, grandparent, slot));
        }
        if let Some(found) = find_parent(child, Some(node), id) {
            return Some(found);
        }
    }
    None
}

impl PlaygroundView {
    /// Indent or outdent one or more blocks in a single atomic undo step, preserving relative
    /// order for contiguous sibling runs and expanding any collapsed destination parent.
    pub(in crate::editor_session) fn indent_or_outdent_blocks(
        &mut self,
        block_ids: &[String],
        outdent: bool,
        preserve_text_sel: Option<DocumentSelection>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.mode == crate::PlaygroundMode::Page && self.page_readonly {
            return Ok(false);
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(false);
        };
        let now = self.now_ms(cx) as u64;
        let before = preserve_text_sel
            .as_ref()
            .and_then(|s| self.page().and_then(|p| s.snapshot(p).ok()));

        let old_epoch = self.doc_epoch;
        let old_doc_rev = self.doc_rev;
        let old_env_rev = self.env_rev;
        let had_dirty_text = self.dirty_text.as_ref().is_some_and(|set| !set.is_empty());
        let mut candidate_splice = None;
        let commit = if let [id] = block_ids
            && let Some(root) = snapshot.root.as_ref()
            && root.id != *id
            && let Some(page) = self.page()
            && page.has_clean_single_parent_topology()?
            && let Some((parent, grandparent, pos)) = find_parent(root, None, id)
        {
            if self.mode == crate::PlaygroundMode::Page
                && !had_dirty_text
                && self.editor.preedit.is_none()
            {
                candidate_splice = crate::layout_splice::reparent_splice_candidate(
                    root,
                    parent,
                    grandparent,
                    pos,
                    outdent,
                    &self.flow.local_collapsed,
                );
            }
            if outdent {
                if !nests(parent) || grandparent.is_none() {
                    return Ok(false);
                }
                let page = self.page_mut()?;
                page.stop_capturing()?;
                page.dedent_block(id, now)?
            } else {
                if pos == 0
                    || !can_indent_run_into(
                        &parent.children[pos - 1],
                        std::slice::from_ref(&parent.children[pos]),
                    )
                {
                    return Ok(false);
                }
                let dest = &parent.children[pos - 1];
                let (dest_id, dest_len) = (dest.id.as_str(), dest.children.len() as u64);
                let page = self.page_mut()?;
                page.stop_capturing()?;
                let commit = page.reparent_block(id, &parent.id, dest_id, dest_len, now)?;
                if self.flow.local_collapsed.remove(dest_id) {
                    self.env_rev = self.env_rev.wrapping_add(1);
                }
                commit
            }
        } else {
            let Some(commit) = self.indent_or_outdent_batch(&snapshot, block_ids, outdent, now)?
            else {
                return Ok(false);
            };
            commit
        };
        drop(snapshot);
        if commit.is_some()
            && let Some(snap) = before
        {
            self.page_mut()?.set_undo_selection_snapshot(snap)?;
        }
        if let Some(sel) = preserve_text_sel {
            self.editor.selection = Some(sel);
        }
        self.editor.last_typing = None;
        let committed = commit.is_some();
        self.did_edit(commit, None, w, cx);
        if committed && self.env_rev == old_env_rev {
            self.arm_flow_splice_hint(old_epoch, old_doc_rev, had_dirty_text, candidate_splice);
        }
        Ok(true)
    }

    fn indent_or_outdent_batch(
        &mut self,
        snapshot: &PageSnapshot,
        block_ids: &[String],
        outdent: bool,
        now: u64,
    ) -> DocResult<Option<Option<SessionCommit<SelectionSnapshot>>>> {
        let index = SnapshotParentIndex::new(snapshot);
        let top = top_level_block_ids(snapshot, &index, block_ids);
        if top.is_empty() {
            return Ok(None);
        }
        let commit = if outdent {
            let targets: Vec<String> = top
                .into_iter()
                .filter(|id| {
                    index.parent_of(id).is_some_and(|(parent, _)| {
                        nests(parent) && index.parent_of(&parent.id).is_some()
                    })
                })
                .collect();
            if targets.is_empty() {
                return Ok(None);
            }
            let page = self.page_mut()?;
            page.stop_capturing()?;
            page.structural_edit(now, |page| {
                for id in targets.iter().rev() {
                    page.dedent_block(id, now)?;
                }
                Ok(())
            })?
        } else {
            // Group contiguous selected top-level siblings under the same parent so all items in
            // a run indent into the sibling immediately preceding the run (0.27.5 parity).
            let mut plans: Vec<(String, String, u64, Vec<String>)> = Vec::new();
            let mut i = 0;
            while i < top.len() {
                let Some((parent, first_pos)) = index.parent_of(&top[i]) else {
                    i += 1;
                    continue;
                };
                let mut end = i + 1;
                let mut prev_pos = first_pos;
                while end < top.len() {
                    if let Some((p2, pos2)) = index.parent_of(&top[end])
                        && p2.id == parent.id
                        && pos2 == prev_pos + 1
                    {
                        prev_pos = pos2;
                        end += 1;
                    } else {
                        break;
                    }
                }
                if let Some(root) = snapshot.root.as_ref()
                    && let Some(dest) = first_pos
                        .checked_sub(1)
                        .and_then(|idx| parent.children.get(idx))
                        .filter(|b| {
                            if index.has_duplicate_ids {
                                crate::overlays::is_valid_reparent_target(root, &top[i..end], &b.id)
                            } else {
                                can_indent_run_into(b, &parent.children[first_pos..][..end - i])
                            }
                        })
                {
                    plans.push((
                        parent.id.clone(),
                        dest.id.clone(),
                        dest.children.len() as u64,
                        top[i..end].to_vec(),
                    ));
                }
                i = end;
            }
            if plans.is_empty() {
                return Ok(None);
            }
            let dest_ids: Vec<String> = plans.iter().map(|(_, d, _, _)| d.clone()).collect();
            let page = self.page_mut()?;
            page.stop_capturing()?;
            let commit = page.structural_edit(now, |page| {
                for (old_parent, dest_id, base_idx, group) in &plans {
                    for (offset, id) in group.iter().enumerate() {
                        page.reparent_block(
                            id,
                            old_parent,
                            dest_id,
                            *base_idx + offset as u64,
                            now,
                        )?;
                    }
                }
                Ok(())
            })?;
            let mut cleared_local = false;
            for dest_id in &dest_ids {
                if self.flow.local_collapsed.remove(dest_id) {
                    cleared_local = true;
                }
            }
            if cleared_local {
                self.env_rev = self.env_rev.wrapping_add(1);
            }
            commit
        };
        Ok(Some(commit))
    }

    /// Lift selected blocks to the top level of their note in one undo step.
    pub(in crate::editor_session) fn dedent_selection_to_note(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(false);
        };
        let text_selection = self.editor.selection.clone();
        let ids = if !self.editor.block_selection.is_empty() {
            self.editor.block_selection.clone()
        } else if let Some(selection) = &text_selection
            && let Some(layout) = self.flow_layout()
            && let Some((start, end, ..)) = selection.ordered(&layout)
            && start.offset() == 0
        {
            vec![start.block_id.clone(), end.block_id.clone()]
        } else {
            return Ok(false);
        };

        let steps = plan_dedent_to_note(&snapshot, &ids);
        if steps.is_empty() || (self.mode == crate::PlaygroundMode::Page && self.page_readonly) {
            return Ok(true);
        }

        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let commit = page.structural_edit(now, |page| {
            for &(id, reparent) in &steps {
                match reparent {
                    Some((from, to, slot)) => page.reparent_block(id, from, to, slot, now)?,
                    None => page.dedent_block(id, now)?,
                };
            }
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.last_typing = None;
        self.did_edit(commit, None, w, cx);
        Ok(true)
    }
}
