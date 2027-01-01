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
        let prev = self
            .embedded_bounds
            .replace((w, h))
            .or_else(|| self.embedded_probe.get().map(|(_, _, pw, ph)| (pw, ph)));
        if let Some((pw, ph)) = prev {
            let width_changed = (pw - w).abs() > 0.5;
            let height_changed = (ph - h).abs() > 0.5;
            if !width_changed && !height_changed {
                return;
            }
            self.embedded_probe.set(None);
            let height_only = !width_changed && pw > 0.0 && ph > 0.0 && width > 0.0 && height > 0.0;
            self.embedded_size_changed(height_only, false);
        }
    }

    /// Record the measured window-space origin and size of the embedded container during prepaint
    /// without calling `cx.notify()`.
    ///
    /// Hosts that wrap `PlaygroundView` in `Entity::cached` run this probe immediately before the
    /// cached view prepaints so the first frame and every layout change see the current origin and
    /// dimensions synchronously without clearing `embedded_probe` or triggering a second frame.
    pub fn set_embedded_rect(&mut self, ox: f32, oy: f32, width: f32, height: f32) {
        let ox = ox.max(0.0);
        let oy = oy.max(0.0);
        let w = width.max(0.0);
        let h = height.max(0.0);
        let prev_bounds = self.embedded_bounds.replace((w.max(1.0), h.max(1.0)));
        let prev_probe = self.embedded_probe.replace(Some((ox, oy, w, h)));
        let previous_size = prev_probe
            .filter(|(_, _, pw, ph)| *pw > 0.0 && *ph > 0.0)
            .map(|(_, _, pw, ph)| (pw, ph))
            .or(prev_bounds);
        let width_changed = previous_size.map_or(w > 0.0, |(pw, _)| pw.floor() != w.floor());
        let height_changed = previous_size.map_or(h > 0.0, |(_, ph)| ph.floor() != h.floor());
        if width_changed || height_changed {
            let height_only = !width_changed && w > 0.0 && h > 0.0;
            self.embedded_size_changed(height_only, true);
        }
    }

    fn embedded_size_changed(&mut self, height_only: bool, measured: bool) {
        let edgeless = self.mode == PlaygroundMode::Edgeless;
        // The camera stores the world position of the canvas origin.
        let preserve_camera = edgeless && height_only && self.is_touch_host();
        self.embedded_probe_initialized =
            measured || (preserve_camera && self.embedded_probe_initialized);
        if preserve_camera {
            if self.ime_insets.last_keyboard > 0.0 {
                self.editor.reveal = true;
            }
        } else if edgeless {
            self.edgeless.camera_initialized = false;
        }
    }

    /// Close write-only Page overlays when entering read-only mode.
    pub(crate) fn close_page_readonly_overlays(&mut self, cx: &Context<Self>) {
        let now_ms = self.now_ms(cx);
        self.overlays.set_keyboard_toolbar_visible(false);
        self.overlays.close_keyboard_toolbar_panel();
        self.overlays.close_bookmark_prompt();
        self.overlays.close_equation_editor();
        self.equation_snapshot = None;
        self.overlays.close_link_field();
        self.overlays.dismiss_link_create();
        self.overlays.close_link_popup(now_ms);
        self.overlays.close_context_menu(now_ms);
        self.context_menu_target = None;
        self.overlays.close_linked_doc(now_ms);
        self.overlays.close_linked_doc_date_picker(now_ms);
        self.editor.linked_doc_trigger = None;
        self.overlays.close_code_lang_picker(now_ms);
        self.overlays.table_hover = Default::default();
        self.editor.dragging = false;
        self.overlays.cancel_page_drag_and_marquee();
    }

    /// Apply the Page-mode read-only gate and symmetrically dismiss Page write overlays and
    /// anchored inline targets without committing pending drafts or preedit.
    pub(crate) fn apply_page_readonly(&mut self, readonly: bool, cx: &mut Context<Self>) -> bool {
        if self.page_readonly == readonly {
            return false;
        }
        self.page_readonly = readonly;
        // Database blocks lay out their write controls again.
        self.env_rev = self.env_rev.wrapping_add(1);
        self.last_link_popup_caret = None;
        if readonly {
            self.cancel_media_pick();
            self.cancel_image_resize_drag();
            if self.mode == PlaygroundMode::Page {
                self.finish_inline_targets(InlineTargetEnd::DiscardPreedit, None, Some(cx));
                self.discard_page_composition_without_window(cx);
                self.close_page_readonly_overlays(cx);
            }
            self.dismiss_all_database_authoring(None, cx);
        }
        true
    }

    /// Synchronize Page, Edgeless, and Database read-only gates without requiring a `Window`.
    pub fn set_readonly_immediate(&mut self, readonly: bool, cx: &mut Context<Self>) {
        let mut changed = false;
        let database_changed = self.flow.database_state.mobile_readonly != readonly;
        let database_gate_changed = database_changed || self.database_readonly != readonly;
        if readonly {
            // Set the database read-only gate and discard all active inline targets and IME
            // preedit before either mode-specific read-only transition runs so no uncommitted
            // draft or preedit can write back to CRDT even when `page_readonly` was already true.
            self.database_readonly = true;
            self.cancel_media_pick();
            if self.finish_inline_targets(InlineTargetEnd::DiscardPreedit, None, Some(cx)) {
                changed = true;
            }
            if self.discard_page_composition_without_window(cx) {
                changed = true;
            }
        }
        changed |= self.apply_page_readonly(readonly, cx);
        if database_gate_changed {
            self.set_database_mobile_readonly(readonly, cx);
        }
        if readonly && self.editor.selection.as_ref().is_some_and(|s| s.empty()) {
            self.editor.selection = None;
            self.announce_selection(cx);
            changed = true;
        }
        changed |= self.apply_edgeless_readonly(readonly, None, cx);
        if changed && !database_changed {
            cx.notify();
        }
    }

    pub(crate) fn apply_edgeless_readonly(
        &mut self,
        readonly: bool,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.edgeless_readonly == readonly {
            return false;
        }
        // Database blocks in an edited Note lay out their write controls again.
        self.env_rev = self.env_rev.wrapping_add(1);
        if readonly {
            self.edgeless_readonly = true;
            if self.mode == PlaygroundMode::Edgeless {
                self.cancel_media_pick();
                if self.overlays.card_alias_prompt().is_some()
                    || matches!(
                        self.overlays.bookmark_prompt().map(|p| &p.kind),
                        Some(
                            blocksuite_editor::overlays::BookmarkPromptKind::ReferenceAlias { .. }
                        )
                    )
                {
                    let input = self.link_input_state();
                    self.overlays.close_bookmark_prompt();
                    if let Some(window) = window.as_deref_mut() {
                        self.sync_link_input(input, window, cx);
                    }
                }
            }
            self.edgeless_discard_inline_edit_for_readonly(window.as_deref_mut(), cx);
            self.cancel_edgeless_region_tool(true, window.as_deref_mut(), cx);
            if self.mode == PlaygroundMode::Edgeless {
                self.finish_inline_targets(InlineTargetEnd::DiscardPreedit, window, Some(cx));
                self.dismiss_all_database_authoring(None, cx);
            }
            self.edgeless.authoring.selection.clear();
            self.edgeless.authoring.gesture = None;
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
        self.dismiss_page_find(window.as_deref_mut(), cx);
        let was_editing_spatial = self.edgeless.authoring.editing_spatial_block().is_some();
        if was_editing_spatial || self.edgeless.authoring.label_editor().is_some() {
            self.edgeless_commit_inline_edit_inner(window.as_deref_mut(), cx);
        }
        if target != PlaygroundMode::Edgeless {
            self.cancel_edgeless_region_tool(true, window.as_deref_mut(), cx);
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
        self.pending_edgeless_focus = None;
        self.touch_long_press_anchor = None;
        self.touch_selection_menu_open = false;
        self.edgeless_readonly_selection_target = None;
        self.clear_keyboard_dismissed_state();
        self.pending_media_pick = None;
        self.audio.release_and_clear();
        self.mode = target;
        if target == PlaygroundMode::Edgeless {
            self.images.discard_dirty_tracking();
        }
        self.dirty_text = None;
        self.context_paste_task = None;
        self.context_menu_target = None;
        self.dismiss_desktop_link_hover(cx);
        self.link_hover_pending = None;
        self.link_hover_timer = None;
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
        self.dismiss_page_find(window.as_deref_mut(), cx);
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
        self.images.discard_dirty_tracking();
        self.reset_presentation();
        self.clear_edgeless_region_state_silent();
        self.edgeless = self.new_document_canvas();
        self.active_touch_owner = crate::TouchStrokeOwner::None;
        self.modal_touch_target = crate::touch_interaction::ModalTouchTarget::None;
        self.touch_long_press_anchor = None;
        self.scroll_axis_latch.reset();
        self.scrollbar_drag = None;
        self.audio.release_and_clear();
        self.edgeless_readonly_selection_target = None;
        self.page_scroll_fling = None;
        self.code_scroll_fling = None;
        self.popover_scroll_fling = None;
        self.edgeless_pan_fling = None;
        self.pending_edgeless_focus = None;
        self.touch_selection_menu_open = false;
        self.database_record_sheet = None;
        self.close_pdf_viewer_preserving_embedded();
        self.pending_media_pick = None;
        self.cancel_image_resize_drag();
        self.scroll_y = 0.0;
        self.page_id = Some(page_id.to_string());
        self.bump_page_generation();
        self.dismiss_host_undo_notice(cx);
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

    /// Layout used to paint a surface-parented media or embed block on the last Edgeless frame.
    pub fn edgeless_surface_block_layout(
        &self,
        block_id: &str,
    ) -> Option<std::rc::Rc<crate::block_flow::FlowLayout>> {
        self.edgeless.cached_surface_block_layout(block_id)
    }

    /// Whether the enclosing host manages async blob loading for this view.
    pub fn host_manages_blobs(&self) -> bool {
        self.images.host_manages_blobs()
    }

    /// Switch whether the enclosing host fetches blobs asynchronously.
    ///
    /// When enabled, referenced images without bytes yet stay in the loading state until the host
    /// supplies bytes or marks a confirmed failure via [`Self::set_embedded_image_blobs`].
    pub fn set_host_manages_blobs(&mut self, managed: bool, cx: &mut Context<Self>) {
        if !self.images.set_host_manages_blobs(managed) {
            return;
        }
        if managed {
            if self.images.clear_auto_missing() | self.audio.clear_auto_missing() {
                cx.notify();
            }
        } else {
            self.refresh_document();
            cx.notify();
        }
    }

    /// Set image states from the host. A pending image keeps its placeholder.
    pub fn set_embedded_image_blobs(
        &mut self,
        updates: impl IntoIterator<Item = (String, std::task::Poll<Option<Vec<u8>>>)>,
        cx: &mut Context<Self>,
    ) {
        use crate::block_flow::ImageSlot;
        use std::task::Poll;

        let mut any_changed = false;
        let mut anchor_captured = false;
        for (source_id, update) in updates {
            let kinds = self.audio.blob_ref_kinds_for(&source_id);
            let track_image = !(kinds.by_audio && !kinds.by_image);
            let changed = match update {
                Poll::Pending => {
                    self.state.blobs.remove(&source_id);
                    self.audio.set_host_confirmed_missing(&source_id, false);
                    let audio_changed = kinds.by_audio
                        && self.audio.on_blob_changed(
                            &source_id,
                            crate::overlays::AudioHostBlobStatus::Pending,
                        );
                    let img_changed =
                        track_image && self.images.insert(source_id, ImageSlot::Loading(None));
                    audio_changed || img_changed
                }
                Poll::Ready(None) => {
                    self.state.blobs.remove(&source_id);
                    self.audio
                        .set_host_confirmed_missing(&source_id, kinds.by_audio);
                    let audio_changed = kinds.by_audio
                        && self.audio.on_blob_changed(
                            &source_id,
                            crate::overlays::AudioHostBlobStatus::Missing,
                        );
                    let img_changed = track_image && self.images.mark_host_missing(source_id);
                    audio_changed || img_changed
                }
                Poll::Ready(Some(bytes)) => {
                    self.audio.set_host_confirmed_missing(&source_id, false);
                    let same_bytes = self
                        .state
                        .blobs
                        .get(&source_id)
                        .is_some_and(|existing| existing.as_slice() == bytes.as_slice());
                    let audio_changed = if kinds.by_audio {
                        if same_bytes {
                            self.audio.set_host_blob_status(
                                source_id.clone(),
                                crate::overlays::AudioHostBlobStatus::Ready,
                            )
                        } else {
                            self.audio.on_blob_changed(
                                &source_id,
                                crate::overlays::AudioHostBlobStatus::Ready,
                            )
                        }
                    } else {
                        false
                    };
                    if same_bytes && (!track_image || !self.images.needs_decode(&source_id)) {
                        audio_changed
                    } else {
                        let bytes = std::sync::Arc::new(bytes);
                        self.state
                            .blobs
                            .extend_synced([(source_id.clone(), bytes.clone())]);
                        let img_changed =
                            track_image && self.images.decode_into_slot(source_id, &bytes);
                        audio_changed || img_changed
                    }
                }
            };
            if changed {
                if !anchor_captured {
                    self.capture_reading_anchor();
                    anchor_captured = true;
                }
                any_changed = true;
            }
        }
        if any_changed {
            cx.notify();
        }
    }

    pub(crate) fn page_fold_visibility_changed(&mut self) {
        self.env_rev = self.env_rev.wrapping_add(1);
        self.flow.has_math_cache = None;
        self.refresh_blob_references();
    }

    /// Local collapsed and expanded blocks of the current page.
    pub fn page_fold_overrides(
        &self,
    ) -> (
        &std::collections::BTreeSet<String>,
        &std::collections::BTreeSet<String>,
    ) {
        (&self.flow.local_collapsed, &self.flow.local_expanded)
    }

    /// Image keys from the current document and its previews.
    pub fn referenced_image_sources(&self) -> impl Iterator<Item = &str> {
        self.audio.referenced_image_sources()
    }

    /// Media sources of the page and its previews. The flag marks actual image blocks.
    pub fn referenced_media_sources(&self) -> impl Iterator<Item = (&str, bool)> {
        self.audio.referenced_media_sources()
    }

    /// Whether the page or one of its previews shows an image with this key.
    pub fn references_image_source(&self, source: &str) -> bool {
        self.audio.blob_ref_kinds_for(source).by_image_block
    }

    /// Changes when the view rebuilds its media references.
    pub fn media_reference_revision(&self) -> u64 {
        self.audio.ref_table_build_count()
    }

    /// Reconcile the cloud failed-blob set of the host against the referenced images and audio
    /// attachments of the active page.
    ///
    /// A referenced source in `failed` without bytes in `doc.blobs` becomes host-missing. Its
    /// images become unavailable and its audio players fail. A host-confirmed failure that left
    /// `failed` (for example after a session swap) goes back to the default Loading state.
    /// Corrupt-byte, offline, and SQLite terminal states stay. A source that only audio uses
    /// never takes an image slot.
    pub fn reconcile_host_failed_image_blobs(
        &mut self,
        failed: &std::collections::BTreeSet<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if failed.is_empty()
            && !self.images.has_host_confirmed_missing()
            && !self.audio.has_host_confirmed_missing()
        {
            return false;
        }
        let mut failed_images = std::collections::BTreeSet::new();
        let mut failed_audio = std::collections::BTreeSet::new();
        for source in failed
            .iter()
            .filter(|source| !self.state.blobs.contains_key(source.as_str()))
        {
            let kinds = self.audio.blob_ref_kinds_for(source);
            if kinds.by_image_block {
                failed_images.insert(source.clone());
            }
            if kinds.by_audio {
                failed_audio.insert(source.clone());
            }
        }
        let images_changed = self
            .images
            .reconcile_host_missing(&failed_images, &self.state.blobs);
        let audio_changed = self
            .audio
            .reconcile_host_missing(&failed_audio, &self.state.blobs);
        let changed = images_changed || audio_changed;
        if changed {
            self.capture_reading_anchor();
            cx.notify();
        }
        changed
    }

    pub fn scroll_offset(&self) -> f32 {
        self.scroll_y
    }

    /// The largest Page scroll offset of the last frame.
    pub fn max_scroll_offset(&self) -> f32 {
        self.max_scroll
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
        edgeless::{
            EdgelessInlineEdit, EdgelessLabelEditor, LabelTarget, NOTE_CARD_PADDING,
            rotate_point_around,
        },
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
        platform: std::rc::Rc<HeadlessPlatform>,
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
                platform,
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
                        });
                    })
                    .unwrap();
            });
            h.hw.request_frame();
            h.app.update(|cx| {
                h.win
                    .update(cx, |_, _, cx| {
                        h.editor.update(cx, |view, cx| {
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
                            timestamp_ms: None,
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

    fn encode_test_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
        let mut out = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut out);
        img.write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode png");
        out
    }

    fn build_403_block_image_doc(same_height: bool) -> crate::DocState {
        let mut state = crate::DocState::new("img-403", 7).expect("doc state");
        state
            .workspace
            .create_page(crate::HOME_PAGE_ID, "Public Image Test", 1)
            .unwrap();
        let page = state
            .workspace
            .ensure_page(crate::HOME_PAGE_ID)
            .expect("home page");
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Public Image Test".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )
        .unwrap();
        let (w, h) = if same_height {
            (320.0, 200.0)
        } else {
            (0.0, 0.0)
        };
        for i in 0..201 {
            page.add_block(
                &format!("p-{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Paragraph {i}: unchanged prose block."),
                },
                Some("note"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                &format!("img-{i}"),
                BlockSpec::Image {
                    source_id: format!("blob-{i}"),
                    caption: String::new(),
                    width: w,
                    height: h,
                    xywh: None,
                },
                Some("note"),
                None,
                1,
            )
            .unwrap();
        }
        state
    }

    #[test]
    fn embedded_image_blob_arrival_relayouts_only_target_blocks_and_matches_full_layout_403_blocks()
    {
        use std::task::Poll;

        for (case_name, same_height, png_w, png_h) in [
            ("same_height", true, 320, 200),
            ("height_changed", false, 320, 480),
        ] {
            let h =
                EmbeddedTestHarness::new(390, 844, 0.0, 0.0, 390.0, 844.0, PlaygroundMode::Page);
            let doc = build_403_block_image_doc(same_height);
            h.app.update(|cx| {
                h.editor.update(cx, |v, cx| {
                    v.set_document(doc, cx);
                    v.set_embedded_image_blobs(
                        (0..201).map(|i| (format!("blob-{i}"), Poll::Pending)),
                        cx,
                    );
                });
            });
            h.hw.request_frame();

            let before = h.app.update(|cx| h.editor.read(cx).flow_layout().unwrap());
            assert_eq!(before.blocks.len(), 403, "{case_name}: expected 403 blocks");
            assert_eq!(before.stats.laid_out, 403, "{case_name}: cold layout");

            // Empty and unreferenced updates cause 0 relayouts.
            h.app.update(|cx| {
                h.editor.update(cx, |v, cx| {
                    v.set_embedded_image_blobs(std::iter::empty(), cx);
                });
            });
            h.hw.request_frame();
            let after_empty = h.app.update(|cx| h.editor.read(cx).flow_layout().unwrap());
            assert!(
                std::rc::Rc::ptr_eq(&before, &after_empty),
                "{case_name}: empty update must reuse exact FlowLayout Rc"
            );

            let unref_png = encode_test_png(64, 64, [1, 2, 3, 255]);
            h.app.update(|cx| {
                h.editor.update(cx, |v, cx| {
                    v.set_embedded_image_blobs(
                        [(
                            "unreferenced-blob".to_string(),
                            Poll::Ready(Some(unref_png)),
                        )],
                        cx,
                    );
                });
            });
            h.hw.request_frame();
            let after_unref = h.app.update(|cx| h.editor.read(cx).flow_layout().unwrap());
            assert_eq!(
                after_unref.stats.laid_out, 0,
                "{case_name}: unreferenced blob must lay out 0 blocks"
            );

            // Arrive a single image in the middle of the 403-block document.
            let target_png = encode_test_png(png_w, png_h, [10, 120, 220, 255]);
            h.app.update(|cx| {
                h.editor.update(cx, |v, cx| {
                    v.set_embedded_image_blobs(
                        [("blob-50".to_string(), Poll::Ready(Some(target_png.clone())))],
                        cx,
                    );
                });
            });
            h.platform.run_until_parked();
            h.hw.request_frame();

            let after_one = h.app.update(|cx| h.editor.read(cx).flow_layout().unwrap());
            assert_eq!(
                after_one.stats.laid_out, 1,
                "{case_name}: single image arrival must relayout 1/403 blocks"
            );
            assert_eq!(
                after_one.stats.reused, 402,
                "{case_name}: remaining 402 blocks must be reused"
            );
            assert!(
                after_one.block("img-50").unwrap().body.is_resizable_image(),
                "{case_name}: arrived image must render decoded bitmap"
            );
            if same_height {
                assert_eq!(
                    after_one.block("p-51").unwrap().y,
                    before.block("p-51").unwrap().y,
                    "{case_name}: same-height arrival must preserve downstream Y coordinates"
                );
            } else {
                assert_ne!(
                    after_one.block("img-50").unwrap().body.height,
                    before.block("img-50").unwrap().body.height,
                    "{case_name}: expected image height to change"
                );
            }

            // Duplicate blob arrival must trigger 0 layout work and keep exact Rc.
            h.app.update(|cx| {
                h.editor.update(cx, |v, cx| {
                    v.set_embedded_image_blobs(
                        [("blob-50".to_string(), Poll::Ready(Some(target_png.clone())))],
                        cx,
                    );
                });
            });
            h.platform.run_until_parked();
            h.hw.request_frame();
            let after_dup = h.app.update(|cx| h.editor.read(cx).flow_layout().unwrap());
            assert!(
                std::rc::Rc::ptr_eq(&after_one, &after_dup),
                "{case_name}: duplicate blob must not trigger a relayout pass"
            );

            // Verify 0.0 px Y-coordinate parity against a fresh cold full layout.
            let full_h =
                EmbeddedTestHarness::new(390, 844, 0.0, 0.0, 390.0, 844.0, PlaygroundMode::Page);
            let full_doc = build_403_block_image_doc(same_height);
            full_h.app.update(|cx| {
                full_h.editor.update(cx, |v, cx| {
                    v.set_document(full_doc, cx);
                    v.set_embedded_image_blobs(
                        (0..201).map(|i| {
                            let val = if i == 50 {
                                Poll::Ready(Some(target_png.clone()))
                            } else {
                                Poll::Pending
                            };
                            (format!("blob-{i}"), val)
                        }),
                        cx,
                    );
                });
            });
            full_h.platform.run_until_parked();
            full_h.hw.request_frame();
            let full_layout = full_h
                .app
                .update(|cx| full_h.editor.read(cx).flow_layout().unwrap());
            assert_eq!(after_one.blocks.len(), full_layout.blocks.len());
            assert_eq!(
                after_one.height, full_layout.height,
                "{case_name}: total document height must match full relayout with 0 px error"
            );
            for (inc, full) in after_one.blocks.iter().zip(full_layout.blocks.iter()) {
                assert_eq!(inc.block_id, full.block_id);
                assert_eq!(
                    inc.y, full.y,
                    "{case_name}: block `{}` y mismatch ({} vs {})",
                    inc.block_id, inc.y, full.y
                );
                assert_eq!(inc.body.height, full.body.height);
            }
        }
    }

    #[test]
    fn embedded_image_blob_shared_source_replace_and_remove_revert_to_placeholder() {
        use std::task::Poll;

        let build_shared_doc = || {
            let mut state = crate::DocState::new("img-shared", 8).expect("doc state");
            state
                .workspace
                .create_page(crate::HOME_PAGE_ID, "Shared Source", 1)
                .unwrap();
            let page = state
                .workspace
                .ensure_page(crate::HOME_PAGE_ID)
                .expect("home page");
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Shared Source".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "img-a",
                BlockSpec::Image {
                    source_id: "blob-shared".into(),
                    caption: String::new(),
                    width: 0.0,
                    height: 0.0,
                    xywh: None,
                },
                Some("note"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "p-mid",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Between shared images".into(),
                },
                Some("note"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "img-b",
                BlockSpec::Image {
                    source_id: "blob-shared".into(),
                    caption: String::new(),
                    width: 0.0,
                    height: 0.0,
                    xywh: None,
                },
                Some("note"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "p-tail",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Tail paragraph".into(),
                },
                Some("note"),
                None,
                1,
            )
            .unwrap();
            state
        };

        let h = EmbeddedTestHarness::new(800, 700, 0.0, 0.0, 800.0, 700.0, PlaygroundMode::Page);
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.set_document(build_shared_doc(), cx);
                v.set_embedded_image_blobs([("blob-shared".to_string(), Poll::Pending)], cx);
            });
        });
        h.hw.request_frame();

        // 1. Arrive blob-shared: both img-a and img-b refresh (2/5 blocks laid out).
        let png_small = encode_test_png(200, 100, [30, 140, 200, 255]);
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.set_embedded_image_blobs(
                    [("blob-shared".to_string(), Poll::Ready(Some(png_small)))],
                    cx,
                );
            });
        });
        h.platform.run_until_parked();
        h.hw.request_frame();
        let after_first = h.app.update(|cx| h.editor.read(cx).flow_layout().unwrap());
        assert_eq!(after_first.stats.laid_out, 2);
        assert_eq!(after_first.stats.reused, 3);
        assert_eq!(after_first.block("img-a").unwrap().body.height, 100.0);
        assert_eq!(after_first.block("img-b").unwrap().body.height, 100.0);

        // 2. Replace blob-shared with taller PNG: both refresh and downstream Y shifts accurately.
        let png_tall = encode_test_png(240, 320, [200, 60, 40, 255]);
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.set_embedded_image_blobs(
                    [(
                        "blob-shared".to_string(),
                        Poll::Ready(Some(png_tall.clone())),
                    )],
                    cx,
                );
            });
        });
        h.platform.run_until_parked();
        h.hw.request_frame();
        let after_replace = h.app.update(|cx| h.editor.read(cx).flow_layout().unwrap());
        assert_eq!(after_replace.stats.laid_out, 2);
        assert_eq!(after_replace.block("img-a").unwrap().body.height, 320.0);
        assert_eq!(after_replace.block("img-b").unwrap().body.height, 320.0);
        assert_eq!(
            after_replace.block("p-mid").unwrap().y,
            after_first.block("p-mid").unwrap().y + 220.0
        );
        assert_eq!(
            after_replace.block("p-tail").unwrap().y,
            after_first.block("p-tail").unwrap().y + 440.0
        );

        // 3. Delete via Poll::Pending -> reverts to Loading placeholder (270px) and clears blob bytes.
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.set_embedded_image_blobs([("blob-shared".to_string(), Poll::Pending)], cx);
            });
        });
        h.hw.request_frame();
        let after_pending = h.app.update(|cx| {
            let v = h.editor.read(cx);
            assert!(v.state.blobs.get("blob-shared").is_none());
            v.flow_layout().unwrap()
        });
        assert_eq!(after_pending.stats.laid_out, 2);
        assert!(
            !after_pending
                .block("img-a")
                .unwrap()
                .body
                .is_resizable_image()
        );
        assert!(
            !after_pending
                .block("img-b")
                .unwrap()
                .body
                .is_resizable_image()
        );
        assert_eq!(after_pending.block("img-a").unwrap().body.height, 270.0);

        // 4. Delete via Poll::Ready(None) -> reverts to 78px Unavailable card.
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.set_embedded_image_blobs([("blob-shared".to_string(), Poll::Ready(None))], cx);
            });
        });
        h.hw.request_frame();
        let after_unavailable = h.app.update(|cx| h.editor.read(cx).flow_layout().unwrap());
        assert_eq!(after_unavailable.stats.laid_out, 2);
        assert_eq!(after_unavailable.block("img-a").unwrap().body.height, 78.0);
        assert_eq!(
            after_unavailable.block("img-a").unwrap().body.plain,
            "Image loading failed."
        );

        // 5. Re-delivering png_tall after removal decodes and restores Ready image.
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.set_embedded_image_blobs(
                    [("blob-shared".to_string(), Poll::Ready(Some(png_tall)))],
                    cx,
                );
            });
        });
        h.platform.run_until_parked();
        h.hw.request_frame();
        let after_restore = h.app.update(|cx| h.editor.read(cx).flow_layout().unwrap());
        assert_eq!(after_restore.stats.laid_out, 2);
        assert!(
            after_restore
                .block("img-a")
                .unwrap()
                .body
                .is_resizable_image()
        );
        assert_eq!(after_restore.block("img-a").unwrap().body.height, 320.0);
    }

    #[test]
    fn embedded_image_blob_refreshes_edgeless_blocks_and_synced_doc_without_full_relayout() {
        use std::task::Poll;

        // A. Edgeless mode: surface image arrival updates only that image block (last_frame_relayouts == 1).
        let eh =
            EmbeddedTestHarness::new(800, 600, 0.0, 0.0, 800.0, 600.0, PlaygroundMode::Edgeless);
        let mut ed_doc = crate::DocState::new("ed-img", 9).expect("doc state");
        ed_doc
            .workspace
            .create_page(crate::HOME_PAGE_ID, "Board", 1)
            .unwrap();
        {
            let page = ed_doc
                .workspace
                .ensure_page(crate::HOME_PAGE_ID)
                .expect("home page");
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Board".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note-1",
                BlockSpec::Note {
                    xywh: Some("[0,0,360,200]".into()),
                },
                Some("root"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note-p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Unchanged note text".into(),
                },
                Some("note-1"),
                None,
                1,
            )
            .unwrap();
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 1)
                .unwrap();
            page.add_block(
                "surf-img-1",
                BlockSpec::Image {
                    source_id: "ed-blob-1".into(),
                    caption: String::new(),
                    width: 240.0,
                    height: 160.0,
                    xywh: Some("[400,20,240,160]".into()),
                },
                Some("surf"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "surf-img-2",
                BlockSpec::Image {
                    source_id: "ed-blob-2".into(),
                    caption: String::new(),
                    width: 240.0,
                    height: 160.0,
                    xywh: Some("[400,220,240,160]".into()),
                },
                Some("surf"),
                None,
                1,
            )
            .unwrap();
        }
        eh.app.update(|cx| {
            eh.editor.update(cx, |v, cx| {
                v.set_document(ed_doc, cx);
                v.set_embedded_image_blobs(
                    [
                        ("ed-blob-1".to_string(), Poll::Pending),
                        ("ed-blob-2".to_string(), Poll::Pending),
                    ],
                    cx,
                );
            });
        });
        eh.hw.request_frame();

        let png = encode_test_png(240, 160, [40, 180, 90, 255]);
        eh.app.update(|cx| {
            eh.editor.update(cx, |v, cx| {
                v.set_embedded_image_blobs([("ed-blob-1".to_string(), Poll::Ready(Some(png)))], cx);
            });
        });
        eh.platform.run_until_parked();
        eh.hw.request_frame();
        eh.app.update(|cx| {
            let v = eh.editor.read(cx);
            assert_eq!(
                v.edgeless.last_frame_relayouts, 1,
                "only surf-img-1 should relayout on ed-blob-1 arrival"
            );
            let s1 = v
                .edgeless
                .cached_surface_block_layout("surf-img-1")
                .expect("surf-img-1 layout");
            assert!(s1.blocks[0].body.is_resizable_image());
            let s2 = v
                .edgeless
                .cached_surface_block_layout("surf-img-2")
                .expect("surf-img-2 layout");
            assert!(!s2.blocks[0].body.is_resizable_image());
        });

        // B. Page EmbedSyncedDoc referencing a child page with an image refreshes ONLY the embed block.
        let ph = EmbeddedTestHarness::new(800, 600, 0.0, 0.0, 800.0, 600.0, PlaygroundMode::Page);
        let mut sync_doc = crate::DocState::new("synced-img", 10).expect("doc state");
        sync_doc
            .workspace
            .create_page("child-doc", "Child", 1)
            .unwrap();
        if let Some(child) = sync_doc.workspace.page_mut("child-doc") {
            child
                .add_block(
                    "c-root",
                    BlockSpec::Page {
                        title: "Child".into(),
                    },
                    None,
                    None,
                    1,
                )
                .unwrap();
            child
                .add_block(
                    "c-note",
                    BlockSpec::Note { xywh: None },
                    Some("c-root"),
                    None,
                    1,
                )
                .unwrap();
            child
                .add_block(
                    "c-img",
                    BlockSpec::Image {
                        source_id: "synced-blob".into(),
                        caption: String::new(),
                        width: 0.0,
                        height: 0.0,
                        xywh: None,
                    },
                    Some("c-note"),
                    None,
                    1,
                )
                .unwrap();
        }
        sync_doc
            .workspace
            .create_page(crate::HOME_PAGE_ID, "Host", 1)
            .unwrap();
        if let Some(home) = sync_doc.workspace.ensure_page(crate::HOME_PAGE_ID).ok() {
            home.add_block(
                "h-root",
                BlockSpec::Page {
                    title: "Host".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            home.add_block(
                "h-note",
                BlockSpec::Note { xywh: None },
                Some("h-root"),
                None,
                1,
            )
            .unwrap();
            home.add_block(
                "h-p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Sibling paragraph".into(),
                },
                Some("h-note"),
                None,
                1,
            )
            .unwrap();
            home.add_block(
                "h-synced",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "child-doc".into(),
                    caption: String::new(),
                },
                Some("h-note"),
                None,
                1,
            )
            .unwrap();
        }
        ph.app.update(|cx| {
            ph.editor.update(cx, |v, cx| {
                v.set_document(sync_doc, cx);
                v.set_embedded_image_blobs([("synced-blob".to_string(), Poll::Pending)], cx);
            });
        });
        ph.hw.request_frame();
        let before_sync = ph
            .app
            .update(|cx| ph.editor.read(cx).flow_layout().unwrap());
        let before_h = before_sync.block("h-synced").unwrap().body.height;

        let tall_png = encode_test_png(300, 400, [80, 90, 210, 255]);
        ph.app.update(|cx| {
            ph.editor.update(cx, |v, cx| {
                v.set_embedded_image_blobs(
                    [("synced-blob".to_string(), Poll::Ready(Some(tall_png)))],
                    cx,
                );
            });
        });
        ph.platform.run_until_parked();
        ph.hw.request_frame();
        let after_sync = ph
            .app
            .update(|cx| ph.editor.read(cx).flow_layout().unwrap());
        assert_eq!(after_sync.stats.laid_out, 1);
        assert_eq!(after_sync.stats.reused, 2);
        assert!(after_sync.block("h-synced").unwrap().body.height > before_h);
    }

    #[test]
    fn edgeless_multi_page_image_delivery_keeps_dirty_tracking_empty_and_matches_page_cold_layout()
    {
        use std::task::Poll;

        let build_multi_page_doc = || {
            let mut state = crate::DocState::new("edgeless-5p", 11).expect("doc state");
            for p in 0..5 {
                let page_id = format!("page-{p}");
                state
                    .workspace
                    .create_page(&page_id, &format!("Page {p}"), 1)
                    .unwrap();
                let page = state.workspace.ensure_page(&page_id).expect("page");
                let root_id = format!("root-{p}");
                let note_id = format!("note-{p}");
                page.add_block(
                    &root_id,
                    BlockSpec::Page {
                        title: format!("Board {p}"),
                    },
                    None,
                    None,
                    1,
                )
                .unwrap();
                page.add_block(
                    &note_id,
                    BlockSpec::Note {
                        xywh: Some("[0,0,400,600]".into()),
                    },
                    Some(&root_id),
                    None,
                    1,
                )
                .unwrap();
                page.add_block(
                    &format!("p{p}-head"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Page {p} header"),
                    },
                    Some(&note_id),
                    None,
                    1,
                )
                .unwrap();
                for i in 0..40 {
                    page.add_block(
                        &format!("p{p}-img-{i}"),
                        BlockSpec::Image {
                            source_id: format!("p{p}-blob-{i}"),
                            caption: String::new(),
                            width: 0.0,
                            height: 0.0,
                            xywh: None,
                        },
                        Some(&note_id),
                        None,
                        1,
                    )
                    .unwrap();
                }
                for m in 0..5 {
                    page.add_block(
                        &format!("p{p}-miss-{m}"),
                        BlockSpec::Image {
                            source_id: format!("p{p}-miss-blob-{m}"),
                            caption: String::new(),
                            width: 0.0,
                            height: 0.0,
                            xywh: None,
                        },
                        Some(&note_id),
                        None,
                        1,
                    )
                    .unwrap();
                }
                page.add_block(
                    &format!("p{p}-tail"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Page {p} tail"),
                    },
                    Some(&note_id),
                    None,
                    1,
                )
                .unwrap();
            }
            state
        };

        let eh =
            EmbeddedTestHarness::new(420, 800, 0.0, 0.0, 420.0, 800.0, PlaygroundMode::Edgeless);
        eh.app.update(|cx| {
            eh.editor.update(cx, |v, cx| {
                v.set_document(build_multi_page_doc(), cx);
            });
        });

        for p in 0..5 {
            let page_id = format!("page-{p}");
            let ready_blobs: Vec<_> = (0..40)
                .map(|i| {
                    let h = 120 + ((p * 40 + i) % 5) as u32 * 25;
                    let png = encode_test_png(220, h, [(p * 41) as u8, (i * 6) as u8, 180, 255]);
                    (format!("p{p}-blob-{i}"), Poll::Ready(Some(png)))
                })
                .collect();
            let missing_blobs: Vec<_> = (0..5)
                .map(|m| (format!("p{p}-miss-blob-{m}"), Poll::Ready(None)))
                .collect();
            eh.app.update(|cx| {
                eh.editor.update(cx, |v, cx| {
                    v.switch_active_page(&page_id, None, false, cx);
                    v.set_embedded_image_blobs(ready_blobs.into_iter().chain(missing_blobs), cx);
                });
            });
            eh.hw.request_frame();
            eh.app.update(|cx| {
                let v = eh.editor.read(cx);
                assert!(
                    v.layout.is_none(),
                    "Edgeless mode should not retain Page layout"
                );
                assert_eq!(
                    v.images.dirty_sources_len_for_test(),
                    None,
                    "Edgeless page {p} must keep dirty_sources unarmed (0 retained IDs)"
                );
            });
        }

        // Switch back to Page mode on page-4 and verify 0 px Y parity against a cold Page layout.
        eh.app.update(|cx| {
            eh.editor.update(cx, |v, cx| {
                v.set_mode_immediate(PlaygroundMode::Page, cx);
            });
        });
        eh.hw.request_frame();
        let switched_layout = eh.app.update(|cx| {
            let v = eh.editor.read(cx);
            assert_eq!(
                v.images.dirty_sources_len_for_test(),
                Some(0),
                "Page layout arms empty dirty tracking once built"
            );
            v.flow_layout().unwrap()
        });

        let cold_h =
            EmbeddedTestHarness::new(420, 800, 0.0, 0.0, 420.0, 800.0, PlaygroundMode::Page);
        let p4_ready: Vec<_> = (0..40)
            .map(|i| {
                let h = 120 + ((4 * 40 + i) % 5) as u32 * 25;
                let png = encode_test_png(220, h, [(4 * 41) as u8, (i * 6) as u8, 180, 255]);
                (format!("p4-blob-{i}"), Poll::Ready(Some(png)))
            })
            .collect();
        let p4_missing: Vec<_> = (0..5)
            .map(|m| (format!("p4-miss-blob-{m}"), Poll::Ready(None)))
            .collect();
        cold_h.app.update(|cx| {
            cold_h.editor.update(cx, |v, cx| {
                v.set_document(build_multi_page_doc(), cx);
                v.switch_active_page("page-4", None, false, cx);
                v.set_embedded_image_blobs(p4_ready.into_iter().chain(p4_missing), cx);
            });
        });
        cold_h.hw.request_frame();
        let cold_layout = cold_h
            .app
            .update(|cx| cold_h.editor.read(cx).flow_layout().unwrap());

        assert_eq!(switched_layout.blocks.len(), cold_layout.blocks.len());
        assert_eq!(switched_layout.height, cold_layout.height);
        for (inc, full) in switched_layout.blocks.iter().zip(cold_layout.blocks.iter()) {
            assert_eq!(inc.block_id, full.block_id);
            assert_eq!(inc.y, full.y);
            assert_eq!(inc.body.height, full.body.height);
        }
    }

    #[test]
    fn image_store_clear_with_cached_layout_falls_back_to_full_relayout() {
        use std::task::Poll;

        let mut doc = crate::DocState::new("img-clear", 12).expect("doc state");
        doc.workspace
            .create_page(crate::HOME_PAGE_ID, "Clear Fallback", 1)
            .unwrap();
        let page = doc
            .workspace
            .ensure_page(crate::HOME_PAGE_ID)
            .expect("home page");
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Clear Fallback".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "p-top",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Before cleared image".into(),
            },
            Some("note"),
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "img-0",
            BlockSpec::Image {
                source_id: "clear-blob-0".into(),
                caption: String::new(),
                width: 0.0,
                height: 0.0,
                xywh: None,
            },
            Some("note"),
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "p-bottom",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "After cleared image".into(),
            },
            Some("note"),
            None,
            1,
        )
        .unwrap();

        let h = EmbeddedTestHarness::new(800, 600, 0.0, 0.0, 800.0, 600.0, PlaygroundMode::Page);
        let png = encode_test_png(240, 180, [60, 130, 210, 255]);
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.set_document(doc, cx);
                v.set_embedded_image_blobs(
                    [("clear-blob-0".to_string(), Poll::Ready(Some(png)))],
                    cx,
                );
            });
        });
        h.platform.run_until_parked();
        h.hw.request_frame();
        let before = h.app.update(|cx| {
            let v = h.editor.read(cx);
            assert_eq!(v.images.dirty_sources_len_for_test(), Some(0));
            v.flow_layout().unwrap()
        });
        assert!(before.block("img-0").unwrap().body.is_resizable_image());
        assert_eq!(before.block("img-0").unwrap().body.height, 180.0);

        // Clearing ImageStore directly while preserving `self.layout` disarms incremental tracking,
        // so `ensure_layout` falls back to `dirty = None` (full per-block fingerprint check rather
        // than `dirty = Some(empty)` reusing the stale image body).
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.images.clear();
                assert!(v.layout.is_some());
                assert_eq!(v.images.dirty_sources_len_for_test(), None);
                cx.notify();
            });
        });
        h.hw.request_frame();

        let after_clear = h.app.update(|cx| {
            let v = h.editor.read(cx);
            assert_eq!(v.images.dirty_sources_len_for_test(), Some(0));
            v.flow_layout().unwrap()
        });
        assert_eq!(after_clear.stats.laid_out, 1);
        assert_eq!(after_clear.stats.reused, after_clear.blocks.len() - 1);
        assert!(
            !after_clear
                .block("img-0")
                .unwrap()
                .body
                .is_resizable_image()
        );
        assert_eq!(after_clear.block("img-0").unwrap().body.height, 270.0);
        assert_eq!(
            after_clear.block("p-bottom").unwrap().y,
            before.block("p-bottom").unwrap().y + (270.0 - 180.0)
        );
    }

    #[test]
    fn same_page_edgeless_mode_switch_discards_dirty_tracking_across_source_id_replacements() {
        use std::task::Poll;

        let build_doc = |round: usize| {
            let mut state = crate::DocState::new("same-page-mode", 13).expect("doc state");
            state
                .workspace
                .create_page(crate::HOME_PAGE_ID, "Same Page Mode Switch", 1)
                .unwrap();
            let page = state
                .workspace
                .ensure_page(crate::HOME_PAGE_ID)
                .expect("home page");
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Same Page Mode Switch".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note {
                    xywh: Some("[0,0,420,800]".into()),
                },
                Some("root"),
                None,
                1,
            )
            .unwrap();
            for i in 0..40 {
                page.add_block(
                    &format!("p-{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Paragraph {i} around image."),
                    },
                    Some("note"),
                    None,
                    1,
                )
                .unwrap();
                page.add_block(
                    &format!("img-{i}"),
                    BlockSpec::Image {
                        source_id: format!("r{round}-blob-{i}"),
                        caption: String::new(),
                        width: 0.0,
                        height: 0.0,
                        xywh: None,
                    },
                    Some("note"),
                    None,
                    1,
                )
                .unwrap();
            }
            state
        };

        let round_blobs = |round: usize| -> Vec<(String, Poll<Option<Vec<u8>>>)> {
            (0..40)
                .map(|i| {
                    let key = format!("r{round}-blob-{i}");
                    if i % 8 == round % 8 {
                        (key, Poll::Ready(None))
                    } else {
                        let h = 110 + ((round * 13 + i * 7) % 6) as u32 * 30;
                        let png =
                            encode_test_png(220, h, [(round * 37) as u8, (i * 5) as u8, 190, 255]);
                        (key, Poll::Ready(Some(png)))
                    }
                })
                .collect()
        };

        let h = EmbeddedTestHarness::new(420, 844, 0.0, 0.0, 420.0, 844.0, PlaygroundMode::Page);
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.set_document(build_doc(0), cx);
                v.set_embedded_image_blobs(round_blobs(0), cx);
            });
        });
        h.hw.request_frame();
        let initial_rev = h.app.update(|cx| {
            let v = h.editor.read(cx);
            let layout = v.flow_layout().unwrap();
            assert_eq!(layout.blocks.len(), 81);
            assert_eq!(v.images.dirty_sources_len_for_test(), Some(0));
            v.images.rev()
        });

        // Switch the same page into Edgeless mode: tracking must disarm while preserved `layout` stays clean.
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.set_mode_immediate(PlaygroundMode::Edgeless, cx);
            });
        });
        h.hw.request_frame();
        let mut prev_rev = h.app.update(|cx| {
            let v = h.editor.read(cx);
            assert!(v.layout.is_some());
            assert_eq!(v.images.dirty_sources_len_for_test(), None);
            v.images.rev()
        });
        assert_eq!(prev_rev, initial_rev);

        // Replace all 40 image sourceIds for 5 rounds on the same page in Edgeless mode.
        for round in 1..=5 {
            let updates = round_blobs(round);
            h.app.update(|cx| {
                h.editor.update(cx, |v, cx| {
                    if let Some(page) = v.state.workspace.page_mut(crate::HOME_PAGE_ID) {
                        for i in 0..40 {
                            page.set_block_prop(
                                &format!("img-{i}"),
                                "prop:sourceId",
                                y_octo::SessionValue::Any(y_octo::Any::String(format!(
                                    "r{round}-blob-{i}"
                                ))),
                                100 + (round * 40 + i) as u64,
                            )
                            .unwrap();
                        }
                    }
                    v.refresh_document();
                    v.set_embedded_image_blobs(updates, cx);
                });
            });
            h.hw.request_frame();
            prev_rev = h.app.update(|cx| {
                let v = h.editor.read(cx);
                assert_eq!(
                    v.images.dirty_sources_len_for_test(),
                    None,
                    "Edgeless round {round} must not accumulate dirty_sources"
                );
                assert!(
                    v.images.rev() > prev_rev,
                    "Edgeless round {round} must keep advancing images.rev()"
                );
                v.images.rev()
            });
        }

        // Switch back to Page mode and check all 81 blocks match a fresh cold layout with 0 px error.
        h.app.update(|cx| {
            h.editor.update(cx, |v, cx| {
                v.set_mode_immediate(PlaygroundMode::Page, cx);
            });
        });
        h.hw.request_frame();
        let switched_layout = h.app.update(|cx| {
            let v = h.editor.read(cx);
            assert_eq!(v.images.dirty_sources_len_for_test(), Some(0));
            v.flow_layout().unwrap()
        });

        let cold_h =
            EmbeddedTestHarness::new(420, 844, 0.0, 0.0, 420.0, 844.0, PlaygroundMode::Page);
        cold_h.app.update(|cx| {
            cold_h.editor.update(cx, |v, cx| {
                v.set_document(build_doc(5), cx);
                v.set_embedded_image_blobs(round_blobs(5), cx);
            });
        });
        cold_h.hw.request_frame();
        let cold_layout = cold_h
            .app
            .update(|cx| cold_h.editor.read(cx).flow_layout().unwrap());

        assert_eq!(switched_layout.blocks.len(), 81);
        assert_eq!(switched_layout.blocks.len(), cold_layout.blocks.len());
        assert_eq!(switched_layout.height, cold_layout.height);
        for (inc, full) in switched_layout.blocks.iter().zip(cold_layout.blocks.iter()) {
            assert_eq!(inc.block_id, full.block_id);
            assert_eq!(inc.x, full.x);
            assert_eq!(inc.y, full.y);
            assert_eq!(inc.body.width, full.body.width);
            assert_eq!(inc.body.height, full.body.height);
        }
    }

    #[test]
    fn edgeless_inline_touch_keyboard_resize_keeps_the_camera() {
        use blocksuite_playground_doc::schema::{MindmapNodeSpec, SurfaceElementSpec};

        let mut cameras = Vec::new();
        for (item_id, measured) in [
            ("showcase-edgeless-note", true),
            ("collect", true),
            ("ime-mindmap-root", true),
            ("collect", false),
        ] {
            let h = EmbeddedTestHarness::new(
                360,
                640,
                0.0,
                64.0,
                360.0,
                560.0,
                PlaygroundMode::Edgeless,
            );
            let update = |f: &mut dyn FnMut(
                &mut PlaygroundView,
                &mut Window,
                &mut Context<PlaygroundView>,
            )| {
                h.app.update(|cx| {
                    h.win
                        .update(cx, |_, window, cx| {
                            h.editor.update(cx, |v, cx| f(v, window, cx))
                        })
                        .unwrap();
                });
                h.hw.request_frame();
            };
            update(&mut |v, window, cx| {
                v.set_form_factor(FormFactor::Phone, window, cx);
                v.set_edgeless_readonly(false, window, cx);
                if item_id == "ime-mindmap-root" {
                    v.edit_page(cx, |page| {
                        page.add_surface_element(
                            "showcase-surface",
                            "ime-mindmap-root",
                            "aY",
                            SurfaceElementSpec::Shape {
                                shape_type: "rect".into(),
                                xywh: "[888,180,148,58]".into(),
                                seed: 42,
                                filled: true,
                                text: Some("Mindmap note".into()),
                            },
                            10,
                        )?;
                        page.add_surface_element(
                            "showcase-surface",
                            "ime-mindmap",
                            "aZ",
                            SurfaceElementSpec::Mindmap {
                                seed: 43,
                                style: 1,
                                layout_type: 0,
                                children: vec![(
                                    "ime-mindmap-root".into(),
                                    MindmapNodeSpec {
                                        index: "a0".into(),
                                        parent: None,
                                        collapsed: false,
                                    },
                                )],
                            },
                            10,
                        )?;
                        Ok(())
                    })
                    .expect("seed mindmap");
                }
                v.set_edgeless_camera(670.0, -150.0, 0.53, cx);
            });
            update(&mut |v, window, cx| {
                if item_id == "ime-mindmap-root" {
                    assert!(
                        v.edgeless
                            .authoring
                            .painted_items
                            .iter()
                            .any(|item| { item.id == item_id && item.in_mindmap })
                    );
                }
                assert!(
                    v.edgeless_begin_inline_edit(item_id, window, cx),
                    "{item_id}"
                );
            });
            let camera = || h.app.update(|cx| h.editor.read(cx).edgeless_camera());
            let initial = camera();
            assert_eq!(initial.zoom, 0.53, "{item_id} before keyboard");
            assert!(
                h.app
                    .update(|cx| h.editor.read(cx).wants_software_keyboard())
            );

            let set_keyboard = |height, pane_height| {
                h.app.update(|cx| {
                    h.win
                        .update(cx, |host, window, cx| {
                            host.pane_h = pane_height;
                            h.editor.update(cx, |v, cx| {
                                v.sync_host_keyboard(height, 360.0, window, cx);
                                if measured {
                                    v.set_embedded_rect(0.0, 64.0, 360.0, pane_height);
                                } else {
                                    v.set_embedded_bounds(360.0, pane_height);
                                }
                                v.refresh_embedded_ime_overlap(window, cx);
                                cx.notify();
                            });
                            cx.notify();
                        })
                        .unwrap();
                });
                h.hw.request_frame();
                if !measured {
                    h.hw.request_frame();
                }
            };
            set_keyboard(280.0, 296.0);
            let opened = camera();

            update(&mut |v, window, cx| v.edgeless_commit_inline_edit(window, cx));
            assert!(
                !h.app
                    .update(|cx| h.editor.read(cx).wants_software_keyboard())
            );
            set_keyboard(0.0, 560.0);
            let closed = camera();
            cameras.push((item_id, measured, initial, opened, closed));

            update(&mut |v, _, cx| {
                if measured {
                    v.set_embedded_rect(0.0, 64.0, 320.0, 560.0);
                } else {
                    v.set_embedded_bounds(320.0, 560.0);
                }
                assert!(!v.edgeless.camera_initialized, "width change must fit");
                cx.notify();
            });
        }

        assert!(
            cameras
                .iter()
                .all(|&(_, _, initial, opened, closed)| { initial == opened && initial == closed }),
            "expected the same camera before, during, and after the keyboard: {cameras:?}"
        );
    }

    #[test]
    fn edgeless_inline_touch_caret_avoids_visible_bars_without_refitting() {
        for (item_id, body_id, is_note, screen_x, blocked) in [
            (
                "showcase-edgeless-note",
                "showcase-edgeless-note-h",
                true,
                100.0,
                true,
            ),
            (
                "showcase-edgeless-text",
                "showcase-edgeless-text-p",
                false,
                100.0,
                true,
            ),
            (
                "showcase-edgeless-note",
                "showcase-edgeless-note-h",
                true,
                240.0,
                false,
            ),
        ] {
            let h = EmbeddedTestHarness::new(
                360,
                640,
                0.0,
                64.0,
                360.0,
                560.0,
                PlaygroundMode::Edgeless,
            );
            let update = |f: &mut dyn FnMut(
                &mut PlaygroundView,
                &mut Window,
                &mut Context<PlaygroundView>,
            )| {
                h.app.update(|cx| {
                    h.win
                        .update(cx, |_, window, cx| {
                            h.editor.update(cx, |v, cx| f(v, window, cx))
                        })
                        .unwrap();
                });
                h.hw.request_frame();
            };
            update(&mut |v, window, cx| {
                v.set_form_factor(FormFactor::Phone, window, cx);
                v.set_edgeless_readonly(false, window, cx);
            });

            let zoom = 0.53;
            let target = point(px(screen_x), px(235.0));
            update(&mut |v, _, cx| {
                let item = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.id == item_id)
                    .unwrap();
                let layout = v.edgeless.cached_block_layout(item_id, is_note).unwrap();
                let caret = layout
                    .block(body_id)
                    .unwrap()
                    .caret_rect(DocPoint::new(body_id, 2).caret)
                    .unwrap();
                let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
                let (x, y) = item.rect.center();
                let (world_x, world_y) = rotate_point_around(
                    item.rect.x + (pad + caret.x) * item.scale,
                    item.rect.y + (pad + caret.y + caret.h / 2.0) * item.scale,
                    x,
                    y,
                    item.rotate_deg,
                );
                v.set_edgeless_camera(world_x - screen_x / zoom, world_y - 171.0 / zoom, zoom, cx);
            });

            let tap = |target, id| {
                for phase in [TouchPhase::Started, TouchPhase::Ended] {
                    h.hw.dispatch_input(PlatformInput::Touch(TouchEvent {
                        id: TouchId(id),
                        phase,
                        position: target,
                        predicted_position: None,
                        force: None,
                        timestamp_ms: None,
                    }));
                }
                h.hw.request_frame();
            };
            tap(target, 1);
            tap(target, 2);
            let initial = h.app.update(|cx| {
                let v = h.editor.read(cx);
                assert_eq!(
                    v.edgeless.authoring.editing_spatial_block(),
                    Some((item_id, is_note))
                );
                assert!(v.wants_software_keyboard());
                assert_eq!(v.visual_focus().unwrap().block_id, body_id);
                v.edgeless_camera()
            });

            let set_keyboard = |height, pane_height| {
                h.app.update(|cx| {
                    h.win
                        .update(cx, |host, window, cx| {
                            host.pane_h = pane_height;
                            h.editor.update(cx, |v, cx| {
                                v.sync_host_keyboard(height, 360.0, window, cx);
                                v.set_embedded_rect(0.0, 64.0, 360.0, pane_height);
                                v.refresh_embedded_ime_overlap(window, cx);
                                cx.notify();
                            });
                            cx.notify();
                        })
                        .unwrap();
                });
                h.hw.request_frame();
            };
            set_keyboard(280.0, 296.0);
            let (camera, caret) = h.app.update(|cx| {
                h.win
                    .update(cx, |_, window, cx| {
                        let v = h.editor.read(cx);
                        let focus = v.visual_focus().unwrap();
                        let target = v.active_overlay_target_with_bounds().unwrap();
                        let local = target
                            .layout
                            .block(body_id)
                            .unwrap()
                            .caret_rect(focus.caret)
                            .unwrap();
                        let caret = target.transform.unwrap().rect_to_screen(&local);
                        let frame = window.frame_snapshot();
                        for bar in ["chrome.edgeless_zoom", "chrome.edgeless_toolbar"] {
                            let bounds = frame.elements[bar].bounds;
                            assert!(
                                caret.bottom() <= bounds.y + 0.5
                                    || caret.y >= bounds.y + bounds.height
                                    || caret.right() <= bounds.x
                                    || caret.x >= bounds.x + bounds.width,
                                "{item_id} caret={caret:?} bar={bounds:?}"
                            );
                        }
                        (v.edgeless_camera(), caret)
                    })
                    .unwrap()
            });
            assert_eq!(camera.zoom, initial.zoom, "{item_id}");
            assert_eq!(camera.pan_x, initial.pan_x, "{item_id}");
            assert_eq!(camera.pan_y > initial.pan_y, blocked, "{item_id}");

            set_keyboard(0.0, 560.0);
            h.app.update(|cx| {
                let v = h.editor.read(cx);
                assert!(!v.wants_software_keyboard());
                assert_eq!(v.edgeless_camera(), camera);
            });
            tap(point(px(caret.x + 1.0), px(caret.y + caret.h / 2.0)), 3);
            h.app.update(|cx| {
                let v = h.editor.read(cx);
                assert!(v.wants_software_keyboard());
                assert_eq!(v.visual_focus().unwrap().block_id, body_id);
                assert_eq!(v.edgeless_camera(), camera);
            });

            set_keyboard(280.0, 296.0);
            update(&mut |v, window, cx| v.edgeless_commit_inline_edit(window, cx));
            set_keyboard(0.0, 560.0);
            assert_eq!(
                h.app.update(|cx| h.editor.read(cx).edgeless_camera()),
                camera
            );
        }
    }

    #[test]
    fn set_embedded_rect_updates_probe_without_clearing_or_resetting_on_subpixel_jitter() {
        let h =
            EmbeddedTestHarness::new(420, 844, 0.0, 52.0, 390.0, 692.75, PlaygroundMode::Edgeless);
        h.app.update(|cx| {
            h.editor.update(cx, |v, _| {
                v.set_embedded_rect(0.0, 52.0, 390.0, 692.75);
                for (ox, oy, w, h_px, expect_camera_reset, label) in [
                    (0.0, 52.0, 390.0, 692.75, false, "same fractional size"),
                    (
                        0.0,
                        52.0,
                        390.4,
                        692.9,
                        false,
                        "subpixel jitter with same floor",
                    ),
                    (
                        0.0,
                        120.0,
                        390.0,
                        692.75,
                        false,
                        "origin shift with same size",
                    ),
                    (
                        0.0,
                        120.0,
                        390.0,
                        520.25,
                        true,
                        "floored height change resets camera",
                    ),
                ] {
                    v.edgeless.camera_initialized = true;
                    v.set_embedded_rect(ox, oy, w, h_px);
                    assert_eq!(
                        v.embedded_probe.get(),
                        Some((ox, oy, w, h_px)),
                        "{label}: probe stays populated"
                    );
                    assert_eq!(
                        v.embedded_bounds,
                        Some((w.max(1.0), h_px.max(1.0))),
                        "{label}"
                    );
                    assert_eq!(
                        !v.edgeless.camera_initialized, expect_camera_reset,
                        "{label}: camera reset gate"
                    );
                }
            });
        });
    }

    #[test]
    fn set_page_readonly_discards_page_inline_targets_without_writing_doc() {
        use blocksuite_editor::overlays::block_caption_text;
        use blocksuite_playground_doc::read::BlockContent;

        let h = EmbeddedTestHarness::new(960, 800, 0.0, 0.0, 960.0, 800.0, PlaygroundMode::Page);
        let update_view =
            |f: &mut dyn FnMut(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>)| {
                h.app.update(|cx| {
                    h.win
                        .update(cx, |_, window, cx| {
                            h.editor.update(cx, |v, cx| f(v, window, cx));
                        })
                        .unwrap();
                });
            };

        // Seed a 2x2 table block for the table_cell inline target.
        update_view(&mut |v, _, cx| {
            v.edit_document(cx, |state| {
                let rows = vec![vec!["a".to_owned(), "b".to_owned()]; 2];
                let page = state.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
                page.add_block(
                    "ro-table",
                    BlockSpec::Table { rows },
                    Some("showcase-note"),
                    None,
                    1,
                )
                .unwrap();
            });
        });
        h.hw.request_frame();

        // 1. Table cell inline editor: uncommitted preedit must be discarded without mutating doc.
        update_view(&mut |v, w, cx| {
            v.dispatch_overlay(
                crate::overlays::OverlayEvent::FocusTableCell {
                    block_id: "ro-table".into(),
                    row_id: "row-1".into(),
                    column_id: "col-0".into(),
                    screen_pos: None,
                },
                w,
                cx,
            );
            assert!(v.table_cell.is_some());
            v.replace_and_mark_text_in_range(None, "DRAFT", None, w, cx);
            assert!(
                v.table_cell
                    .as_ref()
                    .unwrap()
                    .input
                    .marked_range()
                    .is_some()
            );

            v.set_page_readonly(true, cx);
            assert!(v.table_cell.is_none());
            let cell_text = match &v
                .page_snapshot()
                .unwrap()
                .block("ro-table")
                .unwrap()
                .content
            {
                BlockContent::Table(t) => t
                    .cells
                    .get(&("row-1".to_string(), "col-0".to_string()))
                    .map(|c| c.text.plain.clone()),
                _ => None,
            };
            assert_eq!(cell_text.as_deref(), Some("a"));
        });

        // 2. Caption inline editor: uncommitted preedit & draft must be cleared without mutating doc.
        update_view(&mut |v, w, cx| {
            v.set_page_readonly(false, cx);
            let before = block_caption_text(
                &v.page_snapshot()
                    .unwrap()
                    .block("showcase-image")
                    .unwrap()
                    .content,
            )
            .map(str::to_string);
            v.focus_caption("showcase-image".into(), None, 1, false, w, cx);
            assert!(v.caption_editor.is_some());
            v.replace_and_mark_text_in_range(None, "DRAFT", None, w, cx);
            assert!(
                v.caption_editor
                    .as_ref()
                    .unwrap()
                    .input
                    .marked_range()
                    .is_some()
            );

            v.set_page_readonly(true, cx);
            assert!(v.caption_editor.is_none());
            assert!(v.flow.caption_draft.is_none());
            let after = block_caption_text(
                &v.page_snapshot()
                    .unwrap()
                    .block("showcase-image")
                    .unwrap()
                    .content,
            )
            .map(str::to_string);
            assert_eq!(after, before);
        });

        // 3. Database inline editor: uncommitted preedit must be discarded without mutating doc.
        update_view(&mut |v, w, cx| {
            v.set_page_readonly(false, cx);
            v.set_database_mobile_readonly(false, cx);
            let before = v
                .page_snapshot()
                .unwrap()
                .block("showcase-db-row-1")
                .map(|b| b.content.clone());
            v.focus_database_first_editable_cell(
                "showcase-database",
                "showcase-db-row-1",
                Some(w),
                cx,
            );
            assert!(v.database_input.is_some());
            v.replace_and_mark_text_in_range(None, "DRAFT", None, w, cx);
            assert!(
                v.database_input
                    .as_ref()
                    .unwrap()
                    .anchored
                    .input
                    .marked_range()
                    .is_some()
            );

            v.set_page_readonly(true, cx);
            assert!(v.database_input.is_none());
            let after = v
                .page_snapshot()
                .unwrap()
                .block("showcase-db-row-1")
                .map(|b| b.content.clone());
            assert_eq!(after, before);
        });

        // 4. Edgeless mode isolation: Page-only read-only gate must not clobber active Edgeless label edit.
        update_view(&mut |v, w, cx| {
            v.set_page_readonly(false, cx);
            v.set_edgeless_readonly(false, w, cx);
            v.set_mode(PlaygroundMode::Edgeless, w, cx);
        });
        h.hw.request_frame();
        update_view(&mut |v, w, cx| {
            assert!(v.edgeless_begin_inline_edit("collect", w, cx));
            assert!(v.edgeless.authoring.label_editor().is_some());
            v.set_page_readonly(true, cx);
            assert!(
                v.edgeless.authoring.label_editor().is_some(),
                "set_page_readonly(true) must not discard an active Edgeless label editor"
            );
        });
    }

    #[test]
    fn readonly_switch_clears_record_title_editing_and_discards_dirty_scalar_draft() {
        use std::collections::BTreeMap;

        use blocksuite_playground_doc::{
            read::BlockContent,
            schema::{DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
        };
        use serde_json::json;

        use crate::database_authoring::DatabaseInlineTarget;

        let h = EmbeddedTestHarness::new(1024, 820, 0.0, 0.0, 1024.0, 820.0, PlaygroundMode::Page);
        let update_view =
            |f: &mut dyn FnMut(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>)| {
                h.app.update(|cx| {
                    h.win
                        .update(cx, |_, window, cx| {
                            h.editor.update(cx, |v, cx| f(v, window, cx));
                        })
                        .unwrap();
                });
            };
        let click_snap = |snap_id: &str| {
            h.hw.request_frame();
            let center = h.app.update(|cx| {
                h.win
                    .update(cx, |_, window, _| {
                        let b = window
                            .frame_snapshot()
                            .elements
                            .get(snap_id)
                            .unwrap_or_else(|| panic!("missing snapshot element {snap_id}"))
                            .bounds;
                        point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
                    })
                    .unwrap()
            });
            h.hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: center,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            h.hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: center,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            h.hw.request_frame();
            h.platform.run_until_parked();
        };

        let click_field = |col_id: &str| {
            h.hw.request_frame();
            let center = h.app.update(|cx| {
                h.win
                    .update(cx, |_, window, cx| {
                        let rect = h
                            .editor
                            .read(cx)
                            .record_value_rect(
                                crate::database_authoring::RecordSlot::Field(col_id),
                                window,
                            )
                            .unwrap_or_else(|| panic!("missing record field rect {col_id}"));
                        point(px(rect.x + rect.w * 0.5), px(rect.y + rect.h * 0.5))
                    })
                    .unwrap()
            });
            h.hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: center,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            h.hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: center,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            h.hw.request_frame();
            h.platform.run_until_parked();
        };

        // Seed a database with a number column `col-budget` and one row `"ro-row-1"`.
        update_view(&mut |v, _, cx| {
            v.set_database_mobile_readonly(false, cx);
            v.edit_document(cx, |state| {
                let page = state.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
                let mut cells = BTreeMap::new();
                cells.insert(
                    "ro-row-1".to_string(),
                    BTreeMap::from([("col-budget".to_string(), DatabaseCellSpec::Number(1200.0))]),
                );
                page.add_block(
                    "ro-db",
                    BlockSpec::Database(DatabaseSpec {
                        title: "Budget DB".into(),
                        columns: vec![
                            DatabaseColumnSpec {
                                id: "col-title".into(),
                                column_type: "title".into(),
                                name: "Title".into(),
                                data: json!({}),
                            },
                            DatabaseColumnSpec {
                                id: "col-budget".into(),
                                column_type: "number".into(),
                                name: "Budget".into(),
                                data: json!({}),
                            },
                        ],
                        views: vec![DatabaseViewSpec {
                            id: "v-table".into(),
                            name: "Table".into(),
                            mode: "table".into(),
                            raw: json!({
                                "columns": [
                                    { "id": "col-title", "width": 200 },
                                    { "id": "col-budget", "width": 120 }
                                ]
                            }),
                        }],
                        cells,
                    }),
                    Some("showcase-note"),
                    None,
                    1,
                )
                .unwrap();
                page.add_block(
                    "ro-row-1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Budget Row".into(),
                    },
                    Some("ro-db"),
                    None,
                    2,
                )
                .unwrap();
            });
            v.open_database_record_sheet("ro-db", "ro-row-1", cx);
        });
        h.hw.request_frame();

        // 1. Dirty ScalarCell draft (`col-budget`) + uncommitted IME preedit must leave the
        //    CRDT state vector and full update bytes unchanged on both read-only entries.
        for use_immediate in [false, true] {
            let label = if use_immediate {
                "set_readonly_immediate"
            } else {
                "set_page_readonly"
            };
            click_field("col-budget");
            update_view(&mut |v, w, cx| {
                assert!(
                    matches!(
                        v.database_input.as_ref().map(|s| &s.target),
                        Some(DatabaseInlineTarget::ScalarCell { column_id, .. })
                            if column_id == "col-budget"
                    ),
                    "{label}: clicking col-budget must open ScalarCell"
                );
                let len = v
                    .database_input
                    .as_ref()
                    .unwrap()
                    .anchored
                    .input
                    .text()
                    .encode_utf16()
                    .count();
                v.replace_text_in_range(Some(0..len), "999", w, cx);
                v.replace_and_mark_text_in_range(None, "5", None, w, cx);
                assert!(
                    v.database_input
                        .as_ref()
                        .unwrap()
                        .anchored
                        .input
                        .marked_range()
                        .is_some(),
                    "{label}: preedit active on dirty scalar draft"
                );
                let before_sv = v.page().unwrap().encode_state_vector_v1().unwrap();
                let before_update = v.page().unwrap().encode_update_v1().unwrap();
                if use_immediate {
                    v.set_readonly_immediate(true, cx);
                } else {
                    v.set_page_readonly(true, cx);
                }
                assert!(v.database_input.is_none(), "{label}: database_input closed");
                assert_eq!(
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    before_sv,
                    "{label}: dirty scalar draft + preedit must not advance state vector"
                );
                assert_eq!(
                    v.page().unwrap().encode_update_v1().unwrap(),
                    before_update,
                    "{label}: dirty scalar draft + preedit must not mutate CRDT bytes"
                );
                if use_immediate {
                    v.set_readonly_immediate(false, cx);
                } else {
                    v.set_page_readonly(false, cx);
                }
            });
            h.hw.request_frame();
        }

        // 2. Record title editing -> lock -> unlock -> click `col-budget` -> type digit must
        //    target `ScalarCell` and write `col-budget`, never mutating the row title.
        for (use_immediate, digit, expected_num) in [(false, "9", 9.0), (true, "7", 7.0)] {
            let label = if use_immediate {
                "set_readonly_immediate"
            } else {
                "set_page_readonly"
            };
            click_snap("overlay.database_record_sheet.title");
            update_view(&mut |v, _, cx| {
                assert!(v.record_title_editing(), "{label}: title_editing active");
                assert!(matches!(
                    v.database_input.as_ref().map(|s| &s.target),
                    Some(DatabaseInlineTarget::RecordTitle { .. })
                ));
                if use_immediate {
                    v.set_readonly_immediate(true, cx);
                } else {
                    v.set_page_readonly(true, cx);
                }
                assert!(
                    v.database_input.is_none(),
                    "{label}: database_input cleared"
                );
                assert!(
                    !v.record_title_editing(),
                    "{label}: sheet.title_editing must be cleared on read-only lock"
                );
                if use_immediate {
                    v.set_readonly_immediate(false, cx);
                } else {
                    v.set_page_readonly(false, cx);
                }
            });
            h.hw.request_frame();

            click_field("col-budget");
            update_view(&mut |v, w, cx| {
                assert!(
                    matches!(
                        v.database_input.as_ref().map(|s| &s.target),
                        Some(DatabaseInlineTarget::ScalarCell { column_id, .. })
                            if column_id == "col-budget"
                    ),
                    "{label}: unlocked click on col-budget must target ScalarCell, not RecordTitle"
                );
                let len = v
                    .database_input
                    .as_ref()
                    .unwrap()
                    .anchored
                    .input
                    .text()
                    .encode_utf16()
                    .count();
                v.replace_text_in_range(Some(0..len), digit, w, cx);
                v.finish_inline_targets(
                    crate::overlays::InlineTargetEnd::CommitPreedit,
                    Some(w),
                    Some(cx),
                );
                let snap = v.page_snapshot().unwrap();
                let title = match &snap.block("ro-row-1").unwrap().content {
                    BlockContent::Paragraph { text, .. } => text.plain.as_str(),
                    other => panic!("{label}: unexpected row block {other:?}"),
                };
                assert_eq!(
                    title, "Budget Row",
                    "{label}: row title must stay unchanged"
                );
                let budget = match &snap.block("ro-db").unwrap().content {
                    BlockContent::Database(db) => db
                        .cells
                        .get(&("ro-row-1".to_string(), "col-budget".to_string()))
                        .and_then(|c| c.as_f64()),
                    other => panic!("{label}: unexpected db block {other:?}"),
                };
                assert_eq!(
                    budget,
                    Some(expected_num),
                    "{label}: col-budget must commit the typed number"
                );
            });
            h.hw.request_frame();
        }
    }

    #[test]
    fn set_page_readonly_discards_body_preedit_and_keeps_selection_when_idle() {
        use ui::EntityInputHandler;

        let h = EmbeddedTestHarness::new(1024, 820, 0.0, 0.0, 1024.0, 820.0, PlaygroundMode::Page);
        let update_view =
            |f: &mut dyn FnMut(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>)| {
                h.app.update(|cx| {
                    h.win
                        .update(cx, |_, window, cx| {
                            h.editor.update(cx, |v, cx| f(v, window, cx));
                        })
                        .unwrap();
                });
            };
        let para_id = "showcase-intro";

        // 1. Active body IME composition: entering read-only via `set_page_readonly(true)` or
        //    `set_readonly_immediate(true)` discards `editor.preedit` with 0 CRDT writes, and a
        //    late `unmark_text` after unlocking must not write the discarded preedit back.
        for use_immediate in [false, true] {
            let label = if use_immediate {
                "set_readonly_immediate"
            } else {
                "set_page_readonly"
            };
            update_view(&mut |v, w, cx| {
                v.editor.selection = Some(DocumentSelection::caret(DocPoint::new(para_id, 0)));
                v.replace_and_mark_text_in_range(None, "nihao", None, w, cx);
                assert!(v.editor.preedit.is_some(), "{label}: preedit active");
                assert!(
                    v.marked_text_range(w, cx).is_some(),
                    "{label}: marked_text_range active"
                );
                let before_sv = v.page().unwrap().encode_state_vector_v1().unwrap();
                let before_update = v.page().unwrap().encode_update_v1().unwrap();
                if use_immediate {
                    v.set_readonly_immediate(true, cx);
                } else {
                    v.set_page_readonly(true, cx);
                }
                assert!(
                    v.editor.preedit.is_none(),
                    "{label}: editor.preedit must be discarded"
                );
                assert!(
                    v.preedit_snapshot_rc().is_none(),
                    "{label}: preedit_snapshot_rc must be None"
                );
                assert!(
                    v.marked_text_range(w, cx).is_none(),
                    "{label}: marked_text_range must be None"
                );
                if use_immediate {
                    assert!(
                        v.editor.selection.is_none(),
                        "set_readonly_immediate(true) must clear restored collapsed caret"
                    );
                }
                assert_eq!(
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    before_sv,
                    "{label}: discarding body preedit must not advance state vector"
                );
                assert_eq!(
                    v.page().unwrap().encode_update_v1().unwrap(),
                    before_update,
                    "{label}: discarding body preedit must not mutate CRDT bytes"
                );
                if use_immediate {
                    v.set_readonly_immediate(false, cx);
                } else {
                    v.set_page_readonly(false, cx);
                }
                // Late `unmark_text` after unlocking must be a no-op with 0 CRDT writes.
                v.unmark_text(w, cx);
                assert_eq!(
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    before_sv,
                    "{label}: late unmark_text after unlock must not advance state vector"
                );
                assert_eq!(
                    v.page().unwrap().encode_update_v1().unwrap(),
                    before_update,
                    "{label}: late unmark_text after unlock must not mutate CRDT bytes"
                );
            });
        }

        // 2. Non-composing state: `set_page_readonly(true -> false)` preserves selection.
        update_view(&mut |v, _w, cx| {
            let saved = Some(DocumentSelection::caret(DocPoint::new(para_id, 0)));
            v.editor.selection = saved.clone();
            assert!(v.editor.preedit.is_none());
            v.set_page_readonly(true, cx);
            v.set_page_readonly(false, cx);
            assert_eq!(
                v.editor.selection, saved,
                "idle set_page_readonly(true -> false) must preserve selection"
            );
        });
    }

    #[test]
    fn set_readonly_immediate_discards_edgeless_label_active_note_table_and_body_preedit() {
        use ui::EntityInputHandler;

        let h =
            EmbeddedTestHarness::new(1024, 820, 0.0, 0.0, 1024.0, 820.0, PlaygroundMode::Edgeless);
        let update_view =
            |f: &mut dyn FnMut(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>)| {
                h.app.update(|cx| {
                    h.win
                        .update(cx, |_, window, cx| {
                            h.editor.update(cx, |v, cx| f(v, window, cx));
                        })
                        .unwrap();
                });
            };

        // Seed a 2x2 table block inside `showcase-note` for the Active Note `table_cell` case.
        update_view(&mut |v, _w, cx| {
            v.edit_document(cx, |state| {
                let rows = vec![vec!["a".to_owned(), "b".to_owned()]; 2];
                let page = state.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
                page.add_block(
                    "ro-table",
                    BlockSpec::Table { rows },
                    Some("showcase-note"),
                    None,
                    1,
                )
                .unwrap();
            });
        });
        h.hw.request_frame();
        let (table_id, row_id, col_id) = (
            "ro-table".to_owned(),
            "row-1".to_owned(),
            "col-0".to_owned(),
        );

        for preset_page_readonly in [false, true] {
            let tag = format!("preset_page_ro={preset_page_readonly}");

            // A. Edgeless Shape label (`collect`) IME preedit must be discarded with 0 CRDT writes.
            update_view(&mut |v, w, cx| {
                v.set_readonly_immediate(false, cx);
                if preset_page_readonly {
                    v.set_page_readonly(true, cx);
                }
                assert!(v.edgeless_begin_inline_edit("collect", w, cx));
                v.replace_and_mark_text_in_range(None, "label-ime", None, w, cx);
                assert!(
                    v.edgeless
                        .authoring
                        .label_editor()
                        .and_then(|e| e.input.marked_range())
                        .is_some(),
                    "{tag}: label preedit active"
                );
                let before_sv = v.page().unwrap().encode_state_vector_v1().unwrap();
                let before_update = v.page().unwrap().encode_update_v1().unwrap();
                v.set_readonly_immediate(true, cx);
                assert!(
                    v.edgeless.authoring.inline_edit.is_none(),
                    "{tag}: label inline_edit must be cleared"
                );
                assert_eq!(
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    before_sv,
                    "{tag}: label preedit must not advance state vector"
                );
                assert_eq!(
                    v.page().unwrap().encode_update_v1().unwrap(),
                    before_update,
                    "{tag}: label preedit must not mutate CRDT bytes"
                );
                v.set_readonly_immediate(false, cx);
                v.unmark_text(w, cx);
                assert_eq!(
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    before_sv,
                    "{tag}: late unmark_text after label discard must not advance state vector"
                );
                assert_eq!(
                    v.page().unwrap().encode_update_v1().unwrap(),
                    before_update,
                    "{tag}: late unmark_text after label discard must not mutate CRDT bytes"
                );
            });

            // B. Edgeless Active Note `table_cell` IME preedit must be discarded with 0 CRDT writes.
            update_view(&mut |v, w, cx| {
                v.set_readonly_immediate(false, cx);
                if preset_page_readonly {
                    v.set_page_readonly(true, cx);
                }
                assert!(v.edgeless_begin_inline_edit("showcase-note", w, cx));
                v.focus_table_cell(
                    table_id.clone(),
                    row_id.clone(),
                    col_id.clone(),
                    None,
                    w,
                    cx,
                );
                assert!(v.table_cell.is_some(), "{tag}: table_cell focused");
                v.replace_and_mark_text_in_range(None, "cell-ime", None, w, cx);
                assert!(
                    v.table_cell
                        .as_ref()
                        .and_then(|c| c.input.marked_range())
                        .is_some(),
                    "{tag}: Active Note table_cell preedit active"
                );
                let before_sv = v.page().unwrap().encode_state_vector_v1().unwrap();
                let before_update = v.page().unwrap().encode_update_v1().unwrap();
                v.set_readonly_immediate(true, cx);
                assert!(v.table_cell.is_none(), "{tag}: table_cell cleared");
                assert!(
                    v.edgeless.authoring.inline_edit.is_none(),
                    "{tag}: Active Note inline_edit cleared"
                );
                assert_eq!(
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    before_sv,
                    "{tag}: Active Note table_cell preedit must not advance state vector"
                );
                assert_eq!(
                    v.page().unwrap().encode_update_v1().unwrap(),
                    before_update,
                    "{tag}: Active Note table_cell preedit must not mutate CRDT bytes"
                );
                v.set_readonly_immediate(false, cx);
                v.unmark_text(w, cx);
                assert_eq!(
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    before_sv,
                    "{tag}: late unmark_text after table_cell discard must not advance state vector"
                );
                assert_eq!(
                    v.page().unwrap().encode_update_v1().unwrap(),
                    before_update,
                    "{tag}: late unmark_text after table_cell discard must not mutate CRDT bytes"
                );
            });

            // C. Edgeless Active Note body `editor.preedit` must be discarded with 0 CRDT writes.
            update_view(&mut |v, w, cx| {
                v.set_readonly_immediate(false, cx);
                if preset_page_readonly {
                    v.set_page_readonly(true, cx);
                }
                assert!(v.edgeless_begin_inline_edit("showcase-note", w, cx));
                v.editor.selection =
                    Some(DocumentSelection::caret(DocPoint::new("showcase-intro", 0)));
                v.replace_and_mark_text_in_range(None, "note-ime", None, w, cx);
                assert!(
                    v.editor.preedit.is_some(),
                    "{tag}: Active Note preedit active"
                );
                let before_sv = v.page().unwrap().encode_state_vector_v1().unwrap();
                let before_update = v.page().unwrap().encode_update_v1().unwrap();
                v.set_readonly_immediate(true, cx);
                assert!(
                    v.editor.preedit.is_none(),
                    "{tag}: Active Note preedit cleared"
                );
                assert!(
                    v.preedit_snapshot_rc().is_none(),
                    "{tag}: Active Note preedit_snapshot_rc cleared"
                );
                assert!(
                    v.edgeless.authoring.inline_edit.is_none(),
                    "{tag}: Active Note inline_edit cleared"
                );
                assert_eq!(
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    before_sv,
                    "{tag}: Active Note body preedit must not advance state vector"
                );
                assert_eq!(
                    v.page().unwrap().encode_update_v1().unwrap(),
                    before_update,
                    "{tag}: Active Note body preedit must not mutate CRDT bytes"
                );
                v.set_readonly_immediate(false, cx);
                v.unmark_text(w, cx);
                assert_eq!(
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    before_sv,
                    "{tag}: late unmark_text after body discard must not advance state vector"
                );
                assert_eq!(
                    v.page().unwrap().encode_update_v1().unwrap(),
                    before_update,
                    "{tag}: late unmark_text after body discard must not mutate CRDT bytes"
                );
            });
        }
    }

    #[test]
    fn page_readonly_table_context_menu_does_not_focus_cell_or_enable_write_actions() {
        let h = EmbeddedTestHarness::new(1024, 820, 0.0, 0.0, 1024.0, 820.0, PlaygroundMode::Page);
        let update_view =
            |f: &mut dyn FnMut(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>)| {
                h.app.update(|cx| {
                    h.win
                        .update(cx, |_, window, cx| {
                            h.editor.update(cx, |v, cx| f(v, window, cx));
                        })
                        .unwrap();
                });
            };

        // Seed a 2x2 table block for the read-only Page table context-menu test.
        update_view(&mut |v, _w, cx| {
            v.edit_document(cx, |state| {
                let rows = vec![vec!["a".to_owned(), "b".to_owned()]; 2];
                let page = state.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
                page.add_block(
                    "ro-table",
                    BlockSpec::Table { rows },
                    Some("showcase-note"),
                    None,
                    1,
                )
                .unwrap();
            });
        });
        h.hw.request_frame();

        update_view(&mut |v, w, cx| {
            let layout = v.flow_layout().expect("page layout");
            let table_block = layout
                .blocks
                .iter()
                .find(|b| b.block_id == "ro-table")
                .expect("ro-table layout");
            let cell = table_block
                .body
                .table_cells
                .iter()
                .find(|c| c.row_id == "row-1" && c.column_id == "col-0")
                .expect("ro-table cell (row-1, col-0)");
            let wx = table_block.x + cell.rect.x + cell.rect.w * 0.5;
            let wy = table_block.y + cell.rect.y + cell.rect.h * 0.5;
            v.scroll_y = (wy - 160.0).max(0.0);
            let (origin, canvas_size) = v.canvas_rect(w);
            let geom = v.current_page_geometry(f32::from(canvas_size.width));
            let sx = f32::from(origin.x) + geom.column_x + wx;
            let sy = f32::from(origin.y) + wy - v.scroll_y;

            // 1. Positive control (writable): right-clicking the exact `ro-table` cell focuses
            //    `table_cell` on that cell and enables write actions (`Paste`), and switching to
            //    read-only closes the context menu and clears `table_cell`.
            v.set_page_readonly(false, cx);
            assert!(v.open_context_menu_at(sx, sy, w, cx));
            let focused = v
                .table_cell
                .as_ref()
                .expect("writable right-click must focus ro-table cell");
            assert_eq!(focused.block_id, "ro-table");
            assert_eq!(focused.row_id, "row-1");
            assert_eq!(focused.column_id, "col-0");
            let writable_menu = v
                .overlays
                .context_menu()
                .expect("context menu open in writable mode");
            assert!(
                writable_menu.can_paste,
                "writable table cell context menu must enable Paste"
            );

            v.set_page_readonly(true, cx);
            assert!(
                v.overlays.context_menu().is_none(),
                "entering page_readonly must close open context_menu"
            );
            assert!(
                v.context_menu_target.is_none(),
                "entering page_readonly must clear context_menu_target"
            );
            assert!(
                v.table_cell.is_none(),
                "entering page_readonly must clear focused table_cell"
            );

            // 2. Read-only mode at the exact same cell coordinates must NOT focus `table_cell`,
            //    must disable `Cut` and `Paste`, and must write zero CRDT updates.
            let before_sv = v.page().unwrap().encode_state_vector_v1().unwrap();
            let before_update = v.page().unwrap().encode_update_v1().unwrap();
            assert!(v.open_context_menu_at(sx, sy, w, cx));
            assert!(
                v.table_cell.is_none(),
                "right-clicking a table cell in page_readonly must not activate inline editing"
            );
            let menu = v
                .overlays
                .context_menu()
                .expect("context menu open in page_readonly");
            assert!(!menu.can_cut, "page_readonly context menu must disable Cut");
            assert!(
                !menu.can_paste,
                "page_readonly context menu must disable Paste"
            );
            assert_eq!(
                v.page().unwrap().encode_state_vector_v1().unwrap(),
                before_sv,
                "page_readonly right-click on ro-table cell must not advance state vector"
            );
            assert_eq!(
                v.page().unwrap().encode_update_v1().unwrap(),
                before_update,
                "page_readonly right-click on ro-table cell must not mutate CRDT bytes"
            );
        });
    }

    #[test]
    fn set_edgeless_readonly_discards_standalone_canvas_media_caption_without_writing_doc() {
        use ui::EntityInputHandler;

        let h =
            EmbeddedTestHarness::new(1024, 820, 0.0, 0.0, 1024.0, 820.0, PlaygroundMode::Edgeless);
        let update_view =
            |f: &mut dyn FnMut(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>)| {
                h.app.update(|cx| {
                    h.win
                        .update(cx, |_, window, cx| {
                            h.editor.update(cx, |v, cx| f(v, window, cx));
                        })
                        .unwrap();
                });
            };

        // Seed a standalone canvas image block directly under `showcase-surface` (not in a Note).
        update_view(&mut |v, _w, cx| {
            v.edit_document(cx, |state| {
                let page = state.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
                page.add_block(
                    "ro-canvas-img",
                    BlockSpec::Image {
                        source_id: crate::SHOWCASE_IMAGE_ID.to_string(),
                        caption: String::new(),
                        width: 320.0,
                        height: 200.0,
                        xywh: Some("[120,120,320,200]".to_string()),
                    },
                    Some("showcase-surface"),
                    None,
                    1,
                )
                .unwrap();
            });
        });
        h.hw.request_frame();

        // 1. Standalone canvas image `MediaCaption` with uncommitted preedit/draft must be
        //    discarded by `set_edgeless_readonly(true)` with 0 CRDT writes, and late `unmark_text`
        //    both while locked and after unlocking must write nothing.
        update_view(&mut |v, w, cx| {
            v.set_edgeless_readonly(false, w, cx);
            assert!(
                v.edgeless.authoring.editing_spatial_block().is_none(),
                "standalone canvas image must not require Active Note spatial edit"
            );
            v.focus_caption("ro-canvas-img".into(), None, 1, false, w, cx);
            assert!(
                v.caption_editor.is_some(),
                "standalone canvas caption editor must open"
            );
            v.replace_and_mark_text_in_range(None, "canvas-caption-ime", None, w, cx);
            assert!(
                v.caption_editor
                    .as_ref()
                    .and_then(|ed| ed.input.marked_range())
                    .is_some(),
                "caption preedit must be active"
            );
            assert!(
                v.flow.caption_draft.is_some(),
                "caption draft must be populated during composition"
            );
            let before_sv = v.page().unwrap().encode_state_vector_v1().unwrap();
            let before_update = v.page().unwrap().encode_update_v1().unwrap();

            v.set_edgeless_readonly(true, w, cx);
            assert!(
                v.caption_editor.is_none(),
                "set_edgeless_readonly(true) must discard standalone canvas caption_editor"
            );
            assert!(
                v.flow.caption_draft.is_none(),
                "set_edgeless_readonly(true) must clear flow.caption_draft"
            );
            assert_eq!(
                v.page().unwrap().encode_state_vector_v1().unwrap(),
                before_sv,
                "discarding standalone canvas caption must not advance state vector"
            );
            assert_eq!(
                v.page().unwrap().encode_update_v1().unwrap(),
                before_update,
                "discarding standalone canvas caption must not mutate CRDT bytes"
            );

            // Late `unmark_text` while locked must write nothing.
            v.unmark_text(w, cx);
            assert_eq!(
                v.page().unwrap().encode_state_vector_v1().unwrap(),
                before_sv,
                "late unmark_text while locked must not advance state vector"
            );
            assert_eq!(
                v.page().unwrap().encode_update_v1().unwrap(),
                before_update,
                "late unmark_text while locked must not mutate CRDT bytes"
            );

            // Late `unmark_text` after unlocking must also write nothing.
            v.set_edgeless_readonly(false, w, cx);
            v.unmark_text(w, cx);
            assert_eq!(
                v.page().unwrap().encode_state_vector_v1().unwrap(),
                before_sv,
                "late unmark_text after unlock must not advance state vector"
            );
            assert_eq!(
                v.page().unwrap().encode_update_v1().unwrap(),
                before_update,
                "late unmark_text after unlock must not mutate CRDT bytes"
            );
        });

        // 2. Page-mode isolation: `set_edgeless_readonly(true)` in Page mode must not clobber an
        //    active Page caption editor.
        update_view(&mut |v, w, cx| {
            v.set_mode(PlaygroundMode::Page, w, cx);
            v.set_page_readonly(false, cx);
            v.set_edgeless_readonly(false, w, cx);
        });
        h.hw.request_frame();
        update_view(&mut |v, w, cx| {
            v.focus_caption("showcase-image".into(), None, 1, false, w, cx);
            assert!(v.caption_editor.is_some());
            v.set_edgeless_readonly(true, w, cx);
            assert!(
                v.caption_editor.is_some(),
                "set_edgeless_readonly(true) in Page mode must not discard a Page caption editor"
            );
        });
    }
}
