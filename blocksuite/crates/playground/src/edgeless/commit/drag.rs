//! Pointer-up commit path for `EdgelessGesture::DragSelection`.

use std::collections::{BTreeSet, HashMap, HashSet};

use blocksuite_playground_doc::{DocResult, session::PageDocSession};
use ui::{Context, MouseUpEvent, Window};
use y_octo::{Any, SessionValue};

use crate::{MindmapDrag, PlaygroundView};

use super::{
    DragItemInitial, SpatialItemInfo, SpatialItemKind, WorldRect, compute_frame_membership_updates,
    constrain_shift_drag, eligible_mindmap_drag_nodes, page_group_parents, write_item_delta,
};

fn mindmap_drag_exclusions<'a>(
    page: &PageDocSession,
    drags: &'a [MindmapDrag],
) -> DocResult<BTreeSet<&'a str>> {
    let mut excluded = BTreeSet::new();
    if drags.is_empty() {
        return Ok(excluded);
    }
    let live = page.read_page_snapshot()?;
    let group_parents = page_group_parents(&live);
    for drag in drags {
        let eligible = eligible_mindmap_drag_nodes(&live, &group_parents, drag).unwrap_or_default();
        excluded.extend(
            drag.members
                .keys()
                .map(String::as_str)
                .filter(|id| !eligible.contains(id)),
        );
    }
    Ok(excluded)
}

fn extract_surface_xywh_element_id<'a>(
    change: &'a y_octo::SessionChangedType,
    surface_id: &str,
) -> Option<&'a str> {
    if change.keys.len() != 1 || change.keys[0] != "xywh" {
        return None;
    }
    let path = change.path.as_ref()?;
    if path.root != "blocks" {
        return None;
    }
    match path.segments.as_slice() {
        [
            y_octo::PathSegment::Key(sid),
            y_octo::PathSegment::Key(pe),
            y_octo::PathSegment::Key(val),
            y_octo::PathSegment::Key(eid),
        ] if sid == surface_id && pe == "prop:elements" && val == "value" => Some(eid.as_str()),
        _ => None,
    }
}

pub(super) fn is_surface_xywh_commit(
    commit: &y_octo::SessionCommit<blocksuite_playground_doc::session::SelectionSnapshot>,
    surface_id: &str,
    element_ids: &[String],
) -> bool {
    if element_ids.is_empty()
        || !commit.is_local
        || commit.origin_kind != y_octo::SessionOriginKind::LocalTransact
        || commit.update.is_empty()
        || !commit.subdocs_added.is_empty()
        || !commit.subdocs_removed.is_empty()
        || commit.changed.len() != element_ids.len()
    {
        return false;
    }
    if let [only_id] = element_ids {
        return extract_surface_xywh_element_id(&commit.changed[0], surface_id)
            == Some(only_id.as_str());
    }
    let mut expected: HashSet<&str> = HashSet::with_capacity(element_ids.len());
    for id in element_ids {
        if !expected.insert(id.as_str()) {
            return false;
        }
    }
    let mut seen_identities: HashSet<&y_octo::TypeIdentity> =
        HashSet::with_capacity(commit.changed.len());
    for change in &commit.changed {
        let Some(eid) = extract_surface_xywh_element_id(change, surface_id) else {
            return false;
        };
        if !seen_identities.insert(&change.identity) || !expected.remove(eid) {
            return false;
        }
    }
    expected.is_empty()
}

struct BatchXywhWrites {
    writes: Vec<(Option<String>, String, [f64; 4])>,
    patch_target: Option<(String, Box<[String]>)>,
}

