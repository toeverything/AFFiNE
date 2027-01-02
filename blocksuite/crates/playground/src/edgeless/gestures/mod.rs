//! Pointer down/move gesture state machine for Edgeless selection, drag, resize, rotate, and tool creation.

#[cfg(test)]
mod creation_tests;
#[cfg(test)]
mod defaults_tests;
mod keys;
#[cfg(test)]
mod link_picker_tests;
mod note_header;
mod pointer_move;
#[cfg(test)]
mod tests;
mod tools;

use blocksuite_playground_doc::read::{
    BlockContent, PageSnapshot, SurfaceElementKind, SurfaceMindmap,
};
use ui::{Context, MouseDownEvent, Window};

use crate::PlaygroundView;

use super::mindmap_layout::{
    add_default_mindmap_shapes, compute_relayout_xywh, measure_mindmap_child_width,
};
use super::{
    ArrowKey, DragItemInitial, ERASER_TRAIL_POINTS, EdgelessGesture, EdgelessLinkPickerHost,
    EdgelessTool, HandleKind, LINK_PICKER_LIMIT, LinkPicker, NOTE_CARD_PADDING, SpatialItemInfo,
    SpatialItemKind, build_link_picker, compute_drag_selection_snap_delta, constrain_shift_drag,
    eraser_step_hits, hit_test_note_slice_gap, mindmap_arrow_target, next_index_after,
    next_spatial_index, normalized_rect, note_collapse, note_collapsed_height, note_scale,
    rotate_point_around,
};

pub(super) use tools::write_item_delta;

impl PlaygroundView {
    pub(crate) fn on_edgeless_canvas_press(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_region_drag_active() || self.edgeless.drag_pan_anchor.is_some() {
            return;
        }
        if self
            .edgeless_runtime
            .region_tools
            .pending_drag
            .take()
            .is_some()
        {
            cx.notify();
        }
        if self.edgeless.authoring.tool != EdgelessTool::Present
            && !matches!(self.edgeless.authoring.tool, EdgelessTool::CustomRegion(_))
            && (self.edgeless_caption_mouse_down(event, window, cx)
                || self.try_click_edgeless_note_latex(
                    f32::from(event.position.x),
                    f32::from(event.position.y),
                    event.click_count,
                    window,
                    cx,
                ))
        {
            return;
        }
        self.on_edgeless_left_down(event, window, cx);
    }

    pub(crate) fn on_edgeless_left_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_region_drag_active() || self.edgeless.drag_pan_anchor.is_some() {
            return;
        }
        if self
            .edgeless_runtime
            .region_tools
            .pending_drag
            .take()
            .is_some()
        {
            cx.notify();
        }
        self.editor_focus.focus(window, cx);
        self.close_presentation_menu(cx);
        if self.dismiss_edgeless_element_popovers()
            | blocksuite_editor::edgeless::dismiss_edgeless_toolbar_menus(cx)
        {
            cx.notify();
        }
        self.edgeless.authoring.hovered_note_slice = None;
        self.edgeless.authoring.note_slicer = None;
        self.edgeless_close_link_picker(window, cx);
        self.edgeless.authoring.quick_connect_hover = None;
        if self.doc_panel_tab.is_some() {
            self.doc_panel_tab = None;
            cx.notify();
        }
        let now_ms = self.now_ms(cx);
        self.overlays.close_context_menu(now_ms);
        let (vp_origin, vp_size) = self.canvas_rect(window);
        let world_pt = self
            .edgeless
            .camera
            .screen_to_world(event.position, vp_origin);
        let wx = f32::from(world_pt.x);
        let wy = f32::from(world_pt.y);

        if self.edgeless.authoring.tool == EdgelessTool::Present
            && !self.edgeless.authoring.space_pan
            && !self.form_factor.is_touch_form_factor()
        {
            return;
        }

        if !matches!(self.edgeless.authoring.tool, EdgelessTool::CustomRegion(_))
            && self.press_quick_connect_panel(event.position, vp_origin, vp_size, cx)
        {
            return;
        }
        let mindmap_button = self.edgeless.authoring.hit_mindmap_button(wx, wy);
        if self.edgeless.authoring.hovered_item.take().is_some() {
            cx.notify();
        }

        // Mobile read-only Edgeless mode (`enable_mobile_edgeless_editing == false`), Hand tool,
        // or Space-hold pans smoothly with left/single-finger drag and makes zero CRDT edits.
        if self.edgeless_readonly
            || matches!(
                self.edgeless.authoring.tool,
                EdgelessTool::Hand | EdgelessTool::Present
            )
            || self.edgeless.authoring.space_pan
        {
            self.edgeless_camera_transition = None;
            self.edgeless_pan_fling = None;
            self.edgeless_commit_inline_edit(window, cx);
            self.edgeless.authoring.gesture = Some(EdgelessGesture::Pan {
                start_screen: event.position,
                last_screen: event.position,
                moved: false,
            });
            cx.notify();
            return;
        }

