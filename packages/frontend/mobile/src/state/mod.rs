//! Deterministic mobile shell application state, isolated multi-workspace data slices,
//! 10-group settings, and `MobileBackCoordinator`.

mod block_search;
mod cloud;
mod cloud_accounts;
mod cloud_devices;
mod cloud_migration;
mod cloud_ops;
mod collab;
mod derived;
mod discussion;
mod home;
mod page_chrome;
mod page_session;
mod settings;
mod text_field;
mod workspace;

use std::ops::Range;

use affine_client::{
    BacklinksResult, BreadcrumbAction, BreadcrumbDerivation, DirectKind, DocMetaSnapshot,
    FolderForestState, LocationChoice, NavHistory, NavTarget, Origin, WeightedSearchEngine,
    WorkspaceBreadcrumbSnapshot, WorkspaceSyncStatus, nav::breadcrumb,
};
use affine_i18n::Key;
use serde::{Deserialize, Serialize};
use ui_kit::{MicroIconKind, Sheet};
use ui_tokens::ThemeMode;

pub use affine_store::directory::DocMode;
pub(crate) use cloud::{
    CLOUD_FIELD_TEXT_SIZE, avatar_initials, format_auth_error, format_client_error,
    format_revoke_auth_error,
};
pub use cloud::{
    CloudShellState, CollaboratorBadge, HostFuture, MobileAccountInfo, MobileCloudHost,
    MobileOAuthProvider, MobileReleaseChannel, SignInField, TextFieldState, WorkspaceSelectorGroup,
    is_supported_server_version, official_cloud_url, workspace_account_scope,
};
pub(crate) use cloud_accounts::workspace_pending_updates;
pub use cloud_devices::{
    PendingDeviceRevoke, PendingDeviceRevokeTarget, PendingSignOutKind, PendingWaitForSyncSignOut,
    device_sign_out_btn_id, is_current_device_session,
};
pub use cloud_migration::{
    LocalWorkspaceCopySource, StoredWorkspace, advance_enable_cloud_prepare,
};
pub(crate) use cloud_migration::{
    apply_enable_cloud_prepare_outcome, build_copy_source,
    complete_saving_local_copy_sign_out_on_host, create_remote_workspace_with_port,
    drive_enable_cloud_fenced_switch, drive_enable_cloud_initial_copy, enable_cloud_phase_step,
    poll_enable_cloud_switch_step, prepare_and_create_on_host,
};
pub use collab::{
    CollabMessage, CollabState, HISTORY_PAGE_SIZE, HistoryPanel, HistoryTab, INVITE_LINK_TTLS,
    InvitePanel, InviteResult, LeaveChoice, LeaveStep, MEMBER_PAGE_SIZE, MemberAction,
    MembersPanel, RestoreStep, SharePanel, collab_error_text, member_display_name, role_label,
    status_label, ttl_key, ttl_label,
};
pub use derived::WorkStats;
pub(crate) use derived::cached;
pub use discussion::{
    COMMENT_PAGE_SIZE, CommentComposer, CommentFilter, CommentRef, CommentsPanel, DiscussionState,
    NOTIFICATION_PAGE_SIZE, NotificationEmptyStatus, NotificationInbox, NotificationJump,
};
use home::HomeState;
pub(crate) use home::{NEW_PAGE_ID, TAB_BAR_HEIGHT};
pub use page_chrome::{
    IMMERSIVE_CHROME_HIDE_MS, IMMERSIVE_TAP_SLOP, ImmersiveTap, JournalActivity,
    PAGE_TITLE_SCROLL_Y,
};
pub use page_session::{DocAction, PageSession, TocEntry, VIEW_MODE_SWITCH};
pub use settings::{
    EDITOR_VERSION_ROW_ID, ExperimentalFlag, SettingRowInteraction, SettingsGroupId,
    SettingsOthersLink, SettingsState, ThemePreference,
};
pub use text_field::FieldScroll;
pub(crate) use text_field::{CaretMove, SEARCH_TEXT_SIZE, TextFieldMut, utf16_to_byte};
pub use workspace::{
    DocRole, MobileCollection, MobileDocBlock, MobileDocProperty, MobileDocRecord, WorkspaceData,
    WorkspaceSummary,
};
pub(crate) use workspace::{NavigationTargets, stored_doc_time};

