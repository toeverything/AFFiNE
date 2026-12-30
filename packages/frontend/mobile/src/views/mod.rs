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
mod link_preview;
mod media_ingest;
mod members_sheet;
mod mentions;
mod native_export;
#[cfg(not(target_family = "wasm"))]
mod native_media;
mod notices;
mod notifications_sheet;
mod page;
mod page_content;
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
mod shell_render;
mod shell_text_input;
mod sign_in_sheet;
mod toc_sheet;
mod touch_strokes;
mod workspace_avatar;
mod workspace_selector;

pub(crate) use doc_info_editors::property_wire_name;
pub(crate) use doc_info_sheet::{
    DOC_INFO_BACKLINKS_ID, OUTGOING_LINKS_ID, doc_info_crumb_label, doc_info_outgoing_id,
    doc_info_tag_id, doc_info_times,
};
pub(crate) use journals::{
    DAY_CELL_H, DAY_TARGET_H, JOURNAL_MONTH_VIEWPORT, JOURNALS_WEEK_STRIP, day_target_inset,
    format_local_ms, journal_day_start_ms, journal_month_viewport_height, month_weeks,
    shift_iso_date, shift_iso_month, week_days_for_date,
};
pub use link_preview::LinkPreviewPorts;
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
    App, Context, Direction, EntityInputHandler, FocusHandle, Focusable, KeyDownEvent, Styled,
    TextAlign, Window, WindowInsets, div,
};

pub(super) use crate::a11y::{
    A11yBoundsMap, a11y_bounds_probe, a11y_bounds_probe_border, apply_measured_bounds,
};
pub(super) use crate::state::utf16_to_byte;
use crate::{
    a11y::SafeAreaMetrics,
    state::{CaretMove, MobileAppState, MobileSheet},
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
    pub(in crate::views) card_strokes: touch_strokes::TouchStrokeClaims,
    /// Start of a horizontal swipe or pointer drag on the week strip of `Journals`.
    pub(in crate::views) journal_swipe: journals::JournalSwipe,
    sheet_gesture: sheet_motion::SheetGesture,
    pub(crate) public_reader: Option<crate::public_reader::SharedPublicReader>,
    pub(crate) link_preview_ports: Option<LinkPreviewPorts>,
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
            card_strokes: touch_strokes::TouchStrokeClaims::default(),
            journal_swipe: journals::JournalSwipe::default(),
            sheet_gesture: sheet_motion::SheetGesture::default(),
            public_reader: None,
            link_preview_ports: None,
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
        AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, px,
        size,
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
