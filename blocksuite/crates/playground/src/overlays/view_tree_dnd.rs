//! PlaygroundView glue for multi-level tree DnD: atomic multi-block drag-handle reorder
//! (`ReorderMany`), `+` quick-insert below block,
//! Page-margin marquee selection (`PageDraggingArea`), and frame-driven `<50px` edge auto-scroll.

use std::collections::HashSet;

use blocksuite_playground_doc::{
    DocError, DocResult,
    read::slot_after_collapsed_heading,
    schema::{BlockSpec, ParagraphType},
};
use ui::{Context, Window};
use y_octo::{Any, SessionValue};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::FlowLayout,
    editor_session::{DocPoint, DocumentSelection, paragraph_slot},
};

use super::{
    OverlayEvent, covering_collapsed_headings_for_slot, edge_auto_scroll_delta, find_parent,
    is_valid_drop_parent,
};

impl PlaygroundView {
    /// Select on click. A second click clears a single selection.
    pub(super) fn select_from_drag_handle(
        &mut self,
        block_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor_focus.focus(window, cx);
        let selection = self.editor.block_selection.as_slice();
        if selection.len() == 1 && selection.first() == Some(&block_id) {
            self.set_block_selection(Vec::new(), false, window, cx);
        } else if !selection.contains(&block_id) {
            self.set_block_selection(vec![block_id], false, window, cx);
        }
    }