use crate::contributions::ContributedPresentation;
pub(crate) use block_search::BlockRow;
pub use block_search::{BLOCK_HIT_LIMIT, BlockSearch, BlockSearchFuture, BlockSearchState};
use ui_i18n::Locale;

/// Top-level bottom tab bar slots (4-TabBar).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MobileTab {
    Home,
    Explorer,
    Journals,
    Search,
}

impl MobileTab {
    pub const ALL: [Self; 4] = [Self::Home, Self::Explorer, Self::Journals, Self::Search];

    pub const fn micro_icon(self) -> MicroIconKind {
        match self {
            Self::Home => MicroIconKind::Home,
            Self::Explorer => MicroIconKind::Explorer,
            Self::Journals => MicroIconKind::Journals,
            Self::Search => MicroIconKind::Search,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Home => "mobile.tab.home",
            Self::Explorer => "mobile.tab.explorer",
            Self::Journals => "mobile.tab.journals",
            Self::Search => "mobile.tab.search",
        }
    }
}

/// Active screen route in the mobile shell.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MobileRoute {
    Home,
    Explorer,
    Journals,
    Search,
    Page(String),
    Settings,
}

impl MobileRoute {
    /// Whether this route can show the tab bar while the software keyboard is down.
    pub fn shows_tabbar(&self, keyboard_visible: bool) -> bool {
        !keyboard_visible
            && matches!(
                self,
                Self::Home | Self::Explorer | Self::Journals | Self::Search | Self::Page(_)
            )
    }
}

/// Active modal bottom sheet presented above the mobile shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MobileSheet {
    None,
    WorkspaceSelector,
    DocActions,
    ExplorerDocActions,
    LocationAndTrail,
    ConfirmDeleteDoc,
    ConfirmTrashDoc,
    Toc,
    JournalConflicts,
    JournalConflictOps,
    Experimental,
    DocInfo,
    SignIn,
    AddServer,
    Account,
    ConfirmSignOut,
    EnableCloud,
    Members,
    InviteAccept,
    Share,
    History,
    Export,
    Comments,
    Notifications,
    JournalActivity,
    Contributed,
}

impl MobileSheet {
    /// Title of the sheet header and its accessibility dialog.
    pub fn title(self, locale: Locale) -> &'static str {
        match self {
            Self::WorkspaceSelector => Key::MobileShellSwitchWorkspace.t(locale),
            Self::ExplorerDocActions | Self::DocActions => {
                Key::MobileShellDocActionsTitle.t(locale)
            }
            Self::LocationAndTrail => Key::MobileShellLocationTrailTitle.t(locale),
            Self::ConfirmDeleteDoc => Key::MobileShellConfirmDeleteTitle.t(locale),
            Self::ConfirmTrashDoc => Key::MobileShellConfirmTrashTitle.t(locale),
            Self::Toc => Key::MobileShellTocTitle.t(locale),
            Self::JournalConflicts | Self::JournalConflictOps => {
                Key::MobileShellJournalConflicts.t(locale)
            }
            Self::Experimental => Key::MobileShellExperimentalFeatures.t(locale),
            Self::DocInfo => Key::MobileShellViewInfo.t(locale),
            Self::SignIn => Key::MobileShellSignInTitle.t(locale),
            Self::AddServer => Key::MobileShellAddServerTitle.t(locale),
            Self::Account => Key::MobileShellAccountTitle.t(locale),
            Self::ConfirmSignOut => Key::MobileShellConfirmSignOutTitle.t(locale),
            Self::EnableCloud => Key::MobileShellEnableCloudTitle.t(locale),
            Self::Members => Key::MobileCollabMembersTitle.t(locale),
            Self::InviteAccept => Key::MobileCollabInviteAcceptTitle.t(locale),
            Self::Share => Key::MobileCollabShareTitle.t(locale),
            Self::History => Key::MobileCollabHistoryTitle.t(locale),
            Self::Export => Key::MobileShellExportTitle.t(locale),
            Self::Comments => Key::MobileDiscussionCommentsTitle.t(locale),
            Self::Notifications => Key::MobileDiscussionNotificationsTitle.t(locale),
            Self::JournalActivity => Key::MobileShellTodayActivity.t(locale),
            Self::Contributed | Self::None => "",
        }
    }

    /// Whether the sheet has a text field that takes the focus of the shell.
    pub const fn takes_text(self) -> bool {
        matches!(
            self,
            Self::SignIn | Self::AddServer | Self::Members | Self::Comments
        )
    }
}

