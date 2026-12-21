//! L4 mobile shell GPU UI views (`MobileShellView`, 4-TabBar, routes, modal sheets,
//! `Focusable` + `EntityInputHandler` for Search IME, and live `AccessibilityTree` publication).

mod account_devices;
mod account_sheet;
mod app_tabs;
mod cloud_sheets;
mod collab_widgets;
mod comments_sheet;
mod doc_card;
pub(crate) mod doc_info_databases;
pub(crate) mod doc_info_editors;
pub(crate) mod doc_info_properties;
mod doc_info_sheet;
mod experimental_sheet;
mod explorer;
pub(crate) mod explorer_cards;
mod explorer_rows;
mod field_text;
mod history_sheet;
mod home_header;
mod home_tree;
pub(crate) mod journal_activity_sheet;
mod journal_conflicts;
mod journal_date_strip;
mod journals;
mod media_ingest;
mod members_sheet;
mod native_export;
#[cfg(not(target_family = "wasm"))]
mod native_media;
mod notices;
mod notifications_sheet;
mod page;
mod page_contrib_bar;
pub(crate) mod page_directory;
pub(crate) mod page_doc_info_row;
pub(crate) mod page_editor;
pub(crate) mod page_immersive;
mod palette;
mod public_doc_reader;
mod recent_cards;
mod search;
pub(crate) use cloud_sheets::REAUTH_BANNER_H;
pub(crate) use notifications_sheet::SIGN_IN_ID as NOTIFICATIONS_SIGN_IN_ID;
pub(crate) use search::search_nav_matches;
mod settings;
mod share_sheet;
mod sheet;
mod sheet_actions;
mod sheet_motion;
mod shell_a11y;
mod shell_text_input;
mod sign_in_sheet;
mod toc_sheet;
mod workspace_avatar;
mod workspace_selector;

pub(crate) use doc_info_editors::property_kind_name;
pub(crate) use doc_info_sheet::{
    DOC_INFO_BACKLINKS_ID, OUTGOING_LINKS_ID, doc_info_crumb_label, doc_info_outgoing_id,
    doc_info_tag_id, doc_info_times,
};
pub(crate) use journals::{
    DAY_CELL_H, DAY_TARGET_H, JOURNAL_MONTH_VIEWPORT, JOURNALS_WEEK_STRIP, day_target_inset,
    format_local_ms, journal_day_start_ms, journal_month_viewport_height, month_weeks,
    shift_iso_date, shift_iso_month, week_days_for_date,
};
#[cfg(not(target_family = "wasm"))]
pub use native_media::MAX_PICKED_MEDIA_BYTES;
pub use page_editor::NativeSelectionUi;
pub(super) use palette::{MobilePalette, palette_for};

use std::sync::{Arc, Mutex};

use affine_client::{
    AccessibilityTree, PlatformAccessibility, Scope, history::HistoryRevertSession,
};
use affine_store::AccountScope;
use ui::{
    App, Context, Direction, EntityInputHandler, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, Styled, TextAlign, Window, WindowInsets, div,
    px,
};
use ui_kit::{LogicalStyled, SafeArea, SafeAreaEdges};
use ui_tokens::FONT_SANS;

