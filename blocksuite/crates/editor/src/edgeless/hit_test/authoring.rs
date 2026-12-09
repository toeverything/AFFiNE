//! Edgeless authoring state lifecycle, live gesture overrides, selection bounds, and cursor resolution.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
};

use ui::{CursorStyle, Pixels, Point};

use super::{
    EdgelessAuthoringState, EdgelessCamera, EdgelessGesture, EdgelessInlineEdit,
    EdgelessLabelEditor, EdgelessProps, EdgelessTool, LiveGeomOverride, NOTE_MIN_WIDTH, ResizeMode,
    ShapePreset, SpatialItemInfo, SpatialItemKind, WorldRect, constrain_shift_drag,
    edgeless_handle_cursor, hit_test_auto_complete_arrow, resized_rect_constrained, rotated_bounds,
};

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
                    NOTE_MIN_WIDTH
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
                            NOTE_MIN_WIDTH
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

    pub(crate) fn mindmap_buttons(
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

    pub(crate) fn hovered_group(&self) -> Option<&str> {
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