impl PlaygroundView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit_edgeless_drag_selection(
        &mut self,
        start_world: (f32, f32),
        current_world: (f32, f32),
        mut initial: Vec<DragItemInitial>,
        shift: bool,
        alt_clone: bool,
        pending_dblclick: Option<(String, (f32, f32))>,
        mindmap_drags: Vec<MindmapDrag>,
        stationary: Vec<(String, String, WorldRect, Option<serde_json::Value>)>,
        now_ms: u64,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() {
            cx.notify();
            return;
        }
        let (dx_f32, dy_f32) = if shift {
            constrain_shift_drag(start_world, current_world)
        } else {
            (
                current_world.0 - start_world.0,
                current_world.1 - start_world.1,
            )
        };
        let dx = dx_f32 as f64;
        let dy = dy_f32 as f64;
        if let Some((item_id, world_pos)) = pending_dblclick {
            let (origin, _) = self.canvas_rect(window);
            let press = self
                .edgeless
                .camera
                .world_to_screen(ui::point(ui::px(world_pos.0), ui::px(world_pos.1)), origin);
            if f32::from(event.position.x - press.x).hypot(f32::from(event.position.y - press.y))
                <= 3.0
            {
                self.edgeless_begin_inline_edit_at(&item_id, Some(world_pos), window, cx);
                return;
            }
        }
        if dx.hypot(dy) < 0.5 {
            cx.notify();
            return;
        }
        if alt_clone {
            self.edgeless_clone_items_by_delta(&initial, dx, dy, cx);
            return;
        }
        let constrained_world = (start_world.0 + dx_f32, start_world.1 + dy_f32);
        let frame_updates_empty = mindmap_drags.is_empty()
            && stationary.is_empty()
            && compute_frame_membership_updates(
                &self.edgeless.authoring.painted_items,
                &initial,
                constrained_world,
            )
            .is_empty();
        let fast_single_item = if frame_updates_empty && initial.len() == 1 {
            let item = &initial[0];
            if item.kind.is_block()
                || (item.surface_id.is_some()
                    && !matches!(
                        item.kind,
                        SpatialItemKind::Group | SpatialItemKind::Connector
                    ))
            {
                Some(item.clone())
            } else {
                None
            }
        } else {
            None
        };
        let mut patch_target: Option<(String, Box<[String]>)> =
            fast_single_item.as_ref().and_then(|item| {
                if item.kind.is_block()
                    || item.kind != SpatialItemKind::Shape
                    || self.edgeless.authoring.selection.len() != 1
                    || !self.edgeless.authoring.selection.contains(&item.id)
                {
                    return None;
                }
                let sid = item.surface_id.as_ref()?;
                let painted = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|p| p.id == item.id)?;
                if painted.locked
                    || painted.in_mindmap
                    || painted.parent_group_id.is_some()
                    || painted.rotate_deg != 0.0
                    || item.rotate_deg != 0.0
                    || painted.surface_id.as_deref() != Some(sid.as_str())
                {
                    return None;
                }
                Some((sid.clone(), Box::from([item.id.clone()])))
            });
        let commit = if let Some(item) = fast_single_item {
            let r = item.rect;
            let xywh = [
                f64::from(r.x) + dx,
                f64::from(r.y) + dy,
                f64::from(r.w),
                f64::from(r.h),
            ];
            self.page_mut().ok().and_then(|page| {
                if item.kind.is_block() {
                    page.set_block_xywh_undo_step(&item.id, xywh, now_ms)
                        .ok()
                        .flatten()
                } else if let Some(sid) = item.surface_id.as_deref() {
                    let formatted = PageDocSession::try_format_xywh(xywh).ok()?;
                    page.set_surface_element_field_undo_step(
                        sid,
                        &item.id,
                        "xywh",
                        SessionValue::Any(Any::String(formatted)),
                        now_ms,
                    )
                    .ok()
                    .flatten()
                } else {
                    None
                }
            })
        } else if let Some(batch) = self.collect_batch_xywh_writes(
            &initial,
            dx,
            dy,
            frame_updates_empty,
            &mindmap_drags,
            &stationary,
        ) {
            patch_target = batch.patch_target;
            self.page_mut().ok().and_then(|page| {
                let refs: Vec<(Option<&str>, &str, [f64; 4])> = batch
                    .writes
                    .iter()
                    .map(|(sid, id, xywh)| (sid.as_deref(), id.as_str(), *xywh))
                    .collect();
                page.set_spatial_xywh_batch_undo_step(&refs, now_ms)
                    .ok()
                    .flatten()
            })
        } else {
            let painted = self.edgeless.authoring.painted_items.clone();
            self.page_mut().ok().and_then(|page| {
                page.structural_edit(now_ms, move |page| {
                    let excluded = mindmap_drag_exclusions(page, &mindmap_drags)?;
                    initial.retain(|item| !excluded.contains(item.id.as_str()));
                    let frame_updates =
                        compute_frame_membership_updates(&painted, &initial, constrained_world);
                    for (surface, id, r, original) in &stationary {
                        if excluded.contains(id.as_str()) {
                            continue;
                        }
                        page.materialize_shape_position(
                            surface,
                            id,
                            original.as_ref(),
                            [r.x.into(), r.y.into(), r.w.into(), r.h.into()],
                            now_ms,
                        )?;
                    }
                    for item in &initial {
                        write_item_delta(page, item, (dx, dy), now_ms)?;
                    }
                    if !frame_updates.is_empty() {
                        let live_snap = page.read_page_snapshot()?;
                        for (frame_id, add_ids, remove_ids) in &frame_updates {
                            if live_snap.block(frame_id).is_some_and(|node| {
                                super::prop_bool(node, "prop:lockedBySelf", false)
                            }) {
                                continue;
                            }
                            page.update_frame_child_element_ids(
                                frame_id, add_ids, remove_ids, now_ms,
                            )?;
                        }
                    }
                    Ok(())
                })
                .ok()
                .flatten()
            })
        };
        if let Some(commit) = commit {
            let old_rev = self.doc_rev;
            let can_emit_patch = self.edgeless.pending_surface_geom_patch.is_none()
                && self.edgeless.has_rendered_doc_rev(old_rev)
                && patch_target
                    .as_ref()
                    .is_some_and(|(sid, eids)| is_surface_xywh_commit(&commit, sid, eids));
            self.did_edgeless_doc_commit(commit, cx);
            if can_emit_patch
                && self.snapshot.is_some()
                && self.doc_rev == old_rev + 1
                && let Some((surface_id, element_ids)) = patch_target
            {
                self.edgeless.pending_surface_geom_patch =
                    Some(blocksuite_editor::edgeless::PendingSurfaceGeomPatch {
                        from_doc_rev: old_rev,
                        to_doc_rev: self.doc_rev,
                        surface_id,
                        element_ids,
                    });
            }
        }
    }

    fn collect_batch_xywh_writes(
        &self,
        initial: &[DragItemInitial],
        dx: f64,
        dy: f64,
        frame_updates_empty: bool,
        mindmap_drags: &[MindmapDrag],
        stationary: &[(String, String, WorldRect, Option<serde_json::Value>)],
    ) -> Option<BatchXywhWrites> {
        if self.is_edgeless_write_readonly()
            || !frame_updates_empty
            || !mindmap_drags.is_empty()
            || !stationary.is_empty()
            || initial.len() <= 1
            || !dx.is_finite()
            || !dy.is_finite()
        {
            return None;
        }
        let page = self.page()?;
        if page.tx_depth() != 0 || page.inner().client_required() {
            return None;
        }

        let mut initial_ids = BTreeSet::new();
        for item in initial {
            if !initial_ids.insert(item.id.as_str())
                || !item.rect.x.is_finite()
                || !item.rect.y.is_finite()
                || !item.rect.w.is_finite()
                || !item.rect.h.is_finite()
                || item.rotate_deg != 0.0
                || item.connector_source.is_some()
                || item.connector_target.is_some()
                || item.connector_label_xywh.is_some()
            {
                return None;
            }
        }

        let mut painted_by_id: HashMap<&str, &SpatialItemInfo> =
            HashMap::with_capacity(initial.len());
        for painted in self.edgeless.authoring.painted_items.iter() {
            if initial_ids.contains(painted.id.as_str())
                && painted_by_id.insert(painted.id.as_str(), painted).is_some()
            {
                return None;
            }
        }
        if painted_by_id.len() != initial.len() {
            return None;
        }
        for item in initial {
            let painted = painted_by_id.get(item.id.as_str())?;
            if painted.locked
                || painted.in_mindmap
                || painted.parent_group_id.is_some()
                || painted.rotate_deg != 0.0
                || painted.kind != item.kind
            {
                return None;
            }
        }

        let selection = &self.edgeless.authoring.selection;
        let mut common_surface: Option<&str> = None;
        let mut is_pure_shape_batch = false;

        let matched = if selection.len() == initial.len() {
            // Same-surface pure Shape selection translation.
            is_pure_shape_batch = true;
            initial.iter().all(|item| {
                if !selection.contains(&item.id) || item.kind != SpatialItemKind::Shape {
                    return false;
                }
                let Some(sid) = item.surface_id.as_deref() else {
                    return false;
                };
                let Some(painted) = painted_by_id.get(item.id.as_str()) else {
                    return false;
                };
                if painted.surface_id.as_deref() != Some(sid) {
                    return false;
                }
                match common_surface {
                    Some(existing) => existing == sid,
                    None => {
                        common_surface = Some(sid);
                        true
                    }
                }
            })
        } else if selection.len() == 1 {
            // Single Frame translated together with its complete same-surface Shape child set.
            let frame_id = selection.iter().next()?.as_str();
            let painted_frame = painted_by_id.get(frame_id)?;
            if painted_frame.kind != SpatialItemKind::Frame {
                return None;
            }
            let mut expected_ids = BTreeSet::new();
            expected_ids.insert(frame_id);
            for child_id in &painted_frame.frame_children {
                if child_id == frame_id {
                    return None;
                }
                expected_ids.insert(child_id.as_str());
            }
            if expected_ids.len() != initial.len() || expected_ids != initial_ids {
                return None;
            }
            let mut frame_count = 0usize;
            initial.iter().all(|item| {
                if item.id == frame_id {
                    frame_count += 1;
                    return item.kind == SpatialItemKind::Frame && frame_count == 1;
                }
                if item.kind != SpatialItemKind::Shape {
                    return false;
                }
                let Some(sid) = item.surface_id.as_deref() else {
                    return false;
                };
                let Some(painted) = painted_by_id.get(item.id.as_str()) else {
                    return false;
                };
                if painted.surface_id.as_deref() != Some(sid) {
                    return false;
                }
                match common_surface {
                    Some(existing) => existing == sid,
                    None => {
                        common_surface = Some(sid);
                        true
                    }
                }
            }) && frame_count == 1
        } else {
            false
        };

        if !matched {
            return None;
        }

        let mut writes = Vec::with_capacity(initial.len());
        for item in initial {
            let r = item.rect;
            let xywh = [
                f64::from(r.x) + dx,
                f64::from(r.y) + dy,
                f64::from(r.w),
                f64::from(r.h),
            ];
            if !xywh.iter().all(|v| v.is_finite()) {
                return None;
            }
            let surface_id = if item.kind.is_block() {
                None
            } else {
                Some(item.surface_id.clone()?)
            };
            writes.push((surface_id, item.id.clone(), xywh));
        }
        let patch_target = if is_pure_shape_batch {
            common_surface.map(|sid| {
                let ids: Box<[String]> = initial
                    .iter()
                    .map(|item| item.id.clone())
                    .collect::<Vec<_>>()
                    .into_boxed_slice();
                (sid.to_string(), ids)
            })
        } else {
            None
        };
        Some(BatchXywhWrites {
            writes,
            patch_target,
        })
    }
}
