//! PlaygroundView glue for `blocksuite_editor::edgeless`.

#[cfg(test)]
mod active_note_database_hover_tests;
#[cfg(test)]
mod active_note_database_tests;
mod active_note_gestures;
#[cfg(test)]
mod active_note_interaction_tests;
#[cfg(test)]
mod active_note_media_tests;
mod align_ops;
mod camera_view;
#[cfg(test)]
mod canvas_interaction_tests;
mod commands;
mod commit;
mod connector_edit;
mod copy_as_image;
pub(crate) use copy_as_image::render_edgeless_capture;
mod copy_cut;
mod creation_style;
mod doc_canvas_view;
#[cfg(test)]
mod doc_canvas_view_tests;
#[cfg(test)]
mod edgeless_canvas_media_tests;
#[cfg(test)]
mod edgeless_document_card_tests;
#[cfg(test)]
mod edgeless_element_toolbar_tests;
#[cfg(test)]
mod edgeless_guards_tests;
#[cfg(test)]
mod edgeless_interactions_readonly_tests;
#[cfg(test)]
mod edgeless_media_card_style_tests;
#[cfg(test)]
mod edgeless_text_fontsize_tests;
#[cfg(test)]
mod edgeless_toolbar_actions_tests;
#[cfg(test)]
mod edgeless_toolbar_bounds_tests;
#[cfg(test)]
mod edgeless_toolbar_interop_tests;
#[cfg(test)]
mod edgeless_toolbar_polish_tests;
#[cfg(test)]
mod edgeless_toolbar_tests;
#[cfg(test)]
mod edgeless_tools_hotkeys_tests;
mod element_toolbar;
mod element_toolbar_actions;
mod element_toolbar_color;
mod element_toolbar_font_actions;
mod element_toolbar_linked_doc;
mod element_toolbar_media_actions;
#[cfg(test)]
mod frame_title_zorder_tests;
mod gestures;
#[cfg(test)]
mod group_interaction_tests;
mod group_ops;
mod inline_edit;
mod label_hit;
#[cfg(test)]
mod linked_doc_conversion_tests;
mod lock_ops;
#[cfg(test)]
mod map_array_tests;
mod mindmap_branch_drag;
mod mindmap_layout;
mod mindmap_node_style;
#[cfg(test)]
mod phone_element_toolbar_tests;
#[cfg(all(
    not(target_family = "wasm"),
    not(target_os = "android"),
    not(target_os = "ios")
))]
mod rasterize;
pub(crate) use mindmap_layout::{add_default_mindmap_shapes, measure_mindmap_child_width};
mod mindmap_ops;
#[cfg(test)]
#[path = "../../tests/mindmap_render/mod.rs"]
mod mindmap_render_tests;
#[cfg(test)]
mod more_menu_tests;
#[cfg(test)]
mod note_shadow_tests;
mod note_slicer;
mod paste;
pub(crate) mod paste_convert;
mod paste_url;
pub(crate) use paste_url::linked_card_url;
mod present;
mod present_toolbar;
mod quick_connect;
mod quick_connect_panel;
mod region_tools;
#[cfg(test)]
mod region_tools_tests;
mod remote_presence;
mod shape_picker;
#[cfg(test)]
mod surface_card_clipboard_tests;
#[cfg(test)]
mod surface_card_rasterize_tests;
#[cfg(test)]
mod surface_card_slot_tests;
mod surface_cards;
mod ungroup_ops;

pub use blocksuite_editor::edgeless::*;
pub use doc_canvas_view::{DocCanvasView, DocCanvasViewFn};
pub(crate) use element_toolbar_media_actions::EdgelessHostRuntime;
pub use present::PRESENTATION_ICON;
pub(crate) use present::Presentation;
pub use region_tools::EdgelessRegionToolHandler;
pub use surface_cards::{
    EdgelessRasterizeExclusions, SurfaceCardActionDispatch, SurfaceCardActionHandler,
};

pub(crate) use commands::find_surface_element;
#[cfg(test)]
use commands::max_spatial_index;
use commands::{find_block, next_index_after, next_spatial_index, prev_index_before};
pub use commands::{max_spatial_index_with, min_spatial_index_with};

