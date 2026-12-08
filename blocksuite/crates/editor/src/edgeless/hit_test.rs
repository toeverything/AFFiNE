//! Edgeless selection state, reverse paint-order world hit-testing, and geometry helpers.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::{Rc, Weak},
};

use ui::{CursorStyle, Pixels, Point, point, px};

use super::{
    EdgelessCamera, EdgelessGesture, EdgelessInlineEdit, EdgelessLabelEditor, EdgelessProps,
    EdgelessTool, LiveGeomOverride, ResizeMode, ShapePreset, WorldRect, constrain_shift_drag,
    distance_to_polyline, edgeless_handle_cursor, point_in_rotated_rect, resized_rect_constrained,
    rotate_point_around, snap_connector_port_on_items,
};

/// Interactive handle on the current Edgeless selection box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleKind {
    NW,
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
    Rotate,
    DragHandle,
    ConnectorStart,
    ConnectorEnd,
}

impl HandleKind {
    pub const RESIZE_HANDLES: [Self; 8] = [
        Self::NW,
        Self::N,
        Self::NE,
        Self::E,
        Self::SE,
        Self::S,
        Self::SW,
        Self::W,
    ];

    pub fn snapshot_id(self) -> &'static str {
        match self {
            Self::NW => "edgeless.handle.nw",
            Self::N => "edgeless.handle.n",
            Self::NE => "edgeless.handle.ne",
            Self::E => "edgeless.handle.e",
            Self::SE => "edgeless.handle.se",
            Self::S => "edgeless.handle.s",
            Self::SW => "edgeless.handle.sw",
            Self::W => "edgeless.handle.w",
            Self::Rotate => "edgeless.handle.rotate",
            Self::DragHandle => "edgeless.drag_handle",
            Self::ConnectorStart => "edgeless.handle.connector_start",
            Self::ConnectorEnd => "edgeless.handle.connector_end",
        }
    }
}

/// Spatial item classification for hit-testing, handles, and mutations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpatialItemKind {
    Note,
    Frame,
    EdgelessText,
    SurfaceBlock,
    Shape,
    Connector,
    Brush,
    Highlighter,
    SurfaceText,
    Group,
}

/// Snapshot-derived world-space descriptor for one painted Edgeless item in paint order.
#[derive(Clone, Debug)]
pub struct SpatialItemInfo {
    pub id: String,
    pub kind: SpatialItemKind,
    pub shape_type: Option<blocksuite_playground_doc::read::ShapeType>,
    pub surface_id: Option<String>,
    pub rect: WorldRect,
    pub rotate_deg: f32,
    pub index: String,
    pub scale: f32,
    pub stroke_width: f32,
    pub polyline: Vec<(f32, f32)>,
    pub frame_children: Vec<String>,
    pub group_children: Vec<String>,
    pub parent_group_id: Option<String>,
    pub title_pill_rect: Option<WorldRect>,
    pub locked: bool,
    pub in_mindmap: bool,
}

/// Interactive authoring state owned by `EdgelessCanvasState`.
pub struct EdgelessAuthoringState {
    pub element_panel_anchor: Option<(super::EdgelessCamera, BTreeSet<String>)>,
    pub tool: EdgelessTool,
    /// Default properties of new elements: this session's recent ones over the settings.
    pub props: EdgelessProps,
    pub shape_picker_open: bool,
    pub open_sub_menu: Option<super::ElementSubMenu>,
    pub custom_color_hex: String,
    pub custom_color_editing: bool,
    pub hovered_note_slice: Option<(String, usize)>,
    /// The note whose slicer `K` or `-` turned on. Any other selection turns it off.
    pub note_slicer: Option<String>,
    pub link_picker: Option<super::LinkPicker>,
    pub(super) image_ids: BTreeSet<String>,
    pub hovered_item: Option<String>,
    /// Display positions of stationary siblings in an auto-laid-out tree during a drag.
    pub stationary_mindmap_nodes: Vec<(String, String, WorldRect, Option<serde_json::Value>)>,
    pub(super) mindmap_branches: BTreeMap<String, (bool, bool)>,
    pub quick_connect_hover: Option<super::QuickConnectHoverState>,
    pub toolbar_hitboxes: Vec<crate::block_flow::FlowRect>,
    pub last_frame_now_ms: f64,
    pub selection: BTreeSet<String>,
    pub gesture: Option<EdgelessGesture>,
    pub inline_edit: Option<EdgelessInlineEdit>,
    pub space_pan: bool,
    pub hover_cursor: Option<CursorStyle>,
    pub next_id_seq: u64,
    /// Items in exact paint order from the most recent rendered frame.
    pub painted_items: Rc<[SpatialItemInfo]>,
    pub(super) painted_index_by_id: Rc<HashMap<String, usize>>,
    pub(super) painted_index_owner: Option<Weak<[SpatialItemInfo]>>,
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
            note_slicer: None,
            link_picker: None,
            image_ids: BTreeSet::new(),
            hovered_item: None,
            stationary_mindmap_nodes: Vec::new(),
            mindmap_branches: BTreeMap::new(),
            quick_connect_hover: None,
            toolbar_hitboxes: Vec::new(),
            last_frame_now_ms: 0.0,
            selection: BTreeSet::new(),
            gesture: None,
            inline_edit: None,
            space_pan: false,
            hover_cursor: None,
            next_id_seq: 0,
            painted_items: Rc::from([]),
            painted_index_by_id: Rc::new(HashMap::new()),
            painted_index_owner: None,
        }
    }
}

