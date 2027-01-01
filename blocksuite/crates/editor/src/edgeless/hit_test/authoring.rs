//! Edgeless authoring state lifecycle, live gesture overrides, selection bounds, and cursor resolution.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
};

use ui::{CursorStyle, Pixels, Point};

use super::{
    EdgelessAuthoringState, EdgelessCamera, EdgelessGesture, EdgelessInlineEdit,
    EdgelessLabelEditor, EdgelessProps, EdgelessTool, HandleKind, LiveGeomOverride, NOTE_MIN_WIDTH,
    ResizeMode, ShapePreset, SpatialItemInfo, SpatialItemKind, WorldRect, constrain_shift_drag,
    edgeless_handle_cursor, hit_test_auto_complete_arrow, resized_rect_constrained, rotated_bounds,
};

fn drag_delta(start_world: (f32, f32), current_world: (f32, f32), shift: bool) -> (f32, f32) {
    if shift {
        constrain_shift_drag(start_world, current_world)
    } else {
        (
            current_world.0 - start_world.0,
            current_world.1 - start_world.1,
        )
    }
}

fn drag_rect_override(rect: WorldRect, dx: f32, dy: f32) -> LiveGeomOverride {
    LiveGeomOverride {
        rect: WorldRect::new(rect.x + dx, rect.y + dy, rect.w, rect.h),
        rotate_deg: None,
        scale: None,
        delta: (dx, dy),
    }
}

#[derive(Clone, Copy)]
struct ResizeTransform {
    handle: HandleKind,
    shift: bool,
    rotate_deg: f32,
    initial_box: WorldRect,
    new_box: WorldRect,
    sx: f32,
    sy: f32,
    single_item: bool,
    single_rotated: bool,
}

impl ResizeTransform {
    fn from_parts(
        handle: HandleKind,
        start_world: (f32, f32),
        current_world: (f32, f32),
        initial_box: WorldRect,
        initial_len: usize,
        first_kind: Option<SpatialItemKind>,
        any_locks_ratio: bool,
        shift: bool,
        rotate_deg: f32,
    ) -> Self {
        let min_w = if initial_len == 1 && first_kind == Some(SpatialItemKind::Note) {
            NOTE_MIN_WIDTH
        } else {
            24.0
        };
        let lock_ratio = shift || any_locks_ratio;
        let new_box = resized_rect_constrained(
            initial_box,
            handle,
            start_world,
            current_world,
            min_w,
            24.0,
            lock_ratio,
            rotate_deg,
        );
        let sx = if initial_box.w > 1e-3 {
            new_box.w / initial_box.w
        } else {
            1.0
        };
        let sy = if initial_box.h > 1e-3 {
            new_box.h / initial_box.h
        } else {
            1.0
        };
        Self {
            handle,
            shift,
            rotate_deg,
            initial_box,
            new_box,
            sx,
            sy,
            single_item: initial_len == 1,
            single_rotated: initial_len == 1 && rotate_deg.abs() > 1e-3,
        }
    }

    fn override_for(
        self,
        item: &super::DragItemInitial,
        surface_cards: &super::SurfaceCardRegistry,
    ) -> LiveGeomOverride {
        let rect = item.rect;
        let kind = item.kind;
        let (nx, ny, nw, nh) = if self.single_rotated {
            (
                self.new_box.x,
                self.new_box.y,
                self.new_box.w,
                self.new_box.h,
            )
        } else {
            let nx = self.new_box.x + (rect.x - self.initial_box.x) * self.sx;
            let ny = self.new_box.y + (rect.y - self.initial_box.y) * self.sy;
            let item_min_w = if kind == SpatialItemKind::Note {
                NOTE_MIN_WIDTH
            } else {
                16.0
            };
            let nw = (rect.w * self.sx).max(item_min_w);
            let nh = (rect.h * self.sy).max(16.0);
            (nx, ny, nw, nh)
        };
        let proposed = WorldRect::new(nx, ny, nw, nh);
        if kind == SpatialItemKind::SurfaceCard
            && let Some(flavour) = item.flavour.as_deref()
        {
            let (resolved_rect, resolved_scale) = super::resolve_card_resize(
                surface_cards,
                &item.id,
                flavour,
                self.handle,
                self.shift,
                rect,
                item.scale,
                proposed,
                if self.single_item {
                    self.rotate_deg
                } else {
                    0.0
                },
                !self.single_item,
            );
            return LiveGeomOverride {
                rect: resolved_rect,
                rotate_deg: None,
                scale: resolved_scale,
                delta: (0.0, 0.0),
            };
        }
        LiveGeomOverride {
            rect: proposed,
            rotate_deg: None,
            scale: None,
            delta: (0.0, 0.0),
        }
    }
}

enum LiveOverrideHeader {
    None,
    Drag { dx: f32, dy: f32 },
    Resize(ResizeTransform),
    Rotate { rect: WorldRect, rotate_deg: f32 },
}

