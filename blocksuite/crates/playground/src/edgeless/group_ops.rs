//! Group/ungroup (`Mod+G` / `Mod+Shift+G`), wrap-selection-in-Frame (`F`), delete, and z-order ops.

use std::collections::BTreeSet;

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, PageSnapshot, SurfaceElementKind},
    schema::SurfaceElementSpec,
    session::PageDocSession,
};
use ui::Context;
use ui_kit::notification::Notification;
use y_octo::{Any, SessionValue};

use crate::PlaygroundView;

use super::{
    EdgelessTool, SpatialItemInfo, SpatialItemKind, max_spatial_index_with, min_spatial_index_with,
    mindmap_ops::{MindmapDeletePlan, plan_mindmap_deletes},
    next_index_after, next_spatial_index, prev_index_before,
};

/// Blocks and surface elements that one Edgeless delete removes in one undo step.
pub(super) struct EdgelessDeletePlan {
    block_ids: Vec<String>,
    surface_elements: Vec<(String, String)>,
    protected_note_id: Option<String>,
    mindmaps: MindmapDeletePlan,
}

impl EdgelessDeletePlan {
    /// Delete the planned items. Inside a `structural_edit` this joins the enclosing undo step.
    pub(super) fn apply(
        &self,
        page: &mut PageDocSession,
        now_ms: u64,
    ) -> DocResult<
        Option<y_octo::SessionCommit<blocksuite_playground_doc::session::SelectionSnapshot>>,
    > {
        let blocks: Vec<&str> = self.block_ids.iter().map(String::as_str).collect();
        let elements: Vec<(&str, &str)> = self
            .surface_elements
            .iter()
            .map(|(s, e)| (s.as_str(), e.as_str()))
            .collect();
        if blocks.is_empty() && elements.is_empty() {
            return Ok(None);
        }
        let protected: Vec<&str> = self.protected_note_id.iter().map(String::as_str).collect();
        page.delete_blocks_and_elements_with_mindmap_updates(
            &blocks,
            &elements,
            &protected,
            &self.mindmaps.mindmap_removals,
            &self.mindmaps.relayout_xywh,
            now_ms,
        )
    }

    /// Every block and surface element ID that the plan removes.
    pub(super) fn removed_ids(&self) -> BTreeSet<String> {
        self.block_ids
            .iter()
            .chain(self.surface_elements.iter().map(|(_, eid)| eid))
            .cloned()
            .collect()
    }
}

/// Compute the next JS-compatible Group title (`"Group 1"`, `"Group 2"`, ...) matching
/// BlockSuite `gfx/group/src/command/group-api.ts` (`Group ${groups.length + 1}`).
pub(super) fn next_group_title(snapshot: Option<&PageSnapshot>) -> String {
    let existing = snapshot
        .and_then(|s| s.root.as_ref())
        .map(|root| {
            root.walk()
                .filter_map(|node| match &node.content {
                    BlockContent::Surface { elements, .. } => Some(elements.iter()),
                    _ => None,
                })
                .flatten()
                .filter(|el| matches!(el.kind, SurfaceElementKind::Group { .. }))
                .count()
        })
        .unwrap_or(0);
    format!("Group {}", existing + 1)
}

/// Create a `Group` surface element (optionally locked) inside an active `structural_edit`.
#[allow(clippy::too_many_arguments)]
pub(super) fn add_surface_group(
    page: &mut PageDocSession,
    group_id: String,
    index: &str,
    seed: i32,
    title: String,
    children: Vec<String>,
    locked: bool,
    now_ms: u64,
) -> DocResult<String> {
    let surface_id = page.ensure_surface_block(now_ms)?;
    page.add_surface_element(
        &surface_id,
        group_id.clone(),
        index,
        SurfaceElementSpec::Group {
            seed,
            title,
            children,
        },
        now_ms,
    )?;
    if locked {
        page.set_surface_element_field(
            &surface_id,
            &group_id,
            "lockedBySelf",
            SessionValue::Any(Any::True),
            now_ms,
        )?;
    }
    Ok(surface_id)
}

/// Default title for a newly created Frame (`Frame N+1`), matching BlockSuite `0.27.5`.
pub(super) fn next_default_frame_title(
    snapshot: Option<&blocksuite_playground_doc::read::PageSnapshot>,
) -> String {
    fn count_frames(node: &blocksuite_playground_doc::read::BlockNode) -> usize {
        let own = usize::from(matches!(
            node.content,
            blocksuite_playground_doc::read::BlockContent::Frame { .. }
        ));
        own + node.children.iter().map(count_frames).sum::<usize>()
    }
    let count = snapshot
        .and_then(|s| s.root.as_ref())
        .map_or(0, count_frames);
    format!("Frame {}", count + 1)
}