impl crate::PlaygroundView {
    fn hit_edgeless_text(
        &self,
        layout: &crate::block_flow::FlowLayout,
        x: f32,
        y: f32,
    ) -> Option<crate::editor_session::DocPoint> {
        let mut point = Self::hit_test_flow_layout(layout, x, y)?;
        if layout
            .block(&point.block_id)
            .is_some_and(|block| block.is_title_block)
        {
            let length = self.block_text(&point.block_id)?.encode_utf16().count() as u64;
            point.caret.utf16_offset = point.offset().min(length);
        }
        Some(point)
    }

    pub fn edgeless_selection(&self) -> &std::collections::BTreeSet<String> {
        &self.edgeless.authoring.selection
    }
}

impl EdgelessToolbarHost for crate::PlaygroundView {
    fn edgeless_present_icon() -> &'static [u8] {
        PRESENTATION_ICON
    }

    fn edgeless_active_tool(&self) -> EdgelessTool {
        self.edgeless.authoring.tool
    }

    fn edgeless_active_shape_type(&self) -> ShapePreset {
        self.edgeless.authoring.active_shape_type()
    }

    fn edgeless_mindmap_style(&self) -> blocksuite_playground_doc::read::MindmapStyle {
        self.edgeless.authoring.props.resolved().mindmap.style
    }

    fn edgeless_toggle_shape_picker(
        &mut self,
        window: &mut ui::Window,
        cx: &mut ui::Context<Self>,
    ) {
        crate::PlaygroundView::edgeless_toggle_shape_picker(self, window, cx);
    }

    fn edgeless_select_tool(
        &mut self,
        tool: EdgelessTool,
        window: &mut ui::Window,
        cx: &mut ui::Context<Self>,
    ) {
        if tool == EdgelessTool::Link {
            self.edgeless_open_link_picker_with_window(window, cx);
            return;
        }
        crate::PlaygroundView::edgeless_select_tool(self, tool, window, cx);
    }

    fn edgeless_record_creation_props(
        &mut self,
        key: EdgelessPropsKey,
        patch: serde_json::Value,
        cx: &mut ui::Context<Self>,
    ) {
        self.edgeless.authoring.props.record(key, patch);
        cx.notify();
    }

    fn edgeless_set_brush_color(
        &mut self,
        highlighter: bool,
        color: String,
        _window: &mut ui::Window,
        cx: &mut ui::Context<Self>,
    ) {
        let color = pen_swatch_color(&color, highlighter);
        self.edgeless
            .authoring
            .props
            .record_pen(highlighter, serde_json::json!({ "color": color }));
        cx.notify();
    }

    fn edgeless_set_brush_width(
        &mut self,
        highlighter: bool,
        width: f64,
        _window: &mut ui::Window,
        cx: &mut ui::Context<Self>,
    ) {
        self.edgeless
            .authoring
            .props
            .record_pen(highlighter, serde_json::json!({ "lineWidth": width }));
        cx.notify();
    }
}

impl crate::PlaygroundView {
    pub(crate) fn on_edgeless_pan_start(
        &mut self,
        event: &ui::MouseDownEvent,
        _: &mut ui::Window,
        cx: &mut ui::Context<Self>,
    ) {
        if self.is_region_drag_active()
            || self
                .edgeless_runtime
                .region_tools
                .pending_right_drag
                .is_some()
        {
            return;
        }
        self.edgeless_camera_transition = None;
        self.edgeless.drag_pan_anchor = Some(event.position);
        self.clear_database_hover_fields();
        cx.notify();
    }