        // If currently inline-editing a Note/EdgelessText (or clicking an open Active Note
        // Database popover), dispatch through the Active Note interaction router.
        if self.handle_active_note_left_down(event, wx, wy, window, cx) {
            return;
        }

        // If currently inline-editing a label (Shape/Connector/SurfaceText/Frame) and clicking
        // inside its overlay bounds, hit-test the laid-out RichParagraph and place the caret.
        if self.edgeless_point_in_label_editor(
            f32::from(event.position.x),
            f32::from(event.position.y),
            window,
        ) {
            if self
                .edgeless
                .authoring
                .label_editor()
                .is_some_and(|e| e.composing())
            {
                let _ = self.edgeless_label_edit(window, cx, super::EdgelessLabelEditor::unmark);
            }
            if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
            }
            let off = self
                .hit_label_editor_at(
                    f32::from(event.position.x),
                    f32::from(event.position.y),
                    window,
                )
                .map_or(0, |(off, _)| off);
            if let Some(ed_mut) = self.edgeless.authoring.label_editor_mut() {
                if event.click_count >= 3 {
                    ed_mut.select_all();
                } else if event.click_count == 2 {
                    let r = crate::editor_session::word_range(&ed_mut.input.text, off as u64);
                    ed_mut.select(r.start as usize..r.end as usize);
                } else if event.modifiers.shift {
                    ed_mut.input.move_caret(off, true);
                    ed_mut.preedit_anchors = None;
                    self.edgeless.authoring.gesture = Some(EdgelessGesture::SelectLabelText {
                        anchor_utf16: if ed_mut.input.reversed {
                            ed_mut.input.selection.end
                        } else {
                            ed_mut.input.selection.start
                        },
                    });
                } else {
                    ed_mut.select(off..off);
                    self.edgeless.authoring.gesture =
                        Some(EdgelessGesture::SelectLabelText { anchor_utf16: off });
                }
            }
            self.edgeless_update_label_anchors();
            window.notify_text_input_changed(&self.editor_focus);
            cx.notify();
            return;
        }

        // Clicking outside an active inline label/block edit commits and exits it.
        if self.edgeless.authoring.inline_edit.is_some() {
            self.edgeless_commit_inline_edit(window, cx);
        }

        match self.edgeless.authoring.tool {
            EdgelessTool::Select => {
                if !self.is_edgeless_write_readonly()
                    && let Some(child) = self.edgeless.authoring.hit_mindmap_add(
                        event.position,
                        vp_origin,
                        self.edgeless.camera,
                    )
                {
                    self.edgeless_add_mindmap_node_and_focus(child, window, cx);
                    return;
                }
                if let Some(id) = mindmap_button {
                    self.edgeless_set_selection([id], cx);
                    self.edgeless_toggle_mindmap_collapse(cx);
                    return;
                }
                // 0. Check quick-connect arrows on a single selected unlocked Shape or Note.
                if self.edgeless.authoring.inline_edit.is_none()
                    && let Some(single) = self.edgeless.authoring.single_selected().cloned()
                    && let Some(dir) = super::hit_test_auto_complete_arrow(
                        &single,
                        event.position,
                        vp_origin,
                        self.edgeless.camera,
                    )
                {
                    if single.kind == SpatialItemKind::Note {
                        let _ = self.edgeless_quick_connect_note_click(&single.id, dir, cx);
                        cx.notify();
                        return;
                    }
                    if let Some(surface_id) = single.surface_id.clone() {
                        let src_world = dir.source_world_anchor(single.rect, single.rotate_deg);
                        self.edgeless.authoring.gesture = Some(EdgelessGesture::QuickConnect {
                            source_id: single.id,
                            source_surface_id: surface_id,
                            direction: dir,
                            source_world: src_world,
                            start_screen: event.position,
                            current_world: (wx, wy),
                            target_id: None,
                            target_port: None,
                            target_world: None,
                            dragged: false,
                        });
                        cx.notify();
                        return;
                    }
                }
                // 1. Check active selection handles first.
                let vp_w = f32::from(vp_size.width).max(1.0);
                let vp_h = f32::from(vp_size.height).max(1.0);
                if let Some(handle) = self.edgeless.authoring.hit_test_handles(
                    event.position,
                    vp_origin,
                    vp_w,
                    vp_h,
                    self.edgeless.camera,
                ) {
                    match handle {
                        HandleKind::ConnectorStart | HandleKind::ConnectorEnd => {
                            if self.begin_connector_endpoint_drag(handle, wx, wy, cx) {
                                return;
                            }
                        }
                        HandleKind::Rotate => {
                            if let Some(single) = self.edgeless.authoring.single_selected().cloned()
                            {
                                let center = single.rect.center();
                                let start_angle = ((wy - center.1) as f64)
                                    .atan2((wx - center.0) as f64)
                                    .to_degrees();
                                self.edgeless.authoring.gesture =
                                    Some(EdgelessGesture::RotateSelection {
                                        id: single.id,
                                        surface_id: single.surface_id,
                                        is_block: single.kind.is_block(),
                                        center_world: center,
                                        start_angle,
                                        initial_rotate: single.rotate_deg as f64,
                                        current_rotate: single.rotate_deg as f64,
                                    });
                                cx.notify();
                                return;
                            }
                        }
                        HandleKind::DragHandle => {
                            let initial = self.collect_move_initials();
                            if !initial.is_empty() {
                                self.edgeless.authoring.gesture =
                                    Some(EdgelessGesture::DragSelection {
                                        start_world: (wx, wy),
                                        current_world: (wx, wy),
                                        initial,
                                        shift: event.modifiers.shift,
                                        alt_clone: event.modifiers.alt,
                                        pending_dblclick: None,
                                    });
                                cx.notify();
                                return;
                            }
                        }
                        _ => {
                            if let Some(initial_box) = self.edgeless.authoring.selection_world_box()
                            {
                                let initial = self.collect_drag_initials();
                                let rotate_deg = if initial.len() == 1 {
                                    initial[0].rotate_deg
                                } else {
                                    0.0
                                };
                                self.edgeless.authoring.gesture =
                                    Some(EdgelessGesture::ResizeSelection {
                                        handle,
                                        start_world: (wx, wy),
                                        current_world: (wx, wy),
                                        initial_box,
                                        initial,
                                        shift: event.modifiers.shift,
                                        rotate_deg,
                                    });
                                cx.notify();
                                return;
                            }
                        }
                    }
                }

                if !event.modifiers.shift
                    && !event.modifiers.alt
                    && !self.is_edgeless_write_readonly()
                    && let Some(drag) = self.connector_label_at((wx, wy))
                {
                    if event.click_count >= 2 {
                        self.edgeless_begin_inline_edit_at(&drag.id, Some((wx, wy)), window, cx);
                    } else {
                        self.edgeless_set_selection([drag.id.clone()], cx);
                        self.edgeless.authoring.gesture =
                            Some(EdgelessGesture::DragConnectorLabel(drag));
                        cx.notify();
                    }
                    return;
                }

                // 2. Top-to-bottom reverse paint-order hit-test.
                if let Some(hit) = self
                    .edgeless
                    .authoring
                    .hit_test_world(wx, wy, self.edgeless.camera.zoom)
                    .cloned()
                {
                    // Clicking a member of a Group selects the outermost Group first (unless
                    // double-clicking into it or the Group is already selected).
                    let select_id = if let Some(gid) = &hit.parent_group_id
                        && event.click_count < 2
                        && !self.edgeless.authoring.selection.contains(gid)
                        && !self.edgeless.authoring.selection.contains(&hit.id)
                    {
                        gid.clone()
                    } else {
                        hit.id.clone()
                    };
                    let edit_selected = !hit.locked
                        && matches!(
                            hit.kind,
                            SpatialItemKind::Note | SpatialItemKind::EdgelessText
                        )
                        && self
                            .edgeless
                            .authoring
                            .single_selected()
                            .is_some_and(|i| i.id == hit.id);
                    if event.modifiers.shift {
                        if !self.edgeless.authoring.selection.remove(&select_id) {
                            self.edgeless.authoring.selection.insert(select_id.clone());
                        }
                    } else if !self.edgeless.authoring.selection.contains(&select_id) {
                        self.edgeless.authoring.selection.clear();
                        self.edgeless.authoring.selection.insert(select_id.clone());
                    }
                    if hit.in_mindmap
                        && !hit.locked
                        && event.click_count < 2
                        && self.edgeless.authoring.selection.len() == 1
                        && self.edgeless.authoring.selection.contains(&hit.id)
                        && !event.modifiers.shift
                        && !event.modifiers.alt
                        && self.begin_mindmap_branch_drag(&hit.id, (wx, wy))
                    {
                        cx.notify();
                        return;
                    }
                    let pending_dblclick = if (event.click_count >= 2 || edit_selected)
                        && !event.modifiers.shift
                        && !event.modifiers.alt
                    {
                        Some((hit.id.clone(), (wx, wy)))
                    } else {
                        None
                    };
                    let initial = if event.modifiers.alt {
                        self.collect_drag_initials()
                    } else {
                        self.collect_move_initials()
                    };
                    if !initial.is_empty() || pending_dblclick.is_some() {
                        self.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                            start_world: (wx, wy),
                            current_world: (wx, wy),
                            initial,
                            shift: event.modifiers.shift,
                            alt_clone: event.modifiers.alt,
                            pending_dblclick,
                        });
                    }
                    cx.notify();
                } else if self.try_begin_primary_modifier_region_drag(event, (wx, wy), cx) {
                    return;
                } else if event.click_count == 2
                    && self
                        .edgeless
                        .authoring
                        .pick_world(wx, wy, self.edgeless.camera.zoom)
                        .is_none()
                {
                    // BlockSuite `0.27.5` `DblClickAddEdgelessText`: a double click where
                    // `getElementByPoint` picks nothing adds a text there and edits it.
                    self.create_edgeless_text_at(wx, wy, window, cx);
                } else {
                    // Empty canvas: clear selection and start marquee box.
                    if !event.modifiers.shift {
                        self.edgeless.authoring.selection.clear();
                    }
                    self.edgeless.authoring.gesture = Some(EdgelessGesture::Marquee {
                        start_world: (wx, wy),
                        current_world: (wx, wy),
                    });
                    cx.notify();
                }
            }
            EdgelessTool::Shape(shape_type) => {
                self.edgeless.authoring.gesture = Some(EdgelessGesture::CreateShape {
                    shape_type,
                    start_world: (wx, wy),
                    current_world: (wx, wy),
                    shift: event.modifiers.shift,
                });
                cx.notify();
            }
            EdgelessTool::Frame => {
                self.edgeless.authoring.gesture = Some(EdgelessGesture::CreateFrame {
                    start_world: (wx, wy),
                    current_world: (wx, wy),
                });
                cx.notify();
            }
            EdgelessTool::Note => {
                self.edgeless.authoring.gesture = Some(EdgelessGesture::CreateNote {
                    start_world: (wx, wy),
                    current_world: (wx, wy),
                });
                cx.notify();
            }
            EdgelessTool::Connector => {
                let snapped = self.edgeless.authoring.snap_connector_port(
                    wx,
                    wy,
                    self.edgeless.camera.zoom,
                    None,
                );
                let (source_id, source_port, source_world) = match snapped {
                    Some((id, port, pt)) => (Some(id), Some(port), pt),
                    None => (None, None, (wx, wy)),
                };
                self.edgeless.authoring.gesture = Some(EdgelessGesture::CreateConnector {
                    mode: self.edgeless.authoring.props.connector_mode(),
                    source_id,
                    source_port,
                    source_world,
                    current_world: (wx, wy),
                    target_id: None,
                    target_port: None,
                    target_world: None,
                });
                cx.notify();
            }
            EdgelessTool::Brush | EdgelessTool::Highlighter => {
                let highlighter = self.edgeless.authoring.tool == EdgelessTool::Highlighter;
                self.edgeless.authoring.gesture = Some(EdgelessGesture::DrawStroke {
                    highlighter,
                    points_world: vec![(wx as f64, wy as f64)],
                });
                cx.notify();
            }
            EdgelessTool::Text => {
                self.create_edgeless_text_at(wx, wy, window, cx);
            }
            EdgelessTool::Eraser => {
                self.edgeless.authoring.gesture = Some(EdgelessGesture::Erase {
                    trail_world: vec![(wx, wy)],
                    targets: Vec::new(),
                });
                cx.notify();
            }
            EdgelessTool::Mindmap(style) => {
                self.edgeless_place_mindmap(style, (wx, wy), window, cx);
            }
            EdgelessTool::CustomRegion(tool_id) => {
                self.begin_left_region_drag(tool_id, event.position, (wx, wy), cx);
            }
            EdgelessTool::Hand | EdgelessTool::Link | EdgelessTool::Present => {}
        }
    }
}

/// The mind map element that has `node_id` among its nodes.
fn mindmap_of<'a>(snapshot: &'a PageSnapshot, node_id: &str) -> Option<&'a SurfaceMindmap> {
    snapshot
        .root
        .as_ref()?
        .walk()
        .find_map(|node| match &node.content {
            BlockContent::Surface { elements, .. } => {
                elements.iter().find_map(|el| match &el.kind {
                    SurfaceElementKind::Mindmap(mm) if mm.nodes.contains_key(node_id) => Some(mm),
                    _ => None,
                })
            }
            _ => None,
        })
}
