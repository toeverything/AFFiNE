//! Host-shell embedding geometry (`canvas_rect` single source of truth for painting and input)
//! and unified mode/page switch cleanup shared by standalone chrome and host shells.

use ui::{AnyElement, Context, Pixels, Point, Size, Window, canvas, point, prelude::*, px, size};

use crate::{
    PlaygroundMode, PlaygroundView, TOPBAR_HEIGHT, edgeless::EdgelessTool,
    overlays::InlineTargetEnd,
};

impl PlaygroundView {
    /// Provide the host container's expected viewport size when embedded inside a host shell.
    ///
    /// Invalidates any cached `embedded_probe` whose dimensions differ by more than `0.5px` so the
    /// very first frame after a split-view resize or Peek open lays out at the new width without
    /// single-frame clipping, while keeping `embedded_origin_probe` as the sole writer of measured
    /// prepaint bounds.
    pub fn set_embedded_bounds(&mut self, width: f32, height: f32) {
        let w = width.max(1.0);
        let h = height.max(1.0);
        let prev = self.embedded_bounds.replace((w, h));
        let host_changed = match prev {
            Some((pw, ph)) => (pw - w).abs() > 0.5 || (ph - h).abs() > 0.5,
            None => self
                .embedded_probe
                .get()
                .is_some_and(|(_, _, pw, ph)| (pw - w).abs() > 0.5 || (ph - h).abs() > 0.5),
        };
        if host_changed {
            self.embedded_probe.set(None);
            self.embedded_probe_initialized = false;
            if self.mode == PlaygroundMode::Edgeless {
                self.edgeless.camera_initialized = false;
            }
        }
    }