impl LiveOverrideHeader {
    fn get(&self, state: &EdgelessAuthoringState, id: &str) -> Option<LiveGeomOverride> {
        match self {
            Self::None => None,
            Self::Drag { dx, dy } => {
                let Some(EdgelessGesture::DragSelection { initial, .. }) = &state.gesture else {
                    return None;
                };
                if let Some(item) = initial.iter().rfind(|item| item.id == id) {
                    return Some(drag_rect_override(item.rect, *dx, *dy));
                }
                state
                    .stationary_mindmap_nodes
                    .iter()
                    .rfind(|(_, nid, _, _)| nid == id)
                    .map(|(_, _, rect, _)| LiveGeomOverride {
                        rect: *rect,
                        rotate_deg: None,
                        scale: None,
                        delta: (0., 0.),
                    })
            }
            Self::Resize(tx) => {
                let Some(EdgelessGesture::ResizeSelection { initial, .. }) = &state.gesture else {
                    return None;
                };
                initial
                    .iter()
                    .rfind(|item| item.id == id)
                    .map(|item| tx.override_for(item, &state.surface_cards))
            }
            Self::Rotate { rect, rotate_deg } => {
                let Some(EdgelessGesture::RotateSelection { id: target_id, .. }) = &state.gesture
                else {
                    return None;
                };
                (target_id == id).then_some(LiveGeomOverride {
                    rect: *rect,
                    rotate_deg: Some(*rotate_deg),
                    scale: None,
                    delta: (0.0, 0.0),
                })
            }
        }
    }
}

fn update_or_rebuild_overrides<'a>(
    out: &mut BTreeMap<String, LiveGeomOverride>,
    expected_len: usize,
    iter: impl Iterator<Item = (&'a str, LiveGeomOverride)> + Clone,
) {
    if out.len() == expected_len {
        let mut all_hit = true;
        for (id, ov) in iter.clone() {
            if let Some(slot) = out.get_mut(id) {
                *slot = ov;
            } else {
                all_hit = false;
                break;
            }
        }
        if all_hit {
            return;
        }
    }
    out.clear();
    for (id, ov) in iter {
        out.insert(id.to_owned(), ov);
    }
}

impl Default for EdgelessAuthoringState {
    fn default() -> Self {
        Self {
            element_panel_anchor: None,
            tool: EdgelessTool::default(),
            props: EdgelessProps::default(),
            shape_picker_open: false,
            open_sub_menu: None,
            custom_color_hex: String::new(),
            custom_color_editing: false,
            hovered_note_slice: None,
            active_note_hover: None,
            note_slicer: None,
            link_picker: None,
            image_ids: BTreeSet::new(),
            rotatable_card_ids: BTreeSet::new(),
            surface_cards: Rc::default(),
            surface_cards_readonly: false,
            hovered_item: None,
            stationary_mindmap_nodes: Vec::new(),
            mindmap_branches: super::MindmapBranches::default(),
            auto_complete_panel: None,
            quick_connect_hover: None,
            toolbar_hitboxes: Vec::new(),
            last_frame_now_ms: 0.0,
            selection: BTreeSet::new(),
            gesture: None,
            pinned_region: None,
            inline_edit: None,
            space_pan: false,
            hover_cursor: None,
            next_id_seq: 0,
            painted_items: Rc::from([]),
            painted_index_by_id: Rc::new(HashMap::new()),
            painted_index_owner: None,
            polyline_aabbs: RefCell::new(None),
        }
    }
}

impl EdgelessAuthoringState {
    pub fn selection_is_locked(&self) -> bool {
        self.painted_items
            .iter()
            .any(|i| self.selection.contains(&i.id) && i.locked)
    }

    pub fn reset_transient(&mut self) {
        self.gesture = None;
        self.auto_complete_panel = None;
        self.active_note_hover = None;
        self.space_pan = false;
        self.hover_cursor = None;
    }

    pub fn active_shape_type(&self) -> ShapePreset {
        match self.tool {
            EdgelessTool::Shape(t) => t,
            _ => self.props.last_shape().unwrap_or(ShapePreset::Rect),
        }
    }

    pub fn label_editor(&self) -> Option<&EdgelessLabelEditor> {
        match &self.inline_edit {
            Some(EdgelessInlineEdit::Label(ed)) => Some(ed),
            _ => None,
        }
    }

    pub fn label_editor_mut(&mut self) -> Option<&mut EdgelessLabelEditor> {
        match &mut self.inline_edit {
            Some(EdgelessInlineEdit::Label(ed)) => Some(ed),
            _ => None,
        }
    }

    pub fn editing_spatial_block(&self) -> Option<(&str, bool)> {
        match &self.inline_edit {
            Some(EdgelessInlineEdit::SpatialBlock {
                block_id, is_note, ..
            }) => Some((block_id.as_str(), *is_note)),
            _ => None,
        }
    }

