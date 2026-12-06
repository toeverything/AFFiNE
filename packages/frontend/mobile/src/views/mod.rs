//! L4 mobile shell GPU UI views (`MobileShellView`, 4-TabBar, routes, modal sheets,
//! `Focusable` + `EntityInputHandler` for Search IME, and live `AccessibilityTree` publication).

mod account_sheet;
mod cloud_sheets;
mod collab_widgets;
mod doc_info_sheet;
mod drawer;
mod experimental_sheet;
mod explorer;
mod explorer_rows;
mod field_text;
mod history_sheet;
mod journal_conflicts;
mod journal_date_strip;
mod journals;
mod members_sheet;
mod page;
mod page_directory;
mod page_editor;
mod palette;
mod public_doc_reader;
mod search;
mod settings;
mod share_sheet;
mod sheet;
mod sheet_actions;
mod sign_in_sheet;
mod tabs;
mod toc_sheet;
mod workspace_selector;

pub(crate) use doc_info_sheet::{doc_info_rows, doc_info_tag_id};
pub(crate) use journals::{format_utc_ms, shift_iso_date, week_days_for_date};
pub use page_editor::NativeSelectionUi;
pub(super) use palette::{MobilePalette, palette_for};

use std::{
    cell::RefCell,
    collections::HashMap,
    ops::Range,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    AccessibilityTree, PlatformAccessibility, Scope, history::HistoryRevertSession,
};
use affine_store::AccountScope;
use ui::{
    App, Bounds, Context, Direction, EntityInputHandler, FocusHandle, Focusable, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, Point, Render, Styled,
    TextAlign, UTF16Selection, Window, WindowInsets, canvas, div, px, size,
};
use ui_kit::{BreadcrumbBarLayout, LogicalStyled, SafeArea, SafeAreaEdges};
use ui_tokens::FONT_SANS;

pub(super) use crate::a11y::{A11yBoundsMap, a11y_bounds_probe, a11y_bounds_probe_border};
pub(super) use crate::state::utf16_to_byte;
use crate::{
    a11y::{
        InMemoryPlatformAccessibility, MobileA11yAction, SafeAreaMetrics, apply_measured_bounds,
        build_accessibility_tree_with_layout, perform_a11y_action_with_layout,
    },
    state::{CaretMove, DocMode, MobileAppState, MobileRoute, MobileSheet},
};

pub(super) trait MobileFlexExt: Styled {
    fn justify_between(mut self) -> Self {
        self.style().justify_content = Some(ui::JustifyContent::SpaceBetween);
        self
    }

    fn justify_end(mut self) -> Self {
        self.style().justify_content = Some(ui::JustifyContent::FlexEnd);
        self
    }

    fn items_start(mut self) -> Self {
        self.style().align_items = Some(ui::AlignItems::FlexStart);
        self
    }

    fn items_stretch(mut self) -> Self {
        self.style().align_items = Some(ui::AlignItems::Stretch);
        self
    }

    fn max_h(mut self, height: impl Into<ui::Length>) -> Self {
        self.style().max_size.height = Some(height.into());
        self
    }

    fn align_start_for(self, dir: Direction) -> Self {
        let align = if dir.is_rtl() {
            TextAlign::Right
        } else {
            TextAlign::Left
        };
        self.text_align(align)
    }
}

impl<T: Styled> MobileFlexExt for T {}

/// Horizontal flex row with centered items whose children follow the reading direction `dir`.
pub(super) fn row_dir(dir: Direction) -> ui::Div {
    let d = div().flex().flex_row().items_center();
    if dir.is_rtl() {
        d.dir_rtl()
    } else {
        d.dir_ltr()
    }
}

/// Root GPU UI view for the L4 mobile product shell.
pub struct MobileShellView {
    pub state: MobileAppState,
    pub(crate) history_revert: HistoryRevertSession,
    pub(crate) history_revert_context: Option<HistoryRevertContext>,
    pub(crate) workspace_bridge: Option<Arc<Mutex<crate::workspace_bridge::MobileWorkspaceBridge>>>,
    pub(crate) cloud_host: Option<Arc<Mutex<Option<Box<dyn crate::state::MobileCloudHost>>>>>,
    #[cfg(not(target_family = "wasm"))]
    pub(crate) connection: Option<crate::connected_workspace::ConnectedWorkspace>,
    clock_origin: Option<ui::scheduler::Instant>,
    pub search_focus: FocusHandle,
    pub published_a11y_tree: AccessibilityTree,
    a11y_sink: Arc<Mutex<dyn PlatformAccessibility + Send>>,
    insets_override: Option<WindowInsets>,
    last_viewport: (f32, f32),
    last_safe_area: SafeAreaMetrics,
    last_measured_breadcrumb: Option<(String, Option<u64>, f32, BreadcrumbBarLayout)>,
    page_editor: page_editor::EmbeddedPageEditor,
    pub(crate) public_reader: Option<crate::public_reader::SharedPublicReader>,
    pub(crate) public_view: Option<crate::public_reader::PublicDocViewer>,
    pub(crate) public_generation: u64,
}