pub(super) use crate::a11y::{
    A11yBoundsMap, a11y_bounds_probe, a11y_bounds_probe_border, apply_measured_bounds,
};
use crate::locale_format;
pub(super) use crate::state::utf16_to_byte;
use crate::{
    a11y::SafeAreaMetrics,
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum ContribFocusSync {
    #[default]
    None,
    Claim,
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
    pub(crate) contrib_sheet_focus: FocusHandle,
    pub(crate) passive_dock_focus: FocusHandle,
    pub published_a11y_tree: AccessibilityTree,
    a11y_sink: Arc<Mutex<dyn PlatformAccessibility + Send>>,
    settings_a11y_scroll_pending: bool,
    insets_override: Option<WindowInsets>,
    last_viewport: (f32, f32),
    pub(crate) last_safe_area: SafeAreaMetrics,
    #[cfg(not(target_family = "wasm"))]
    pub(super) pending_created_docs: std::collections::HashMap<
        crate::host_sync_bridge::WorkspaceKey,
        Vec<page_directory::CreatedDoc>,
    >,
    pub(crate) page_editor: page_editor::EmbeddedPageEditor,
    page_info_slot: page_doc_info_row::InfoSlotCache,
    /// `PlaygroundView::keyboard_toolbar_notify_state` of the page editor at its last change.
    keyboard_toolbar_state: u8,
    pub(super) card_swipe: Option<(String, String, ui::Pixels)>,
    /// Start of a horizontal swipe or pointer drag on the week strip of `Journals`.
    pub(in crate::views) journal_swipe: journals::JournalSwipe,
    sheet_gesture: sheet_motion::SheetGesture,
    pub(crate) public_reader: Option<crate::public_reader::SharedPublicReader>,
    #[cfg(not(target_family = "wasm"))]
    native_media: native_media::NativeMedia,
    native_export: native_export::NativeExport,
    haptic: u8,
    pub(crate) native_auth: crate::native_auth::NativeAuth,
    pub(crate) public_view: Option<crate::public_reader::PublicDocViewer>,
    pub(crate) public_generation: u64,
    pub(crate) contributions: crate::contributions::Contributions,
    pub(crate) contrib_focus_sync: ContribFocusSync,
    /// Set while an overlay that captures input holds the focus: the page editor that had the
    /// focus before the overlay took it, if any, and the page that it showed.
    pub(crate) contrib_focus_origin: Option<Option<(ui::EntityId, u64)>>,
    a11y_bounds: A11yBoundsMap,
    search_filter_cache: search::SearchFilterCache,
    notices: notices::MobileNoticeHost,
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
        Self::with_a11y_sink(state, shell_a11y::default_a11y_sink(), cx)
    }

    pub fn with_a11y_sink(
        mut state: MobileAppState,
        a11y_sink: Arc<Mutex<dyn PlatformAccessibility + Send>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let published_a11y_tree = shell_a11y::initial_a11y_tree(&mut state);
        let contributions = crate::contributions::Contributions::new(
            state.resolved_theme(),
            state.locale(),
            state.font_scale,
            cx.weak_entity(),
            cx,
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
            contrib_sheet_focus: cx.focus_handle(),
            passive_dock_focus: cx.focus_handle(),
            published_a11y_tree,
            a11y_sink,
            settings_a11y_scroll_pending: false,
            insets_override: None,
            last_viewport: (390.0, 844.0),
            last_safe_area: SafeAreaMetrics::default(),
            #[cfg(not(target_family = "wasm"))]
            pending_created_docs: std::collections::HashMap::new(),
            page_editor: page_editor::EmbeddedPageEditor::default(),
            page_info_slot: page_doc_info_row::InfoSlotCache::default(),
            keyboard_toolbar_state: 0,
            card_swipe: None,
            journal_swipe: journals::JournalSwipe::default(),
            sheet_gesture: sheet_motion::SheetGesture::default(),
            public_reader: None,
            #[cfg(not(target_family = "wasm"))]
            native_media: native_media::NativeMedia::default(),
            native_export: native_export::NativeExport::default(),
            haptic: 0,
            native_auth: crate::native_auth::NativeAuth::default(),
            public_view: None,
            public_generation: 0,
            contributions,
            contrib_focus_sync: ContribFocusSync::None,
            contrib_focus_origin: None,
            a11y_bounds: shell_a11y::new_a11y_bounds(),
            search_filter_cache: search::SearchFilterCache::default(),
            notices: notices::MobileNoticeHost::new(cx),
        }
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

    pub fn clock_ms(&mut self, cx: &Context<Self>) -> f64 {
        self.now_ms(cx)
    }

    /// Whether the active sheet may own a focused text field: a built-in shell field on
    /// `search_focus`, or an input-capturing contributed overlay that takes text while focus sits
    /// on a descendant inside the overlay. The overlay wrapper itself holds the focus while no
    /// field does. For a contributed overlay the host also requires that the focused element
    /// registered the input handler of the last drawn frame, because a control inside the
    /// overlay can hold the focus without a field.
    pub fn sheet_text_field_focused(&mut self, window: &Window, cx: &App) -> bool {
        match self.state.active_sheet {
            MobileSheet::None => false,
            MobileSheet::Contributed => {
                self.contributed_sheet_takes_text()
                    && !self.contrib_sheet_focus.is_focused(window)
                    && self.contrib_sheet_focus.contains_focused(window, cx)
            }
            _ => self.search_focus.is_focused(window) && self.state.active_text_field().is_some(),
        }
    }

    /// Whether window coordinate `(x, y)` lies inside a floating shell overlay painted above the
    /// embedded page editor (such as the contributed keyboard toolbar or Edgeless selection strip).
    pub fn hit_tests_floating_overlay(&self, x: f32, y: f32) -> bool {
        let bounds = self.a11y_bounds.borrow();
        [
            "mobile.keyboard_toolbar.contrib",
            "mobile.edgeless_selection.contrib",
        ]
        .into_iter()
        .any(|id| {
            bounds.get(id).is_some_and(|rect| {
                rect.width > 0.0
                    && rect.height > 0.0
                    && x >= rect.x
                    && x <= rect.x + rect.width
                    && y >= rect.y
                    && y <= rect.y + rect.height
            })
        })
    }

    pub(crate) fn page_editor_entity(&self) -> Option<&ui::Entity<playground::PlaygroundView>> {
        self.page_editor.entity()
    }

    /// Draw again when the page editor changes what decides its keyboard toolbar, which the tab
    /// bar gives way to, also when its document did not change.
    fn follow_keyboard_toolbar(
        &mut self,
        editor: &ui::Entity<playground::PlaygroundView>,
        cx: &mut Context<Self>,
    ) {
        let state = editor.read(cx).keyboard_toolbar_notify_state();
        if std::mem::replace(&mut self.keyboard_toolbar_state, state) != state {
            cx.notify();
        }
    }

    pub(crate) fn now_ms(&mut self, cx: &Context<Self>) -> f64 {
        let now = cx.background_executor().now();
        let origin = *self.clock_origin.get_or_insert(now);
        let now_ms = now.saturating_duration_since(origin).as_secs_f64() * 1000.0;
        self.state.last_now_ms = self.state.last_now_ms.max(now_ms);
        now_ms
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
        if event.keystroke.key == "escape"
            && (self.state.cancel_discussion_confirm()
                || self.state.cloud.pending_device_revoke.take().is_some())
        {
            return cx.notify();
        }
        // A one-line field submits on `Enter`; the field of a property value drops its edit on
        // `Escape`.
        if self.state.active_marked_text_range().is_none() {
            let handled = match event.keystroke.key.as_str() {
                "enter" if !event.keystroke.modifiers.modified() => {
                    self.submit_single_line_field(cx)
                }
                "escape" if self.state.doc_property_field_shown() => {
                    self.state.cancel_doc_property_field()
                }
                "escape" if self.state.active_sheet == MobileSheet::DocInfo => {
                    self.state.dismiss_doc_property_definition()
                }
                _ => false,
            };
            if handled {
                cx.stop_propagation();
                return cx.notify();
            }
        }
        let rtl = self.state.locale().is_rtl();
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
        let a11y_bounds = self.reset_a11y_bounds();
        self.sync_export_scope(window);
        let now_ms = self.now_ms(cx);
        #[cfg(not(target_family = "wasm"))]
        self.detach_inactive_workspace(now_ms);
        self.refresh_history_revert_context();
        window.set_touch_gestures_enabled(true);
        #[cfg(not(target_family = "wasm"))]
        {
            self.cancel_media_for_hidden_page();
            self.reconcile_contributed_media();
        }
        self.reconcile_native_auth();
        if self.public_view.is_some() {
            self.dismiss_active_editor_undo(now_ms, cx);
            return self.render_public_doc_screen(window, cx);
        }
        self.resume_invite_preview(cx);
        if self.notice_detail_mounted(now_ms) {
            // The detail dialog of a notification is modal: no gesture reaches what it covers.
            window.take_touch_gestures();
        } else {
            self.update_explorer_swipe(window, now_ms);
            self.update_journal_swipe(window);
            self.sheet_gesture.update(&mut self.state, window, now_ms);
        }
        // A closed `Doc Info` writes the value that its field holds, as a blurred field does.
        if self.state.active_sheet != MobileSheet::DocInfo {
            self.commit_doc_property_field(now_ms);
        }
        #[cfg(not(target_family = "wasm"))]
        self.scan_store_database_rows(cx);
        self.state.settle_animations(now_ms);
        self.step_notices(now_ms, window, cx);
        let created = self.page_editor.drain_events(&mut self.state, now_ms);
        #[cfg(not(target_family = "wasm"))]
        if !created.is_empty() {
            self.record_created_editor_docs(created, now_ms);
        }
        #[cfg(target_family = "wasm")]
        let _ = created;
        self.sync_discussion(cx);
        let _rendering_contributions = self.rendering_contributions();
        self.sync_contributions(cx);

        let locale = self.state.locale();
        let dir = locale_format::direction(locale);
        let palette = palette_for(self.state.resolved_theme());
        let (viewport_w, viewport_h, raw_insets, safe_metrics) = self.resolve_frame_metrics(window);
        let keyboard = safe_metrics.keyboard;
        self.state.sheet_safe_top = safe_metrics.top;
        let reauth_account = self.state.cloud.first_reauth_account().cloned();
        let banner_h = if reauth_account.is_some() {
            cloud_sheets::REAUTH_BANNER_H
        } else {
            0.0
        };
        let content_w = (viewport_w - safe_metrics.left - safe_metrics.right).max(44.0);
        let avail_h = (viewport_h - safe_metrics.top - safe_metrics.bottom - banner_h).max(160.0);
        let search_focused = self.search_focus.is_focused(window);

        let chrome = self.resolve_page_chrome(viewport_w, viewport_h);
        let editor_entity = match self.state.route.clone() {
            MobileRoute::Page(doc_id) => {
                let editor = self
                    .page_editor
                    .sync(&mut self.state, &doc_id, content_w, window, cx);
                self.sync_page_info_slot(editor.as_ref(), &doc_id, window, cx);
                #[cfg(not(target_family = "wasm"))]
                self.bind_native_media(cx);
                editor
            }
            _ => {
                self.dismiss_active_editor_undo(now_ms, cx);
                None
            }
        };
        self.sync_contributions_for_frame(cx);
        self.sync_contributed_focus(editor_entity.as_ref(), now_ms, window, cx);
        // A built-in overlay sheet over the page takes focus from the editor so its keyboard goes
        // down. Contributed overlays manage focus through `ContribFocusSync` so a child input
        // inside a contributed view keeps its own focus handle.
        if self.state.active_sheet != MobileSheet::None
            && self.state.active_sheet != MobileSheet::Contributed
            && (editor_entity.is_some() || self.state.active_sheet.takes_text())
            && !self.notice_detail_mounted(now_ms)
            && !self.search_focus.is_focused(window)
        {
            window.focus(&self.search_focus, cx);
        }
        // The editor always receives the real keyboard height and clips bottom occlusion to the
        // portion that actually overlaps its embedded canvas. A non-capturing bottom dock yields
        // immediately when the keyboard rises or the user begins editing; while a bottom dock
        // remains open, suppress the keyboard toolbar so both never compete for the bottom edge.
        let editor_toolbar_visible = editor_entity.as_ref().is_some_and(|editor| {
            editor.update(cx, |pv, cx| {
                pv.sync_host_keyboard(keyboard, content_w, window, cx)
            })
        });
        let passive_dock_active = self.state.active_sheet == MobileSheet::Contributed
            && matches!(
                self.state.contrib_sheet_presentation,
                crate::contributions::ContributedPresentation::BottomDock {
                    captures_input: false
                }
            );
        let passive_dock_yielded =
            passive_dock_active && self.passive_dock_should_yield(keyboard, cx);
        if passive_dock_yielded {
            self.state.close_contributed_sheet(false, now_ms);
            self.sync_contributed_sheet(cx);
        }
        let sheet_snap = self.state.sheet_motion.snapshot_at(now_ms);
        let sheet_kind = if self.state.active_sheet != MobileSheet::None {
            self.state.active_sheet
        } else {
            self.state.closing_sheet.unwrap_or(MobileSheet::None)
        };
        let show_sheet = sheet_kind != MobileSheet::None
            && (self.state.active_sheet != MobileSheet::None || sheet_snap.is_open);
        let bottom_dock_open = show_sheet
            && sheet_kind == MobileSheet::Contributed
            && matches!(
                self.state.contrib_sheet_presentation,
                crate::contributions::ContributedPresentation::BottomDock { .. }
            );
        let suppress_keyboard_toolbar =
            bottom_dock_open || (passive_dock_active && !passive_dock_yielded);
        self.state.page_session.keyboard_toolbar_visible =
            !suppress_keyboard_toolbar && editor_toolbar_visible;
        let show_tabbar = self
            .state
            .shows_tabbar(viewport_w, viewport_h, keyboard > 0.0);
        let tab_h = if show_tabbar {
            crate::state::TAB_BAR_HEIGHT
        } else {
            0.0
        };
        let home_scope =
            (!self.contributions.header_actions.is_empty()).then(|| self.doc_scope(""));
        let mut editor_owns_bottom = false;
        let mut settings_a11y_rows = Vec::new();
        let body: ui::AnyElement = match self.state.route.clone() {
            MobileRoute::Home => home_tree::render_home(
                &mut self.state,
                &self.contributions.header_actions,
                home_scope.as_ref(),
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
                locale,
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
                locale,
                &a11y_bounds,
                cx,
            )
            .into_any_element(),
            MobileRoute::Search => search::render_search(
                &mut self.state,
                &mut self.search_filter_cache,
                self.search_focus.clone(),
                search_focused,
                avail_h,
                palette,
                dir,
                locale,
                &a11y_bounds,
                window,
                cx,
            )
            .into_any_element(),
            MobileRoute::Settings => {
                let (view, rows) = settings::render_settings(
                    &mut self.state,
                    avail_h,
                    palette,
                    dir,
                    locale,
                    &a11y_bounds,
                    cx,
                );
                settings_a11y_rows = rows;
                view.into_any_element()
            }
            MobileRoute::Page(doc_id) => {
                editor_owns_bottom =
                    editor_entity.is_some() && self.state.page_view_mode(&doc_id) == DocMode::Page;
                let page_scope = (!self.contributions.header_actions.is_empty()
                    || !self.contributions.keyboard_toolbar_actions.is_empty())
                .then(|| self.doc_scope(&doc_id));
                page::render_page(
                    &mut self.state,
                    &doc_id,
                    &self.contributions.header_actions,
                    &self.contributions.keyboard_toolbar_actions,
                    &self.contributions.editor_actions,
                    &self.contributions.visible_edgeless_selection_actions,
                    page_scope.as_ref(),
                    keyboard.max(safe_metrics.bottom),
                    (content_w, avail_h),
                    chrome,
                    editor_entity,
                    palette,
                    dir,
                    locale,
                    &a11y_bounds,
                    cx,
                )
                .into_any_element()
            }
        };

        // The cards of this frame asked for the summaries that they lack.
        #[cfg(not(target_family = "wasm"))]
        self.show_preview_cards(cx);

        // Schedule the next animation frame automatically while any transition is mid-flight.
        if self.state.has_active_animation(now_ms) {
            window.request_animation_frame();
        }

        // A Page editor keeps its keyboard toolbar and its last lines above the bottom safe area
        // and the keyboard itself, so the shell leaves that edge to it. Padding it here as well
        // would lift the toolbar by the keyboard height a second time. When the tab bar or a
        // bottom dock occupies the bottom edge (or in Edgeless mode where the canvas places its
        // controls inside the bounds it gets), the shell keeps the bottom safe area padding.
        let safe = SafeArea::resolve_logical(
            &raw_insets,
            dir,
            SafeAreaEdges {
                bottom: show_tabbar || bottom_dock_open || !editor_owns_bottom,
                ..SafeAreaEdges::all()
            },
        );

        let mut root = div()
            .id("mobile.shell.root")
            .snapshot(ui::snap_id!("mobile.shell.root"), None)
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
            .bg(app_tabs::route_background(&self.state.route, palette))
            .text_color(palette.text_primary)
            .font_family(FONT_SANS)
            .overflow_hidden()
            .children(self.passive_dock_focus_target(window));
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
                locale,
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

        let active_sheet_el = show_sheet.then(|| {
            let contributed_title =
                (sheet_kind == MobileSheet::Contributed).then(|| self.contributed_sheet_title());
            let contributed_view = (sheet_kind == MobileSheet::Contributed)
                .then(|| self.contributed_sheet_view())
                .flatten();
            let contributed_presentation = self.state.contrib_sheet_presentation;
            let overlay_safe = SafeArea::resolve_logical(&raw_insets, dir, SafeAreaEdges::all());
            sheet::render_active_sheet(
                &mut self.state,
                sheet_kind,
                contributed_title,
                contributed_view,
                contributed_presentation,
                overlay_safe,
                viewport_h,
                (safe_metrics.bottom, keyboard),
                now_ms,
                sheet_snap.progress as f32,
                sheet_snap.accepts_input,
                (&self.search_focus, search_focused),
                &self.contrib_sheet_focus,
                palette,
                dir,
                locale,
                &a11y_bounds,
                window,
                cx,
            )
        });

        let tabbar = show_tabbar
            .then(|| app_tabs::render_bottom_tabbar(&self.state, palette, dir, &a11y_bounds, cx));
        if bottom_dock_open && let Some(dock) = active_sheet_el {
            root = root.child(dock).children(tabbar);
        } else {
            root = root.children(tabbar);
            if let Some(overlay) = active_sheet_el {
                root = root.child(overlay);
            }
        }

        root = root.child(self.render_notice_layers(
            (safe_metrics.top, safe_metrics.bottom),
            (
                notices::notice_bottom_chrome(
                    safe_metrics.bottom,
                    tab_h,
                    keyboard,
                    matches!(self.state.route, MobileRoute::Page(_))
                        && self.state.page_session.keyboard_toolbar_visible,
                ),
                keyboard,
            ),
            dir,
            now_ms,
            cx,
        ));
        self.sync_a11y_tree(viewport_w, viewport_h, safe_metrics);
        root.child(self.a11y_publish_canvas(a11y_bounds, settings_a11y_rows, cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod local_time_tests {
    use std::{cell::Cell, rc::Rc};

    use affine_client::remote::{
        Comment, CommentDocMode, CommentEntry, DocHistoryEntry, InviteLinkInfo, InviteLinkTtl,
        Notification, NotificationKind, NotificationLevel, Reply, WorkspaceCapabilities,
        comment_body,
    };
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, size,
    };

    use super::*;
    use crate::state::{
        HistoryPanel, HistoryTab, MembersPanel, MobileSheet, MobileTab, RestoreStep,
    };
    use crate::{Locale, build_accessibility_tree, register_mobile_fonts, seed_showcase_state};

    const EARLY_UTC: i64 = 1_763_692_200_000;
    const LATE_UTC: i64 = 1_764_020_700_000;

    fn timestamp_fixture() -> MobileAppState {
        let mut state = seed_showcase_state(Locale::En, ui_tokens::ThemeMode::Light, "2025-11-21");
        state.switch_tab(MobileTab::Explorer, 0.0);
        for doc in state.active_workspace_mut().docs_mut() {
            doc.updated_at_ms = EARLY_UTC;
        }
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://example.com").unwrap(),
            user_id: "test-user".into(),
        };
        state.register_signed_in_account(scope.clone(), "lin@example.com", "Cloud", 0.0);
        state.discussion.inbox.supported = true;
        state.follow_inbox_account();
        let inbox = &mut state.discussion.inbox;
        inbox.started = true;
        inbox.loaded = true;
        inbox.entries.push(Notification {
            id: "notice".into(),
            kind: NotificationKind::Comment,
            level: NotificationLevel::Default,
            read: false,
            created_at_ms: EARLY_UTC,
            updated_at_ms: EARLY_UTC,
            target: Default::default(),
        });
        let entry = |id: &str, updated_at_ms| CommentEntry {
            id: id.into(),
            author: None,
            content: comment_body("Review the plan", None, CommentDocMode::Page),
            created_at_ms: EARLY_UTC,
            updated_at_ms,
        };
        state.discussion.comments.rows.threads.push(Comment {
            entry: entry("thread", EARLY_UTC),
            resolved: false,
            replies: vec![Reply {
                entry: entry("reply", LATE_UTC),
                comment_id: "thread".into(),
            }],
        });
        state.discussion.comments.loaded = true;
        state.collab.history = Some(HistoryPanel {
            workspace_id: state.active_workspace_id().into(),
            doc_id: "doc-arch".into(),
            scope: scope.clone(),
            entries: vec![DocHistoryEntry {
                timestamp_ms: EARLY_UTC,
                opaque_version_token: "v1".into(),
                editor_name: Some("Lin".into()),
                editor_avatar_url: None,
            }],
            has_more: false,
            loaded: true,
            selected: None,
            preview: Default::default(),
            snapshot: None,
            diff: None,
            tab: HistoryTab::Preview,
            restore: RestoreStep::Idle,
            message: None,
            queued: false,
        });
        state.collab.members = Some(MembersPanel {
            workspace_id: state.active_workspace_id().into(),
            workspace_name: "Test workspace".into(),
            scope,
            capabilities: Some(WorkspaceCapabilities {
                users_read: true,
                users_manage: true,
                administrators_manage: true,
                transfer_owner: true,
                is_owner: true,
                is_admin: false,
                seat_limit: None,
                member_count: 0,
                is_team: true,
                is_selfhosted: false,
            }),
            members: Vec::new(),
            total_count: 0,
            has_more: false,
            invite_link: Some(InviteLinkInfo {
                link: "https://example.com/invite/test".into(),
                expire_at_ms: EARLY_UTC,
            }),
            link_ttl: InviteLinkTtl::OneWeek,
            selected: None,
            confirm: None,
            leave: None,
            message: None,
        });
        state
    }

    #[test]
    fn explorer_and_sheet_timestamps_follow_the_host_offset_in_frames_and_history_a11y() {
        let platform = HeadlessPlatform::new(390, 844, 2.0);
        let handle = Rc::new(Cell::new(None));
        let window_out = handle.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).unwrap();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(390.0), px(844.0)),
                ))),
                ..Default::default()
            };
            window_out.set(Some(
                cx.open_window(options, |_, cx| {
                    cx.new(|cx| MobileShellView::new(timestamp_fixture(), cx))
                })
                .unwrap(),
            ));
        });
        let window = handle.take().unwrap();

        for (offset, early, late) in [
            (540, "2025-11-21 11:30", "2025-11-25 06:45"),
            (-300, "2025-11-20 21:30", "2025-11-24 16:45"),
        ] {
            let expires = affine_i18n::mobile_collab_invite_link_expires(Locale::En, &early);
            for (sheet, labels) in [
                (MobileSheet::None, &[("mobile.explorer.doc.", early)][..]),
                (
                    MobileSheet::Notifications,
                    &[("mobile.sheet.notifications.entry.0.created", early)][..],
                ),
                (
                    MobileSheet::Comments,
                    &[
                        ("mobile.sheet.comments.thread.0.updated", early),
                        ("mobile.sheet.comments.thread.0.reply.0.updated", late),
                    ][..],
                ),
                (
                    MobileSheet::History,
                    &[("mobile.sheet.history.entry.0.time", early)][..],
                ),
                (
                    MobileSheet::Members,
                    &[("mobile.sheet.members.link_expires", expires.as_str())][..],
                ),
            ] {
                app.update(|cx| {
                    window
                        .update(cx, |view, _, cx| {
                            view.state.utc_offset_minutes = offset;
                            view.state.open_sheet(sheet, 0.0);
                            view.state.settle_animations(500.0);
                            cx.notify();
                        })
                        .unwrap();
                });
                platform.windows()[0].request_frame();
                platform.run_until_parked();

                app.update(|cx| {
                    window
                        .update(cx, |view, window, _| {
                            let elements = &window.frame_snapshot().elements;
                            for (id, expected) in labels {
                                if sheet == MobileSheet::None {
                                    let timestamps: Vec<_> = elements
                                        .iter()
                                        .filter(|(key, _)| key.starts_with(id))
                                        .map(|(_, snapshot)| snapshot.text.as_deref())
                                        .collect();
                                    assert!(!timestamps.is_empty(), "no Explorer card timestamps");
                                    assert!(
                                        timestamps.iter().all(|value| *value == Some(*expected))
                                    );
                                } else {
                                    let element = elements.get(*id).unwrap_or_else(|| {
                                        panic!("{sheet:?} at offset {offset} did not render {id}")
                                    });
                                    assert_eq!(element.text.as_deref(), Some(*expected), "{id}");
                                }
                            }
                            if sheet == MobileSheet::History {
                                let tree = build_accessibility_tree(&mut view.state, 390.0, 844.0);
                                assert_eq!(
                                    tree.node("mobile.sheet.history.entry.0").unwrap().name,
                                    early
                                );
                            }
                        })
                        .unwrap();
                });
            }
        }
    }
}