    /// Insert an empty sibling paragraph below `block_id` in the same parent (`index + 1`,
    /// matching Web `drag-handle.ts`) as one undo step and focus the new caret. For a collapsed
    /// heading, inserts after the entire collapsed heading section and expands all covering
    /// collapsed ancestor headings in the same undo step so the new paragraph and its caret are
    /// immediately visible for typing.
    pub(super) fn insert_paragraph_below(
        &mut self,
        block_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.mode == PlaygroundMode::Page && self.page_readonly {
            return Ok(());
        }
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| DocError::InvalidState("missing page".into()))?;
        let root = snapshot
            .root
            .as_ref()
            .ok_or_else(|| DocError::InvalidState("missing root".into()))?;
        let (parent, slot) = find_parent(root, block_id)
            .ok_or_else(|| DocError::BlockNotFound(block_id.to_string()))?;
        let (parent, insert_index) = paragraph_slot(
            &snapshot,
            parent,
            slot_after_collapsed_heading(parent, slot),
        );
        let target_parent_id = parent.id.as_str();
        let covering_headings =
            covering_collapsed_headings_for_slot(&parent.children, insert_index, None, |_| false);
        let before = self.selection_snapshot();
        let new_id = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = if !covering_headings.is_empty() {
            page.structural_edit(now, |page| {
                for hid in &covering_headings {
                    page.set_block_prop(hid, "prop:collapsed", SessionValue::Any(Any::False), now)?;
                }
                page.add_block(
                    &new_id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some(target_parent_id),
                    Some(insert_index as u64),
                    now,
                )?;
                Ok(())
            })?
        } else {
            page.add_block(
                &new_id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                Some(target_parent_id),
                Some(insert_index as u64),
                now,
            )?
        };
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        self.select_document_range(
            DocumentSelection::caret(DocPoint::new(&new_id, 0)),
            window,
            cx,
        );
        Ok(())
    }

    /// Whether a desktop Page press at `world_x` lies in the left or right page margin outside
    /// the document column where a drag exceeding 6 px initiates marquee selection.
    pub(super) fn is_in_page_margin(&self, world_x: f32, layout_width: f32) -> bool {
        self.mode == PlaygroundMode::Page
            && !self.page_readonly
            && !self.is_touch_host()
            && (world_x < -4.0 || world_x > layout_width + 4.0)
    }

    /// Arm a pending Page-margin marquee selection (`PageDraggingArea`) without clearing the
    /// body caret; marquee block selection activates only once pointer movement exceeds 6 px.
    pub(super) fn arm_page_marquee(
        &mut self,
        screen_x: f32,
        screen_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.dragging = false;
        self.dispatch_overlay(
            OverlayEvent::MarqueeStart {
                x: screen_x,
                y: screen_y,
            },
            window,
            cx,
        );
    }

    /// When local-only collapse hides children of `block_id`, move the caret back onto
    /// `block_id` if the current text selection lies inside a newly hidden descendant.
    pub(super) fn rehome_caret_if_hidden_by_collapse(
        &mut self,
        block_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.flow.local_collapsed.contains(block_id) {
            return;
        }
        let Some(sel) = self.editor.selection.as_ref() else {
            return;
        };
        let Some(snap) = self.snapshot.as_ref() else {
            return;
        };
        let Some(parent) = snap.block(block_id) else {
            return;
        };
        let hidden = parent.children.iter().any(|child| {
            child
                .walk()
                .any(|n| n.id == sel.anchor.block_id || n.id == sel.focus.block_id)
        });
        if !hidden {
            return;
        }
        let end_utf16 =
            super::block_text(parent).map_or(0, |t| t.plain.encode_utf16().count() as u64);
        self.select_document_range(
            DocumentSelection::caret(DocPoint::new(block_id, end_utf16)),
            window,
            cx,
        );
    }

    /// Advance vertical scroll strictly once per frame when an active block drag or page marquee
    /// holds the pointer within 50 px of (or past) the top or bottom page viewport edge, updating
    /// pure drop-target / marquee geometry without re-entrant overlay dispatch or notifications.
    pub(crate) fn tick_edge_auto_scroll(
        &mut self,
        layout: &std::rc::Rc<FlowLayout>,
        now_ms: f64,
        window: &mut Window,
    ) {
        if self.mode != PlaygroundMode::Page || self.max_scroll <= 0.0 {
            return;
        }
        let Some((_, py)) = self.overlays.edge_scroll_pointer() else {
            return;
        };
        let (origin, canvas_size) = self.canvas_rect(window);
        let vp_top = f32::from(origin.y);
        let vp_bottom =
            (vp_top + f32::from(canvas_size.height) - self.ime_insets.last_bottom).max(vp_top);
        let delta = edge_auto_scroll_delta(py, vp_top, vp_bottom);
        if delta.abs() <= 0.05 {
            return;
        }
        let next = (self.scroll_y + delta).clamp(0.0, self.max_scroll);
        if (next - self.scroll_y).abs() <= 0.05 {
            return;
        }
        self.scroll_y = next;
        if let Some(snapshot) = self.snapshot.clone() {
            let local_collapsed = self.flow.local_collapsed.clone();
            let scene = self.overlay_scene(
                &snapshot,
                layout,
                window.layout_direction(),
                None,
                &local_collapsed,
            );
            if let Some(ids) = self.overlays.refresh_edge_scroll_geometry(&scene, now_ms) {
                self.editor.selection = None;
                self.editor.block_selection_anchor = ids.first().cloned();
                self.editor.block_selection_focus = ids.last().cloned();
                self.editor.block_selection = ids;
            }
        }
        let can_continue =
            ((self.scroll_y + delta).clamp(0.0, self.max_scroll) - self.scroll_y).abs() > 0.05;
        if can_continue {
            window.request_animation_frame();
        }
    }

    /// Reorder blocks into `parent_id` before `insert_index` in one undo step.
    /// Preserve the multi-block selection.
    pub(crate) fn run_reorder_many(
        &mut self,
        parent_id: &str,
        child_ids: Vec<String>,
        insert_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if child_ids.is_empty() {
            return Ok(());
        }
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| DocError::InvalidState("missing page".into()))?;
        let root = snapshot
            .root
            .as_ref()
            .ok_or_else(|| DocError::InvalidState("missing root".into()))?;
        if !is_valid_drop_parent(root, &child_ids, parent_id) {
            return Ok(());
        }
        let dragged_set: HashSet<&str> = child_ids.iter().map(String::as_str).collect();
        let parent_node = snapshot
            .block(parent_id)
            .ok_or_else(|| DocError::BlockNotFound(parent_id.to_string()))?;
        // Anchor sibling: first non-dragged child at or after `insert_index`.
        let anchor = parent_node
            .children
            .iter()
            .enumerate()
            .skip(insert_index)
            .find(|(_, child)| !dragged_set.contains(child.id.as_str()));
        let mut old_parents = Vec::with_capacity(child_ids.len());
        for cid in &child_ids {
            if let Some((old_parent, slot)) = find_parent(root, cid) {
                old_parents.push((cid.clone(), old_parent.id.clone(), slot));
            }
        }
        // If dropping into a sibling slot covered by one or more collapsed ancestor headings,
        // expand every covering heading in the same undo step so dropped blocks stay visible.
        let first_dragged_level = child_ids
            .first()
            .and_then(|id| snapshot.block(id))
            .and_then(|n| n.heading_level());
        let headings_to_expand = covering_collapsed_headings_for_slot(
            &parent_node.children,
            insert_index,
            first_dragged_level,
            |id| dragged_set.contains(id),
        );
        let direct = if child_ids.len() == 1
            && headings_to_expand.is_empty()
            && let [(cid, old_parent_id, cur_idx)] = old_parents.as_slice()
        {
            let raw_target = anchor.map_or(parent_node.children.len(), |(slot, _)| slot);
            let same_parent = old_parent_id == parent_id;
            let new_idx = raw_target - usize::from(same_parent && *cur_idx < raw_target);
            let cur_idx_matches = parent_node
                .children
                .get(*cur_idx)
                .is_some_and(|c| c.id == *cid);
            (!same_parent || (cur_idx_matches && *cur_idx != new_idx)).then_some((
                cid,
                old_parent_id,
                new_idx,
            ))
        } else {
            None
        };
        let initial_children: Vec<String> = if direct.is_none() {
            parent_node.children.iter().map(|c| c.id.clone()).collect()
        } else {
            Vec::new()
        };
        let anchor_sibling_id = anchor
            .filter(|_| direct.is_none())
            .map(|(_, child)| child.id.clone());
        let reorder_splice = if let Some((_, old_parent_id, new_idx)) = direct
            && child_ids.len() == 1
            && old_parent_id == parent_id
            && let [(_, _, cur_idx)] = old_parents.as_slice()
        {
            self.reorder_splice_candidate(&snapshot, parent_id, *cur_idx, new_idx)
        } else {
            None
        };
        drop(snapshot);
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = if let Some((cid, old_parent_id, new_idx)) = direct {
            page.reparent_block(cid, old_parent_id, parent_id, new_idx as u64, now)?
        } else {
            page.structural_edit(now, move |page| {
                let mut live_children = initial_children.clone();
                for (cid, old_parent_id, _) in &old_parents {
                    let raw_target = anchor_sibling_id
                        .as_deref()
                        .and_then(|aid| live_children.iter().position(|id| id == aid))
                        .unwrap_or(live_children.len());
                    if old_parent_id == parent_id {
                        let Some(cur_idx) = live_children.iter().position(|id| id == cid) else {
                            continue;
                        };
                        let new_idx = if cur_idx < raw_target {
                            raw_target - 1
                        } else {
                            raw_target
                        };
                        if cur_idx != new_idx {
                            page.reparent_block(cid, parent_id, parent_id, new_idx as u64, now)?;
                            let moved = live_children.remove(cur_idx);
                            live_children.insert(new_idx, moved);
                        }
                    } else {
                        page.reparent_block(cid, old_parent_id, parent_id, raw_target as u64, now)?;
                        live_children.insert(raw_target, cid.clone());
                    }
                }
                for hid in &headings_to_expand {
                    page.set_block_prop(
                        hid,
                        "prop:collapsed",
                        y_octo::SessionValue::Any(y_octo::Any::False),
                        now,
                    )?;
                }
                Ok(())
            })?
        };
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        self.editor.last_typing = None;
        let had_local_collapse = self.flow.local_collapsed.remove(parent_id);
        if had_local_collapse {
            self.env_rev = self.env_rev.wrapping_add(1);
        }
        let keep_multi = child_ids.len() > 1 || self.editor.block_selection.len() > 1;
        self.did_edit(commit, None, window, cx);
        if !had_local_collapse {
            self.arm_reorder_splice(reorder_splice);
        }
        if keep_multi {
            self.clear_block_selection_fields();
            self.editor.block_selection_anchor = child_ids.first().cloned();
            self.editor.block_selection_focus = child_ids.last().cloned();
            self.editor.block_selection = child_ids;
        }
        self.announce_selection(cx);
        self.editor.reveal = false;
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use blocksuite_playground_doc::session::HistoryGroupId;

    use super::*;
    use crate::{DocState, HOME_PAGE_ID, PlaygroundOptions, tests::open};

    #[test]
    fn single_block_drag_reuses_snapshot_and_noop_closes_history_without_commit() {
        let session = open(900, 600, PlaygroundOptions::default());
        let mut state = DocState::new("drag-reorder", 17).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Page", 0)
            .unwrap();
        let mut seed =
            blocksuite_playground_doc::session::PageDocSession::new(HOME_PAGE_ID, 18).unwrap();
        seed.untracked_edit(|page| {
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Page".into(),
                },
                None,
                None,
                0,
            )?;
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                0,
            )?;
            for id in ["a", "b", "c"] {
                page.add_block(
                    id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Text".into(),
                    },
                    Some("note"),
                    None,
                    0,
                )?;
            }
            Ok(())
        })
        .unwrap();
        state
            .workspace
            .page_mut(HOME_PAGE_ID)
            .unwrap()
            .apply_remote_update_v1(&seed.encode_update_v1().unwrap())
            .unwrap();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, w, cx| {
                    view.set_document(state, cx);
                    let ptr = Arc::as_ptr(&view.shared_page_snapshot().unwrap());
                    assert!(!view.page().unwrap().has_validation_shadow());
                    view.run_reorder_many("note", vec!["b".into()], 3, w, cx)
                        .unwrap();
                    assert!(!view.page().unwrap().has_validation_shadow());
                    let snapshot = view.shared_page_snapshot().unwrap();
                    assert_eq!(Arc::as_ptr(&snapshot), ptr);
                    assert_eq!(snapshot.block("note").unwrap().children[2].id, "b");
                    drop(snapshot);

                    let group = HistoryGroupId::next();
                    let page = view.page_mut().unwrap();
                    page.structural_edit_checked(
                        0,
                        Some(group),
                        |page| page.insert_text("b", "prop:text", 4, "!", 0).map(drop),
                        |_, _| Ok(()),
                    )
                    .unwrap();
                    assert!(page.is_history_group_open(group));
                    let bytes = page.encode_update_v1().unwrap();
                    let commits = page.local_commits();
                    view.refresh_document();
                    view.run_reorder_many("note", vec!["b".into()], 3, w, cx)
                        .unwrap();
                    let page = view.page().unwrap();
                    assert!(!page.is_history_group_open(group));
                    assert_eq!(page.local_commits(), commits);
                    assert_eq!(page.encode_update_v1().unwrap(), bytes);
                })
                .unwrap();
        });
    }
}