/// Heights of the open sheet's scroll viewport and content, measured at paint time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SheetScrollExtent {
    pub viewport: f32,
    pub content: f32,
}

impl SheetScrollExtent {
    pub fn max_scroll(self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }
}

/// Result of dispatching a platform back gesture through [`MobileBackCoordinator`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackOutcome {
    ClosedSheet(MobileSheet),
    ClearedPageOverlay,
    /// A sheet dropped the confirmation that it showed and stays open.
    CancelledConfirmation,
    NavigatedBack,
    YieldToHostExit,
}

/// Priority back-gesture coordinator:
/// 1. Cancel the confirmation of an open sheet, else dismiss the sheet.
/// 2. Dismiss in-page overlay or text selection.
/// 3. Step backward through `NavHistory::back()`.
/// 4. Yield to host platform to exit/background the app.
pub struct MobileBackCoordinator;

impl MobileBackCoordinator {
    pub fn handle_back(state: &mut MobileAppState, now_ms: f64) -> BackOutcome {
        state.last_now_ms = now_ms;
        if state.cancel_discussion_confirm() {
            return BackOutcome::CancelledConfirmation;
        }
        if state.active_sheet == MobileSheet::Contributed
            && state.contrib_sheet_presentation.captures_input()
            && state.contrib_sub_overlay_active
        {
            state.contrib_sub_overlay_active = false;
            state.contrib_sub_overlay_cancelled = true;
            return BackOutcome::CancelledConfirmation;
        }
        if state.active_sheet_captures_input() {
            let closed = state.active_sheet;
            if closed == MobileSheet::Contributed
                && !state.contrib_sheet_presentation.animates_slide()
            {
                state.close_contributed_sheet(false, now_ms);
            } else {
                state.close_sheet(now_ms);
            }
            return BackOutcome::ClosedSheet(closed);
        }
        if state.page_overlay_active {
            state.page_overlay_active = false;
            return BackOutcome::ClearedPageOverlay;
        }
        if state.active_workspace().history.can_back() {
            state.active_workspace_mut().history.back();
            state.sync_route_from_history();
            return BackOutcome::NavigatedBack;
        }
        BackOutcome::YieldToHostExit
    }
}

/// Complete deterministic state of the L4 mobile shell.
pub struct MobileAppState {
    pub workspace_store: Vec<WorkspaceData>,
    pub active_workspace_idx: usize,
    pub active_tab: MobileTab,
    pub route: MobileRoute,
    pub active_sheet: MobileSheet,
    /// Retains the sheet kind while its closing transition finishes so content never flashes empty.
    pub closing_sheet: Option<MobileSheet>,
    /// Whether an open contributed bottom sheet currently has a sub-picker that intercepts back.
    pub(crate) contrib_sub_overlay_active: bool,
    /// Set by `MobileBackCoordinator` when back cancels a contributed sub-picker; drained on sync.
    pub(crate) contrib_sub_overlay_cancelled: bool,
    /// Localized title of the open contributed bottom sheet for accessibility tree publication.
    pub(crate) contrib_sheet_title: Option<&'static str>,
    /// Presentation strategy of the open or closing contributed overlay.
    pub(crate) contrib_sheet_presentation: ContributedPresentation,
    /// Document ID bound when a non-capturing contributed dock opened or switched in place.
    pub(crate) contrib_sheet_bound_doc_id: Option<String>,
    /// Visible contributed Home header `(id, label)` actions for accessibility tree publication.
    pub(crate) contrib_home_header_a11y: Vec<(&'static str, &'static str)>,
    /// Visible contributed Page header `(id, label)` actions for accessibility tree publication.
    pub(crate) contrib_page_header_a11y: Vec<(&'static str, &'static str)>,
    /// Visible contributed `KeyboardToolbar` `(id, label)` actions for accessibility tree publication.
    pub(crate) contrib_keyboard_toolbar_a11y: Vec<(&'static str, &'static str)>,
    /// Scoped `(workspace_id, doc_id)` awaiting confirmation in `MobileSheet::ConfirmDeleteDoc`
    /// or `MobileSheet::ConfirmTrashDoc`.
    pub pending_delete_target: Option<(String, String)>,
    /// Accessibility node ID of the control that opened the active sheet (restored on close).
    pub sheet_trigger_a11y_id: Option<String>,
    /// Active semantic focus target exported into `AccessibilityTree`.
    pub focused_a11y_id: Option<String>,
    pub sheet_motion: Sheet,
    pub tab_anim_start_ms: f64,
    pub(crate) last_now_ms: f64,
    pub page_overlay_active: bool,
    pub explorer_scroll_y: f32,
    pub explorer_scroll_by_seq: std::collections::HashMap<u64, f32>,
    pub home_scroll_y: f32,
    pub(crate) home: HomeState,
    pub search_scroll_y: f32,
    pub settings_scroll_y: f32,
    pub page_scroll_y: f32,
    pub sheet_scroll_y: f32,
    /// Measured scroll viewport and content heights of the open sheet.
    pub sheet_extent: SheetScrollExtent,
    /// Top safe area of the frame, which no sheet panel enters.
    pub sheet_safe_top: f32,
    pub today_date: String,
    /// Local UTC offset of the host in minutes, which places times on local calendar days.
    pub utc_offset_minutes: i32,
    pub selected_journal_date: String,
    pub search_query: String,
    pub search_selection: Range<usize>,
    pub search_reversed: bool,
    pub search_preedit: Option<Range<usize>>,
    pub search_scroll: FieldScroll,
    pub search_engine: WeightedSearchEngine,
    /// Block hits of the `Search` route from the host's block search.
    pub block_search: BlockSearchState,
    pub settings: SettingsState,
    pub system_dark: bool,
    pub font_scale: f32,
    pub page_session: PageSession,
    pub cloud: CloudShellState,
    pub collab: CollabState,
    pub discussion: DiscussionState,
    pub(crate) export: crate::export::ExportState,
    /// Contributed rows of the `DocActions` sheet, after the built-in rows before `Export`.
    pub(crate) context_actions: Vec<DocAction>,
    pub(crate) telemetry: crate::telemetry_hub::TelemetryHub,
}

