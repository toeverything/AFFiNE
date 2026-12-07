//! L4 mobile shell GPU UI views (`MobileShellView`, 4-TabBar, routes, modal sheets,
//! `Focusable` + `EntityInputHandler` for Search IME, and live `AccessibilityTree` publication).

mod account_sheet;
mod app_tabs;
mod cloud_sheets;
mod collab_widgets;
mod doc_card;
mod doc_info_sheet;
mod experimental_sheet;
mod explorer;
pub(crate) mod explorer_cards;
mod explorer_rows;
mod field_text;
mod history_sheet;
mod home_header;
mod home_tree;
mod journal_conflicts;
mod journal_date_strip;
mod journals;
mod members_sheet;
mod native_export;
#[cfg(not(target_family = "wasm"))]
mod native_media;
mod page;
mod page_directory;
mod page_editor;
mod palette;
mod public_doc_reader;
mod recent_cards;
mod search;
mod settings;
mod share_sheet;
mod sheet;
mod sheet_actions;
mod sheet_motion;
mod shell_text_input;
mod sign_in_sheet;
mod toc_sheet;
mod workspace_selector;

pub(crate) use doc_info_sheet::{doc_info_crumb_label, doc_info_rows, doc_info_tag_id};
pub(crate) use journals::{
    JOURNAL_MONTH_VIEWPORT, format_utc_ms, journal_day_start_ms, journal_month_viewport_height,
    month_weeks, shift_iso_date, shift_iso_month, week_days_for_date,
};
#[cfg(not(target_family = "wasm"))]
pub use native_media::MAX_PICKED_MEDIA_BYTES;
pub use page_editor::NativeSelectionUi;
pub(super) use palette::{MobilePalette, palette_for};

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    AccessibilityTree, PlatformAccessibility, Scope, history::HistoryRevertSession,
};
use affine_store::AccountScope;
use ui::{
    App, Context, Direction, EntityInputHandler, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, Styled, TextAlign, Window, WindowInsets,
    canvas, div, px,
};
use ui_kit::{LogicalStyled, SafeArea, SafeAreaEdges};
use ui_tokens::FONT_SANS;