    pub(crate) fn on_edgeless_pan_end(
        &mut self,
        _: &ui::MouseUpEvent,
        _: &mut ui::Window,
        cx: &mut ui::Context<Self>,
    ) {
        if self.edgeless.drag_pan_anchor.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn new_document_canvas(&self) -> EdgelessCanvasState {
        let mut canvas = EdgelessCanvasState::new();
        canvas.set_note_font_family(self.editor_typography.custom_family().cloned());
        canvas.set_surface_cards(std::rc::Rc::clone(&self.edgeless_runtime.surface_cards));
        canvas.set_surface_cards_readonly(self.is_edgeless_write_readonly());
        canvas
    }

    pub(crate) fn reset_document_canvas(&mut self) {
        self.reset_presentation();
        self.clear_edgeless_region_state_silent();
        self.edgeless = self.new_document_canvas();
        self.edgeless_camera_transition = None;
        self.edgeless_shape_picker_presence = None;
        self.edgeless_element_color_picker = None;
        self.page_scroll_fling = None;
        self.code_scroll_fling = None;
        self.popover_scroll_fling = None;
        self.edgeless_pan_fling = None;
    }

    /// True when Edgeless canvas writes and authoring mutations are disabled.
    pub(crate) fn is_edgeless_write_readonly(&self) -> bool {
        self.edgeless_readonly
    }

    /// True when Page-mode block writes are disabled.
    pub(crate) fn is_page_write_readonly(&self) -> bool {
        self.page_readonly
    }

    /// Dismiss any open `element_toolbar` color picker or secondary sub-menu popover.
    /// Returns `true` if a popover was open and dismissed.
    pub(crate) fn dismiss_edgeless_element_popovers(&mut self) -> bool {
        let had = self.edgeless_element_color_picker.is_some()
            || self.edgeless.authoring.open_sub_menu.is_some()
            || self.edgeless.authoring.custom_color_editing;
        self.edgeless_element_color_picker = None;
        self.edgeless.authoring.open_sub_menu = None;
        self.edgeless.authoring.custom_color_editing = false;
        self.edgeless.authoring.custom_color_hex.clear();
        had
    }

    /// Transform window coordinates `(x, y)` into an inline-edited Edgeless Note/EdgelessText
    /// block's local flow coordinates `(flow_x, flow_y)` when `(x, y)` lies inside the card.
    pub(crate) fn edgeless_screen_to_spatial_flow(
        &self,
        x: f32,
        y: f32,
        editing_id: &str,
        is_note: bool,
    ) -> Option<(f32, f32)> {
        let info = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|i| i.id == editing_id)?;
        let (vp_origin, _) = self.canvas_rect_cached();
        let world_pt = self
            .edgeless
            .camera
            .screen_to_world(ui::point(ui::px(x), ui::px(y)), vp_origin);
        let wx = f32::from(world_pt.x);
        let wy = f32::from(world_pt.y);
        if !point_in_rotated_rect(wx, wy, info.rect, info.rotate_deg) {
            return None;
        }
        let (cx_w, cy_w) = info.rect.center();
        let (lx, ly) = rotate_point_around(wx, wy, cx_w, cy_w, -info.rotate_deg);
        let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
        let flow_x = (lx - info.rect.x) / info.scale - pad;
        let flow_y = (ly - info.rect.y) / info.scale - pad;
        Some((flow_x, flow_y))
    }