impl MobileAppState {
    pub fn resolved_theme(&self) -> ThemeMode {
        self.settings.theme_preference.resolve(self.system_dark)
    }

    pub fn locale(&self) -> Locale {
        self.settings.locale
    }

    /// Borrow the active workspace slice (single source of truth in `workspace_store`).
    pub fn active_workspace(&self) -> &WorkspaceData {
        &self.workspace_store[self.active_workspace_idx]
    }

    /// Mutably borrow the active workspace slice (single source of truth in `workspace_store`).
    pub fn active_workspace_mut(&mut self) -> &mut WorkspaceData {
        &mut self.workspace_store[self.active_workspace_idx]
    }

    /// Switch to workspace `idx` in place without cloning workspace slices.
    pub fn select_workspace(&mut self, idx: usize, now_ms: f64) {
        if idx >= self.workspace_store.len() || idx == self.active_workspace_idx {
            self.close_sheet(now_ms);
            return;
        }
        self.active_workspace_idx = idx;
        self.home = HomeState::default();
        self.page_session = PageSession::default();
        self.cloud.clear_collaborators();
        self.selected_journal_date = self.today_date.clone();
        self.search_query.clear();
        self.search_selection = 0..0;
        self.search_preedit = None;
        self.page_overlay_active = false;
        self.pending_delete_target = None;
        self.explorer_scroll_y = 0.0;
        self.explorer_scroll_by_seq.clear();
        self.home_scroll_y = 0.0;
        self.search_scroll_y = 0.0;
        self.sync_route_from_history();
        self.close_sheet(now_ms);
    }

    /// Navigate backward to `parent_target` by popping the stack when `parent_target` is
    /// immediately behind the current entry (or replacing in-place when entered deeply),
    /// never pushing a duplicate entry onto `history`.
    pub fn navigate_back_or_replace(&mut self, parent_target: NavTarget, now_ms: f64) {
        if self.active_sheet != MobileSheet::None {
            self.close_sheet(now_ms);
            return;
        }
        let ws = self.active_workspace_mut();
        if ws
            .history
            .peek_back()
            .is_some_and(|prev| prev.target == parent_target && prev.scope == ws.scope)
        {
            ws.history.pop_back();
            self.sync_route_from_history();
        } else {
            let scope = ws.scope.clone();
            ws.history.replace_current(
                scope,
                parent_target,
                Origin::Direct(DirectKind::AllDocs),
                None,
            );
            self.sync_route_from_history();
        }
    }