    pub fn next_id(&mut self, prefix: &str, client_id: u64) -> String {
        self.next_id_seq += 1;
        format!("{prefix}:{client_id}:{}", self.next_id_seq)
    }

    fn live_override_header(&self) -> LiveOverrideHeader {
        match &self.gesture {
            Some(EdgelessGesture::DragSelection {
                start_world,
                current_world,
                shift,
                alt_clone,
                ..
            }) if !*alt_clone => {
                let (dx, dy) = drag_delta(*start_world, *current_world, *shift);
                LiveOverrideHeader::Drag { dx, dy }
            }
            Some(EdgelessGesture::ResizeSelection {
                handle,
                start_world,
                current_world,
                initial_box,
                initial,
                shift,
                rotate_deg,
            }) => LiveOverrideHeader::Resize(ResizeTransform::from_parts(
                *handle,
                *start_world,
                *current_world,
                *initial_box,
                initial.len(),
                initial.first().map(|item| item.kind),
                initial
                    .iter()
                    .any(|it| it.kind.locks_ratio_on_handle(*handle)),
                *shift,
                *rotate_deg,
            )),
            Some(EdgelessGesture::RotateSelection {
                id, current_rotate, ..
            }) => match self.painted_item(id) {
                Some(info) => LiveOverrideHeader::Rotate {
                    rect: info.rect,
                    rotate_deg: *current_rotate as f32,
                },
                None => LiveOverrideHeader::None,
            },
            _ => LiveOverrideHeader::None,
        }
    }

    /// Populate `out` with live per-item geometry overrides, reusing existing map entries in place
    /// when the override key set is unchanged across consecutive frames.
    pub(crate) fn fill_live_overrides(&self, out: &mut BTreeMap<String, LiveGeomOverride>) {
        match &self.gesture {
            Some(EdgelessGesture::DragSelection {
                start_world,
                current_world,
                initial,
                shift,
                alt_clone,
                ..
            }) => {
                if *alt_clone {
                    out.clear();
                    return;
                }
                let (dx, dy) = drag_delta(*start_world, *current_world, *shift);
                let expected_len = self.stationary_mindmap_nodes.len() + initial.len();
                let stationary = self
                    .stationary_mindmap_nodes
                    .iter()
                    .map(|(_, id, rect, _)| {
                        (
                            id.as_str(),
                            LiveGeomOverride {
                                rect: *rect,
                                rotate_deg: None,
                                scale: None,
                                delta: (0., 0.),
                            },
                        )
                    });
                let dragged = initial
                    .iter()
                    .map(|item| (item.id.as_str(), drag_rect_override(item.rect, dx, dy)));
                update_or_rebuild_overrides(out, expected_len, stationary.chain(dragged));
            }
            Some(EdgelessGesture::ResizeSelection {
                handle,
                start_world,
                current_world,
                initial_box,
                initial,
                shift,
                rotate_deg,
            }) => {
                let tx = ResizeTransform::from_parts(
                    *handle,
                    *start_world,
                    *current_world,
                    *initial_box,
                    initial.len(),
                    initial.first().map(|item| item.kind),
                    initial
                        .iter()
                        .any(|it| it.kind.locks_ratio_on_handle(*handle)),
                    *shift,
                    *rotate_deg,
                );
                update_or_rebuild_overrides(
                    out,
                    initial.len(),
                    initial
                        .iter()
                        .map(|item| (item.id.as_str(), tx.override_for(item, &self.surface_cards))),
                );
            }
            Some(EdgelessGesture::RotateSelection {
                id, current_rotate, ..
            }) => {
                let Some(info) = self.painted_item(id) else {
                    out.clear();
                    return;
                };
                let ov = LiveGeomOverride {
                    rect: info.rect,
                    rotate_deg: Some(*current_rotate as f32),
                    scale: None,
                    delta: (0.0, 0.0),
                };
                update_or_rebuild_overrides(out, 1, std::iter::once((id.as_str(), ov)));
            }
            _ => match self
                .label_editor()
                .filter(|ed| ed.composing())
                .and_then(|ed| Some((ed.target.item_id(), ed.preview_rect?)))
            {
                Some((id, rect)) => {
                    let ov = LiveGeomOverride {
                        rect,
                        rotate_deg: None,
                        scale: None,
                        delta: (0.0, 0.0),
                    };
                    update_or_rebuild_overrides(out, 1, std::iter::once((id, ov)));
                }
                None => out.clear(),
            },
        }
    }

    /// Compute live per-item geometry overrides for an active drag/resize/rotate gesture.
    pub fn live_overrides(&self) -> BTreeMap<String, LiveGeomOverride> {
        let mut out = BTreeMap::new();
        self.fill_live_overrides(&mut out);
        out
    }