#[derive(PartialEq, Eq)]
pub(crate) struct HistoryRevertContext {
    pub(crate) workspace: Scope,
    pub(crate) account: Option<AccountScope>,
    pub(crate) generation: Option<u64>,
    pub(crate) doc_id: String,
}

impl MobileShellView {
    pub fn new(state: MobileAppState, cx: &mut Context<Self>) -> Self {
        Self::with_a11y_sink(
            state,
            Arc::new(Mutex::new(InMemoryPlatformAccessibility::new())),
            cx,
        )
    }

    pub fn with_a11y_sink(
        mut state: MobileAppState,
        a11y_sink: Arc<Mutex<dyn PlatformAccessibility + Send>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let published_a11y_tree = build_accessibility_tree_with_layout(
            &mut state,
            390.0,
            844.0,
            SafeAreaMetrics::default(),
            None,
        );
        Self {
            state,
            history_revert: HistoryRevertSession::default(),
            history_revert_context: None,
            workspace_bridge: None,
            cloud_host: None,
            #[cfg(not(target_family = "wasm"))]
            connection: None,
            clock_origin: None,
            search_focus: cx.focus_handle(),
            published_a11y_tree,
            a11y_sink,
            insets_override: None,
            last_viewport: (390.0, 844.0),
            last_safe_area: SafeAreaMetrics::default(),
            last_measured_breadcrumb: None,
            page_editor: page_editor::EmbeddedPageEditor::default(),
            public_reader: None,
            public_view: None,
            public_generation: 0,
        }
    }

    pub fn page_editor(&self) -> Option<&ui::Entity<playground::PlaygroundView>> {
        self.page_editor.entity()
    }

    /// Let the native host draw the selection UI of the embedded editor (see
    /// [`NativeSelectionUi`]).
    pub fn set_native_selection_ui(&mut self, selection_ui: NativeSelectionUi) {
        self.page_editor.set_selection_ui(selection_ui);
    }