    /// True while a sheet transition is in progress at `now_ms`.
    pub fn has_active_animation(&self, now_ms: f64) -> bool {
        self.sheet_motion.is_animating(now_ms)
    }

    /// Push `target` onto `history` unless it already sits at the top of the active scope.
    pub fn navigate_target(&mut self, target: NavTarget, origin: Origin) {
        let already_current = {
            let ws = self.active_workspace();
            ws.history
                .current()
                .is_some_and(|cur| cur.target == target && cur.scope == ws.scope)
        };
        if already_current {
            self.sync_route_from_history();
            return;
        }
        self.save_current_explorer_scroll();
        let ws = self.active_workspace_mut();
        let scope = ws.scope.clone();
        ws.history.push(scope, target, origin, None);
        self.explorer_scroll_y = 0.0;
        self.sync_route_from_history();
    }

    pub fn switch_tab(&mut self, tab: MobileTab, now_ms: f64) {
        self.save_current_explorer_scroll();
        self.active_tab = tab;
        self.tab_anim_start_ms = now_ms;
        self.explorer_scroll_y = 0.0;
        let target = match tab {
            MobileTab::Home => NavTarget::Home,
            MobileTab::Explorer => NavTarget::AllDocs,
            MobileTab::Journals => NavTarget::Journals,
            MobileTab::Search => NavTarget::Search,
        };
        self.route = match tab {
            MobileTab::Home => MobileRoute::Home,
            MobileTab::Explorer => MobileRoute::Explorer,
            MobileTab::Journals => MobileRoute::Journals,
            MobileTab::Search => MobileRoute::Search,
        };
        self.block_search.sent = None;
        self.last_now_ms = now_ms;
        self.settle_route_change(now_ms);
        crate::telemetry_hub::route_entered(self, true);
        let already_same_root = {
            let ws = self.active_workspace();
            ws.history
                .current()
                .is_some_and(|e| e.target == target && e.scope == ws.scope)
                && !ws.history.can_back()
        };
        if already_same_root {
            self.restore_current_explorer_scroll();
            return;
        }
        // Switching top-level root tabs resets the root history stack so platform Back
        // cleanly yields to host exit instead of cycling across previously visited root tabs.
        self.active_workspace_mut().history = NavHistory::new();
        self.explorer_scroll_by_seq.clear();
        self.home_scroll_y = 0.0;
        self.search_scroll_y = 0.0;
        self.settings_scroll_y = 0.0;
        let ws = self.active_workspace_mut();
        let scope = ws.scope.clone();
        ws.history
            .push(scope, target, Origin::Direct(DirectKind::Home), None);
    }

    pub fn open_doc(&mut self, doc_id: &str, origin: Origin) {
        self.page_scroll_y = 0.0;
        self.navigate_target(NavTarget::Doc(doc_id.to_string()), origin);
    }

    /// Open a document from All Docs.
    pub fn open_document(&mut self, doc_id: &str, _now_ms: f64) {
        self.open_doc(doc_id, Origin::Direct(DirectKind::AllDocs));
    }

    /// Update the active workspace's live sync status indicator.
    pub fn set_sync_status(&mut self, status: WorkspaceSyncStatus) {
        self.active_workspace_mut().sync_status = status;
    }

    pub fn open_settings(&mut self) {
        self.navigate_target(NavTarget::Settings, Origin::Direct(DirectKind::Home));
    }

    /// Whether an active sheet currently owns input focus and intercepts back navigation.
    pub fn active_sheet_captures_input(&self) -> bool {
        match self.active_sheet {
            MobileSheet::None => false,
            MobileSheet::Contributed => self.contrib_sheet_presentation.captures_input(),
            _ => true,
        }
    }

    /// Whether an active sheet currently isolates background hit-testing and accessibility nodes.
    pub fn active_sheet_isolates_background(&self) -> bool {
        match self.active_sheet {
            MobileSheet::None => false,
            MobileSheet::Contributed => self.contrib_sheet_presentation.isolates_background(),
            _ => true,
        }
    }