    pub(super) fn create_edgeless_text_at(
        &mut self,
        wx: f32,
        wy: f32,
        window: &mut ui::Window,
        cx: &mut ui::Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() {
            return;
        }
        let now_ms = self.now_ms(cx) as u64;
        let Ok(next_idx) = self
            .snapshot
            .as_deref()
            .map(|s| next_spatial_index(s, &self.edgeless_runtime.surface_cards))
            .unwrap_or_else(|| next_index_after(None))
        else {
            return;
        };
        let cid = self.page().map(|p| p.client_id());
        let ids = cid.map(|c| {
            (
                self.edgeless.authoring.next_id("edgeless-text", c),
                self.edgeless.authoring.next_id("para", c),
            )
        });
        let Some((text_id, para_id)) = ids else {
            return;
        };
        let text_id_clone = text_id.clone();
        let para_id_clone = para_id.clone();
        // BlockSuite `0.27.5` `insertEdgelessTextCommand` centers a box of
        // `EDGELESS_TEXT_BLOCK_MIN_* * zoom` on the pointer. The `edgeless-text-block.ts`
        // `ResizeObserver` stores `max(inlineSize * scale, EDGELESS_TEXT_BLOCK_MIN_WIDTH)` without
        // `* zoom`. Writing that box directly keeps the `220.0` initial width at high zoom levels.
        let zoom = f64::from(self.edgeless.camera.zoom);
        let xywh = [
            f64::from(wx) - f64::from(EDGELESS_TEXT_BLOCK_MIN_WIDTH) * zoom / 2.0,
            f64::from(wy) - f64::from(EDGELESS_TEXT_BLOCK_MIN_HEIGHT) * zoom / 2.0,
            f64::from(EDGELESS_TEXT_AUTO_MIN_WIDTH).max(f64::from(EDGELESS_TEXT_BLOCK_MIN_WIDTH)),
            f64::from(EDGELESS_TEXT_LINE_HEIGHT),
        ];
        let defaults = self.edgeless.authoring.props.resolved().clone();
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.add_edgeless_text(
                    None,
                    &text_id_clone,
                    &para_id_clone,
                    &next_idx,
                    xywh,
                    "",
                    now_ms,
                )?;
                creation_style::style_block(
                    page,
                    &defaults,
                    EdgelessPropsKey::EdgelessText,
                    &text_id_clone,
                    now_ms,
                )
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless.authoring.selection.clear();
            self.edgeless.authoring.selection.insert(text_id.clone());
            self.set_edgeless_authoring_tool(EdgelessTool::Select);
            self.edgeless.authoring.inline_edit = Some(EdgelessInlineEdit::SpatialBlock {
                block_id: text_id,
                is_note: false,
                created_new: true,
            });
            let pt = crate::editor_session::DocPoint::new(&para_id, 0);
            self.editor.selection = Some(crate::editor_session::DocumentSelection {
                anchor: pt.clone(),
                focus: pt,
            });
            if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
            }
            if self.is_touch_host() {
                self.restore_software_keyboard(window);
            }
            window.notify_text_input_changed(&self.editor_focus);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use ui::AppContext;

    #[test]
    fn frame_one_zoom_badge_matches_fitted_camera_zoom() {
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                    cx.new(|cx| {
                        crate::PlaygroundView::with_options(
                            crate::PlaygroundOptions {
                                mode: crate::PlaygroundMode::Edgeless,
                                ..Default::default()
                            },
                            cx,
                        )
                    })
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        // Frame 1 must already display the fitted zoom percentage (not stale "100%").
        let snap = app
            .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .unwrap();
        let badge = snap
            .elements
            .get("chrome.edgeless_zoom.reset")
            .expect("chrome.edgeless_zoom.reset missing on frame 1");
        let text = badge.text.as_deref().unwrap_or("");
        assert_ne!(
            text, "100%",
            "Frame 1 zoom badge must reflect fitted camera, got {text}"
        );
        assert!(text.ends_with('%'), "expected percentage badge, got {text}");
        assert!(
            snap.elements.contains_key("chrome.edgeless_toolbar"),
            "chrome.edgeless_toolbar must be mounted on Frame 1"
        );
    }