impl EdgelessAuthoringState {
    pub(super) fn set_painted_items(
        &mut self,
        items: Rc<[SpatialItemInfo]>,
        index: Rc<HashMap<String, usize>>,
    ) {
        self.painted_index_owner = Some(Rc::downgrade(&items));
        self.painted_items = items;
        self.painted_index_by_id = index;
    }
    pub(super) fn painted_item(&self, id: &str) -> Option<&SpatialItemInfo> {
        if self
            .painted_index_owner
            .as_ref()
            .is_some_and(|o| std::ptr::eq(o.as_ptr(), Rc::as_ptr(&self.painted_items)))
        {
            return self
                .painted_index_by_id
                .get(id)
                .and_then(|&i| self.painted_items.get(i));
        }
        self.painted_items.iter().find(|i| i.id == id)
    }
    pub fn selection_is_locked(&self) -> bool {
        self.painted_items
            .iter()
            .any(|i| self.selection.contains(&i.id) && i.locked)
    }
    pub fn reset_transient(&mut self) {
        self.gesture = None;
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

    /// Compute live per-item geometry overrides for an active drag/resize/rotate gesture.
    pub fn live_overrides(&self) -> BTreeMap<String, LiveGeomOverride> {
        let mut out = BTreeMap::new();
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
                    return out;
                }
                let (dx, dy) = if *shift {
                    constrain_shift_drag(*start_world, *current_world)
                } else {
                    (
                        current_world.0 - start_world.0,
                        current_world.1 - start_world.1,
                    )
                };
                for (_, id, rect, _) in &self.stationary_mindmap_nodes {
                    out.insert(
                        id.clone(),
                        LiveGeomOverride {
                            rect: *rect,
                            rotate_deg: None,
                            delta: (0., 0.),
                        },
                    );
                }
                for item in initial {
                    out.insert(
                        item.id.clone(),
                        LiveGeomOverride {
                            rect: WorldRect::new(
                                item.rect.x + dx,
                                item.rect.y + dy,
                                item.rect.w,
                                item.rect.h,
                            ),
                            rotate_deg: None,
                            delta: (dx, dy),
                        },
                    );
                }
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
                let min_w = if initial.len() == 1 && initial[0].kind == SpatialItemKind::Note {
                    super::NOTE_MIN_WIDTH
                } else {
                    24.0
                };
                let lock_ratio = *shift
                    || initial
                        .iter()
                        .any(|it| it.kind.locks_ratio_on_handle(*handle));
                let new_box = resized_rect_constrained(
                    *initial_box,
                    *handle,
                    *start_world,
                    *current_world,
                    min_w,
                    24.0,
                    lock_ratio,
                    *rotate_deg,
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
                for item in initial {
                    let (nx, ny, nw, nh) = if initial.len() == 1 && rotate_deg.abs() > 1e-3 {
                        (new_box.x, new_box.y, new_box.w, new_box.h)
                    } else {
                        let nx = new_box.x + (item.rect.x - initial_box.x) * sx;
                        let ny = new_box.y + (item.rect.y - initial_box.y) * sy;
                        let item_min_w = if item.kind == SpatialItemKind::Note {
                            super::NOTE_MIN_WIDTH
                        } else {
                            16.0
                        };
                        let nw = (item.rect.w * sx).max(item_min_w);
                        let nh = (item.rect.h * sy).max(16.0);
                        (nx, ny, nw, nh)
                    };
                    out.insert(
                        item.id.clone(),
                        LiveGeomOverride {
                            rect: WorldRect::new(nx, ny, nw, nh),
                            rotate_deg: None,
                            delta: (0.0, 0.0),
                        },
                    );
                }
            }
            Some(EdgelessGesture::RotateSelection {
                id, current_rotate, ..
            }) => {
                if let Some(info) = self.painted_item(id) {
                    out.insert(
                        id.clone(),
                        LiveGeomOverride {
                            rect: info.rect,
                            rotate_deg: Some(*current_rotate as f32),
                            delta: (0.0, 0.0),
                        },
                    );
                }
            }
            _ => {}
        }
        out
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
        let overrides = self.live_overrides();
        let mut combined = WorldRect::default();
        let mut any = false;
        for item in self.painted_items.iter() {
            if !self.selection.contains(&item.id) {
                continue;
            }
            let rect = overrides.get(&item.id).map_or(item.rect, |o| o.rect);
            combined = if any { combined.union(rect) } else { rect };
            any = true;
        }
        any.then_some(combined)
    }

    /// World-space axis-aligned bounding box covering all selected items after rotation.
    /// World-space bounding box of every painted item matched by `include`, using live bounds.
    pub fn world_aabb_for_ids(&self, mut include: impl FnMut(&str) -> bool) -> Option<WorldRect> {
        let overrides = self.live_overrides();
        let mut combined = WorldRect::default();
        let mut any = false;
        for item in self.painted_items.iter() {
            if !include(&item.id) {
                continue;
            }
            let (rect, rotate_deg) = match overrides.get(&item.id) {
                Some(o) => (o.rect, o.rotate_deg.unwrap_or(item.rotate_deg)),
                None => (item.rect, item.rotate_deg),
            };
            let aabb = super::rotated_bounds(rect, rotate_deg);
            combined = if any { combined.union(aabb) } else { aabb };
            any = true;
        }
        any.then_some(combined)
    }

    pub fn selection_world_aabb(&self) -> Option<WorldRect> {
        self.world_aabb_for_ids(|id| self.selection.contains(id))
    }

    pub(super) fn record_mindmap_branches(
        &mut self,
        mm: &blocksuite_playground_doc::read::SurfaceMindmap,
    ) {
        let Some(tree) = crate::surface::build_mindmap_tree(mm) else {
            return;
        };
        let mut pending = vec![(&tree.root, tree.right_ids.is_empty())];
        while let Some((node, left)) = pending.pop() {
            if !node.children.is_empty() {
                self.mindmap_branches
                    .insert(node.id.clone(), (node.collapsed, left));
                pending.extend(node.children.iter().map(|child| {
                    (
                        child,
                        if node.id == tree.root.id {
                            tree.left_ids.contains(&child.id)
                        } else {
                            left
                        },
                    )
                }));
            }
        }
    }

    pub(super) fn mindmap_buttons(
        &self,
        zoom: f32,
    ) -> impl Iterator<Item = (&str, f32, f32, bool)> {
        self.painted_items.iter().filter_map(move |item| {
            let &(collapsed, left) = self.mindmap_branches.get(&item.id)?;
            if item.locked
                || self.inline_edit.is_some()
                || self.tool != EdgelessTool::Select
                || (self.hovered_item.as_ref() != Some(&item.id)
                    && !self.selection.contains(&item.id))
            {
                return None;
            }
            let offset = 8.0 / zoom;
            let x = if left {
                item.rect.x - offset
            } else {
                item.rect.right() + offset
            };
            Some((item.id.as_str(), x, item.rect.center().1, collapsed))
        })
    }

    pub fn hit_mindmap_button(&self, x: f32, y: f32, zoom: f32) -> Option<String> {
        self.mindmap_buttons(zoom)
            .find(|(_, bx, by, _)| (x - bx).hypot(y - by) * zoom <= 12.0)
            .map(|(id, ..)| id.to_owned())
    }

    pub(super) fn hovered_group(&self) -> Option<&str> {
        let hovered = self.hovered_item.as_deref()?;
        let item = self.painted_item(hovered)?;
        if item.kind == SpatialItemKind::Group {
            Some(hovered)
        } else {
            item.parent_group_id.as_deref()
        }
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
                | EdgelessGesture::DragSelection { .. } => Some(CursorStyle::ClosedHand),
                EdgelessGesture::CreateShape { .. }
                | EdgelessGesture::CreateFrame { .. }
                | EdgelessGesture::CreateNote { .. }
                | EdgelessGesture::CreateConnector { .. }
                | EdgelessGesture::DragConnectorEndpoint { .. }
                | EdgelessGesture::QuickConnect { .. }
                | EdgelessGesture::DrawStroke { .. }
                | EdgelessGesture::Erase { .. } => Some(CursorStyle::Crosshair),
                EdgelessGesture::Marquee { .. } | EdgelessGesture::SelectLabelText { .. } => None,
            };
        }
        if readonly || self.tool == EdgelessTool::Hand || self.space_pan {
            return Some(CursorStyle::OpenHand);
        }
        if self.tool == EdgelessTool::Select && self.inline_edit.is_none() {
            if let Some(single) = self.single_selected()
                && super::hit_test_auto_complete_arrow(single, screen_pt, vp_origin, camera)
                    .is_some()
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

    /// Hit-test active selection handles in screen space (`vp_origin`-relative).
    pub fn hit_test_handles(
        &self,
        screen_pt: Point<Pixels>,
        vp_origin: Point<Pixels>,
        viewport_width: f32,
        viewport_height: f32,
        camera: EdgelessCamera,
    ) -> Option<HandleKind> {
        if self.selection_is_locked() {
            return None;
        }
        let sel_box = self.selection_world_box()?;
        let tl = camera.world_to_screen(point(px(sel_box.x), px(sel_box.y)), vp_origin);
        let br =
            camera.world_to_screen(point(px(sel_box.right()), px(sel_box.bottom())), vp_origin);
        let x0 = f32::from(tl.x);
        let y0 = f32::from(tl.y);
        let x1 = f32::from(br.x);
        let y1 = f32::from(br.y);
        let mx = (x0 + x1) * 0.5;
        let my = (y0 + y1) * 0.5;
        let px_s = f32::from(screen_pt.x);
        let py_s = f32::from(screen_pt.y);

        let single = self.single_selected();
        let rot_deg = single
            .filter(|s| s.rotate_deg.abs() > 1e-3)
            .map_or(0.0, |s| s.rotate_deg);
        let (rx_pt, ry_pt) = if rot_deg.abs() > 1e-3 {
            rotate_point_around(px_s, py_s, mx, my, -rot_deg)
        } else {
            (px_s, py_s)
        };

        // Edgeless gfx 2x3 drag handle left of single selected block (matches overlay.rs clamp).
        if let Some(single) = single
            && single.kind.has_gfx_drag_handle()
        {
            let vp_x = f32::from(vp_origin.x);
            let vp_y = f32::from(vp_origin.y);
            let hx = (x0 - vp_x - 20.0)
                .clamp(4.0, (viewport_width - 18.0).max(4.0))
                .round()
                + vp_x;
            let hy = (y0 - vp_y)
                .clamp(4.0, (viewport_height - 28.0).max(4.0))
                .round()
                + vp_y;
            if px_s >= hx && px_s <= hx + 14.0 && py_s >= hy && py_s <= hy + 24.0 {
                return Some(HandleKind::DragHandle);
            }
        }

        // Connector start/end endpoint handles for single selected connector.
        if let Some(single) = single
            && single.kind == SpatialItemKind::Connector
            && single.polyline.len() >= 2
            && let (Some(&start_pt), Some(&end_pt)) =
                (single.polyline.first(), single.polyline.last())
        {
            let start_s = camera.world_to_screen(point(px(start_pt.0), px(start_pt.1)), vp_origin);
            let end_s = camera.world_to_screen(point(px(end_pt.0), px(end_pt.1)), vp_origin);
            if (px_s - f32::from(start_s.x)).hypot(py_s - f32::from(start_s.y)) <= 10.0 {
                return Some(HandleKind::ConnectorStart);
            }
            if (px_s - f32::from(end_s.x)).hypot(py_s - f32::from(end_s.y)) <= 10.0 {
                return Some(HandleKind::ConnectorEnd);
            }
        }

        let resize_mode = self.selection_resize_mode();
        let rotatable = single.is_some_and(|s| self.can_rotate(s));
        if resize_mode == ResizeMode::None && !rotatable {
            return None;
        }

        // Corner handles (14x14px) have higher priority than full-edge bands and outer rotation zones.
        let corners = [
            (HandleKind::NW, x0, y0, -1.0_f32, -1.0_f32),
            (HandleKind::NE, x1, y0, 1.0_f32, -1.0_f32),
            (HandleKind::SE, x1, y1, 1.0_f32, 1.0_f32),
            (HandleKind::SW, x0, y1, -1.0_f32, 1.0_f32),
        ];
        for (kind, hx, hy, _, _) in corners {
            if resize_mode.allows_handle(kind)
                && (rx_pt - hx).abs() <= 7.0
                && (ry_pt - hy).abs() <= 7.0
            {
                return Some(kind);
            }
        }

        // Full-length 8px edge resize bands (+/-4px perpendicular to each allowed edge).
        const EDGE_HALF: f32 = 4.0;
        for (kind, perp, along, lo, hi) in [
            (HandleKind::N, (ry_pt - y0).abs(), rx_pt, x0, x1),
            (HandleKind::S, (ry_pt - y1).abs(), rx_pt, x0, x1),
            (HandleKind::W, (rx_pt - x0).abs(), ry_pt, y0, y1),
            (HandleKind::E, (rx_pt - x1).abs(), ry_pt, y0, y1),
        ] {
            if resize_mode.allows_handle(kind) && perp <= EDGE_HALF && along >= lo && along <= hi {
                return Some(kind);
            }
        }

        // Invisible outer-corner rotation hot zones (18px outward quadrant, non-overlapping with corners/edges).
        if rotatable {
            for (_, cx, cy, sx, sy) in corners {
                let ox = (rx_pt - cx) * sx;
                let oy = (ry_pt - cy) * sy;
                if (0.0..=18.0).contains(&ox) && (0.0..=18.0).contains(&oy) {
                    return Some(HandleKind::Rotate);
                }
            }
        }
        None
    }

    /// Top-to-bottom hit-testing in exact reverse `edgeless_order.rs` paint order.
    pub fn hit_test_world(
        &self,
        world_x: f32,
        world_y: f32,
        zoom: f32,
    ) -> Option<&SpatialItemInfo> {
        let inv_zoom = 1.0 / zoom.max(0.1);
        for item in self.painted_items.iter().rev() {
            match item.kind {
                SpatialItemKind::Shape
                | SpatialItemKind::SurfaceText
                | SpatialItemKind::EdgelessText
                | SpatialItemKind::SurfaceBlock => {
                    if point_in_rotated_rect(world_x, world_y, item.rect, item.rotate_deg) {
                        return Some(item);
                    }
                }
                SpatialItemKind::Note => {
                    if world_x >= item.rect.x
                        && world_x <= item.rect.right()
                        && world_y >= item.rect.y
                        && world_y <= item.rect.bottom()
                    {
                        return Some(item);
                    }
                }
                SpatialItemKind::Connector
                | SpatialItemKind::Brush
                | SpatialItemKind::Highlighter => {
                    let threshold = (item.stroke_width * 0.5 + 6.0 * inv_zoom).max(6.0);
                    if !item.polyline.is_empty() {
                        if distance_to_polyline((world_x, world_y), &item.polyline) <= threshold {
                            return Some(item);
                        }
                    } else if world_x >= item.rect.x - threshold
                        && world_x <= item.rect.right() + threshold
                        && world_y >= item.rect.y - threshold
                        && world_y <= item.rect.bottom() + threshold
                    {
                        return Some(item);
                    }
                }
                SpatialItemKind::Frame => {
                    // Frame hit-tests on its title pill and border so clicking inside an
                    // unselected frame can hit inner items or start a marquee selection.
                    if let Some(pill) = item.title_pill_rect
                        && world_x >= pill.x
                        && world_x <= pill.right()
                        && world_y >= pill.y
                        && world_y <= pill.bottom()
                    {
                        return Some(item);
                    }
                    let tol = (8.0 * inv_zoom).max(6.0);
                    let in_outer = world_x >= item.rect.x - tol
                        && world_x <= item.rect.right() + tol
                        && world_y >= item.rect.y - tol
                        && world_y <= item.rect.bottom() + tol;
                    let in_inner = world_x > item.rect.x + tol
                        && world_x < item.rect.right() - tol
                        && world_y > item.rect.y + tol
                        && world_y < item.rect.bottom() - tol;
                    if in_outer && !in_inner {
                        return Some(item);
                    }
                }
                SpatialItemKind::Group => {
                    if item
                        .title_pill_rect
                        .is_some_and(|rect| point_in_rotated_rect(world_x, world_y, rect, 0.0))
                    {
                        return Some(item);
                    }
                }
            }
        }
        None
    }

    /// Snap a world coordinate to any connectable element (`Shape | Note | EdgelessText | Frame`).
    pub fn snap_connector_port(
        &self,
        world_x: f32,
        world_y: f32,
        zoom: f32,
        exclude_id: Option<&str>,
    ) -> Option<(String, [f64; 2], (f32, f32))> {
        snap_connector_port_on_items(&self.painted_items, world_x, world_y, zoom, exclude_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        surface::{WorldBounds, layout_surface},
        theme::PlaygroundTheme,
    };
    use blocksuite_playground_doc::{
        read::{BlockContent, SurfaceElementKind},
        schema::{BlockSpec, ConnectorEndpointSpec, SurfaceElementSpec},
        session::PageDocSession,
    };
    use std::collections::BTreeMap;
    use ui::{AppContext, Application, HeadlessPlatform};

    #[test]
    fn reverse_paint_order_hit_test_handles_rotated_obb_polyline_and_frame_border() {
        let mut state = EdgelessAuthoringState::default();
        state.painted_items = vec![
            SpatialItemInfo {
                id: "frame1".into(),
                kind: SpatialItemKind::Frame,
                shape_type: None,
                surface_id: None,
                rect: WorldRect::new(0.0, 0.0, 400.0, 300.0),
                rotate_deg: 0.0,
                index: "a0".into(),
                scale: 1.0,
                stroke_width: 1.0,
                polyline: vec![],
                frame_children: vec!["rot_shape".into()],
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: Some(WorldRect::new(0.0, -28.0, 80.0, 22.0)),
                locked: false,
                in_mindmap: false,
            },
            SpatialItemInfo {
                id: "rot_shape".into(),
                kind: SpatialItemKind::Shape,
                shape_type: Some(blocksuite_playground_doc::read::ShapeType::Rect),
                surface_id: Some("surf".into()),
                rect: WorldRect::new(100.0, 100.0, 100.0, 40.0),
                rotate_deg: 90.0,
                index: "a1".into(),
                scale: 1.0,
                stroke_width: 2.0,
                polyline: vec![],
                frame_children: vec![],
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: None,
                locked: false,
                in_mindmap: false,
            },
            SpatialItemInfo {
                id: "brush1".into(),
                kind: SpatialItemKind::Brush,
                shape_type: None,
                surface_id: Some("surf".into()),
                rect: WorldRect::new(250.0, 50.0, 100.0, 10.0),
                rotate_deg: 0.0,
                index: "a2".into(),
                scale: 1.0,
                stroke_width: 4.0,
                polyline: vec![(250.0, 55.0), (350.0, 55.0)],
                frame_children: vec![],
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: None,
                locked: false,
                in_mindmap: false,
            },
        ]
        .into();
        // Clicking empty interior of frame does NOT hit frame (allows marquee).
        assert!(state.hit_test_world(50.0, 50.0, 1.0).is_none());
        // Clicking frame title pill hits frame.
        assert_eq!(state.hit_test_world(20.0, -15.0, 1.0).unwrap().id, "frame1");
        // Clicking frame border hits frame.
        assert_eq!(state.hit_test_world(2.0, 150.0, 1.0).unwrap().id, "frame1");
        // Rotated 90° around (150, 120): (150, 75) is inside rotated 100x40 box!
        assert_eq!(
            state.hit_test_world(150.0, 75.0, 1.0).unwrap().id,
            "rot_shape"
        );
        // Polyline hit within stroke_width/2 + 6px.
        assert_eq!(state.hit_test_world(300.0, 58.0, 1.0).unwrap().id, "brush1");
        assert!(state.hit_test_world(300.0, 75.0, 1.0).is_none());
    }

    #[test]
    fn hit_test_world_hits_shapes_and_routed_element_bound_connector() {
        let mut page = PageDocSession::new("p1", 1).unwrap();
        page.add_block(
            "page-1",
            BlockSpec::Page {
                title: "Test".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        let surf = page.ensure_surface_block(2).unwrap();
        page.add_surface_element(
            &surf,
            "collect",
            "a0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[818,522,150,82]".into(),
                seed: 31,
                filled: true,
                text: Some("Collect".into()),
            },
            3,
        )
        .unwrap();
        page.add_surface_element(
            &surf,
            "review",
            "a1",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[988,722,156,74]".into(),
                seed: 37,
                filled: true,
                text: Some("Review".into()),
            },
            4,
        )
        .unwrap();
        page.add_surface_element(
            &surf,
            "handoff",
            "a2",
            SurfaceElementSpec::Connector {
                mode: 1,
                seed: 41,
                source: ConnectorEndpointSpec::element("collect", Some([1.0, 0.5])),
                target: ConnectorEndpointSpec::element("review", Some([0.5, 0.0])),
                text: Some("Synthesize".into()),
                label_xywh: None,
            },
            5,
        )
        .unwrap();
        let snap = page.read_page_snapshot().unwrap();
        let surf_node = snap
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find(|c| c.id == surf)
            .unwrap();
        let BlockContent::Surface { elements, .. } = &surf_node.content else {
            unreachable!()
        };

        let platform = HeadlessPlatform::new(64, 64, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let hits: Vec<(&str, Option<String>)> = app.update(|cx| {
            let win = cx
                .open_window(Default::default(), |_, cx| cx.new(|_| ui::Empty))
                .unwrap();
            let layout = win
                .update(cx, |_, window, _| {
                    layout_surface(
                        elements,
                        &BTreeMap::<String, WorldBounds>::new(),
                        PlaygroundTheme::Light,
                        window,
                    )
                })
                .unwrap();
            let mut st = EdgelessAuthoringState::default();
            let mut items = Vec::new();
            for (idx, id) in layout.item_ids().enumerate() {
                let el = elements.iter().find(|e| e.id == id).unwrap();
                let (kind, rect) = match &el.kind {
                    SurfaceElementKind::Shape(s) => (
                        SpatialItemKind::Shape,
                        WorldRect::new(
                            s.xywh[0] as f32,
                            s.xywh[1] as f32,
                            s.xywh[2] as f32,
                            s.xywh[3] as f32,
                        ),
                    ),
                    SurfaceElementKind::Connector(_) => {
                        (SpatialItemKind::Connector, WorldRect::default())
                    }
                    _ => continue,
                };
                items.push(SpatialItemInfo {
                    id: id.to_string(),
                    kind,
                    shape_type: match &el.kind {
                        SurfaceElementKind::Shape(s) => Some(s.shape_type),
                        _ => None,
                    },
                    surface_id: Some(surf.clone()),
                    rect,
                    rotate_deg: el.rotate as f32,
                    index: el.index.clone(),
                    scale: 1.0,
                    stroke_width: layout.item_stroke_width(idx),
                    polyline: layout.item_polyline(idx).to_vec(),
                    frame_children: Vec::new(),
                    group_children: Vec::new(),
                    parent_group_id: None,
                    title_pill_rect: None,
                    locked: false,
                    in_mindmap: false,
                });
            }
            st.painted_items = items.into();
            [
                ("connector_mid", (1066.0, 640.0)),
                ("collect_shape", (893.0, 563.0)),
                ("review_shape", (1066.0, 759.0)),
                ("empty_canvas", (50.0, 50.0)),
            ]
            .into_iter()
            .map(|(case, (wx, wy))| (case, st.hit_test_world(wx, wy, 1.0).map(|it| it.id.clone())))
            .collect()
        });
        assert_eq!(
            hits,
            vec![
                ("connector_mid", Some("handoff".to_string())),
                ("collect_shape", Some("collect".to_string())),
                ("review_shape", Some("review".to_string())),
                ("empty_canvas", None),
            ]
        );
    }

    #[test]
    fn selection_handles_full_edge_corner_priority_outer_rotate_and_resize_mode_matrix() {
        let mk_item =
            |id: &str, kind: SpatialItemKind, rect: WorldRect, rotate_deg: f32| SpatialItemInfo {
                id: id.into(),
                kind,
                shape_type: (kind == SpatialItemKind::Shape)
                    .then_some(blocksuite_playground_doc::read::ShapeType::Rect),
                surface_id: (!kind.is_block()).then(|| "surf".into()),
                rect,
                rotate_deg,
                index: "a0".into(),
                scale: 1.0,
                stroke_width: 2.0,
                polyline: if kind == SpatialItemKind::Connector {
                    vec![(rect.x, rect.y), (rect.right(), rect.bottom())]
                } else {
                    Vec::new()
                },
                frame_children: Vec::new(),
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: None,
                locked: false,
                in_mindmap: false,
            };

        let rect = WorldRect::new(100.0, 100.0, 200.0, 120.0);
        let cam = EdgelessCamera {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 1.0,
        };
        let vp_origin = point(px(0.0), px(0.0));

        // 1. Full-edge hits at 30% from corner + corner priority + outer-corner rotation on Shape.
        let mut st = EdgelessAuthoringState::default();
        st.painted_items = vec![mk_item("s1", SpatialItemKind::Shape, rect, 0.0)].into();
        st.selection.insert("s1".into());
        let shape_cases: &[(&str, (f32, f32), Option<HandleKind>)] = &[
            ("north_30pct", (160.0, 100.0), Some(HandleKind::N)),
            ("south_30pct", (160.0, 220.0), Some(HandleKind::S)),
            ("west_30pct", (100.0, 136.0), Some(HandleKind::W)),
            ("east_30pct", (300.0, 136.0), Some(HandleKind::E)),
            (
                "nw_priority_over_edge",
                (103.0, 102.0),
                Some(HandleKind::NW),
            ),
            (
                "ne_priority_over_edge",
                (297.0, 102.0),
                Some(HandleKind::NE),
            ),
            (
                "se_priority_over_edge",
                (297.0, 218.0),
                Some(HandleKind::SE),
            ),
            (
                "sw_priority_over_edge",
                (103.0, 218.0),
                Some(HandleKind::SW),
            ),
            (
                "outer_nw_rotate_8px",
                (92.0, 92.0),
                Some(HandleKind::Rotate),
            ),
            (
                "outer_ne_rotate_8px",
                (308.0, 92.0),
                Some(HandleKind::Rotate),
            ),
            (
                "outer_se_rotate_8px",
                (308.0, 228.0),
                Some(HandleKind::Rotate),
            ),
            (
                "outer_sw_rotate_8px",
                (92.0, 228.0),
                Some(HandleKind::Rotate),
            ),
            ("interior_miss", (200.0, 160.0), None),
        ];
        for &(label, (x, y), expected) in shape_cases {
            let got = st.hit_test_handles(point(px(x), px(y)), vp_origin, 1280.0, 800.0, cam);
            assert_eq!(got, expected, "shape case {label}");
        }

        // 2. ResizeMode matrix across Note, Shape, EdgelessText, Image(SurfaceBlock), Frame, Connector.
        let mode_cases: &[(
            SpatialItemKind,
            ResizeMode,
            Option<HandleKind>, // NW corner
            Option<HandleKind>, // N edge 30%
            Option<HandleKind>, // E edge 30%
            Option<HandleKind>, // outer NW 8px rotate
        )] = &[
            (
                SpatialItemKind::Note,
                ResizeMode::Edge,
                Some(HandleKind::W),
                None,
                Some(HandleKind::E),
                None,
            ),
            (
                SpatialItemKind::Shape,
                ResizeMode::All,
                Some(HandleKind::NW),
                Some(HandleKind::N),
                Some(HandleKind::E),
                Some(HandleKind::Rotate),
            ),
            (
                SpatialItemKind::Frame,
                ResizeMode::All,
                Some(HandleKind::NW),
                Some(HandleKind::N),
                Some(HandleKind::E),
                None,
            ),
            (
                SpatialItemKind::EdgelessText,
                ResizeMode::EdgeAndCorner,
                Some(HandleKind::NW),
                None,
                Some(HandleKind::E),
                Some(HandleKind::Rotate),
            ),
            (
                SpatialItemKind::SurfaceBlock,
                ResizeMode::All,
                Some(HandleKind::NW),
                Some(HandleKind::N),
                Some(HandleKind::E),
                Some(HandleKind::Rotate),
            ),
            (
                SpatialItemKind::Connector,
                ResizeMode::None,
                Some(HandleKind::ConnectorStart),
                None,
                None,
                None,
            ),
        ];
        for &(kind, exp_mode, exp_nw, exp_n, exp_e, exp_rot) in mode_cases {
            let mut m = EdgelessAuthoringState::default();
            if kind == SpatialItemKind::SurfaceBlock {
                m.image_ids.insert("item".into());
            }
            m.painted_items = vec![mk_item("item", kind, rect, 0.0)].into();
            m.selection.insert("item".into());
            assert_eq!(m.selection_resize_mode(), exp_mode, "mode for {kind:?}");
            assert_eq!(
                m.hit_test_handles(point(px(100.0), px(100.0)), vp_origin, 1280.0, 800.0, cam),
                exp_nw,
                "nw for {kind:?}"
            );
            assert_eq!(
                m.hit_test_handles(point(px(160.0), px(100.0)), vp_origin, 1280.0, 800.0, cam),
                exp_n,
                "n edge for {kind:?}"
            );
            assert_eq!(
                m.hit_test_handles(point(px(300.0), px(136.0)), vp_origin, 1280.0, 800.0, cam),
                exp_e,
                "e edge for {kind:?}"
            );
            assert_eq!(
                m.hit_test_handles(point(px(92.0), px(92.0)), vp_origin, 1280.0, 800.0, cam),
                exp_rot,
                "outer rotate for {kind:?}"
            );
        }

        // 3. Multi-selection intersects allowed handles (`Shape + Shape => All`, `Shape + Note => Edge`, no outer rotate).
        let mut multi_shapes = EdgelessAuthoringState::default();
        multi_shapes.painted_items = vec![
            mk_item(
                "s1",
                SpatialItemKind::Shape,
                WorldRect::new(100.0, 100.0, 80.0, 80.0),
                0.0,
            ),
            mk_item(
                "s2",
                SpatialItemKind::Shape,
                WorldRect::new(220.0, 120.0, 80.0, 100.0),
                0.0,
            ),
        ]
        .into();
        multi_shapes.selection.insert("s1".into());
        multi_shapes.selection.insert("s2".into());
        assert_eq!(multi_shapes.selection_resize_mode(), ResizeMode::All);
        assert_eq!(
            multi_shapes.hit_test_handles(
                point(px(100.0), px(100.0)),
                vp_origin,
                1280.0,
                800.0,
                cam
            ),
            Some(HandleKind::NW)
        );
        assert_eq!(
            multi_shapes.hit_test_handles(
                point(px(160.0), px(100.0)),
                vp_origin,
                1280.0,
                800.0,
                cam
            ),
            Some(HandleKind::N)
        );
        assert_eq!(
            multi_shapes.hit_test_handles(point(px(92.0), px(92.0)), vp_origin, 1280.0, 800.0, cam),
            None
        );

        let mut multi = EdgelessAuthoringState::default();
        multi.painted_items = vec![
            mk_item(
                "a",
                SpatialItemKind::Shape,
                WorldRect::new(100.0, 100.0, 80.0, 80.0),
                0.0,
            ),
            mk_item(
                "b",
                SpatialItemKind::Note,
                WorldRect::new(220.0, 120.0, 80.0, 100.0),
                0.0,
            ),
        ]
        .into();
        multi.selection.insert("a".into());
        multi.selection.insert("b".into());
        assert_eq!(multi.selection_resize_mode(), ResizeMode::Edge);
        assert_eq!(
            multi.hit_test_handles(point(px(300.0), px(160.0)), vp_origin, 1280.0, 800.0, cam),
            Some(HandleKind::E)
        );
        assert_eq!(
            multi.hit_test_handles(point(px(160.0), px(100.0)), vp_origin, 1280.0, 800.0, cam),
            None
        );
        assert_eq!(
            multi.hit_test_handles(point(px(92.0), px(92.0)), vp_origin, 1280.0, 800.0, cam),
            None
        );
    }
}