    pub(crate) fn open_contributed_sheet(
        &mut self,
        presentation: ContributedPresentation,
        bound_doc_id: Option<String>,
        animate: bool,
        now_ms: f64,
    ) {
        self.contrib_sheet_presentation = presentation;
        self.contrib_sheet_bound_doc_id = bound_doc_id;
        self.open_sheet_from(MobileSheet::Contributed, None, now_ms);
        if !presentation.isolates_background() {
            self.focused_a11y_id = None;
        }
        if !animate {
            self.sheet_motion
                .settle(now_ms + ui_kit::SWIPE_DIALOG_OPEN_MS + 1.0);
        }
    }

    pub(crate) fn close_contributed_sheet(&mut self, animate: bool, now_ms: f64) {
        self.close_sheet(now_ms);
        self.contrib_sheet_bound_doc_id = None;
        if !animate {
            self.sheet_motion
                .settle(now_ms + ui_kit::SWIPE_DIALOG_CLOSE_MS + 1.0);
            self.closing_sheet = None;
        }
    }

    pub fn open_sheet(&mut self, sheet: MobileSheet, now_ms: f64) {
        self.open_sheet_from(sheet, None, now_ms);
    }

    pub fn open_sheet_from(
        &mut self,
        sheet: MobileSheet,
        trigger_a11y_id: Option<&str>,
        now_ms: f64,
    ) {
        self.last_now_ms = now_ms;
        if sheet != MobileSheet::Contributed {
            self.contrib_sheet_presentation = ContributedPresentation::BottomSheet;
            self.contrib_sheet_bound_doc_id = None;
        }
        self.page_session.doc_info = if sheet == MobileSheet::DocInfo {
            self.page_doc_id().map(str::to_owned).map(|doc_id| {
                let breadcrumb = self.derive_breadcrumb();
                let backlinks = self.backlinks_for(&doc_id);
                page_session::DocInfoContext {
                    doc_id,
                    breadcrumb,
                    backlinks,
                    backlinks_collapsed: false,
                    outgoing_collapsed: false,
                    properties_expanded: false,
                }
            })
        } else {
            None
        };
        if self.active_sheet == MobileSheet::Export || sheet == MobileSheet::Export {
            self.export.reset();
        }
        self.cloud.pending_device_revoke = None;
        self.active_sheet = sheet;
        self.closing_sheet = None;
        self.sheet_scroll_y = 0.0;
        self.sheet_extent = SheetScrollExtent::default();
        self.sheet_trigger_a11y_id = trigger_a11y_id.map(str::to_string);
        self.focused_a11y_id = Some("app.sheet.dialog".to_string());
        self.sheet_motion.open(now_ms);
        crate::telemetry_hub::sheet_toggled(self, sheet, true);
    }

    pub fn close_sheet(&mut self, now_ms: f64) {
        self.last_now_ms = now_ms;
        if self.active_sheet != MobileSheet::None {
            let closed = self.active_sheet;
            self.closing_sheet = Some(closed);
            self.active_sheet = MobileSheet::None;
            self.release_collab_sheet(closed);
            self.release_discussion_sheet(closed);
            if closed == MobileSheet::Export {
                self.export.reset();
            }
            self.pending_delete_target = None;
            self.cloud.pending_device_revoke = None;
            self.contrib_sub_overlay_active = false;
            self.focused_a11y_id = self.sheet_trigger_a11y_id.take();
            self.sheet_motion.close(now_ms);
            crate::telemetry_hub::sheet_toggled(self, closed, false);
        }
    }

    pub fn settle_animations(&mut self, now_ms: f64) {
        self.last_now_ms = now_ms;
        self.sheet_motion.settle(now_ms);
        if !self.sheet_motion.snapshot_at(now_ms).is_open {
            self.closing_sheet = None;
            if self.active_sheet != MobileSheet::DocInfo {
                self.page_session.doc_info = None;
            }
            if self.active_sheet != MobileSheet::JournalActivity {
                self.page_session.journal_activity = None;
            }
        }
    }

    pub fn pick_location(&mut self, seq: u64, choice: Option<LocationChoice>, now_ms: f64) {
        self.active_workspace_mut()
            .history
            .pick_location(seq, choice);
        self.close_sheet(now_ms);
    }

    pub fn click_breadcrumb(&mut self, action: &BreadcrumbAction, now_ms: f64) {
        self.click_breadcrumb_from(action, None, now_ms);
    }