    /// Effective rotation angle in degrees for a single selected item, including active rotate overrides.
    pub fn single_selected_live_rotate_deg(&self) -> f32 {
        let Some(single) = self.single_selected() else {
            return 0.0;
        };
        let rot = match &self.gesture {
            Some(EdgelessGesture::RotateSelection {
                id, current_rotate, ..
            }) if id == &single.id && self.painted_item(id).is_some() => *current_rotate as f32,
            _ => single.rotate_deg,
        };
        if rot.abs() > 1e-3 { rot } else { 0.0 }
    }

    /// True if the selection contains at least one item that supports the 8 resize handles
    /// (connectors hide the 8 resize handles because their geometry comes from endpoints).
    pub fn selection_has_non_connector(&self) -> bool {
        self.painted_items.iter().any(|item| {
            self.selection.contains(&item.id) && item.kind != SpatialItemKind::Connector
        })
    }

    /// Compute the selection's combined world-space bounding box (with live gesture overrides).
    pub fn selection_world_box(&self) -> Option<WorldRect> {
        let header = self.live_override_header();
        let mut combined = WorldRect::default();
        let mut any = false;
        for item in self.painted_items.iter() {
            if !self.selection.contains(&item.id) {
                continue;
            }
            let rect = header.get(self, &item.id).map_or(item.rect, |o| o.rect);
            combined = if any { combined.union(rect) } else { rect };
            any = true;
        }
        any.then_some(combined)
    }

    /// World-space bounding box of every painted item matched by `include`, using live bounds.
    pub fn world_aabb_for_ids(&self, mut include: impl FnMut(&str) -> bool) -> Option<WorldRect> {
        let header = self.live_override_header();
        let mut combined = WorldRect::default();
        let mut any = false;
        for item in self.painted_items.iter() {
            if !include(&item.id) {
                continue;
            }
            let (rect, rotate_deg) = match header.get(self, &item.id) {
                Some(o) => (o.rect, o.rotate_deg.unwrap_or(item.rotate_deg)),
                None => (item.rect, item.rotate_deg),
            };
            let aabb = rotated_bounds(rect, rotate_deg);
            combined = if any { combined.union(aabb) } else { aabb };
            any = true;
        }
        any.then_some(combined)
    }

    pub fn selection_world_aabb(&self) -> Option<WorldRect> {
        self.world_aabb_for_ids(|id| self.selection.contains(id))
    }

    pub(crate) fn record_mindmap_branches(
        &mut self,
        mm: &blocksuite_playground_doc::read::SurfaceMindmap,
    ) {
        let Some(tree) = crate::surface::build_mindmap_tree(mm) else {
            return;
        };
        use super::MindmapNodeControls;
        use blocksuite_playground_doc::read::MindmapLayoutType::{Left, Right};

        let mut pending = vec![(&tree.root, mm.layout_type, 0, 0)];
        while let Some((node, direction, first_branch, depth)) = pending.pop() {
            self.mindmap_branches.push(
                node.id.clone(),
                MindmapNodeControls {
                    direction,
                    root: depth == 0,
                    child_count: node.children.len(),
                    collapsed: node.collapsed,
                    style: mm.style,
                    first_branch,
                    depth,
                },
            );
            pending.extend(node.children.iter().enumerate().map(|(index, child)| {
                if depth == 0 {
                    let side = if tree.left_ids.contains(&child.id) {
                        Left
                    } else {
                        Right
                    };
                    (child, side, index, depth + 1)
                } else {
                    (child, direction, first_branch, depth + 1)
                }
            }));
        }
        self.mindmap_branches.sort_unstable();
    }

    pub(crate) fn hovered_group(&self) -> Option<&str> {
        let hovered = self.hovered_item.as_deref()?;
        let item = self.painted_item(hovered)?;
        if item.kind == SpatialItemKind::Group {
            Some(hovered)
        } else {
            item.parent_group_id.as_deref()
        }
    }

    /// Whether any direct child of `group_id` is currently selected
    /// (`gfx/group/src/renderer/element-renderer.ts:34`).
    pub(crate) fn selection_contains_group_child(&self, group_id: &str) -> bool {
        if self.selection.is_empty() {
            return false;
        }
        self.painted_item(group_id).is_some_and(|group| {
            group
                .group_children
                .iter()
                .any(|cid| self.selection.contains(cid))
        })
    }

    /// Whether `group_id`'s external title is currently visible (unlocked, non-empty, and either
    /// selected, child-selected, or hovered).
    pub(crate) fn is_group_title_visible(&self, group_id: &str) -> bool {
        let Some(item) = self.painted_item(group_id) else {
            return false;
        };
        item.kind == SpatialItemKind::Group
            && !item.locked
            && item.title_pill_rect.is_some()
            && (self.hovered_group() == Some(group_id)
                || self.selection.contains(group_id)
                || self.selection_contains_group_child(group_id))
    }