    pub fn ingest_media_into_active_page(
        &mut self,
        input: &affine_client::PickedMediaInput,
        block_id: &str,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> Option<affine_client::InsertedMediaBlock> {
        let inserted =
            self.page_editor
                .ingest_media(&mut self.state, input, block_id, now_ms, cx)?;
        #[cfg(not(target_family = "wasm"))]
        self.store_imported_media(cx);
        Some(inserted)
    }

    pub fn set_insets_override(&mut self, insets: Option<WindowInsets>) {
        self.insets_override = insets;
    }

    pub fn state_mut(&mut self) -> &mut MobileAppState {
        &mut self.state
    }

    pub fn published_a11y_tree(&self) -> &AccessibilityTree {
        &self.published_a11y_tree
    }

    pub fn last_measured_breadcrumb(&self) -> Option<&BreadcrumbBarLayout> {
        self.last_measured_breadcrumb
            .as_ref()
            .map(|(_, _, _, layout)| layout)
    }

    pub fn perform_a11y_action(
        &mut self,
        node_id: &str,
        action: MobileA11yAction,
        cx: &mut Context<Self>,
    ) -> bool {
        let now_ms = self.now_ms(cx);
        if action == MobileA11yAction::Activate
            && (self.perform_collab_a11y_action(node_id, cx)
                || self.perform_async_cloud_a11y_action(node_id, cx))
        {
            cx.notify();
            return true;
        }
        if let Some(handled) = self.perform_bridged_a11y_action(node_id, action, now_ms) {
            if handled {
                cx.notify();
            }
            return handled;
        }
        let (vp_w, vp_h) = self.last_viewport;
        let content_w = (vp_w - self.last_safe_area.left - self.last_safe_area.right).max(44.0);
        let head_seq = self
            .state
            .active_workspace()
            .history
            .current()
            .map(|e| e.seq);
        let measured = match (&self.state.route, &self.last_measured_breadcrumb) {
            (MobileRoute::Page(doc_id), Some((c_doc, c_seq, c_w, layout)))
                if c_doc == doc_id && *c_seq == head_seq && (c_w - content_w).abs() < 0.5 =>
            {
                Some(layout)
            }
            _ => None,
        };
        let handled = perform_a11y_action_with_layout(
            &mut self.state,
            node_id,
            action,
            now_ms,
            vp_w,
            vp_h,
            self.last_safe_area,
            measured,
        );
        #[cfg(not(target_family = "wasm"))]
        let handled = self.detach_inactive_workspace(now_ms) && handled;
        if handled
            && matches!(
                node_id,
                "mobile.settings.row.account" | "mobile.drawer.account_btn"
            )
            && self.state.active_sheet == crate::state::MobileSheet::Account
            && let Some(scope) = self.state.cloud.active_account.clone()
        {
            self.refresh_account_sessions_action(scope, cx);
        }
        if handled {
            cx.notify();
        }
        handled
    }

    pub fn clock_ms(&mut self, cx: &Context<Self>) -> f64 {
        self.now_ms(cx)
    }

    pub(super) fn now_ms(&mut self, cx: &Context<Self>) -> f64 {
        let now = cx.background_executor().now();
        let origin = *self.clock_origin.get_or_insert(now);
        now.saturating_duration_since(origin).as_secs_f64() * 1000.0
    }

    /// Control-key handler of the active text field (`Backspace`, `Delete`, `Escape`, caret
    /// keys with `Shift` to extend, and `Cmd` / `Ctrl` + `A`).
    /// Printable character insertion flows exclusively through [`EntityInputHandler`] so
    /// physical keyboard events never duplicate characters on Web or native hosts.
    fn handle_text_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rtl = self.state.locale().direction().is_rtl();
        let Some(mut field) = self.state.active_text_field() else {
            return;
        };
        let modifiers = &event.keystroke.modifiers;
        let (back, forward) = if rtl {
            ("right", "left")
        } else {
            ("left", "right")
        };
        match event.keystroke.key.as_str() {
            "backspace" => field.delete(true),
            "delete" => field.delete(false),
            "escape" => *field.preedit = None,
            "a" if modifiers.platform || modifiers.control => {
                field.move_caret(CaretMove::All, false)
            }
            key if key == back => field.move_caret(CaretMove::Back, modifiers.shift),
            key if key == forward => field.move_caret(CaretMove::Forward, modifiers.shift),
            "home" => field.move_caret(CaretMove::Start, modifiers.shift),
            "end" => field.move_caret(CaretMove::End, modifiers.shift),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn click_field(&mut self, event: &ui::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(event, ui::ClickEvent::Keyboard(_))
            && let Some(index) = self.character_index_for_point(event.position(), window, cx)
            && let Some(mut field) = self.state.active_text_field()
        {
            field.select(index..index);
        }
        window.focus(&self.search_focus, cx);
        cx.notify();
    }
}

impl Focusable for MobileShellView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.search_focus.clone()
    }
}