    /// Synchronize Page, Edgeless, and Database read-only gates without requiring a `Window`.
    pub fn set_readonly_immediate(&mut self, readonly: bool, cx: &mut Context<Self>) {
        let mut changed = false;
        if readonly && !self.is_database_write_readonly() {
            // A database drag or popover of the writable view must not commit after this.
            self.dismiss_all_database_authoring(None, cx);
        }
        if readonly {
            if self.finish_inline_targets(InlineTargetEnd::DiscardPreedit, None, Some(cx)) {
                changed = true;
            }
            if self.editor.selection.as_ref().is_some_and(|s| s.empty()) {
                self.editor.selection = None;
                self.announce_selection(cx);
                changed = true;
            }
        }
        if self.page_readonly != readonly {
            self.page_readonly = readonly;
            if readonly {
                self.overlays.set_keyboard_toolbar_visible(false);
                self.overlays.close_keyboard_toolbar_panel();
            }
            changed = true;
        }
        changed |= self.apply_edgeless_readonly(readonly, None, cx);
        if self.database_readonly != readonly {
            self.database_readonly = readonly;
            self.flow.database_state.mobile_readonly = readonly;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn apply_edgeless_readonly(
        &mut self,
        readonly: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.edgeless_readonly == readonly {
            return false;
        }
        if readonly {
            self.edgeless_commit_inline_edit_inner(window, cx);
            self.edgeless.authoring.selection.clear();
            self.edgeless.authoring.gesture = None;
            self.edgeless_readonly = true;
            self.set_edgeless_authoring_tool(EdgelessTool::Hand);
        } else {
            self.edgeless_readonly = false;
            if self.edgeless.authoring.tool == EdgelessTool::Hand {
                self.set_edgeless_authoring_tool(EdgelessTool::Select);
            }
        }
        true
    }

    /// Return the currently active workspace page id, if any.
    pub fn active_page_id(&self) -> Option<&str> {
        self.page_id.as_deref()
    }

    /// Open a linked/synced document from a canvas card header: when embedded inside a host shell
    /// whose single-doc workspace does not hold `page_id`, forward to `on_active_doc_changed`;
    /// otherwise fall back to standalone `open_linked_doc`.
    pub(crate) fn open_embed_header_doc(
        &mut self,
        page_id: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.state.workspace.page(page_id).is_none()
            && self.hide_chrome
            && let Some(cb) = self.on_active_doc_changed.as_mut()
        {
            self.last_opened_embed_doc = Some(page_id.to_string());
            cb(page_id);
            cx.notify();
            return true;
        }
        self.open_linked_doc(page_id, window, cx)
    }

    /// Shared mode-switch cleanup contract used by both `set_mode` and `set_mode_immediate`.
    pub(crate) fn apply_mode_switch_cleanup(
        &mut self,
        target: PlaygroundMode,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.finish_inline_targets(
            InlineTargetEnd::CommitPreedit,
            window.as_deref_mut(),
            Some(cx),
        );
        self.dismiss_all_database_authoring(None, cx);
        let was_editing_spatial = self.edgeless.authoring.editing_spatial_block().is_some();
        if was_editing_spatial || self.edgeless.authoring.label_editor().is_some() {
            self.edgeless_commit_inline_edit_inner(window.as_deref_mut(), cx);
        }
        self.reset_canvas_tool_panels();
        self.edgeless.authoring.reset_transient();
        let selection_invalid_for_target = was_editing_spatial
            || target == PlaygroundMode::Edgeless
            || self.editor.selection.as_ref().is_some_and(|sel| {
                self.page_snapshot()
                    .and_then(|snap| snap.block(&sel.focus.block_id))
                    .is_none()
            });
        if selection_invalid_for_target {
            self.editor.clear_preedit_state();
            self.editor.selection = None;
            self.editor.block_selection.clear();
            self.announce_selection(cx);
        }
        self.close_pdf_viewer_preserving_embedded();
        self.page_scroll_fling = None;
        self.code_scroll_fling = None;
        self.popover_scroll_fling = None;
        self.edgeless_pan_fling = None;
        self.touch_long_press_anchor = None;
        self.touch_selection_menu_open = false;
        self.edgeless_readonly_selection_target = None;
        self.mode = target;
        self.dirty_text = None;
        self.context_paste_task = None;
        self.context_menu_target = None;
        self.overlays.reset();
        self.prune_dangling_selection(window, cx);
    }

    /// Switch mode immediately without requiring a `Window` reference (used by host shells).
    pub fn set_mode_immediate(&mut self, mode: PlaygroundMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.apply_mode_switch_cleanup(mode, None, cx);
        self.edgeless.camera_initialized = false;
        self.pill_motion = None;
        cx.notify();
    }

    /// Select the active page id inside the workspace and rebuild layout/document snapshots.
    ///
    /// Switching to a different `page_id` runs the full `switch_active_page` cleanup contract
    /// (clearing stale selections, preedit, inline targets, overlays, edgeless authoring, and
    /// resetting `scroll_y = 0.0`) without re-invoking the host `on_active_doc_changed` callback.
    pub fn set_active_page_id(&mut self, page_id: &str, cx: &mut Context<Self>) {
        if self.page_id.as_deref() != Some(page_id) {
            self.switch_active_page(page_id, None, false, cx);
            return;
        }
        self.refresh_document();
        let stale_sel = self.editor.selection.as_ref().is_some_and(|sel| {
            self.page_snapshot()
                .and_then(|snap| snap.block(&sel.focus.block_id))
                .is_none()
        });
        if stale_sel {
            self.editor.clear_preedit_state();
            self.editor.selection = None;
            self.announce_selection(cx);
        }
        if let Some(snap) = self.page_snapshot().cloned() {
            self.editor
                .block_selection
                .retain(|id| snap.block(id).is_some());
        } else {
            self.editor.block_selection.clear();
        }
        cx.notify();
    }

    pub(crate) fn switch_active_page(
        &mut self,
        page_id: &str,
        mut window: Option<&mut Window>,
        notify_host: bool,
        cx: &mut Context<Self>,
    ) {
        self.editor.preedit = None;
        self.finish_inline_targets(
            InlineTargetEnd::DiscardPreedit,
            window.as_deref_mut(),
            Some(cx),
        );
        self.dismiss_all_database_authoring(None, cx);
        self.editor = Default::default();
        self.last_link_popup_caret = None;
        self.overlays.reset();
        self.reading_anchor = None;
        self.outline_pin = None;
        self.flow = crate::block_flow::BlockFlow::new();
        self.flow.database_state.mobile_readonly = self.database_readonly;
        self.flow.database_state.clock_ms = self.local_calendar_now(cx).0;
        self.layout = None;
        self.reset_presentation();
        self.edgeless = crate::edgeless::EdgelessCanvasState::new();
        self.active_touch_owner = crate::TouchStrokeOwner::None;
        self.modal_touch_target = crate::touch_interaction::ModalTouchTarget::None;
        self.touch_long_press_anchor = None;
        self.scroll_axis_latch.reset();
        self.scrollbar_drag = None;
        self.edgeless_readonly_selection_target = None;
        self.page_scroll_fling = None;
        self.code_scroll_fling = None;
        self.popover_scroll_fling = None;
        self.edgeless_pan_fling = None;
        self.touch_selection_menu_open = false;
        self.database_record_sheet = None;
        self.close_pdf_viewer_preserving_embedded();
        self.pending_media_pick = None;
        self.cancel_image_resize_drag();
        self.scroll_y = 0.0;
        self.page_id = Some(page_id.to_string());
        self.refresh_document();
        if notify_host && let Some(cb) = self.on_active_doc_changed.as_mut() {
            cb(page_id);
        }
        if let Some(w) = window {
            w.notify_text_input_changed(&self.editor_focus);
            w.notify_text_selection_changed(&self.editor_focus);
        }
        cx.notify();
    }

    /// Logical window origin `(x, y)` of the active editor canvas.
    pub fn canvas_origin(&self) -> Point<Pixels> {
        let mut origin = self.pane_origin();
        origin.y += px(self.topbar_height());
        origin
    }

    /// Logical window origin of the editor pane, before the top bar.
    pub(crate) fn pane_origin(&self) -> Point<Pixels> {
        let (ox, oy) = if self.hide_chrome {
            self.embedded_probe
                .get()
                .map(|(x, y, _, _)| (x, y))
                .unwrap_or((0.0, 0.0))
        } else {
            (0.0, 0.0)
        };
        point(px(ox), px(oy))
    }

    /// Single authoritative `(origin, size)` of the active editor canvas in window coordinates,
    /// unifying standalone topbar mode and host-embedded mode for both painting and input hit-testing.
    pub fn canvas_rect(&self, window: &Window) -> (Point<Pixels>, Size<Pixels>) {
        let vp = window.viewport_size();
        let (raw_w, raw_h) = if self.hide_chrome {
            if let Some((_, _, pw, ph)) = self.embedded_probe.get()
                && pw > 0.0
                && ph > 0.0
            {
                (pw, ph)
            } else {
                self.embedded_bounds
                    .unwrap_or((f32::from(vp.width), f32::from(vp.height)))
            }
        } else {
            (f32::from(vp.width), f32::from(vp.height))
        };
        let topbar = self.topbar_height();
        (
            self.canvas_origin(),
            size(px(raw_w.floor()), px((raw_h - topbar).max(0.0).floor())),
        )
    }

    pub(crate) fn canvas_rect_cached(&self) -> (Point<Pixels>, Size<Pixels>) {
        let topbar = self.topbar_height();
        (
            self.canvas_origin(),
            size(
                px(self.window_size.0),
                px((self.window_size.1 - topbar).max(0.0)),
            ),
        )
    }

    /// Convert a window-space pointer position into canvas-local `(x, y)` coordinates.
    pub(crate) fn window_to_canvas_local(&self, pos: Point<Pixels>) -> (f32, f32) {
        let origin = self.canvas_origin();
        (
            f32::from(pos.x) - f32::from(origin.x),
            f32::from(pos.y) - f32::from(origin.y),
        )
    }

    /// Convert a window-space pointer position into Page world `(wx, wy)` coordinates.
    pub(crate) fn window_to_page_world(&self, pos: Point<Pixels>, column_x: f32) -> (f32, f32) {
        let (lx, ly) = self.window_to_canvas_local(pos);
        (lx - column_x, ly + self.scroll_y)
    }

    pub(crate) fn edgeless_viewport_size(&self) -> (f32, f32) {
        let (_, vp_size) = self.canvas_rect_cached();
        (
            f32::from(vp_size.width).max(1.0),
            f32::from(vp_size.height).max(1.0),
        )
    }

    /// Monotonic revision counter bumped on every document edit in this view.
    pub fn doc_rev(&self) -> u64 {
        self.doc_rev
    }

    /// Authoritative top-bar height (`0.0` when embedded with `hide_chrome`, `TOPBAR_HEIGHT` standalone).
    pub(crate) fn topbar_height(&self) -> f32 {
        if self.hide_chrome { 0.0 } else { TOPBAR_HEIGHT }
    }

    /// Sole writer of `embedded_probe`: records the actual window-space origin and dimensions of
    /// the embedded `PlaygroundView` container during prepaint.
    pub(crate) fn embedded_origin_probe(&self) -> AnyElement {
        let probe = self.embedded_probe.clone();
        let last_size = self.window_size;
        canvas(
            move |bounds, window, _cx| {
                let ox = f32::from(bounds.origin.x).max(0.0);
                let oy = f32::from(bounds.origin.y).max(0.0);
                let w = f32::from(bounds.size.width).max(0.0);
                let h = f32::from(bounds.size.height).max(0.0);
                let prev = probe.replace(Some((ox, oy, w, h)));
                if w > 0.0
                    && h > 0.0
                    && (prev.is_none()
                        || (w.floor() - last_size.0).abs() > 0.5
                        || (h.floor() - last_size.1).abs() > 0.5)
                {
                    window.request_animation_frame();
                }
                bounds
            },
            |_, _, _, _| {},
        )
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .size_full()
        .into_any_element()
    }

    /// Snapshot of the page currently shown, if its root block exists.
    pub fn page_snapshot(&self) -> Option<&blocksuite_playground_doc::read::PageSnapshot> {
        self.snapshot.as_deref()
    }

    /// World-space layout painted by the latest Page frame, or the active inline-edited
    /// Edgeless Note/EdgelessText layout when editing on the Edgeless canvas.
    pub fn flow_layout(&self) -> Option<std::rc::Rc<blocksuite_editor::block_flow::FlowLayout>> {
        if self.mode == PlaygroundMode::Edgeless {
            if let Some((block_id, is_note)) = self.edgeless.authoring.editing_spatial_block() {
                return self.edgeless.cached_block_layout(block_id, is_note);
            }
            if let Some((block_id, is_note)) = self.edgeless_readonly_selection_target.as_ref() {
                return self.edgeless.cached_block_layout(block_id, *is_note);
            }
        }
        self.layout.as_ref().map(|(_, layout)| layout.clone())
    }

    /// Layout used to paint a note on the last Edgeless frame.
    pub fn edgeless_note_layout(
        &self,
        block_id: &str,
    ) -> Option<std::rc::Rc<crate::block_flow::FlowLayout>> {
        self.edgeless.cached_note_layout(block_id)
    }

    /// Set image states from the host. A pending image keeps its placeholder.
    pub fn set_embedded_image_blobs(
        &mut self,
        updates: impl IntoIterator<Item = (String, std::task::Poll<Option<Vec<u8>>>)>,
        cx: &mut Context<Self>,
    ) {
        use crate::block_flow::{ImageSlot, decode_image};
        use std::task::Poll;

        let mut updates = updates.into_iter().peekable();
        if updates.peek().is_none() {
            return;
        }
        self.capture_reading_anchor();
        for (source_id, update) in updates {
            let slot = match update {
                Poll::Pending => ImageSlot::Loading,
                Poll::Ready(None) => ImageSlot::Unavailable,
                Poll::Ready(Some(bytes)) => {
                    let slot =
                        decode_image(&bytes).map_or(ImageSlot::Unavailable, ImageSlot::Ready);
                    self.state
                        .blobs
                        .extend_synced([(source_id.clone(), std::sync::Arc::new(bytes))]);
                    slot
                }
            };
            self.images.insert(source_id, slot);
        }
        self.env_rev += 1;
        cx.notify();
    }

    pub fn scroll_offset(&self) -> f32 {
        self.scroll_y
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::{
        Application, Bounds, Context, Entity, EntityInputHandler, HeadlessPlatform, Modifiers,
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, TouchEvent,
        TouchId, TouchPhase, Window, WindowBounds, WindowOptions, div, point, prelude::*, px, size,
    };

    use crate::{
        FormFactor, PlaygroundMode, PlaygroundOptions, PlaygroundView,
        edgeless::{EdgelessInlineEdit, EdgelessLabelEditor, LabelTarget},
        editor_session::{DocPoint, DocumentSelection},
    };

    struct EmbeddedHostWrapper {
        origin_x: f32,
        origin_y: f32,
        pane_w: f32,
        pane_h: f32,
        editor: Entity<PlaygroundView>,
    }

    impl ui::Render for EmbeddedHostWrapper {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().relative().size_full().child(
                div()
                    .absolute()
                    .left(px(self.origin_x))
                    .top(px(self.origin_y))
                    .w(px(self.pane_w))
                    .h(px(self.pane_h))
                    .child(self.editor.clone()),
            )
        }
    }

    struct EmbeddedTestHarness {
        app: ui::ApplicationHandle,
        hw: ui::HeadlessWindow,
        editor: Entity<PlaygroundView>,
        win: ui::WindowHandle<EmbeddedHostWrapper>,
    }

    impl EmbeddedTestHarness {
        fn new(
            win_w: u32,
            win_h: u32,
            origin_x: f32,
            origin_y: f32,
            pane_w: f32,
            pane_h: f32,
            mode: PlaygroundMode,
        ) -> Self {
            let platform = HeadlessPlatform::new(win_w, win_h, 1.0);
            let mut options = PlaygroundOptions::default();
            options.hide_chrome = true;
            options.mode = mode;

            let out_cell: std::rc::Rc<
                std::cell::RefCell<
                    Option<(
                        ui::WindowHandle<EmbeddedHostWrapper>,
                        Entity<PlaygroundView>,
                    )>,
                >,
            > = std::rc::Rc::new(std::cell::RefCell::new(None));
            let out = out_cell.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_bundled_fonts(cx).unwrap();
                let mut ed_holder: Option<Entity<PlaygroundView>> = None;
                let win = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(win_w as f32), px(win_h as f32)),
                            ))),
                            ..WindowOptions::default()
                        },
                        |_, cx| {
                            let ed = cx.new(|cx| PlaygroundView::with_options(options, cx));
                            ed_holder = Some(ed.clone());
                            cx.new(|_| EmbeddedHostWrapper {
                                origin_x,
                                origin_y,
                                pane_w,
                                pane_h,
                                editor: ed,
                            })
                        },
                    )
                    .unwrap();
                *out.borrow_mut() = Some((win, ed_holder.unwrap()));
            });
            let (win, editor) = out_cell.borrow_mut().take().unwrap();
            let hw = platform.windows().into_iter().next().unwrap();
            // Frame 1 runs embedded_origin_probe in prepaint; Frame 2 renders with measured bounds.
            hw.request_frame();
            hw.request_frame();
            Self {
                app,
                hw,
                editor,
                win,
            }
        }

        fn mouse_down(&self, x: f32, y: f32) {
            self.hw
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: point(px(x), px(y)),
                    modifiers: Modifiers::none(),
                    click_count: 1,
                    first_mouse: false,
                }));
            self.hw.request_frame();
        }

        fn mouse_move(&self, x: f32, y: f32, pressed: bool) {
            self.hw
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(x), px(y)),
                    pressed_button: pressed.then_some(MouseButton::Left),
                    modifiers: Modifiers::none(),
                }));
            self.hw.request_frame();
        }

        fn mouse_up(&self, x: f32, y: f32) {
            self.hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(x), px(y)),
                modifiers: Modifiers::none(),
                click_count: 1,
            }));
            self.hw.request_frame();
        }
    }

    #[test]
    fn embedded_code_more_toggles_on_trigger_and_dismisses_on_outside_click() {
        for (form_factor, pane_width) in [(FormFactor::Desktop, 1040), (FormFactor::Phone, 390)] {
            let h = EmbeddedTestHarness::new(
                pane_width + 240,
                886,
                240.0,
                86.0,
                pane_width as f32,
                800.0,
                PlaygroundMode::Page,
            );
            h.app.update(|cx| {
                h.win
                    .update(cx, |_, window, cx| {
                        h.editor.update(cx, |view, cx| {
                            assert_eq!(view.canvas_origin(), point(px(240.0), px(86.0)));
                            view.set_form_factor(form_factor, window, cx);
                            let layout = view.flow_layout().unwrap();
                            let code = layout.block("showcase-code").unwrap();
                            view.scroll_y = code.y - 100.0;
                            cx.notify();
                        });
                    })
                    .unwrap();
            });
            h.hw.request_frame();

            let center = |id: &str| {
                h.app.update(|cx| {
                    h.win
                        .update(cx, |_, window, _| {
                            let bounds = window.frame_snapshot().elements[id].bounds;
                            (
                                bounds.x + bounds.width * 0.5,
                                bounds.y + bounds.height * 0.5,
                            )
                        })
                        .unwrap()
                })
            };
            let menu_open = || {
                h.app
                    .update(|cx| h.editor.read(cx).overlays().code_more_menu().is_some())
            };
            let click = |x, y| {
                if form_factor == FormFactor::Desktop {
                    h.mouse_move(x, y, false);
                    h.mouse_down(x, y);
                    h.mouse_up(x, y);
                } else {
                    for phase in [TouchPhase::Started, TouchPhase::Ended] {
                        h.hw.dispatch_input(PlatformInput::Touch(TouchEvent {
                            id: TouchId(1),
                            phase,
                            position: point(px(x), px(y)),
                            predicted_position: None,
                            force: None,
                        }));
                        h.hw.request_frame();
                    }
                }
            };
            let (x, y) = center("page.block.showcase-code");
            if form_factor == FormFactor::Desktop {
                h.mouse_move(x, y, false);
            } else {
                click(x, y);
            }

            let (x, y) = center("page.block.showcase-code.more");
            for expected_open in [true, false, true] {
                click(x, y);
                assert_eq!(menu_open(), expected_open, "{form_factor:?}");
            }
            click(250.0, 100.0);
            assert!(!menu_open(), "{form_factor:?}");
        }
    }

    const EMBEDDED_GEOMETRIES: [(u32, u32, f32, f32, f32, f32); 2] = [
        (1280, 800, 0.0, 0.0, 1280.0, 800.0),
        (1440, 900, 850.0, 84.0, 590.0, 816.0),
    ];

    #[test]
    fn embedded_viewport_edgeless_shape_click_and_marquee_hit() {
        for (win_w, win_h, ox, oy, pw, ph) in EMBEDDED_GEOMETRIES {
            let h =
                EmbeddedTestHarness::new(win_w, win_h, ox, oy, pw, ph, PlaygroundMode::Edgeless);
            let (center_x, center_y, target_id, mq_x0, mq_y0, mq_x1, mq_y1) = h.app.update(|cx| {
                let v = h.editor.read(cx);
                let origin = v.canvas_origin();
                assert!(
                    (f32::from(origin.x) - ox).abs() <= 1.0
                        && (f32::from(origin.y) - oy).abs() <= 1.0,
                    "embedded_origin_probe must measure ({ox}, {oy}), got ({}, {})",
                    f32::from(origin.x),
                    f32::from(origin.y)
                );
                let item = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| {
                        if !matches!(
                            i.kind,
                            crate::edgeless::SpatialItemKind::Shape
                                | crate::edgeless::SpatialItemKind::Note
                        ) {
                            return false;
                        }
                        let (cx_w, cy_w) = i.rect.center();
                        let s = v
                            .edgeless
                            .camera
                            .world_to_screen(point(px(cx_w), px(cy_w)), origin);
                        let sx = f32::from(s.x);
                        let sy = f32::from(s.y);
                        sx > ox + 20.0
                            && sx < ox + pw - 20.0
                            && sy > oy + 20.0
                            && sy < oy + ph - 20.0
                    })
                    .unwrap_or_else(|| {
                        let sample: Vec<_> = v
                            .edgeless
                            .authoring
                            .painted_items
                            .iter()
                            .take(5)
                            .map(|i| {
                                let (cx_w, cy_w) = i.rect.center();
                                let s = v
                                    .edgeless
                                    .camera
                                    .world_to_screen(point(px(cx_w), px(cy_w)), origin);
                                (
                                    i.id.clone(),
                                    i.kind,
                                    f32::from(s.x),
                                    f32::from(s.y),
                                )
                            })
                            .collect();
                        panic!(
                            "no visible shape/note in pane ({ox},{oy},{pw},{ph}); probe={:?} win={:?} cam={:?} init={} sample={:?}",
                            v.embedded_probe.get(),
                            v.window_size,
                            v.edgeless.camera,
                            v.edgeless.camera_initialized,
                            sample
                        );
                    });
                let (cx_w, cy_w) = item.rect.center();
                let center_s = v
                    .edgeless
                    .camera
                    .world_to_screen(point(px(cx_w), px(cy_w)), origin);
                let tl_s = v.edgeless.camera.world_to_screen(
                    point(px(item.rect.x - 16.0), px(item.rect.y - 16.0)),
                    origin,
                );
                let br_s = v.edgeless.camera.world_to_screen(
                    point(px(item.rect.right() + 16.0), px(item.rect.bottom() + 16.0)),
                    origin,
                );
                (
                    f32::from(center_s.x),
                    f32::from(center_s.y),
                    item.id.clone(),
                    f32::from(tl_s.x),
                    f32::from(tl_s.y),
                    f32::from(br_s.x),
                    f32::from(br_s.y),
                )
            });

            // 1. Real pointer click at the center of the shape selects it.
            h.mouse_down(center_x, center_y);
            h.mouse_up(center_x, center_y);
            h.app.update(|cx| {
                let v = h.editor.read(cx);
                assert!(
                    !v.edgeless.authoring.selection.is_empty(),
                    "clicking ({center_x}, {center_y}) in embedded pane ({ox}, {oy}) must select {target_id}"
                );
            });

            // 2. Clear selection and verify marquee drag selects the shape.
            h.app.update(|cx| {
                h.editor.update(cx, |v, cx| {
                    v.edgeless.authoring.selection.clear();
                    cx.notify();
                });
            });
            h.hw.request_frame();

            h.mouse_down(mq_x0, mq_y0);
            h.mouse_move(mq_x1, mq_y1, true);
            h.mouse_up(mq_x1, mq_y1);
            h.app.update(|cx| {
                let v = h.editor.read(cx);
                assert!(
                    !v.edgeless.authoring.selection.is_empty(),
                    "marquee drag ({mq_x0},{mq_y0})->({mq_x1},{mq_y1}) in embedded pane ({ox},{oy}) must select shapes"
                );
            });
        }
    }

    #[test]
    fn embedded_viewport_page_link_click_and_popup_alignment() {
        for (win_w, win_h, ox, oy, pw, ph) in EMBEDDED_GEOMETRIES {
            let h = EmbeddedTestHarness::new(win_w, win_h, ox, oy, pw, ph, PlaygroundMode::Page);
            h.app.update(|cx| {
                h.editor.update(cx, |v, cx| {
                    v.edit_document(cx, |ds| {
                        let _ = ds.workspace.create_page("doc-link", "Link Test", 2);
                        if let Ok(page) = ds.workspace.ensure_page("doc-link") {
                            let _ = page.add_block(
                                "l-root",
                                BlockSpec::Page {
                                    title: "Link Test".into(),
                                },
                                None,
                                None,
                                2,
                            );
                            let _ = page.add_block(
                                "l-note",
                                BlockSpec::Note { xywh: None },
                                Some("l-root"),
                                None,
                                2,
                            );
                            let _ = page.add_block(
                                "l-p1",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "Open AFFiNE now".into(),
                                },
                                Some("l-note"),
                                None,
                                2,
                            );
                            let _ = page.format_text(
                                "l-p1",
                                "prop:text",
                                5,
                                6,
                                std::collections::BTreeMap::from([(
                                    "link".to_string(),
                                    y_octo::Any::String("https://affine.pro".into()),
                                )]),
                                2,
                            );
                        }
                    });
                    v.set_active_page_id("doc-link", cx);
                });
            });
            h.hw.request_frame();
            h.hw.request_frame();

            let (link_x, link_y, expected_url) = h.app.update(|cx| {
                let v = h.editor.read(cx);
                let origin = v.canvas_origin();
                let layout = v.flow_layout().expect("page flow layout");
                let geom = v.current_page_geometry(pw);
                let blk = layout.block("l-p1").expect("link paragraph");
                let text = blk.body.text.as_ref().expect("paragraph text");
                let caret = blk
                    .caret_rect(DocPoint::new("l-p1", 7).caret)
                    .expect("caret on link");
                let sx = f32::from(origin.x) + geom.column_x + caret.x + 4.0;
                let sy = f32::from(origin.y) + blk.y + text.y + caret.h * 0.5;
                (sx, sy, "https://affine.pro".to_string())
            });

            // Hover and click the link with real pointer events in window coordinates.
            h.mouse_move(link_x, link_y, false);
            h.app.update(|cx| {
                h.win
                    .update(cx, |_, window, cx| {
                        let v = h.editor.read(cx);
                        let hit = v.hit_link_popup_target_at(link_x, link_y, window);
                        assert!(
                            hit.is_some(),
                            "hit_link_popup_target_at({link_x}, {link_y}) must hit link in embedded pane ({ox}, {oy})"
                        );
                    })
                    .unwrap();
            });

            h.mouse_down(link_x, link_y);
            h.mouse_up(link_x, link_y);
            h.app.update(|cx| {
                let v = h.editor.read(cx);
                assert_eq!(
                    v.last_opened_link_url.as_deref(),
                    Some(expected_url.as_str()),
                    "clicking link at ({link_x}, {link_y}) in embedded pane ({ox}, {oy}) must open link"
                );
                assert!(
                    v.document_selection().is_none(),
                    "left-clicking a link on desktop must open it instead of placing caret"
                );
            });
        }
    }

    #[test]
    fn embedded_viewport_table_cell_click_and_drag_selection() {
        for (win_w, win_h, ox, oy, pw, ph) in EMBEDDED_GEOMETRIES {
            let h = EmbeddedTestHarness::new(win_w, win_h, ox, oy, pw, ph, PlaygroundMode::Page);
            h.app.update(|cx| {
                h.editor.update(cx, |v, cx| {
                    v.edit_document(cx, |ds| {
                        let _ = ds.workspace.create_page("doc-tbl", "Table Test", 2);
                        if let Ok(page) = ds.workspace.ensure_page("doc-tbl") {
                            let _ = page.add_block(
                                "t-root",
                                BlockSpec::Page {
                                    title: "Table Test".into(),
                                },
                                None,
                                None,
                                2,
                            );
                            let _ = page.add_block(
                                "t-note",
                                BlockSpec::Note { xywh: None },
                                Some("t-root"),
                                None,
                                2,
                            );
                            let _ = page.add_block(
                                "t-tbl",
                                BlockSpec::Table {
                                    rows: vec![
                                        vec!["Alpha Beta".into(), "Gamma Delta".into()],
                                        vec!["Row Two".into(), "Cell Four".into()],
                                    ],
                                },
                                Some("t-note"),
                                None,
                                2,
                            );
                        }
                    });
                    v.set_active_page_id("doc-tbl", cx);
                });
            });
            h.hw.request_frame();
            h.hw.request_frame();

            let (cell0_x0, cell0_x1, cell0_y, cell1_x, cell1_y, row0, col0, row1, col1) =
                h.app.update(|cx| {
                    let v = h.editor.read(cx);
                    let origin = v.canvas_origin();
                    let layout = v.flow_layout().expect("table page layout");
                    let geom = v.current_page_geometry(pw);
                    let tbl = layout.block("t-tbl").expect("table block");
                    assert!(
                        tbl.body.table_cells.len() >= 2,
                        "table must have at least 2 cells"
                    );
                    let c0 = &tbl.body.table_cells[0];
                    let c1 = &tbl.body.table_cells[1];
                    let base_x = f32::from(origin.x) + geom.column_x + tbl.x;
                    let base_y = f32::from(origin.y) + tbl.y - v.scroll_y;
                    (
                        base_x + c0.rect.x + 10.0,
                        base_x + c0.rect.x + 85.0,
                        base_y + c0.rect.y + c0.rect.h * 0.5,
                        base_x + c1.rect.x + 20.0,
                        base_y + c1.rect.y + c1.rect.h * 0.5,
                        c0.row_id.clone(),
                        c0.column_id.clone(),
                        c1.row_id.clone(),
                        c1.column_id.clone(),
                    )
                });

            // 1. Click and drag inside first table cell selects a non-empty text range.
            h.mouse_down(cell0_x0, cell0_y);
            h.mouse_move(cell0_x1, cell0_y, true);
            h.mouse_up(cell0_x1, cell0_y);
            h.app.update(|cx| {
                let v = h.editor.read(cx);
                let cell = v
                    .table_cell
                    .as_ref()
                    .expect("clicking table cell in embedded pane must focus it");
                assert_eq!(cell.row_id, row0);
                assert_eq!(cell.column_id, col0);
                assert!(
                    !cell.input.selection.is_empty(),
                    "dragging inside table cell in embedded pane ({ox}, {oy}) must create non-empty selection"
                );
            });

            // 2. Clicking second cell moves focus to that cell.
            h.mouse_down(cell1_x, cell1_y);
            h.mouse_up(cell1_x, cell1_y);
            h.app.update(|cx| {
                let v = h.editor.read(cx);
                let cell = v
                    .table_cell
                    .as_ref()
                    .expect("clicking second table cell must focus it");
                assert_eq!(cell.row_id, row1);
                assert_eq!(cell.column_id, col1);
            });
        }
    }

    #[test]
    fn set_mode_immediate_clears_edgeless_label_editor_and_blocks_leaked_typing() {
        let platform = HeadlessPlatform::new(960, 720, 1.0);
        let mut options = PlaygroundOptions::default();
        options.hide_chrome = true;
        options.mode = PlaygroundMode::Edgeless;

        let win_cell: std::rc::Rc<std::cell::RefCell<Option<ui::WindowHandle<PlaygroundView>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let win_out = win_cell.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_bundled_fonts(cx).unwrap();
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(960.0), px(720.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| PlaygroundView::with_options(options, cx)),
                )
                .unwrap();
            *win_out.borrow_mut() = Some(win);
        });
        let win = win_cell.borrow_mut().take().unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                let mut ed = EdgelessLabelEditor::new(
                    LabelTarget::Connector {
                        surface_id: "surface-1".into(),
                        id: "conn-1".into(),
                    },
                    "initial".to_string(),
                    blocksuite_editor::edgeless::WorldRect::new(10.0, 10.0, 120.0, 32.0),
                    0.0,
                    false,
                );
                ed.input.mark(None, "draft", None);
                v.edgeless.authoring.inline_edit = Some(EdgelessInlineEdit::Label(ed));
                v.edgeless_readonly_selection_target = Some(("note-1".into(), true));

                v.set_mode_immediate(PlaygroundMode::Page, cx);

                assert_eq!(v.mode, PlaygroundMode::Page);
                assert!(v.edgeless.authoring.label_editor().is_none());
                assert!(v.edgeless.authoring.editing_spatial_block().is_none());
                assert!(v.edgeless_readonly_selection_target.is_none());
                assert!(v.table_cell.is_none());

                v.replace_text_in_range(None, "leaked", window, cx);
                assert!(v.edgeless.authoring.label_editor().is_none());
            })
            .unwrap();
        });
    }

    #[test]
    fn set_active_page_id_clears_stale_selection_preedit_and_scroll() {
        let platform = HeadlessPlatform::new(960, 720, 1.0);
        let mut options = PlaygroundOptions::default();
        options.hide_chrome = true;

        let win_cell: std::rc::Rc<std::cell::RefCell<Option<ui::WindowHandle<PlaygroundView>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let win_out = win_cell.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_bundled_fonts(cx).unwrap();
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(960.0), px(720.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| PlaygroundView::with_options(options, cx)),
                )
                .unwrap();
            *win_out.borrow_mut() = Some(win);
        });
        let win = win_cell.borrow_mut().take().unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edit_document(cx, |ds| {
                    let _ = ds.workspace.create_page("doc-b", "Second Doc", 2);
                    if let Ok(page) = ds.workspace.ensure_page("doc-b") {
                        let _ = page.add_block(
                            "b-root",
                            BlockSpec::Page {
                                title: "Second Doc".into(),
                            },
                            None,
                            None,
                            2,
                        );
                        let _ = page.add_block(
                            "b-note",
                            BlockSpec::Note { xywh: None },
                            Some("b-root"),
                            None,
                            2,
                        );
                        let _ = page.add_block(
                            "b-p1",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Hello second doc".into(),
                            },
                            Some("b-note"),
                            None,
                            2,
                        );
                    }
                });

                v.editor.selection = Some(DocumentSelection::caret(DocPoint::new("stale-id", 0)));
                v.editor.block_selection = vec!["stale-id".into()];
                v.scroll_y = 148.0;

                v.set_active_page_id("doc-b", cx);

                assert_eq!(v.active_page_id(), Some("doc-b"));
                assert!(v.document_selection().is_none());
                assert!(v.block_selection().is_empty());
                assert_eq!(v.scroll_offset(), 0.0);
                assert!(v.table_cell.is_none());
                assert!(v.page_snapshot().and_then(|s| s.block("b-p1")).is_some());
            })
            .unwrap();
        });
    }

    #[test]
    fn embedded_split_resize_updates_canvas_rect_and_layout_on_first_frame() {
        let h =
            EmbeddedTestHarness::new(1440, 900, 260.0, 84.0, 1180.0, 816.0, PlaygroundMode::Page);
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.edit_document(cx, |state| {
                    let _ = state.workspace.initialize_meta();
                    let _ = state
                        .workspace
                        .create_page("split-doc", "AFFiNE Desktop Shell Architecture", 1);
                    if let Ok(page) = state.workspace.ensure_page("split-doc") {
                        let _ = page.add_block(
                            "s-root",
                            BlockSpec::Page {
                                title: "AFFiNE Desktop Shell Architecture".into(),
                            },
                            None,
                            None,
                            1,
                        );
                        let _ = page.add_block(
                            "s-note",
                            BlockSpec::Note { xywh: None },
                            Some("s-root"),
                            None,
                            1,
                        );
                        let _ = page.add_block(
                            "s-p1",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Side-by-side Page and Edgeless panes share the same live CRDT PageDocSession and WorkspaceDirectory without duplicating state."
                                    .into(),
                            },
                            Some("s-note"),
                            None,
                            1,
                        );
                    }
                });
                v.set_active_page_id("split-doc", cx);
            });
        });

        // Render 1 frame at full single-pane width (1180x816) to populate embedded_probe.
        h.hw.request_frame();

        // Transition immediately to 590x816 split pane and render ONLY 1 frame.
        h.app.update(|cx| {
            h.win
                .update(cx, |w, _, cx| {
                    w.pane_w = 590.0;
                    w.pane_h = 816.0;
                    cx.notify();
                })
                .unwrap();
            h.editor.update(cx, |v, cx| {
                v.set_embedded_bounds(590.0, 816.0);
                cx.notify();
            });
        });
        h.hw.request_frame();

        h.app.update(|cx| {
            let v = h.editor.read(cx);
            let (_, rect_size) = v.canvas_rect_cached();
            assert_eq!(
                f32::from(rect_size.width),
                590.0,
                "first frame after split resize must immediately report 590px width"
            );
            let layout = v.flow_layout().expect("page flow layout after resize");
            assert!(
                !layout.blocks.is_empty(),
                "resized split layout must contain blocks"
            );
            for block in &layout.blocks {
                let rect = block.rect();
                let right = rect.x + rect.w;
                assert!(
                    right <= 590.0 + 0.5,
                    "block `{}` right edge ({right}) must fit within 590px split pane",
                    block.block_id
                );
            }
        });
    }
}