    pub fn single_selected(&self) -> Option<&SpatialItemInfo> {
        if self.selection.len() != 1 {
            return None;
        }
        let id = self.selection.iter().next()?;
        self.painted_item(id)
    }

    /// Active resize mode for the current selection (`interactivity/manager.ts:905-928` handle
    /// intersection across selected non-connector items).
    pub fn selection_resize_mode(&self) -> ResizeMode {
        if self.selection.is_empty() {
            return ResizeMode::None;
        }
        if let Some(single) = self.single_selected() {
            return single.kind.resize_mode();
        }
        let mut mode: Option<ResizeMode> = None;
        for item in self.painted_items.iter() {
            if !self.selection.contains(&item.id) || item.kind == SpatialItemKind::Connector {
                continue;
            }
            mode = Some(match mode {
                Some(acc) => acc.intersect(item.kind.resize_mode()),
                None => item.kind.resize_mode(),
            });
        }
        mode.unwrap_or(ResizeMode::None)
    }

    /// True when `screen_pt` (window coordinates) lies inside the floating element toolbar or
    /// any open sub-popover/color-picker hitbox.
    pub fn point_in_toolbar(&self, screen_pt: Point<Pixels>, vp_origin: Point<Pixels>) -> bool {
        let vx = f32::from(screen_pt.x) - f32::from(vp_origin.x);
        let vy = f32::from(screen_pt.y) - f32::from(vp_origin.y);
        self.toolbar_hitboxes
            .iter()
            .any(|r| vx >= r.x && vx <= r.right() && vy >= r.y && vy <= r.bottom())
    }