    pub fn click_breadcrumb_from(
        &mut self,
        action: &BreadcrumbAction,
        trigger_a11y_id: Option<&str>,
        now_ms: f64,
    ) {
        match action {
            BreadcrumbAction::OpenLocationSheet { owner_seq } => {
                let fallback = format!("breadcrumb.slot.switcher:{owner_seq}");
                let trigger = trigger_a11y_id.unwrap_or(&fallback);
                self.open_sheet_from(MobileSheet::LocationAndTrail, Some(trigger), now_ms);
            }
            _ => {
                let clicked = {
                    let ws = self.active_workspace_mut();
                    let scope = ws.scope.clone();
                    ws.history
                        .click_breadcrumb_ancestor(action, scope)
                        .is_some()
                };
                if clicked {
                    self.sync_route_from_history();
                }
            }
        }
    }

    pub fn sync_route_from_history(&mut self) {
        let Some(target) = self
            .active_workspace()
            .history
            .current()
            .map(|e| e.target.clone())
        else {
            return;
        };
        match target {
            NavTarget::Home => {
                self.active_tab = MobileTab::Home;
                self.route = MobileRoute::Home;
            }
            NavTarget::AllDocs
            | NavTarget::Folder(_)
            | NavTarget::Collection(_)
            | NavTarget::Tag(_)
            | NavTarget::Trash => {
                self.active_tab = MobileTab::Explorer;
                self.route = MobileRoute::Explorer;
            }
            NavTarget::Journals => {
                self.active_tab = MobileTab::Journals;
                self.route = MobileRoute::Journals;
            }
            NavTarget::Search => {
                self.active_tab = MobileTab::Search;
                self.route = MobileRoute::Search;
            }
            NavTarget::Doc(id) => {
                let ws = self.active_workspace_mut();
                if ws.doc(&id).is_some_and(|doc| !doc.trashed)
                    && ws.recent_doc_ids.first() != Some(&id)
                {
                    ws.recent_doc_ids.retain(|recent| recent != &id);
                    ws.recent_doc_ids.insert(0, id.clone());
                    ws.recent_doc_ids.truncate(3);
                }
                self.route = MobileRoute::Page(id);
            }
            NavTarget::Settings => {
                self.route = MobileRoute::Settings;
            }
        }
        let now_ms = self.last_now_ms;
        self.settle_route_change(now_ms);
        self.restore_current_explorer_scroll();
        crate::telemetry_hub::route_entered(self, false);
    }

    pub fn breadcrumb_snapshot(&mut self) -> WorkspaceBreadcrumbSnapshot {
        let locale = self.locale();
        let ws = self.active_workspace_mut();
        let forest =
            ws.folder_cache
                .resolve(ws.folders_resolved, ws.folder_revision, &ws.folder_rows);
        let docs = ws
            .docs()
            .iter()
            .map(|d| {
                (
                    d.id.clone(),
                    DocMetaSnapshot {
                        title: d.display_title(locale),
                        trashed: d.trashed,
                        journal_date: d.journal_date.clone(),
                        revoked_or_deleted: false,
                    },
                )
            })
            .collect();
        WorkspaceBreadcrumbSnapshot {
            folders_resolved: ws.folders_resolved,
            forest,
            docs,
            collections: ws
                .collections
                .iter()
                .map(|c| (c.id.clone(), c.name.clone()))
                .collect(),
            tags: ws.tags.iter().cloned().collect(),
        }
    }

    pub fn derive_breadcrumb(&mut self) -> BreadcrumbDerivation {
        let snapshot = self.cached_breadcrumb_snapshot();
        breadcrumb::derive(&self.active_workspace().history, &snapshot)
    }

    pub fn backlinks_for(&self, doc_id: &str) -> BacklinksResult {
        let ws = self.active_workspace();
        ws.derived
            .backlinks_builds
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let live_clocks = self.live_doc_clocks();
        ws.link_graph
            .backlinks(doc_id, &live_clocks, ws.workspace_index_seeded, None)
    }

    pub fn doc_by_id(&self, id: &str) -> Option<&MobileDocRecord> {
        self.active_workspace().doc(id)
    }