pub(super) use crate::a11y::{A11yBoundsMap, a11y_bounds_probe, a11y_bounds_probe_border};
pub(super) use crate::state::utf16_to_byte;
use crate::{
    a11y::{
        InMemoryPlatformAccessibility, MobileA11yAction, SafeAreaMetrics, apply_measured_bounds,
        build_accessibility_tree_with_layout, measure_page_content,
        perform_a11y_action_with_layout,
    },
    state::{CaretMove, DocMode, MobileAppState, MobileRoute, MobileSheet, MobileTab},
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
    page_editor: page_editor::EmbeddedPageEditor,
    pub(super) card_swipe: Option<(String, String, ui::Pixels)>,
    sheet_gesture: sheet_motion::SheetGesture,
    pub(crate) public_reader: Option<crate::public_reader::SharedPublicReader>,
    #[cfg(not(target_family = "wasm"))]
    native_media: native_media::NativeMedia,
    native_export: native_export::NativeExport,
    haptic: u8,
    pub(crate) native_auth: crate::native_auth::NativeAuth,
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
            page_editor: page_editor::EmbeddedPageEditor::default(),
            card_swipe: None,
            sheet_gesture: sheet_motion::SheetGesture::default(),
            public_reader: None,
            #[cfg(not(target_family = "wasm"))]
            native_media: native_media::NativeMedia::default(),
            native_export: native_export::NativeExport::default(),
            haptic: 0,
            native_auth: crate::native_auth::NativeAuth::default(),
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

    pub(crate) fn play_haptic(&mut self, pattern: u8) {
        self.haptic = pattern;
    }

    /// Take the feedback for the last completed interaction.
    pub fn take_haptic(&mut self) -> u8 {
        std::mem::take(&mut self.haptic)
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

    pub(super) fn open_today_journal(&mut self, now_ms: f64) -> bool {
        self.state.switch_tab(MobileTab::Journals, now_ms);
        let today = self.state.today_date.clone();
        self.state.select_journal_date(&today);
        self.state.page_session.reset_journal_calendar();
        self.open_or_create_journal_action(&today, now_ms);
        true
    }

    pub(super) fn pick_journal_day(&mut self, date: &str, now_ms: f64) -> bool {
        if self.state.has_journal_on(date) {
            return self.state.open_journal_date(date, now_ms);
        }
        !self.open_or_create_journal_action(date, now_ms).is_empty()
    }

    pub fn perform_a11y_action(
        &mut self,
        node_id: &str,
        action: MobileA11yAction,
        cx: &mut Context<Self>,
    ) -> bool {
        let now_ms = self.now_ms(cx);
        if action == MobileA11yAction::Activate
            && (self.perform_export_a11y_action(node_id, cx)
                || self.perform_collab_a11y_action(node_id, cx)
                || self.perform_async_cloud_a11y_action(node_id, cx))
        {
            cx.notify();
            return true;
        }
        let route_activation = action == MobileA11yAction::Activate
            && self.state.active_sheet == MobileSheet::None
            && self.published_a11y_tree.nodes.contains_key(node_id);
        if route_activation {
            let changed = if let Some(row) = node_id.strip_prefix("mobile.explorer.card_menu.") {
                let Some(raw) = row.strip_prefix("mobile.explorer.doc.") else {
                    return false;
                };
                let Some((workspace, doc)) = crate::decode_scoped_doc_target(raw) else {
                    return false;
                };
                if workspace != self.state.active_workspace_id() {
                    return false;
                }
                self.state.open_explorer_doc_actions(doc, node_id, now_ms)
            } else if node_id == "mobile.tab.journals" {
                self.open_today_journal(now_ms)
            } else if let Some(date) = node_id.strip_prefix("mobile.page.journal_strip.day.") {
                self.pick_journal_day(date, now_ms)
            } else if node_id == "mobile.page.journal_strip.today_btn" {
                let today = self.state.today_date.clone();
                self.pick_journal_day(&today, now_ms)
            } else if node_id == crate::state::NEW_PAGE_ID {
                !self.create_doc_action(None, now_ms).is_empty()
            } else if let Some(doc_id) = node_id.strip_prefix("mobile.home.star.") {
                let ws_id = self.state.active_workspace_id().to_string();
                self.state.can_write_doc(&ws_id, doc_id)
                    && self.toggle_favorite_action(&ws_id, doc_id, now_ms)
            } else {
                return self.perform_other_a11y_action(node_id, action, now_ms, cx);
            };
            if changed {
                cx.notify();
            }
            return changed;
        }
        self.perform_other_a11y_action(node_id, action, now_ms, cx)
    }

    fn perform_other_a11y_action(
        &mut self,
        node_id: &str,
        action: MobileA11yAction,
        now_ms: f64,
        cx: &mut Context<Self>,
    ) -> bool {
        if action == MobileA11yAction::Activate
            && self.state.active_sheet == MobileSheet::ExplorerDocActions
            && node_id.starts_with("mobile.sheet.explorer_doc.")
        {
            let changed = self.perform_explorer_menu_action(node_id, now_ms);
            if changed {
                cx.notify();
            }
            return changed;
        }
        let doc_write = node_id.starts_with("mobile.sheet.doc_info.tag.")
            || matches!(
                node_id,
                "mobile.sheet.doc_action.default_mode"
                    | "mobile.sheet.doc_action.favorite"
                    | "mobile.sheet.doc_action.trash"
            );
        if action == MobileA11yAction::Activate
            && doc_write
            && self.state.page_doc_id().is_none_or(|id| {
                !self
                    .state
                    .can_write_doc(self.state.active_workspace_id(), id)
            })
        {
            return false;
        }
        if action == MobileA11yAction::Activate {
            let target = [
                "app.sheet.trash_confirm.",
                "app.sheet.delete_confirm.",
                "mobile.page.trash_restore_btn.",
            ]
            .iter()
            .find_map(|prefix| node_id.strip_prefix(prefix))
            .and_then(crate::decode_scoped_doc_target)
            .or_else(|| {
                if node_id == "mobile.sheet.journal_conflict.remove_mark" {
                    Some((
                        self.state.active_workspace_id(),
                        self.state.journal_conflict_target()?,
                    ))
                } else {
                    None
                }
            });
            if target.is_some_and(|(ws, doc)| !self.state.can_write_doc(ws, doc)) {
                return false;
            }
        }
        if let Some(handled) = self.perform_bridged_a11y_action(node_id, action, now_ms) {
            if handled {
                cx.notify();
            }
            return handled;
        }
        if action == MobileA11yAction::Activate
            && node_id == "mobile.sheet.sign_in.change_email_btn"
        {
            self.cancel_native_auth();
        }
        let (vp_w, vp_h) = self.last_viewport;
        let handled = perform_a11y_action_with_layout(
            &mut self.state,
            node_id,
            action,
            now_ms,
            vp_w,
            vp_h,
            self.last_safe_area,
        );
        #[cfg(not(target_family = "wasm"))]
        let handled = self.detach_inactive_workspace(now_ms) && handled;
        if handled
            && node_id == "mobile.settings.row.account"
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
    /// Printable character insertion flows exclusively through [`ui::EntityInputHandler`] so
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

impl Render for MobileShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_export_scope(window);
        let now_ms = self.now_ms(cx);
        #[cfg(not(target_family = "wasm"))]
        self.detach_inactive_workspace(now_ms);
        self.refresh_history_revert_context();
        window.set_touch_gestures_enabled(true);
        #[cfg(not(target_family = "wasm"))]
        self.cancel_media_for_hidden_page();
        self.reconcile_native_auth();
        if self.public_view.is_some() {
            return self.render_public_doc_screen(window, cx);
        }
        self.resume_invite_preview(cx);
        self.update_explorer_swipe(window, now_ms);
        self.sheet_gesture.update(&mut self.state, window, now_ms);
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

        let show_tabbar = self
            .state
            .shows_tabbar(viewport_w, viewport_h, keyboard > 0.0);
        let tab_h = if show_tabbar {
            crate::state::TAB_BAR_HEIGHT
        } else {
            0.0
        };
        let mut editor_mounted = false;
        let mut editor_owns_bottom = false;
        let body: ui::AnyElement = match self.state.route.clone() {
            MobileRoute::Home => home_tree::render_home(
                &mut self.state,
                content_w,
                avail_h - tab_h,
                palette,
                dir,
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
                #[cfg(not(target_family = "wasm"))]
                self.bind_native_media(cx);
                if let Some(editor) = &editor_entity {
                    editor_mounted = true;
                    editor_owns_bottom = self.state.page_view_mode(&doc_id) == DocMode::Page;
                    // The editor reads the keyboard from the insets that this shell resolved.
                    editor.update(cx, |pv, _| pv.set_host_ime_bottom(keyboard));
                }
                page::render_page(
                    &mut self.state,
                    &doc_id,
                    content_w,
                    avail_h,
                    editor_entity,
                    palette,
                    dir,
                    strings,
                    &a11y_bounds,
                    cx,
                )
                .into_any_element()
            }
        };

        // Build the semantic tree; the host `PlatformAccessibility` sink is published exactly
        // once per frame at paint time after `apply_measured_bounds` fills real layout rects.
        self.published_a11y_tree = build_accessibility_tree_with_layout(
            &mut self.state,
            viewport_w,
            viewport_h,
            safe_metrics,
        );
        self.last_viewport = (viewport_w, viewport_h);
        self.last_safe_area = safe_metrics;
        // Schedule the next animation frame automatically while any transition is mid-flight.
        if self.state.has_active_animation(now_ms) {
            window.request_animation_frame();
        }

        // A Page editor keeps its keyboard toolbar and its last lines above the bottom safe area
        // and the keyboard itself, so the shell leaves that edge to it. Padding it here as well
        // would lift the toolbar by the keyboard height a second time. The Edgeless canvas
        // places its controls inside the bounds it gets, so the shell keeps padding for it.
        let safe = SafeArea::resolve_logical(
            &raw_insets,
            dir,
            SafeAreaEdges {
                bottom: show_tabbar || !editor_owns_bottom,
                ..SafeAreaEdges::all()
            },
        );
        // An overlay sheet over the page takes the focus from the editor, so its keyboard goes
        // down.
        if (editor_mounted
            || matches!(
                self.state.active_sheet,
                MobileSheet::SignIn | MobileSheet::AddServer | MobileSheet::Members
            ))
            && self.state.active_sheet != MobileSheet::None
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
            root = root.child(app_tabs::render_bottom_tabbar(
                &self.state,
                palette,
                dir,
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
                viewport_h,
                safe_metrics.bottom,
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
                move |_, (), window, cx| {
                    let measured = sync_bounds.borrow();
                    let _ = view_entity.update(cx, |this, cx| {
                        if let MobileRoute::Page(doc_id) = &this.state.route
                            && let Some(editor) = this.page_editor.entity()
                        {
                            let editor = editor.read(cx);
                            if editor.active_page_id() == Some(doc_id.as_str()) {
                                let viewport = window.visual_viewport_bounds();
                                let origin = editor.canvas_origin();
                                let top = origin.y.max(viewport.origin.y);
                                let bottom = measured
                                    .get("mobile.tab.home")
                                    .map_or(viewport.bottom(), |tab| {
                                        px(tab.y).min(viewport.bottom())
                                    });
                                let clip = ui::Bounds::new(
                                    ui::point(viewport.origin.x, top),
                                    ui::size(viewport.size.width, (bottom - top).max(px(0.0))),
                                );
                                measure_page_content(
                                    &mut this.published_a11y_tree,
                                    editor,
                                    window,
                                    clip,
                                );
                            }
                        }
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