    /// Resolve the active hover or gesture cursor for the Edgeless canvas at `screen_pt`.
    pub fn cursor_for_pointer(
        &self,
        screen_pt: Point<Pixels>,
        vp_origin: Point<Pixels>,
        viewport_width: f32,
        viewport_height: f32,
        camera: EdgelessCamera,
        readonly: bool,
    ) -> Option<CursorStyle> {
        if self.gesture.is_none() && self.point_in_toolbar(screen_pt, vp_origin) {
            return Some(CursorStyle::Arrow);
        }
        if let Some(gesture) = &self.gesture {
            return match gesture {
                EdgelessGesture::ResizeSelection {
                    handle, rotate_deg, ..
                } => Some(edgeless_handle_cursor(*handle, *rotate_deg)),
                EdgelessGesture::RotateSelection { .. }
                | EdgelessGesture::Pan { .. }
                | EdgelessGesture::DragSelection { .. }
                | EdgelessGesture::DragMindmapBranch(_)
                | EdgelessGesture::DragConnectorLabel(_) => Some(CursorStyle::ClosedHand),
                EdgelessGesture::CreateShape { .. }
                | EdgelessGesture::CreateFrame { .. }
                | EdgelessGesture::CreateNote { .. }
                | EdgelessGesture::CreateConnector { .. }
                | EdgelessGesture::DragConnectorEndpoint { .. }
                | EdgelessGesture::QuickConnect { .. }
                | EdgelessGesture::DrawStroke { .. }
                | EdgelessGesture::Erase { .. }
                | EdgelessGesture::RegionSelect { .. } => Some(CursorStyle::Crosshair),
                EdgelessGesture::Marquee { .. } | EdgelessGesture::SelectLabelText { .. } => None,
            };
        }
        if readonly || self.tool == EdgelessTool::Hand || self.space_pan {
            return Some(CursorStyle::OpenHand);
        }
        if self.tool == EdgelessTool::Select && self.inline_edit.is_none() {
            if self.hit_mindmap_add(screen_pt, vp_origin, camera).is_some() {
                return Some(CursorStyle::PointingHand);
            }
            if let Some(single) = self.single_selected()
                && hit_test_auto_complete_arrow(single, screen_pt, vp_origin, camera).is_some()
            {
                return Some(CursorStyle::PointingHand);
            }
            if let Some(handle) = self.hit_test_handles(
                screen_pt,
                vp_origin,
                viewport_width,
                viewport_height,
                camera,
            ) {
                let rot_deg = self.single_selected().map_or(0.0, |s| s.rotate_deg);
                return Some(edgeless_handle_cursor(handle, rot_deg));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edgeless::{DragItemInitial, EdgelessGesture, HandleKind};

    fn make_item(
        id: &str,
        kind: SpatialItemKind,
        rect: WorldRect,
        rotate_deg: f32,
    ) -> SpatialItemInfo {
        SpatialItemInfo {
            id: id.into(),
            kind,
            shape_type: (kind == SpatialItemKind::Shape)
                .then_some(blocksuite_playground_doc::read::ShapeType::Rect),
            surface_id: (kind == SpatialItemKind::Shape).then(|| "surf".into()),
            rect,
            rotate_deg,
            index: "a0".into(),
            scale: 1.0,
            stroke_width: 2.0,
            polyline: Vec::new(),
            frame_children: Vec::new(),
            group_children: Vec::new(),
            parent_group_id: None,
            title_pill_rect: None,
            locked: false,
            in_mindmap: false,
            is_mindmap_container: false,
        }
    }

    fn make_initial(item: &SpatialItemInfo) -> DragItemInitial {
        DragItemInitial {
            id: item.id.clone(),
            kind: item.kind,
            surface_id: item.surface_id.clone(),
            rect: item.rect,
            rotate_deg: item.rotate_deg,
            scale: item.scale,
            flavour: None,
            connector_source: None,
            connector_target: None,
            connector_label_xywh: None,
        }
    }

    fn assert_override_maps_eq(
        got: &BTreeMap<String, LiveGeomOverride>,
        expected: &BTreeMap<String, LiveGeomOverride>,
    ) {
        assert_eq!(got.len(), expected.len(), "override map len mismatch");
        for (k, v_got) in got {
            let v_exp = expected.get(k).unwrap_or_else(|| panic!("missing key {k}"));
            assert_eq!(v_got.rect.x.to_bits(), v_exp.rect.x.to_bits(), "{k}.rect.x");
            assert_eq!(v_got.rect.y.to_bits(), v_exp.rect.y.to_bits(), "{k}.rect.y");
            assert_eq!(v_got.rect.w.to_bits(), v_exp.rect.w.to_bits(), "{k}.rect.w");
            assert_eq!(v_got.rect.h.to_bits(), v_exp.rect.h.to_bits(), "{k}.rect.h");
            assert_eq!(
                v_got.rotate_deg.map(f32::to_bits),
                v_exp.rotate_deg.map(f32::to_bits),
                "{k}.rotate_deg"
            );
            assert_eq!(v_got.delta.0.to_bits(), v_exp.delta.0.to_bits(), "{k}.dx");
            assert_eq!(v_got.delta.1.to_bits(), v_exp.delta.1.to_bits(), "{k}.dy");
        }
    }

    fn assert_rect_bits_eq(got: Option<WorldRect>, expected: Option<WorldRect>, ctx: &str) {
        match (got, expected) {
            (Some(a), Some(b)) => {
                assert_eq!(a.x.to_bits(), b.x.to_bits(), "{ctx}.x");
                assert_eq!(a.y.to_bits(), b.y.to_bits(), "{ctx}.y");
                assert_eq!(a.w.to_bits(), b.w.to_bits(), "{ctx}.w");
                assert_eq!(a.h.to_bits(), b.h.to_bits(), "{ctx}.h");
            }
            (None, None) => {}
            _ => panic!("{ctx}: rect presence mismatch: got={got:?}, expected={expected:?}"),
        }
    }

    #[test]
    fn fill_live_overrides_reuses_keys_in_place_and_clears_on_set_change_or_end() {
        let items = vec![
            make_item(
                "sh-1",
                SpatialItemKind::Shape,
                WorldRect::new(10.0, 20.0, 80.0, 60.0),
                0.0,
            ),
            make_item(
                "sh-2",
                SpatialItemKind::Shape,
                WorldRect::new(120.0, 30.0, 90.0, 50.0),
                15.0,
            ),
            make_item(
                "note-1",
                SpatialItemKind::Note,
                WorldRect::new(300.0, 40.0, 240.0, 140.0),
                0.0,
            ),
            make_item(
                "mm-sib",
                SpatialItemKind::Shape,
                WorldRect::new(500.0, 50.0, 60.0, 40.0),
                0.0,
            ),
        ];
        let mut state = EdgelessAuthoringState {
            painted_items: items.clone().into(),
            stationary_mindmap_nodes: vec![(
                "mm".into(),
                "mm-sib".into(),
                WorldRect::new(510.0, 55.0, 60.0, 40.0),
                None,
            )],
            ..Default::default()
        };

        let init_a = vec![make_initial(&items[0]), make_initial(&items[1])];
        let mut scratch = BTreeMap::new();
        state.gesture = Some(EdgelessGesture::DragSelection {
            start_world: (0.0, 0.0),
            current_world: (10.0, 5.0),
            initial: init_a.clone(),
            shift: false,
            alt_clone: false,
            pending_dblclick: None,
        });
        state.fill_live_overrides(&mut scratch);
        let initial_ptrs: Vec<usize> = scratch.keys().map(|k| k.as_ptr() as usize).collect();
        assert_eq!(initial_ptrs.len(), 3);

        for step in 1..10 {
            state.gesture = Some(EdgelessGesture::DragSelection {
                start_world: (0.0, 0.0),
                current_world: (step as f32 * 7.5, -(step as f32) * 3.25),
                initial: init_a.clone(),
                shift: step % 2 == 0,
                alt_clone: false,
                pending_dblclick: None,
            });
            state.fill_live_overrides(&mut scratch);
            let ptrs: Vec<usize> = scratch.keys().map(|k| k.as_ptr() as usize).collect();
            assert_eq!(
                ptrs, initial_ptrs,
                "drag step {step} must reuse BTreeMap keys in place"
            );
            assert_override_maps_eq(&scratch, &state.live_overrides());
        }

        // Different selection with same cardinality replaces keys cleanly.
        let init_b = vec![make_initial(&items[0]), make_initial(&items[2])];
        state.gesture = Some(EdgelessGesture::DragSelection {
            start_world: (0.0, 0.0),
            current_world: (20.0, 12.0),
            initial: init_b.clone(),
            shift: false,
            alt_clone: false,
            pending_dblclick: None,
        });
        state.fill_live_overrides(&mut scratch);
        assert!(scratch.contains_key("note-1"));
        assert!(!scratch.contains_key("sh-2"));
        assert_override_maps_eq(&scratch, &state.live_overrides());

        // ResizeSelection reuses keys across consecutive frames.
        state.gesture = Some(EdgelessGesture::ResizeSelection {
            handle: HandleKind::SE,
            start_world: (540.0, 180.0),
            current_world: (560.0, 210.0),
            initial_box: WorldRect::new(10.0, 20.0, 530.0, 160.0),
            initial: init_b.clone(),
            shift: false,
            rotate_deg: 0.0,
        });
        state.fill_live_overrides(&mut scratch);
        let resize_ptrs: Vec<usize> = scratch.keys().map(|k| k.as_ptr() as usize).collect();
        state.gesture = Some(EdgelessGesture::ResizeSelection {
            handle: HandleKind::SE,
            start_world: (540.0, 180.0),
            current_world: (590.0, 230.0),
            initial_box: WorldRect::new(10.0, 20.0, 530.0, 160.0),
            initial: init_b,
            shift: true,
            rotate_deg: 0.0,
        });
        state.fill_live_overrides(&mut scratch);
        assert_eq!(
            scratch
                .keys()
                .map(|k| k.as_ptr() as usize)
                .collect::<Vec<_>>(),
            resize_ptrs
        );
        assert_override_maps_eq(&scratch, &state.live_overrides());

        // RotateSelection reuses single key across consecutive frames.
        state.gesture = Some(EdgelessGesture::RotateSelection {
            id: "sh-1".into(),
            surface_id: Some("surf".into()),
            is_block: false,
            center_world: (50.0, 50.0),
            start_angle: 0.0,
            initial_rotate: 0.0,
            current_rotate: 12.0,
        });
        state.fill_live_overrides(&mut scratch);
        let rot_ptr = scratch.keys().next().unwrap().as_ptr() as usize;
        state.gesture = Some(EdgelessGesture::RotateSelection {
            id: "sh-1".into(),
            surface_id: Some("surf".into()),
            is_block: false,
            center_world: (50.0, 50.0),
            start_angle: 0.0,
            initial_rotate: 0.0,
            current_rotate: 28.5,
        });
        state.fill_live_overrides(&mut scratch);
        assert_eq!(scratch.keys().next().unwrap().as_ptr() as usize, rot_ptr);
        assert_override_maps_eq(&scratch, &state.live_overrides());

        // Alt-clone and idle gesture clear scratch.
        state.gesture = Some(EdgelessGesture::DragSelection {
            start_world: (0.0, 0.0),
            current_world: (10.0, 10.0),
            initial: init_a,
            shift: false,
            alt_clone: true,
            pending_dblclick: None,
        });
        state.fill_live_overrides(&mut scratch);
        assert!(scratch.is_empty());

        state.gesture = None;
        state.fill_live_overrides(&mut scratch);
        assert!(scratch.is_empty());
    }

    #[test]
    fn zero_alloc_selection_bounds_and_rotate_match_live_overrides_across_gestures() {
        let items = vec![
            make_item(
                "sh-rot",
                SpatialItemKind::Shape,
                WorldRect::new(20.0, 30.0, 100.0, 40.0),
                25.0,
            ),
            make_item(
                "sh-tiny-rot",
                SpatialItemKind::Shape,
                WorldRect::new(150.0, 30.0, 60.0, 60.0),
                5e-4,
            ),
            make_item(
                "note-1",
                SpatialItemKind::Note,
                WorldRect::new(240.0, 40.0, 220.0, 120.0),
                0.0,
            ),
        ];
        let mut state = EdgelessAuthoringState {
            painted_items: items.clone().into(),
            stationary_mindmap_nodes: vec![(
                "mm".into(),
                "note-1".into(),
                WorldRect::new(260.0, 45.0, 220.0, 120.0),
                None,
            )],
            ..Default::default()
        };

        let cases: Vec<(&str, Vec<&str>, Option<EdgelessGesture>)> = vec![
            ("idle_rotated_single", vec!["sh-rot"], None),
            ("idle_subthreshold_rot", vec!["sh-tiny-rot"], None),
            (
                "single_drag",
                vec!["sh-rot"],
                Some(EdgelessGesture::DragSelection {
                    start_world: (0.0, 0.0),
                    current_world: (32.0, -14.0),
                    initial: vec![make_initial(&items[0])],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                }),
            ),
            (
                "multi_drag_shift_and_stationary",
                vec!["sh-rot", "note-1"],
                Some(EdgelessGesture::DragSelection {
                    start_world: (0.0, 0.0),
                    current_world: (48.0, 12.0),
                    initial: vec![make_initial(&items[0])],
                    shift: true,
                    alt_clone: false,
                    pending_dblclick: None,
                }),
            ),
            (
                "single_rotated_resize",
                vec!["sh-rot"],
                Some(EdgelessGesture::ResizeSelection {
                    handle: HandleKind::SE,
                    start_world: (120.0, 70.0),
                    current_world: (160.0, 100.0),
                    initial_box: items[0].rect,
                    initial: vec![make_initial(&items[0])],
                    shift: false,
                    rotate_deg: items[0].rotate_deg,
                }),
            ),
            (
                "multi_resize_with_note",
                vec!["sh-rot", "note-1"],
                Some(EdgelessGesture::ResizeSelection {
                    handle: HandleKind::E,
                    start_world: (460.0, 100.0),
                    current_world: (280.0, 100.0),
                    initial_box: WorldRect::new(20.0, 30.0, 440.0, 130.0),
                    initial: vec![make_initial(&items[0]), make_initial(&items[2])],
                    shift: false,
                    rotate_deg: 0.0,
                }),
            ),
            (
                "rotate_above_threshold",
                vec!["sh-rot"],
                Some(EdgelessGesture::RotateSelection {
                    id: "sh-rot".into(),
                    surface_id: Some("surf".into()),
                    is_block: false,
                    center_world: (70.0, 50.0),
                    start_angle: 0.0,
                    initial_rotate: 25.0,
                    current_rotate: 42.5,
                }),
            ),
            (
                "rotate_below_threshold",
                vec!["sh-rot"],
                Some(EdgelessGesture::RotateSelection {
                    id: "sh-rot".into(),
                    surface_id: Some("surf".into()),
                    is_block: false,
                    center_world: (70.0, 50.0),
                    start_angle: 0.0,
                    initial_rotate: 25.0,
                    current_rotate: 5e-4,
                }),
            ),
            (
                "rotate_mismatched_id",
                vec!["sh-rot"],
                Some(EdgelessGesture::RotateSelection {
                    id: "sh-tiny-rot".into(),
                    surface_id: Some("surf".into()),
                    is_block: false,
                    center_world: (180.0, 60.0),
                    start_angle: 0.0,
                    initial_rotate: 0.0,
                    current_rotate: 45.0,
                }),
            ),
        ];

        for (label, sel, gesture) in cases {
            state.selection = sel.into_iter().map(str::to_string).collect();
            state.gesture = gesture;

            let overrides = state.live_overrides();
            let expected_box = {
                let mut combined = WorldRect::default();
                let mut any = false;
                for item in state.painted_items.iter() {
                    if !state.selection.contains(&item.id) {
                        continue;
                    }
                    let rect = overrides.get(&item.id).map_or(item.rect, |o| o.rect);
                    combined = if any { combined.union(rect) } else { rect };
                    any = true;
                }
                any.then_some(combined)
            };
            let expected_aabb = {
                let mut combined = WorldRect::default();
                let mut any = false;
                for item in state.painted_items.iter() {
                    if !state.selection.contains(&item.id) && item.id != "note-1" {
                        continue;
                    }
                    let (rect, rot) = match overrides.get(&item.id) {
                        Some(o) => (o.rect, o.rotate_deg.unwrap_or(item.rotate_deg)),
                        None => (item.rect, item.rotate_deg),
                    };
                    let aabb = rotated_bounds(rect, rot);
                    combined = if any { combined.union(aabb) } else { aabb };
                    any = true;
                }
                any.then_some(combined)
            };
            let expected_rot = state
                .single_selected()
                .map(|s| {
                    overrides
                        .get(&s.id)
                        .and_then(|o| o.rotate_deg)
                        .unwrap_or(s.rotate_deg)
                })
                .filter(|r| r.abs() > 1e-3)
                .unwrap_or(0.0);

            assert_rect_bits_eq(state.selection_world_box(), expected_box, label);
            assert_rect_bits_eq(
                state.world_aabb_for_ids(|id| state.selection.contains(id) || id == "note-1"),
                expected_aabb,
                label,
            );
            assert_eq!(
                state.single_selected_live_rotate_deg().to_bits(),
                expected_rot.to_bits(),
                "{label}.rot"
            );
        }
    }
}