/// Platform text input of the `Search` query and the `WorkspaceDrawer` filter.
impl EntityInputHandler for MobileShellView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let (text, range) = self.state.active_text_field()?.text_for_range(range);
        *adjusted_range = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let field = self.state.active_text_field()?;
        Some(UTF16Selection {
            range: field.selected_range(),
            reversed: *field.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut field) = self.state.active_text_field() {
            field.select(range_utf16);
            cx.notify();
        }
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.state.active_text_field()?.len_utf16())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        if self.state.active_sheet == MobileSheet::WorkspaceDrawer {
            self.state.drawer_filter_preedit.clone()
        } else {
            self.state.search_preedit.clone()
        }
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = self.state.active_text_field() {
            *field.preedit = None;
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut field) = self.state.active_text_field() {
            field.replace(range, text);
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut field) = self.state.active_text_field() {
            field.replace_and_mark(range, new_text, new_selected_range);
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let dir = self.state.locale().direction();
        let masked = self.state.is_active_field_masked();
        let field = self.state.active_text_field()?;
        let mut input = field_text::LineText::of_input(&field);
        input.masked = masked;
        let line = field_text::FieldLine::layout(&input, Hsla::default(), window);
        let span = line.screen_span(range_utf16, field.scroll, dir);
        let height = field_text::CARET_HEIGHT;
        let top = f32::from(element_bounds.origin.y)
            + (f32::from(element_bounds.size.height) - height) / 2.0;
        Some(Bounds::new(
            Point::new(px(span.start), px(top)),
            size(px(span.end - span.start), px(height)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let dir = self.state.locale().direction();
        let masked = self.state.is_active_field_masked();
        let field = self.state.active_text_field()?;
        let mut input = field_text::LineText::of_input(&field);
        input.masked = masked;
        input.focused = self.search_focus.is_focused(window);
        let line = field_text::FieldLine::layout(&input, Hsla::default(), window);
        Some(line.utf16_for_screen_x(f32::from(point.x), field.scroll, dir))
    }
}

impl Render for MobileShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now_ms = self.now_ms(cx);
        #[cfg(not(target_family = "wasm"))]
        self.detach_inactive_workspace(now_ms);
        self.refresh_history_revert_context();
        window.set_touch_gestures_enabled(true);
        if self.public_view.is_some() {
            return self.render_public_doc_screen(window, cx);
        }
        self.resume_invite_preview(cx);
        self.state.settle_animations(now_ms);
        self.page_editor.drain_events(&mut self.state, now_ms);

        let locale = self.state.locale();
        let dir = locale.direction();
        let strings = locale.strings();
        let palette = palette_for(self.state.resolved_theme());
        let vp = window.viewport_size();
        let viewport_w: f32 = vp.width.into();
        let viewport_h: f32 = vp.height.into();

        let raw_insets = self
            .insets_override
            .clone()
            .unwrap_or_else(|| window.insets());
        let keyboard: f32 = raw_insets.ime.bottom.into();
        let safe_metrics = SafeAreaMetrics {
            left: raw_insets.safe_area.left.into(),
            top: raw_insets.safe_area.top.into(),
            right: raw_insets.safe_area.right.into(),
            bottom: raw_insets.safe_area.bottom.into(),
            keyboard,
        };
        let reauth_account = self.state.cloud.first_reauth_account().cloned();
        let banner_h = if reauth_account.is_some() { 44.0 } else { 0.0 };
        let content_w = (viewport_w - safe_metrics.left - safe_metrics.right).max(44.0);
        let avail_h = (viewport_h - safe_metrics.top - safe_metrics.bottom - banner_h).max(160.0);
        let a11y_bounds: A11yBoundsMap = Rc::new(RefCell::new(HashMap::new()));
        let search_focused = self.search_focus.is_focused(window);

        let mut measured_bc_layout = None;
        let mut editor_mounted = false;
        let mut editor_owns_bottom = false;
        let body: ui::AnyElement = match self.state.route.clone() {
            MobileRoute::Home => tabs::render_home(
                &mut self.state,
                avail_h,
                palette,
                dir,
                strings,
                &a11y_bounds,
                cx,
            )
            .into_any_element(),
            MobileRoute::Explorer => explorer::render_explorer(
                &mut self.state,
                avail_h,
                palette,
                dir,
                strings,
                &a11y_bounds,
                cx,
            )
            .into_any_element(),
            MobileRoute::Journals => journals::render_journals(
                &self.state,
                content_w,
                avail_h,
                palette,
                dir,
                strings,
                &a11y_bounds,
                cx,
            )
            .into_any_element(),
            MobileRoute::Search => search::render_search(
                &mut self.state,
                self.search_focus.clone(),
                search_focused,
                avail_h,
                palette,
                dir,
                strings,
                &a11y_bounds,
                window,
                cx,
            )
            .into_any_element(),
            MobileRoute::Settings => settings::render_settings(
                &mut self.state,
                avail_h,
                palette,
                dir,
                strings,
                &a11y_bounds,
                cx,
            )
            .into_any_element(),
            MobileRoute::Page(doc_id) => {
                let editor_entity =
                    self.page_editor
                        .sync(&mut self.state, &doc_id, content_w, window, cx);
                if let Some(editor) = &editor_entity {
                    editor_mounted = true;
                    editor_owns_bottom = self.state.page_view_mode(&doc_id) == DocMode::Page;
                    // The editor reads the keyboard from the insets that this shell resolved.
                    editor.update(cx, |pv, _| pv.set_host_ime_bottom(keyboard));
                }
                let (el, bc_layout) = page::render_page(
                    &mut self.state,
                    &doc_id,
                    content_w,
                    avail_h,
                    editor_entity,
                    palette,
                    dir,
                    strings,
                    &a11y_bounds,
                    window,
                    cx,
                );
                measured_bc_layout = bc_layout;
                el.into_any_element()
            }
        };

        // Build the semantic tree; the host `PlatformAccessibility` sink is published exactly
        // once per frame at paint time after `apply_measured_bounds` fills real layout rects.
        self.published_a11y_tree = build_accessibility_tree_with_layout(
            &mut self.state,
            viewport_w,
            viewport_h,
            safe_metrics,
            measured_bc_layout.as_ref(),
        );
        self.last_viewport = (viewport_w, viewport_h);
        self.last_safe_area = safe_metrics;
        self.last_measured_breadcrumb =
            measured_bc_layout.and_then(|layout| match &self.state.route {
                MobileRoute::Page(doc_id) => Some((
                    doc_id.clone(),
                    self.state
                        .active_workspace()
                        .history
                        .current()
                        .map(|e| e.seq),
                    content_w,
                    layout,
                )),
                _ => None,
            });

        // Schedule the next animation frame automatically while any transition is mid-flight.
        if self.state.has_active_animation(now_ms) {
            window.request_animation_frame();
        }

        let show_tabbar = self.state.route.shows_tabbar(keyboard > 0.0);
        // A Page editor keeps its keyboard toolbar and its last lines above the bottom safe area
        // and the keyboard itself, so the shell leaves that edge to it. Padding it here as well
        // would lift the toolbar by the keyboard height a second time. The Edgeless canvas
        // places its controls inside the bounds it gets, so the shell keeps padding for it.
        let safe = SafeArea::resolve_logical(
            &raw_insets,
            dir,
            SafeAreaEdges {
                bottom: !editor_owns_bottom,
                ..SafeAreaEdges::all()
            },
        );
        // An overlay sheet over the page takes the focus from the editor, so its keyboard goes
        // down. The drawer manages the focus of its own filter field.
        if (editor_mounted
            || matches!(
                self.state.active_sheet,
                MobileSheet::SignIn | MobileSheet::AddServer | MobileSheet::Members
            ))
            && !matches!(
                self.state.active_sheet,
                MobileSheet::None | MobileSheet::WorkspaceDrawer
            )
            && !self.search_focus.is_focused(window)
        {
            window.focus(&self.search_focus, cx);
        }

        let mut root = div()
            .id("mobile.shell.root")
            .snapshot("mobile.shell.root", None)
            .track_focus(&self.search_focus)
            .on_key_down(cx.listener(Self::handle_text_key_down))
            .size_full()
            .relative()
            .pt(safe.top)
            .pb(safe.bottom)
            .ps(safe.inline_start, dir)
            .pe(safe.inline_end, dir)
            .flex()
            .flex_col()
            .bg(palette.bg_canvas)
            .text_color(palette.text_primary)
            .font_family(FONT_SANS)
            .overflow_hidden();
        root = if dir.is_rtl() {
            root.dir_rtl()
        } else {
            root.dir_ltr()
        };
        if let Some(info) = reauth_account {
            root = root.child(cloud_sheets::render_reauth_banner(
                &info.email,
                info.scope,
                palette,
                dir,
                strings,
                &a11y_bounds,
                cx,
            ));
        }
        root = root.child(
            div()
                .id("mobile.shell.body")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(body),
        );

        if show_tabbar {
            root = root.child(tabs::render_bottom_tabbar(
                &self.state,
                now_ms,
                palette,
                dir,
                strings,
                &a11y_bounds,
                cx,
            ));
        }

        let sheet_snap = self.state.sheet_motion.snapshot_at(now_ms);
        let sheet_kind = if self.state.active_sheet != MobileSheet::None {
            self.state.active_sheet
        } else {
            self.state.closing_sheet.unwrap_or(MobileSheet::None)
        };
        if sheet_kind != MobileSheet::None
            && (self.state.active_sheet != MobileSheet::None || sheet_snap.is_open)
        {
            root = root.child(sheet::render_active_sheet(
                &mut self.state,
                sheet_kind,
                viewport_w,
                viewport_h,
                now_ms,
                sheet_snap.progress as f32,
                sheet_snap.accepts_input,
                (&self.search_focus, search_focused),
                palette,
                dir,
                strings,
                &a11y_bounds,
                window,
                cx,
            ));
        }

        let view_entity = cx.entity().clone();
        let sync_bounds = a11y_bounds.clone();
        root = root.child(
            canvas(
                |_, _, _| (),
                move |_, (), _, cx| {
                    let measured = sync_bounds.borrow();
                    let _ = view_entity.update(cx, |this, _| {
                        apply_measured_bounds(&mut this.published_a11y_tree, &measured);
                        if let Ok(mut sink) = this.a11y_sink.lock() {
                            sink.publish_tree(&this.published_a11y_tree);
                        }
                    });
                },
            )
            .absolute()
            .w(px(0.0))
            .h(px(0.0)),
        );

        root.into_any_element()
    }
}