impl PlaygroundView {
    /// Wrap the current non-empty Edgeless selection inside a new Frame and populate `prop:childElementIds`.
    pub(crate) fn edgeless_wrap_selection_in_frame(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_edgeless_write_readonly() || self.edgeless.authoring.selection.is_empty() {
            return false;
        }
        let Some(sel_box) = self.edgeless.authoring.selection_world_box() else {
            return false;
        };
        const FRAME_PADDING: f32 = 40.0;
        let selected_items: Vec<&SpatialItemInfo> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|item| self.edgeless.authoring.selection.contains(&item.id))
            .collect();
        let Some(first) = selected_items.first() else {
            return false;
        };
        // Match BlockSuite `0.27.5` `frame-manager.ts:343-345`: all selected items must share the
        // same group nesting level.
        let first_group = first.parent_group_id.as_deref();
        if selected_items
            .iter()
            .any(|item| item.parent_group_id.as_deref() != first_group)
        {
            return false;
        }
        let children: Vec<String> = selected_items
            .iter()
            .filter(|item| !item.locked && item.kind != SpatialItemKind::Frame)
            .map(|item| item.id.clone())
            .collect();
        if children.is_empty() {
            return false;
        }
        // Match BlockSuite `0.27.5` `frame-manager.ts:346,353`: look up the explicit parent Frame
        // (`getParentFrame(elements[0])`) via `prop:childElementIds`, then check containment.
        let first_id = first.id.as_str();
        let parent_frame_rect = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .rev()
            .find(|item| {
                item.kind == SpatialItemKind::Frame
                    && !self.edgeless.authoring.selection.contains(&item.id)
                    && item.frame_children.iter().any(|c| c == first_id)
            })
            .map(|item| item.rect)
            .filter(|parent| parent.contains_rect(sel_box));
        let frame_xywh = if let Some(parent) = parent_frame_rect {
            // Exact BlockSuite `0.27.5` `frame-manager.ts:349-363` order: shift `x`/`y` first,
            // then expand `w`/`h` against the shifted `x`/`y`.
            let mut x = sel_box.x;
            let mut y = sel_box.y;
            let mut w = sel_box.w;
            let mut h = sel_box.h;
            x -= (0.5 * (x - parent.x)).clamp(0.0, FRAME_PADDING);
            y -= (0.5 * (y - parent.y)).clamp(0.0, FRAME_PADDING);
            w += (0.5 * (parent.x + parent.w - x - w)).clamp(0.0, FRAME_PADDING);
            h += (0.5 * (parent.y + parent.h - y - h)).clamp(0.0, FRAME_PADDING);
            [x as f64, y as f64, w as f64, h as f64]
        } else {
            // Match BlockSuite `0.27.5` `frame-manager.ts:365`: `bound = bound.expand(FRAME_PADDING)`.
            [
                (sel_box.x - FRAME_PADDING) as f64,
                (sel_box.y - FRAME_PADDING) as f64,
                (sel_box.w + FRAME_PADDING * 2.0) as f64,
                (sel_box.h + FRAME_PADDING * 2.0) as f64,
            ]
        };
        let Ok(next_idx) = self
            .snapshot
            .as_deref()
            .map(|s| next_spatial_index(s, &self.edgeless_runtime.surface_cards))
            .unwrap_or_else(|| next_index_after(None))
        else {
            return false;
        };
        let Some(cid) = self.page().map(|p| p.client_id()) else {
            return false;
        };
        let frame_id = self.edgeless.authoring.next_id("frame", cid);
        let now_ms = self.now_ms(cx) as u64;
        let frame_id_clone = frame_id.clone();
        let defaults = self.edgeless.authoring.props.resolved().clone();
        let frame_title = next_default_frame_title(self.snapshot.as_deref());
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                let child_refs: Vec<&str> = children.iter().map(String::as_str).collect();
                page.add_frame_with_children(
                    None,
                    &frame_id_clone,
                    &frame_title,
                    &next_idx,
                    frame_xywh,
                    &child_refs,
                    now_ms,
                )?;
                super::creation_style::style_block(
                    page,
                    &defaults,
                    super::EdgelessPropsKey::Frame,
                    &frame_id_clone,
                    now_ms,
                )
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless.authoring.selection.clear();
            self.edgeless.authoring.selection.insert(frame_id);
            self.set_edgeless_authoring_tool(EdgelessTool::Select);
            // Match BlockSuite `0.27.5` `surface-block.ts:109-121` `fitToViewport(frameBound)`:
            // expand by 30 world px; if outside viewport, unite with current viewport and fit.
            let expanded = super::WorldRect::new(
                frame_xywh[0] as f32,
                frame_xywh[1] as f32,
                frame_xywh[2] as f32,
                frame_xywh[3] as f32,
            )
            .dilate(30.0);
            let (vw, vh) = self.edgeless_viewport_size();
            if vw > 1.0 && vh > 1.0 {
                let vp_size = ui::size(ui::px(vw), ui::px(vh));
                let camera = self
                    .edgeless_camera_transition
                    .as_ref()
                    .map_or(self.edgeless.camera, |t| t.target_camera());
                let view = camera.visible_world_bounds(vp_size);
                if !view.contains_rect(expanded) {
                    let united = view.union(expanded);
                    self.animate_edgeless_camera(
                        vp_size,
                        |cam| cam.fit_to_bounds(united, vp_size, 0.0),
                        cx,
                    );
                }
            }
            return true;
        }
        false
    }

    /// Group selected items (`Mod+G`) into a new `Group` surface element in one atomic undo step.
    pub(crate) fn edgeless_group_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        let members: Vec<String> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|item| {
                self.edgeless.authoring.selection.contains(&item.id)
                    && !item.locked
                    && item.kind != SpatialItemKind::Frame
            })
            .map(|item| item.id.clone())
            .collect();
        if members.len() < 2 {
            return false;
        }
        let Ok(next_idx) = self
            .snapshot
            .as_deref()
            .map(|s| next_spatial_index(s, &self.edgeless_runtime.surface_cards))
            .unwrap_or_else(|| next_index_after(None))
        else {
            return false;
        };
        let Some(cid) = self.page().map(|p| p.client_id()) else {
            return false;
        };
        let group_id = self.edgeless.authoring.next_id("group", cid);
        let seed = (self.edgeless.authoring.next_id_seq as i32 + 71) * 53;
        let title = next_group_title(self.snapshot.as_deref());
        let now_ms = self.now_ms(cx) as u64;
        let group_id_clone = group_id.clone();
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                add_surface_group(
                    page,
                    group_id_clone.clone(),
                    &next_idx,
                    seed,
                    title.clone(),
                    members.clone(),
                    false,
                    now_ms,
                )?;
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless.authoring.selection.clear();
            self.edgeless.authoring.selection.insert(group_id);
            return true;
        }
        false
    }

    /// Ungroup any selected `Group` elements (`Mod+Shift+G`), restoring their children to selection.
    pub(crate) fn edgeless_ungroup_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        let Some(snapshot) = self.snapshot.as_deref() else {
            return false;
        };
        let direct_parent_group = super::ungroup_ops::collect_direct_parent_groups(snapshot);
        let lock_index = crate::editor_session::SnapshotLockIndex::new(snapshot);
        let group_ids: Vec<String> = self
            .edgeless
            .authoring
            .selection
            .iter()
            .filter(|id| {
                !lock_index.is_spatial_id_locked(id)
                    && super::find_surface_element(snapshot, id)
                        .is_some_and(|(_, el)| matches!(el.kind, SurfaceElementKind::Group { .. }))
            })
            .cloned()
            .collect();
        let plans = super::ungroup_ops::plan_batch_ungroup_operations(
            snapshot,
            &group_ids,
            &direct_parent_group,
        );
        if plans.is_empty() {
            return false;
        }
        let mut next_selection: BTreeSet<String> = self.edgeless.authoring.selection.clone();
        for plan in &plans {
            next_selection.remove(&plan.group_id);
            for child in &plan.ordered_children {
                next_selection.insert(child.id.clone());
            }
        }
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                for plan in &plans {
                    super::ungroup_ops::apply_ungroup_plan(page, plan, now_ms)?;
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless.authoring.selection = next_selection;
            return true;
        }
        false
    }

    pub(crate) fn edgeless_delete_selection(&mut self, cx: &mut Context<Self>) {
        let targets = self.edgeless.authoring.selection.clone();
        self.edgeless_delete_ids(&targets, cx);
    }

    pub(crate) fn edgeless_delete_ids(
        &mut self,
        targets: &BTreeSet<String>,
        cx: &mut Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() || targets.is_empty() {
            return;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let plan = self.edgeless_delete_plan(&snapshot, targets, true);
        let now_ms = self.now_ms(cx) as u64;
        let commit = self
            .page_mut()
            .ok()
            .and_then(|page| plan.apply(page, now_ms).ok().flatten());
        let removed_all = plan.removed_ids();
        self.edgeless
            .authoring
            .selection
            .retain(|id| !removed_all.contains(id));
        self.dismiss_edgeless_element_popovers();
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
        }
        cx.notify();
    }

    /// Plan the deletion of `targets` with their frame and group members: locked items and the
    /// root stay, the last page-visible note stays when `protect_last_note` is set, and mind map
    /// nodes take their subtrees along.
    pub(super) fn edgeless_delete_plan(
        &self,
        snapshot: &PageSnapshot,
        targets: &BTreeSet<String>,
        protect_last_note: bool,
    ) -> EdgelessDeletePlan {
        let root_id = snapshot.root.as_ref().map(|r| r.id.clone());
        let page_visible_notes: Vec<String> = snapshot
            .root
            .as_ref()
            .map(|r| {
                r.children
                    .iter()
                    .filter(|c| c.is_page_visible_note())
                    .map(|c| c.id.clone())
                    .collect()
            })
            .unwrap_or_default();

        let lock_index = crate::editor_session::SnapshotLockIndex::new(snapshot);
        // Reject any target (Frame, Group, or item) whose recursive snapshot deletion closure
        // touches a locked node so unlocked wrappers (e.g. unlocked Frame -> unlocked Group Q ->
        // shared Group C locked via P) can never cascade-delete locked descendants.
        let safe_targets: BTreeSet<String> = targets
            .iter()
            .filter(|id| !lock_index.target_closure_has_locked(id))
            .cloned()
            .collect();
        let expanded_ids = self.expand_selection_with_containers(&safe_targets);
        let selected: Vec<SpatialItemInfo> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| expanded_ids.contains(&i.id))
            .cloned()
            .collect();

        let mut protected_note_id: Option<String> = None;
        if protect_last_note
            && !page_visible_notes.is_empty()
            && page_visible_notes
                .iter()
                .all(|nid| expanded_ids.contains(nid))
        {
            protected_note_id = Some(page_visible_notes[0].clone());
        }

        let mut block_ids: Vec<String> = Vec::new();
        let mut surface_elements: Vec<(String, String)> = Vec::new();
        for item in &selected {
            if item.locked || lock_index.target_closure_has_locked(&item.id) {
                continue;
            }
            if root_id.as_deref() == Some(item.id.as_str()) {
                continue;
            }
            if protected_note_id.as_deref() == Some(item.id.as_str()) {
                continue;
            }
            if item.kind.is_block() {
                block_ids.push(item.id.clone());
            } else if let Some(surface_id) = &item.surface_id {
                surface_elements.push((surface_id.clone(), item.id.clone()));
            }
        }
        // Cascade MindMap node deletions: delete descendant shapes + remove from `mindmap.children`
        // `Y.Map` + relayout surviving nodes (or delete entire MindMap when root is deleted).
        let deleting_surface_ids: BTreeSet<String> = surface_elements
            .iter()
            .map(|(_, eid)| eid.clone())
            .collect();
        let mindmaps = plan_mindmap_deletes(snapshot, &deleting_surface_ids);
        if !mindmaps.refused_surface_elements.is_empty() {
            surface_elements.retain(|(_, eid)| !mindmaps.refused_surface_elements.contains(eid));
        }
        for extra in &mindmaps.extra_surface_elements {
            if !surface_elements.contains(extra) {
                surface_elements.push(extra.clone());
            }
        }
        EdgelessDeletePlan {
            block_ids,
            surface_elements,
            protected_note_id,
            mindmaps,
        }
    }

    pub(crate) fn edgeless_reorder_selection(
        &mut self,
        bring_to_front: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() || self.edgeless.authoring.selection.is_empty() {
            return;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let mut cursor = if bring_to_front {
            max_spatial_index_with(&snapshot, &self.edgeless_runtime.surface_cards)
        } else {
            min_spatial_index_with(&snapshot, &self.edgeless_runtime.surface_cards)
        };
        let selected: Vec<SpatialItemInfo> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| self.edgeless.authoring.selection.contains(&i.id) && !i.locked)
            .cloned()
            .collect();
        if selected.is_empty() {
            return;
        }
        // The selection already ends its paint stream (blocks or canvas elements): no new
        // indices and no undo step.
        let painted = &self.edgeless.authoring.painted_items;
        let at_end = [true, false].into_iter().all(|blocks| {
            let stream: Vec<&SpatialItemInfo> = painted
                .iter()
                .filter(|i| i.kind.is_block() == blocks)
                .collect();
            let picked = selected
                .iter()
                .filter(|s| s.kind.is_block() == blocks)
                .count();
            let end = if bring_to_front {
                &stream[stream.len().saturating_sub(picked)..]
            } else {
                &stream[..picked.min(stream.len())]
            };
            end.iter().all(|i| selected.iter().any(|s| s.id == i.id))
        });
        if at_end {
            return;
        }
        let now_ms = self.now_ms(cx) as u64;
        let mut updates = Vec::new();
        let ordered: Vec<SpatialItemInfo> = if bring_to_front {
            selected
        } else {
            selected.into_iter().rev().collect()
        };
        for item in ordered {
            let next = if bring_to_front {
                next_index_after(cursor.as_deref()).ok()
            } else {
                prev_index_before(cursor.as_deref()).ok()
            };
            let Some(key) = next else {
                return;
            };
            cursor = Some(key.clone());
            updates.push((item, key));
        }
        if updates.is_empty() {
            return;
        }
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                for (item, key) in &updates {
                    if item.kind.is_block() {
                        page.set_block_index(&item.id, key, now_ms)?;
                    } else if let Some(surface_id) = &item.surface_id {
                        page.set_surface_element_field(
                            surface_id,
                            &item.id,
                            "index",
                            SessionValue::Any(Any::String(key.clone())),
                            now_ms,
                        )?;
                    }
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }

    /// Ungroup selected unlocked `Frame` block(s): clears each Frame's `prop:childElementIds`
    /// and deletes only the Frame container(s) while keeping all children intact.
    pub(crate) fn edgeless_ungroup_frame(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        let Some(snapshot) = self.snapshot.as_deref() else {
            return false;
        };
        let frame_ids: Vec<String> = self
            .edgeless
            .authoring
            .selection
            .iter()
            .filter(|id| {
                let Some(node) = snapshot.block(id) else {
                    return false;
                };
                if !matches!(
                    node.content,
                    blocksuite_playground_doc::read::BlockContent::Frame { .. }
                ) {
                    return false;
                }
                let locked = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.id == id.as_str())
                    .map(|item| item.locked)
                    .unwrap_or_else(|| super::prop_bool(node, "prop:lockedBySelf", false));
                !locked
            })
            .cloned()
            .collect();
        if frame_ids.is_empty() {
            return false;
        }
        let frame_refs: Vec<&str> = frame_ids.iter().map(String::as_str).collect();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self
            .page_mut()
            .ok()
            .and_then(|page| page.ungroup_frames(&frame_refs, now_ms).ok().flatten());
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless.authoring.selection.clear();
            return true;
        }
        false
    }

    /// Insert a `affine:surface-ref` block referencing the selected Frame into the primary Page Note.
    pub(crate) fn edgeless_insert_frame_into_page(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_edgeless_write_readonly() || self.is_page_write_readonly() {
            return false;
        }
        let Some(single) = self.edgeless.authoring.single_selected().cloned() else {
            return false;
        };
        if single.kind != SpatialItemKind::Frame || single.locked {
            return false;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return false;
        };
        let Some(root) = snapshot.root.as_ref() else {
            return false;
        };
        let Some(note) = root.children.iter().find(|c| c.is_page_visible_note()) else {
            return false;
        };
        let caption = snapshot
            .block(&single.id)
            .and_then(|n| match &n.content {
                blocksuite_playground_doc::read::BlockContent::Frame { title, .. } => {
                    Some(title.plain.clone())
                }
                _ => None,
            })
            .unwrap_or_default();
        let Some(cid) = self.page().map(|p| p.client_id()) else {
            return false;
        };
        let ref_id = self.edgeless.authoring.next_id("sref", cid);
        let note_id = note.id.clone();
        let frame_id = single.id.clone();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.add_block(
                    &ref_id,
                    blocksuite_playground_doc::schema::BlockSpec::SurfaceRef {
                        reference: frame_id.clone(),
                        ref_flavour: "affine:frame".into(),
                        caption: caption.clone(),
                    },
                    Some(&note_id),
                    None,
                    now_ms,
                )?;
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            let message = Key::EditorEdgelessFrameInsertedMessage.t(self.locale);
            let notification =
                Notification::success(Key::EditorEdgelessFrameInsertedTitle.t(self.locale))
                    .message(message);
            if !self.emit_host_notice(notification, true, cx) {
                self.show_timed_context_toast(message, cx);
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_editor::edgeless::WorldRect;
    use blocksuite_playground_doc::schema::SurfaceElementSpec;

    use crate::{
        HOME_PAGE_ID,
        edgeless::frame_title_zorder_tests::{empty_edgeless_doc, start_edgeless},
    };

    #[test]
    fn wrap_selection_uses_explicit_parent_membership_and_exact_js_expand() {
        let mut state = empty_edgeless_doc();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();

        // Outer Frame owns ZERO children (`&[]`), even though `shape-unowned` lies inside its rect.
        page.add_frame_with_children(
            Some("surf"),
            "outer",
            "Outer Frame",
            "a0",
            [40.0, 80.0, 500.0, 360.0],
            &[],
            20,
        )
        .unwrap();
        page.add_surface_element(
            "surf",
            "shape-unowned",
            "a1",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[60,100,80,60]".into(),
                seed: 1,
                filled: true,
                text: None,
            },
            21,
        )
        .unwrap();
        page.add_surface_element(
            "surf",
            "shape-tiny",
            "a2",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[620,300,10,10]".into(),
                seed: 2,
                filled: true,
                text: None,
            },
            22,
        )
        .unwrap();

        let (_platform, app, win, hw) = start_edgeless(state, 800, 520, (0.0, 0.0), 1.0);

        // 1. Non-member shape visually inside `outer` must NOT clamp to `outer`; it uses full 40px expand.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection(["shape-unowned".into()], cx);
                assert!(v.edgeless_wrap_selection_in_frame(cx));
            })
        })
        .unwrap();
        hw.request_frame();
        let unowned_rect = app
            .update(|cx| {
                win.read_with(cx, |v, _| {
                    let id = v.edgeless_selection().iter().next().unwrap().clone();
                    v.edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == id)
                        .unwrap()
                        .rect
                })
            })
            .unwrap();
        assert_eq!(
            unowned_rect,
            WorldRect::new(20.0, 60.0, 160.0, 140.0),
            "non-member shape visually inside a Frame must use bound.expand(40), not parent clamp"
        );

        // 2. Tiny standalone shape (10x10) must expand by 40px per side to 90x90 (no 120px clamp).
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection(["shape-tiny".into()], cx);
                assert!(v.edgeless_wrap_selection_in_frame(cx));
            })
        })
        .unwrap();
        hw.request_frame();
        let tiny_rect = app
            .update(|cx| {
                win.read_with(cx, |v, _| {
                    let id = v.edgeless_selection().iter().next().unwrap().clone();
                    v.edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == id)
                        .unwrap()
                        .rect
                })
            })
            .unwrap();
        assert_eq!(
            tiny_rect,
            WorldRect::new(580.0, 260.0, 90.0, 90.0),
            "standalone Frame wrap must match JS 0.27.5 bound.expand(40) without 120px floor"
        );
    }

    #[test]
    fn frame_section_ungroup_preserves_workspace_overview_children_and_undo_redo() {
        use crate::edgeless::EdgelessElementAction;
        use blocksuite_playground_doc::read::BlockContent;

        let state = crate::showcase::seed_showcase_doc().expect("showcase doc");
        let (_platform, app, win, hw) = start_edgeless(state, 1280, 800, (0.0, 0.0), 1.0);
        let undo_edgeless = || {
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    let c = v.page_mut().unwrap().undo().unwrap().expect("undo commit");
                    v.did_edgeless_doc_commit(c, cx);
                })
            })
            .unwrap();
            hw.request_frame();
        };
        let redo_edgeless = || {
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    let c = v.page_mut().unwrap().redo().unwrap().expect("redo commit");
                    v.did_edgeless_doc_commit(c, cx);
                })
            })
            .unwrap();
            hw.request_frame();
        };

        let (orig_frame_id, orig_surface_count) = app
            .update(|cx| {
                win.read_with(cx, |v, _| {
                    let snap = v.snapshot.as_ref().unwrap();
                    let root = snap.root.as_ref().unwrap();
                    let frame = root
                        .walk()
                        .find(|n| matches!(n.content, BlockContent::Frame { .. }))
                        .expect("showcase Workspace Overview frame");
                    let surf_count = root
                        .walk()
                        .find_map(|n| match &n.content {
                            BlockContent::Surface { elements, .. } => Some(elements.len()),
                            _ => None,
                        })
                        .unwrap_or(0);
                    (frame.id.clone(), surf_count)
                })
            })
            .unwrap();
        assert!(orig_surface_count > 0);

        // Wrap existing Workspace Overview frame + all its contents in a new outer Frame via Frame section.
        let outer_frame_id = app
            .update(|cx| {
                win.update(cx, |v, _, cx| {
                    let all_ids: Vec<String> = v
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .filter(|i| i.parent_group_id.is_none())
                        .map(|i| i.id.clone())
                        .collect();
                    v.edgeless_set_selection(all_ids, cx);
                    assert!(v.edgeless_wrap_selection_in_frame(cx));
                    let sel = v.edgeless_selection();
                    assert_eq!(sel.len(), 1);
                    sel.iter().next().unwrap().clone()
                })
            })
            .unwrap();
        hw.request_frame();
        assert_ne!(outer_frame_id, orig_frame_id);

        // Ungroup the outer Frame via toolbar action: outer Frame disappears, all children survive, selection clears.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let _ = v.page_mut().unwrap().stop_capturing();
                v.apply_edgeless_element_action(EdgelessElementAction::Ungroup, cx);
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.read_with(cx, |v, _| {
                let snap = v.snapshot.as_ref().unwrap();
                assert!(snap.block(&outer_frame_id).is_none(), "outer frame removed");
                assert!(
                    snap.block(&orig_frame_id).is_some(),
                    "inner Workspace Overview frame must survive ungroup"
                );
                let surf_count = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .walk()
                    .find_map(|n| match &n.content {
                        BlockContent::Surface { elements, .. } => Some(elements.len()),
                        _ => None,
                    })
                    .unwrap_or(0);
                assert_eq!(
                    surf_count, orig_surface_count,
                    "all surface elements must survive Frame ungroup"
                );
                assert!(
                    v.edgeless_selection().is_empty(),
                    "selection must clear on Frame ungroup to match JS 0.27.5"
                );
            })
        })
        .unwrap();

        // Single Undo restores outer Frame + its childElementIds; Redo removes outer Frame again while keeping children.
        undo_edgeless();
        app.update(|cx| {
            win.read_with(cx, |v, _| {
                let snap = v.snapshot.as_ref().unwrap();
                let restored = snap
                    .block(&outer_frame_id)
                    .expect("Undo restores outer frame");
                let restored_children = restored
                    .props
                    .get("prop:childElementIds")
                    .and_then(|v| v.as_object())
                    .map(|m| m.len())
                    .unwrap_or(0);
                assert!(restored_children > 0);
            })
        })
        .unwrap();

        redo_edgeless();
        app.update(|cx| {
            win.read_with(cx, |v, _| {
                let snap = v.snapshot.as_ref().unwrap();
                assert!(snap.block(&outer_frame_id).is_none());
                assert!(snap.block(&orig_frame_id).is_some());
            })
        })
        .unwrap();

        // Undo back to having both frames; multi-select both frames -> toolbar exposes Ungroup -> ungroups both!
        undo_edgeless();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection([outer_frame_id.clone(), orig_frame_id.clone()], cx);
            })
        })
        .unwrap();
        hw.request_frame();
        let multi_snap = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        assert!(
            multi_snap
                .elements
                .contains_key("chrome.edgeless_element_toolbar.ungroup"),
            "multi-selected Frames must expose Ungroup toolbar button"
        );
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let _ = v.page_mut().unwrap().stop_capturing();
                v.apply_edgeless_element_action(EdgelessElementAction::Ungroup, cx);
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.read_with(cx, |v, _| {
                let snap = v.snapshot.as_ref().unwrap();
                assert!(snap.block(&outer_frame_id).is_none());
                assert!(snap.block(&orig_frame_id).is_none());
                let surf_count = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .walk()
                    .find_map(|n| match &n.content {
                        BlockContent::Surface { elements, .. } => Some(elements.len()),
                        _ => None,
                    })
                    .unwrap_or(0);
                assert_eq!(surf_count, orig_surface_count);
            })
        })
        .unwrap();

        // Undo back, lock outer_frame -> Ungroup must be a no-op.
        undo_edgeless();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edgeless_set_selection([outer_frame_id.clone()], cx);
                v.apply_edgeless_element_action(EdgelessElementAction::ToggleLock, cx);
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                assert!(!v.edgeless_ungroup_frame(cx));
                assert!(
                    v.snapshot
                        .as_ref()
                        .unwrap()
                        .block(&outer_frame_id)
                        .is_some()
                );
            })
        })
        .unwrap();
    }

    #[test]
    fn ungroup_rejects_child_group_inside_locked_ancestor_group() {
        use std::collections::BTreeSet;

        use blocksuite_playground_doc::{
            read::BlockContent,
            schema::{BlockSpec, SurfaceElementSpec},
        };
        use ui::{AppContext, Application, HeadlessPlatform};
        use y_octo::{Any, SessionValue};

        use crate::PlaygroundView;

        let app =
            Application::with_platform(HeadlessPlatform::new(800, 600, 1.0)).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
        app.update(|cx| {
            let view = cx.new(PlaygroundView::new);
            view.update(cx, |v, cx| {
                let page = v.page_mut().unwrap();
                let root_id = page.read_page_snapshot().unwrap().root.unwrap().id;
                let snap = page.read_page_snapshot().unwrap();
                let surf_id = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|n| matches!(n.content, BlockContent::Surface { .. }))
                    .map(|n| n.id.clone())
                    .unwrap_or_else(|| {
                        page.add_block("surf-ug", BlockSpec::Surface, Some(&root_id), None, 1)
                            .unwrap();
                        "surf-ug".into()
                    });
                page.add_surface_element(
                    &surf_id,
                    "s-child",
                    "a0",
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: "[0,0,80,80]".into(),
                        seed: 1,
                        filled: true,
                        text: None,
                    },
                    2,
                )
                .unwrap();
                page.add_surface_element(
                    &surf_id,
                    "g-inner",
                    "a1",
                    SurfaceElementSpec::Group {
                        seed: 2,
                        title: "Inner".into(),
                        children: vec!["s-child".into()],
                    },
                    3,
                )
                .unwrap();
                page.add_surface_element(
                    &surf_id,
                    "g-outer",
                    "a2",
                    SurfaceElementSpec::Group {
                        seed: 3,
                        title: "Outer".into(),
                        children: vec!["g-inner".into()],
                    },
                    4,
                )
                .unwrap();
                page.set_surface_element_field(
                    &surf_id,
                    "g-outer",
                    "lockedBySelf",
                    SessionValue::Any(Any::True),
                    5,
                )
                .unwrap();
                v.snapshot = v
                    .page()
                    .and_then(|p| p.read_page_snapshot().ok())
                    .map(std::sync::Arc::new);

                v.edgeless.authoring.selection = BTreeSet::from(["g-inner".to_string()]);
                assert!(
                    !v.edgeless_ungroup_selection(cx),
                    "unlocked child group inside locked ancestor group must not ungroup"
                );
                assert!(
                    crate::edgeless::find_surface_element(
                        v.snapshot.as_deref().unwrap(),
                        "g-inner"
                    )
                    .is_some()
                );

                // Unlock outer group -> inner group can now ungroup cleanly.
                v.page_mut()
                    .unwrap()
                    .set_surface_element_field(
                        &surf_id,
                        "g-outer",
                        "lockedBySelf",
                        SessionValue::Any(Any::False),
                        6,
                    )
                    .unwrap();
                v.snapshot = v
                    .page()
                    .and_then(|p| p.read_page_snapshot().ok())
                    .map(std::sync::Arc::new);
                assert!(v.edgeless_ungroup_selection(cx));
                assert!(
                    crate::edgeless::find_surface_element(
                        v.snapshot.as_deref().unwrap(),
                        "g-inner"
                    )
                    .is_none()
                );
            });
        });
    }

    #[test]
    fn shared_child_under_locked_and_unlocked_groups_is_protected_in_both_orders_and_frame_delete_preserves_locked_group()
     {
        use std::collections::BTreeSet;
        use std::sync::Arc;

        use blocksuite_editor::edgeless::{SpatialItemInfo, SpatialItemKind, WorldRect};
        use blocksuite_playground_doc::{
            read::BlockContent,
            schema::{BlockSpec, SurfaceElementSpec},
        };
        use ui::{AppContext, Application, HeadlessPlatform};
        use y_octo::{Any, SessionValue};

        use crate::PlaygroundView;

        for locked_first in [true, false] {
            let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
                .run_embedded(|cx| {
                    crate::register_bundled_fonts(cx).unwrap();
                });
            app.update(|cx| {
                let view = cx.new(PlaygroundView::new);
                view.update(cx, |v, cx| {
                    let page = v.page_mut().unwrap();
                    let root_id = page.read_page_snapshot().unwrap().root.unwrap().id;
                    let snap = page.read_page_snapshot().unwrap();
                    let surf_id = snap
                        .root
                        .as_ref()
                        .unwrap()
                        .children
                        .iter()
                        .find(|n| matches!(n.content, BlockContent::Surface { .. }))
                        .map(|n| n.id.clone())
                        .unwrap_or_else(|| {
                            page.add_block("surf-sh", BlockSpec::Surface, Some(&root_id), None, 1)
                                .unwrap();
                            "surf-sh".into()
                        });
                    page.add_surface_element(
                        &surf_id,
                        "s-shared",
                        "a0",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: "[0,0,80,80]".into(),
                            seed: 1,
                            filled: true,
                            text: None,
                        },
                        2,
                    )
                    .unwrap();
                    page.add_surface_element(
                        &surf_id,
                        "g-child",
                        "a1",
                        SurfaceElementSpec::Group {
                            seed: 2,
                            title: "Child".into(),
                            children: vec!["s-shared".into()],
                        },
                        3,
                    )
                    .unwrap();
                    let order = if locked_first {
                        [("g-locked", true), ("g-unlocked", false)]
                    } else {
                        [("g-unlocked", false), ("g-locked", true)]
                    };
                    for (idx, (gid, lock)) in order.into_iter().enumerate() {
                        page.add_surface_element(
                            &surf_id,
                            gid,
                            &format!("a{}", idx + 2),
                            SurfaceElementSpec::Group {
                                seed: idx as i32 + 3,
                                title: gid.into(),
                                children: vec!["g-child".into()],
                            },
                            4 + idx as u64,
                        )
                        .unwrap();
                        if lock {
                            page.set_surface_element_field(
                                &surf_id,
                                gid,
                                "lockedBySelf",
                                SessionValue::Any(Any::True),
                                10,
                            )
                            .unwrap();
                        }
                    }
                    page.add_frame_with_children(
                        Some(&surf_id),
                        "frame-open",
                        "Frame",
                        "a9",
                        [0.0, 0.0, 300.0, 300.0],
                        &["g-locked", "g-child", "s-shared"],
                        11,
                    )
                    .unwrap();
                    page.add_frame_with_children(
                        Some(&surf_id),
                        "frame-via-unlocked-group",
                        "FrameViaQ",
                        "aa",
                        [0.0, 0.0, 300.0, 300.0],
                        &["g-unlocked"],
                        12,
                    )
                    .unwrap();
                    v.snapshot = v
                        .page()
                        .and_then(|p| p.read_page_snapshot().ok())
                        .map(Arc::new);

                    v.edgeless.authoring.selection = BTreeSet::from(["g-child".to_string()]);
                    assert!(
                        !v.edgeless_ungroup_selection(cx),
                        "shared child under locked group must not ungroup (locked_first={locked_first})"
                    );
                    let lock_index = crate::editor_session::SnapshotLockIndex::new(
                        v.snapshot.as_deref().unwrap(),
                    );
                    assert!(lock_index.is_spatial_id_locked("g-child"));
                    assert!(lock_index.is_spatial_id_locked("s-shared"));
                    assert!(lock_index.target_closure_has_locked("g-unlocked"));
                    assert!(lock_index.target_closure_has_locked("frame-via-unlocked-group"));

                    let make = |id: &str,
                                kind: SpatialItemKind,
                                surface_id: Option<String>,
                                frame_children: Vec<String>,
                                group_children: Vec<String>| SpatialItemInfo {
                        id: id.into(),
                        kind,
                        shape_type: None,
                        surface_id,
                        rect: WorldRect::new(0.0, 0.0, 100.0, 100.0),
                        rotate_deg: 0.0,
                        index: "a0".into(),
                        scale: 1.0,
                        stroke_width: 2.0,
                        polyline: Vec::new(),
                        frame_children,
                        group_children,
                        parent_group_id: None,
                        title_pill_rect: None,
                        locked: false,
                        in_mindmap: false,
                        is_mindmap_container: false,
                    };
                    v.edgeless.authoring.painted_items = std::rc::Rc::from([
                        make(
                            "frame-open",
                            SpatialItemKind::Frame,
                            None,
                            vec!["g-locked".into(), "g-child".into(), "s-shared".into()],
                            Vec::new(),
                        ),
                        make(
                            "frame-via-unlocked-group",
                            SpatialItemKind::Frame,
                            None,
                            vec!["g-unlocked".into()],
                            Vec::new(),
                        ),
                        make(
                            "g-locked",
                            SpatialItemKind::Group,
                            Some(surf_id.clone()),
                            Vec::new(),
                            vec!["g-child".into()],
                        ),
                        make(
                            "g-unlocked",
                            SpatialItemKind::Group,
                            Some(surf_id.clone()),
                            Vec::new(),
                            vec!["g-child".into()],
                        ),
                        make(
                            "g-child",
                            SpatialItemKind::Group,
                            Some(surf_id.clone()),
                            Vec::new(),
                            vec!["s-shared".into()],
                        ),
                        make(
                            "s-shared",
                            SpatialItemKind::Shape,
                            Some(surf_id.clone()),
                            Vec::new(),
                            Vec::new(),
                        ),
                    ]);
                    v.edgeless_delete_ids(
                        &BTreeSet::from(["frame-via-unlocked-group".to_string()]),
                        cx,
                    );
                    let snap = v.snapshot.as_deref().unwrap();
                    assert!(
                        crate::edgeless::find_surface_element(snap, "g-unlocked").is_some(),
                        "unlocked group wrapping shared locked child must survive (locked_first={locked_first})"
                    );
                    assert!(
                        crate::edgeless::find_surface_element(snap, "g-child").is_some(),
                        "shared child group must survive erasing unlocked frame -> unlocked group (locked_first={locked_first})"
                    );
                    assert!(
                        crate::edgeless::find_surface_element(snap, "s-shared").is_some(),
                        "shape inside shared locked child must survive (locked_first={locked_first})"
                    );

                    v.edgeless_delete_ids(&BTreeSet::from(["frame-open".to_string()]), cx);
                    let snap = v.snapshot.as_deref().unwrap();
                    assert!(
                        crate::edgeless::find_surface_element(snap, "g-locked").is_some(),
                        "locked group inside erased unlocked frame must survive"
                    );
                    assert!(
                        crate::edgeless::find_surface_element(snap, "s-shared").is_some(),
                        "shape inside locked group inside erased unlocked frame must survive"
                    );
                });
            });
        }
    }
}