    #[test]
    fn edgeless_edge_resize_outer_corner_rotate_and_hover_cursor() {
        use ui::{
            CursorStyle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
            point, px,
        };

        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                    cx.new(|cx| {
                        crate::PlaygroundView::with_options(
                            crate::PlaygroundOptions {
                                mode: crate::PlaygroundMode::Edgeless,
                                ..Default::default()
                            },
                            cx,
                        )
                    })
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        // Set a deterministic 1.0x camera with pan (0, 0) and select shape "collect" [818, 522, 150, 82].
        app.update(|cx| {
            win.update(cx, |v, _w, cx| {
                v.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                v.edgeless_set_selection(["collect".to_string()], cx);
            })
        })
        .unwrap();
        hw.request_frame();

        let topbar = crate::TOPBAR_HEIGHT;
        // Hover at 30% along the top edge of "collect": x = 818 + 45 = 863, y = topbar + 522.
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(863.0), px(topbar + 522.0)),
            pressed_button: None,
            modifiers: ui::Modifiers::default(),
        }));
        platform.run_until_parked();
        let hover_top = app
            .update(|cx| win.update(cx, |v, _, _| v.edgeless.authoring.hover_cursor))
            .unwrap();
        assert_eq!(hover_top, Some(CursorStyle::ResizeUpDown));

        // Drag east edge at 30% from top (x = 968, y = topbar + 546) rightward by +40px -> width grows 150 -> 190.
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(968.0), px(topbar + 546.0)),
            modifiers: ui::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(1008.0), px(topbar + 546.0)),
            pressed_button: Some(MouseButton::Left),
            modifiers: ui::Modifiers::default(),
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(1008.0), px(topbar + 546.0)),
            modifiers: ui::Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
        hw.request_frame();
        let resized_w = app
            .update(|cx| {
                win.update(cx, |v, _, _| {
                    v.edgeless.authoring.single_selected().unwrap().rect.w
                })
            })
            .unwrap();
        assert!(
            (resized_w - 190.0).abs() < 1.0,
            "expected width ~190, got {resized_w}"
        );

        // Hover 8px outside NW corner (810, topbar + 514) -> OpenHand rotation cursor, then drag to rotate.
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(810.0), px(topbar + 514.0)),
            pressed_button: None,
            modifiers: ui::Modifiers::default(),
        }));
        platform.run_until_parked();
        let hover_rot = app
            .update(|cx| win.update(cx, |v, _, _| v.edgeless.authoring.hover_cursor))
            .unwrap();
        assert_eq!(hover_rot, Some(CursorStyle::OpenHand));

        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(810.0), px(topbar + 514.0)),
            modifiers: ui::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(913.0), px(topbar + 460.0)),
            pressed_button: Some(MouseButton::Left),
            modifiers: ui::Modifiers::default(),
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(913.0), px(topbar + 460.0)),
            modifiers: ui::Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
        hw.request_frame();
        let rotated_deg = app
            .update(|cx| {
                win.update(cx, |v, _, _| {
                    v.edgeless.authoring.single_selected().unwrap().rotate_deg
                })
            })
            .unwrap();
        assert!(
            rotated_deg.abs() > 10.0,
            "expected outer-corner drag to rotate, got {rotated_deg}"
        );
    }

    #[test]
    fn right_click_outside_inline_edit_uses_the_card_or_empty_canvas_at_the_pointer() {
        use super::{
            canvas_interaction_tests::{pointer, press},
            edgeless_canvas_media_tests::seed_canvas_blocks,
            edgeless_toolbar_tests::start_edgeless_toolbar_view,
        };
        for editor in ["shape-a", "note-main"] {
            let (_, app, win, hw) = start_edgeless_toolbar_view();
            seed_canvas_blocks(&app, win);
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    for target in [Some("bm-style"), None, Some("shape-b")] {
                        assert!(v.edgeless_begin_inline_edit(editor, w, cx));
                        let pos = target
                            .map(|id| {
                                v.edgeless
                                    .authoring
                                    .painted_items
                                    .iter()
                                    .find(|i| i.id == id)
                                    .unwrap()
                                    .rect
                                    .center()
                            })
                            .unwrap_or((2500., 2500.));
                        let mut event = press(pointer(v, w, pos), 1);
                        event.button = ui::MouseButton::Right;
                        v.edgeless_right_mouse_down(&event, w, cx);
                        assert!(v.edgeless.authoring.inline_edit.is_none());
                        if target == Some("bm-style") {
                            let menu = v.overlays.context_menu().unwrap();
                            let card = v.page_snapshot().unwrap().block("bm-style").unwrap();
                            assert_eq!(menu.link_url.as_deref(), card.props["prop:url"].as_str());
                        } else {
                            assert!(v.overlays.context_menu().is_none());
                        }
                    }
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn branch_detach_previews_without_layout_writes_and_preserves_concurrent_moves() {
        use super::{
            canvas_interaction_tests::{pointer, press, release},
            edgeless_toolbar_tests::start_edgeless_toolbar_view,
        };
        let explicit = "[670.00,555.00,140,48]";
        for (origin, peer_move) in [
            (Some(0.), false),
            (Some(0.), true),
            (Some(300.), false),
            (Some(300.), true),
            (None, false),
        ] {
            let (_, app, win, hw) = start_edgeless_toolbar_view();
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    let commit = v
                        .page_mut()
                        .unwrap()
                        .structural_edit(200, |p| {
                            for id in ["mm-root", "mm-c1", "mm-c2"] {
                                let xywh = match origin {
                                    Some(n) => format!("[{n},{n},140,48]"),
                                    None if id == "mm-c2" => explicit.to_owned(),
                                    None => continue,
                                };
                                p.set_surface_element_field(
                                    "surf",
                                    id,
                                    "xywh",
                                    y_octo::SessionValue::Any(y_octo::Any::String(xywh)),
                                    200,
                                )?;
                            }
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    v.did_edgeless_doc_commit(commit, cx);
                })
            })
            .unwrap();
            let rects = |v: &crate::PlaygroundView| {
                ["mm-root", "mm-c2", "mm-c1"].map(|id| {
                    v.edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == id)
                        .unwrap()
                        .rect
                })
            };
            hw.request_frame();
            let (before, end, dy) = app
                .update(|cx| {
                    win.update(cx, |v, w, cx| {
                        let before = rects(v);
                        let expected = origin.map_or((670., 555.), |n| (n + 340., n + 46.5));
                        assert_eq!((before[1].x, before[1].y), expected);
                        let (x, y) = before[2].center();
                        let bottom = before.iter().map(|rect| rect.bottom()).fold(y, f32::max);
                        let drop_y = bottom + 110.;
                        let start = pointer(v, w, (x, y));
                        let end = pointer(v, w, (x + 54., drop_y));
                        v.on_edgeless_left_down(&press(start, 1), w, cx);
                        v.on_edgeless_pointer_move(
                            &ui::MouseMoveEvent {
                                position: end,
                                pressed_button: Some(ui::MouseButton::Left),
                                modifiers: Default::default(),
                            },
                            w,
                            cx,
                        );
                        (before, end, drop_y - y)
                    })
                })
                .unwrap();
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    assert_eq!(rects(v), before);
                    assert!(matches!(
                        &v.edgeless.authoring.gesture,
                        Some(super::EdgelessGesture::DragMindmapBranch(drag))
                            if drag.target == super::MindmapBranchDrop::Detach
                    ));
                    if origin.is_none() {
                        let (_, element) =
                            super::find_surface_element(v.page_snapshot().unwrap(), "mm-c2")
                                .unwrap();
                        assert_eq!(element.props["xywh"], explicit);
                    }
                    if peer_move {
                        let page = v.page_mut().unwrap();
                        let mut peer = blocksuite_playground_doc::session::PageDocSession::new(
                            page.guid(),
                            33105,
                        )
                        .unwrap();
                        peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
                            .unwrap();
                        let commit = peer
                            .set_surface_element_field(
                                "surf",
                                "mm-c2",
                                "xywh",
                                y_octo::SessionValue::Any(y_octo::Any::String(
                                    "[1110,924,140,48]".into(),
                                )),
                                450,
                            )
                            .unwrap()
                            .unwrap();
                        page.apply_remote_update_v1(&commit.update).unwrap();
                        v.refresh_document();
                        assert_eq!(
                            super::find_surface_element(v.page_snapshot().unwrap(), "mm-c2")
                                .unwrap()
                                .1
                                .props["xywh"],
                            "[1110,924,140,48]"
                        );
                    }
                    v.on_edgeless_left_up(&release(end), w, cx);
                })
            })
            .unwrap();
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |v, _, _| {
                    let saved = rects(v);
                    assert_eq!((saved[0].x, saved[0].y), (before[0].x, before[0].y));
                    assert_eq!(
                        (saved[2].x, saved[2].y),
                        (before[2].x + 54., before[2].y + dy)
                    );
                    if peer_move {
                        assert_eq!((saved[1].x, saved[1].y), (1110., 924.));
                        let (_, element) =
                            super::find_surface_element(v.page_snapshot().unwrap(), "mm-c2")
                                .unwrap();
                        assert_eq!(element.props["xywh"], "[1110,924,140,48]");
                    }
                })
            })
            .unwrap();
        }
    }
}