    pub fn forest_state(&mut self) -> FolderForestState {
        let ws = self.active_workspace_mut();
        ws.folder_cache
            .resolve(ws.folders_resolved, ws.folder_revision, &ws.folder_rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::showcase::seed_showcase_state;

    #[test]
    fn back_coordinator_follows_strict_consumption_priority() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        state.page_overlay_active = true;
        state.open_sheet(MobileSheet::LocationAndTrail, 100.0);

        assert_eq!(
            MobileBackCoordinator::handle_back(&mut state, 120.0),
            BackOutcome::ClosedSheet(MobileSheet::LocationAndTrail)
        );
        assert_eq!(
            MobileBackCoordinator::handle_back(&mut state, 140.0),
            BackOutcome::ClearedPageOverlay
        );
        assert_eq!(
            MobileBackCoordinator::handle_back(&mut state, 160.0),
            BackOutcome::NavigatedBack
        );
        assert_eq!(state.route, MobileRoute::Home);
        assert_eq!(
            MobileBackCoordinator::handle_back(&mut state, 180.0),
            BackOutcome::YieldToHostExit
        );
    }

    #[test]
    fn settings_has_10_groups_clean_defaults_and_never_exposes_enable_editor_rtl() {
        let settings = SettingsState::default();
        assert_eq!(SettingsGroupId::ALL.len(), 11);
        assert_eq!(settings.app_version, "0.27.5");
        assert_eq!(settings.editor_version, "0.27.5");
        assert_eq!(
            settings.editor_font_style,
            playground::EditorFontStyle::Sans
        );
        assert!(settings.account_email.is_empty());
        assert_eq!(settings.account_plan, "Free");
        assert!(!settings.enable_mobile_edgeless_editing);
        assert!(
            ExperimentalFlag::ALL
                .iter()
                .all(|flag| flag.key() != "enable_editor_rtl" && !settings.flag(*flag))
        );
    }

    #[test]
    fn settings_rows_show_honest_values_and_open_their_sheets() {
        use affine_client::WorkspaceSyncStatus;

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.open_settings();
        let rows: [(SettingsGroupId, &str, &str, Option<MobileSheet>); 6] = [
            (
                SettingsGroupId::Account,
                "mobile.settings.row.account",
                "Sign in",
                Some(MobileSheet::SignIn),
            ),
            (
                SettingsGroupId::Workspace,
                "mobile.settings.row.workspace",
                "AFFiNE Core",
                Some(MobileSheet::WorkspaceSelector),
            ),
            (
                SettingsGroupId::SyncOffline,
                "mobile.settings.group.5",
                "Offline",
                None,
            ),
            (
                SettingsGroupId::Storage,
                "mobile.settings.group.6",
                "On this device",
                None,
            ),
            (
                SettingsGroupId::Notifications,
                "mobile.settings.group.7",
                "Off",
                None,
            ),
            (
                SettingsGroupId::Experimental,
                "mobile.settings.row.experimental",
                "0 of 1 on",
                Some(MobileSheet::Experimental),
            ),
        ];
        for (group, id, value, sheet) in rows {
            assert_eq!(
                (
                    group.a11y_id().as_str(),
                    state.setting_value(group).as_str()
                ),
                (id, value)
            );
            assert_eq!(state.activate_setting(group, 10.0), sheet.is_some(), "{id}");
            assert_eq!(
                state.active_sheet,
                sheet.unwrap_or(MobileSheet::None),
                "{id}"
            );
            assert_eq!(state.sheet_trigger_a11y_id.as_deref(), sheet.map(|_| id));
            state.close_sheet(20.0);
        }
        state.set_sync_status(WorkspaceSyncStatus::Syncing { pending_updates: 3 });
        assert_eq!(
            state.setting_value(SettingsGroupId::SyncOffline),
            "Syncing (3)"
        );
        state.toggle_experimental_flag(ExperimentalFlag::MobileEdgelessEditing);
        assert_eq!(
            state.setting_value(SettingsGroupId::Experimental),
            "1 of 1 on"
        );
    }

    #[test]
    fn switching_workspaces_isolates_docs_backlinks_and_history() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        assert_eq!(state.active_workspace_id(), "ws-mobile-rust");
        assert_eq!(state.backlinks_for("doc-arch").items.len(), 2);

        state.select_workspace(1, 50.0);
        assert_eq!(state.active_workspace_id(), "ws-personal");
        assert!(state.doc_by_id("doc-arch").is_none());
        assert!(state.doc_by_id("doc-personal-1").is_some());
        assert_eq!(state.backlinks_for("doc-personal-1").items.len(), 1);
        assert_eq!(state.route, MobileRoute::Home);
        assert_eq!(
            MobileBackCoordinator::handle_back(&mut state, 60.0),
            BackOutcome::YieldToHostExit
        );
    }
}
