//! Deterministic mobile shell application state, isolated multi-workspace data slices,
//! 10-group settings, and `MobileBackCoordinator`.

mod cloud;
mod cloud_accounts;
mod cloud_migration;
mod cloud_ops;
mod collab;
mod derived;
mod page_session;
mod text_field;
mod workspace;

use std::ops::Range;

use affine_client::{
    BacklinksResult, BreadcrumbAction, BreadcrumbDerivation, DirectKind, DocMetaSnapshot,
    FolderForestState, LocationChoice, NavHistory, NavTarget, Origin, WeightedSearchEngine,
    WorkspaceBreadcrumbSnapshot, WorkspaceSyncStatus, nav::breadcrumb,
};
use serde::{Deserialize, Serialize};
use ui_kit::{MicroIconKind, Sheet};
use ui_tokens::ThemeMode;

pub use affine_store::directory::DocMode;
pub(crate) use cloud::{
    CLOUD_FIELD_TEXT_SIZE, avatar_initials, enable_cloud_phase_step, format_auth_error,
    format_client_error,
};
pub use cloud::{
    CloudShellState, CollaboratorBadge, HostFuture, MobileAccountInfo, MobileCloudHost,
    MobileOAuthProvider, MobileReleaseChannel, SignInField, TextFieldState, WorkspaceDrawerGroup,
    is_supported_server_version, official_cloud_url, workspace_account_scope,
};
pub(crate) use cloud_accounts::workspace_pending_updates;
pub use cloud_migration::{
    LocalWorkspaceCopySource, StoredWorkspace, advance_enable_cloud_prepare,
};
pub(crate) use cloud_migration::{
    apply_enable_cloud_prepare_outcome, build_copy_source,
    complete_saving_local_copy_sign_out_on_host, create_remote_workspace_with_port,
    drive_enable_cloud_fenced_switch, drive_enable_cloud_initial_copy,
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
pub use page_session::{DocAction, PageSession, TocEntry, VIEW_MODE_SWITCH};
pub use text_field::FieldScroll;
pub(crate) use text_field::{
    CaretMove, DRAWER_FILTER_TEXT_SIZE, SEARCH_TEXT_SIZE, TextFieldMut, utf16_to_byte,
};
pub use workspace::{
    MobileCollection, MobileDocBlock, MobileDocRecord, WorkspaceData, WorkspaceSummary,
};

use crate::strings::{MobileLocale, MobileStrings};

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
    /// Whether the bottom TabBar shows: on the tab routes only, and never while the software
    /// keyboard is up (`0.27.5` `AppTabs` hides itself while `VirtualKeyboardService.visible$`).
    pub fn shows_tabbar(&self, keyboard_visible: bool) -> bool {
        !keyboard_visible
            && matches!(
                self,
                Self::Home | Self::Explorer | Self::Journals | Self::Search
            )
    }
}

/// Active modal bottom sheet or drawer presented above the mobile shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MobileSheet {
    None,
    WorkspaceSelector,
    WorkspaceDrawer,
    DocActions,
    LocationAndTrail,
    Backlinks,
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
}

impl MobileSheet {
    /// Title of the sheet header and its accessibility dialog.
    pub const fn title(self, strings: &MobileStrings) -> &'static str {
        match self {
            Self::WorkspaceSelector => strings.switch_workspace,
            Self::WorkspaceDrawer => strings.drawer_title,
            Self::DocActions => strings.doc_actions_title,
            Self::LocationAndTrail => strings.location_trail_title,
            Self::Backlinks => strings.backlinks_label,
            Self::ConfirmDeleteDoc => strings.confirm_delete_title,
            Self::ConfirmTrashDoc => strings.confirm_trash_title,
            Self::Toc => strings.toc_title,
            Self::JournalConflicts | Self::JournalConflictOps => strings.journal_conflicts,
            Self::Experimental => strings.experimental_features,
            Self::DocInfo => strings.view_info,
            Self::SignIn => strings.sign_in_title,
            Self::AddServer => strings.add_server_title,
            Self::Account => strings.account_title,
            Self::ConfirmSignOut => strings.confirm_sign_out_title,
            Self::EnableCloud => strings.enable_cloud_title,
            Self::Members => strings.collab.members_title,
            Self::InviteAccept => strings.collab.invite_accept_title,
            Self::Share => strings.collab.share_title,
            Self::History => strings.collab.history_title,
            Self::None => "",
        }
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

/// Appearance mode preference in Settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThemePreference {
    Light,
    Dark,
    System,
}

impl ThemePreference {
    pub const fn resolve(self, system_dark: bool) -> ThemeMode {
        match self {
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
            Self::System if system_dark => ThemeMode::Dark,
            Self::System => ThemeMode::Light,
        }
    }
}

/// The 10 mobile settings sections (Experimental intentionally omits `enable_editor_rtl`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SettingsGroupId {
    Account,
    Workspace,
    Appearance,
    Language,
    Editor,
    SyncOffline,
    Storage,
    Notifications,
    Experimental,
    About,
}

/// Honest interaction kind for each mobile Settings row: a read-only value, a preference that
/// cycles in place, or a sheet that the row opens.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SettingRowInteraction {
    Info,
    Cycle,
    Sheet(MobileSheet),
}

impl SettingsGroupId {
    pub const ALL: [Self; 10] = [
        Self::Account,
        Self::Workspace,
        Self::Appearance,
        Self::Language,
        Self::Editor,
        Self::SyncOffline,
        Self::Storage,
        Self::Notifications,
        Self::Experimental,
        Self::About,
    ];

    pub const fn interaction(self) -> SettingRowInteraction {
        match self {
            Self::Account => SettingRowInteraction::Sheet(MobileSheet::Account),
            Self::Appearance | Self::Language | Self::Editor => SettingRowInteraction::Cycle,
            Self::Workspace => SettingRowInteraction::Sheet(MobileSheet::WorkspaceSelector),
            Self::Experimental => SettingRowInteraction::Sheet(MobileSheet::Experimental),
            Self::SyncOffline | Self::Storage | Self::Notifications | Self::About => {
                SettingRowInteraction::Info
            }
        }
    }

    /// Accessibility and snapshot ID of the row: by position for a read-only row, by key for a
    /// row that reacts to a tap.
    pub fn a11y_id(self) -> String {
        match self.interaction() {
            SettingRowInteraction::Info => format!("mobile.settings.group.{}", self as usize),
            _ => format!("mobile.settings.row.{}", self.a11y_key()),
        }
    }

    pub const fn a11y_key(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Workspace => "workspace",
            Self::Appearance => "appearance",
            Self::Language => "language",
            Self::Editor => "editor",
            Self::SyncOffline => "sync_offline",
            Self::Storage => "storage",
            Self::Notifications => "notifications",
            Self::Experimental => "experimental",
            Self::About => "about",
        }
    }
}

/// Experimental features of the `Settings -> Experimental` sheet: the `0.27.5` feature flags
/// that mobile can configure and this shell implements. `enable_editor_rtl` is never one.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ExperimentalFlag {
    /// `enable_mobile_edgeless_editing`: Edgeless mode accepts edits on writable documents.
    MobileEdgelessEditing,
}

impl ExperimentalFlag {
    pub const ALL: [Self; 1] = [Self::MobileEdgelessEditing];

    pub const fn key(self) -> &'static str {
        match self {
            Self::MobileEdgelessEditing => "enable_mobile_edgeless_editing",
        }
    }

    pub fn a11y_id(self) -> String {
        format!("mobile.sheet.experimental.{}", self.key())
    }

    pub const fn name(self, strings: &MobileStrings) -> &'static str {
        match self {
            Self::MobileEdgelessEditing => strings.edgeless_editing_name,
        }
    }

    pub const fn description(self, strings: &MobileStrings) -> &'static str {
        match self {
            Self::MobileEdgelessEditing => strings.edgeless_editing_description,
        }
    }
}

/// Full 10-group mobile settings model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsState {
    pub account_email: String,
    pub account_plan: String,
    pub theme_preference: ThemePreference,
    pub locale: MobileLocale,
    pub editor_font_scale_pct: u16,
    pub enable_mobile_edgeless_editing: bool,
    pub app_version: &'static str,
}

impl SettingsState {
    pub const fn flag(&self, flag: ExperimentalFlag) -> bool {
        match flag {
            ExperimentalFlag::MobileEdgelessEditing => self.enable_mobile_edgeless_editing,
        }
    }

    pub fn set_flag(&mut self, flag: ExperimentalFlag, enabled: bool) {
        match flag {
            ExperimentalFlag::MobileEdgelessEditing => {
                self.enable_mobile_edgeless_editing = enabled
            }
        }
    }
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            account_email: String::new(),
            account_plan: "Free".to_string(),
            theme_preference: ThemePreference::Light,
            locale: MobileLocale::En,
            editor_font_scale_pct: 100,
            enable_mobile_edgeless_editing: false,
            app_version: "0.27.5",
        }
    }
}

/// Result of dispatching a platform back gesture through [`MobileBackCoordinator`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackOutcome {
    ClosedSheet(MobileSheet),
    ClearedPageOverlay,
    NavigatedBack,
    YieldToHostExit,
}

/// Priority back-gesture coordinator:
/// 1. Dismiss open bottom sheet (`LocationAndTrail` / `Backlinks` / `WorkspaceSelector`).
/// 2. Dismiss in-page overlay or text selection.
/// 3. Step backward through `NavHistory::back()`.
/// 4. Yield to host platform to exit/background the app.
pub struct MobileBackCoordinator;

impl MobileBackCoordinator {
    pub fn handle_back(state: &mut MobileAppState, now_ms: f64) -> BackOutcome {
        if state.active_sheet != MobileSheet::None {
            let closed = state.active_sheet;
            state.close_sheet(now_ms);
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
    /// Scoped `(workspace_id, doc_id)` awaiting confirmation in `MobileSheet::ConfirmDeleteDoc`
    /// or `MobileSheet::ConfirmTrashDoc`.
    pub pending_delete_target: Option<(String, String)>,
    /// Accessibility node ID of the control that opened the active sheet (restored on close).
    pub sheet_trigger_a11y_id: Option<String>,
    /// Active semantic focus target exported into `AccessibilityTree`.
    pub focused_a11y_id: Option<String>,
    pub sheet_motion: Sheet,
    pub tab_anim_start_ms: f64,
    pub page_overlay_active: bool,
    pub explorer_scroll_y: f32,
    pub explorer_scroll_by_seq: std::collections::HashMap<u64, f32>,
    pub home_scroll_y: f32,
    pub search_scroll_y: f32,
    pub settings_scroll_y: f32,
    pub page_scroll_y: f32,
    pub sheet_scroll_y: f32,
    /// Measured scroll viewport and content heights of the open sheet.
    pub sheet_extent: SheetScrollExtent,
    pub today_date: String,
    pub selected_journal_date: String,
    pub search_query: String,
    pub search_selection: Range<usize>,
    pub search_reversed: bool,
    pub search_preedit: Option<Range<usize>>,
    pub search_scroll: FieldScroll,
    pub search_engine: WeightedSearchEngine,
    pub settings: SettingsState,
    pub system_dark: bool,
    pub font_scale: f32,
    pub drawer_filter: String,
    pub drawer_filter_selection: Range<usize>,
    pub drawer_filter_reversed: bool,
    pub drawer_filter_preedit: Option<Range<usize>>,
    pub drawer_filter_scroll: FieldScroll,
    pub page_session: PageSession,
    pub cloud: CloudShellState,
    pub collab: CollabState,
}

impl MobileAppState {
    pub fn resolved_theme(&self) -> ThemeMode {
        self.settings.theme_preference.resolve(self.system_dark)
    }

    pub fn locale(&self) -> MobileLocale {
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

    /// True while any sheet or tab micro-icon transition is mid-flight at `now_ms`.
    pub fn has_active_animation(&self, now_ms: f64) -> bool {
        let snap = self.sheet_motion.snapshot_at(now_ms);
        let sheet_animating = snap.is_open
            && ((self.active_sheet != MobileSheet::None && snap.progress < 1.0 - 1e-4)
                || (self.active_sheet == MobileSheet::None && snap.progress > 1e-4));
        let tab_animating = self.tab_anim_start_ms > 0.0
            && now_ms >= self.tab_anim_start_ms
            && (now_ms - self.tab_anim_start_ms) < 280.0;
        sheet_animating || tab_animating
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

    /// Millisecond workspace document switch: opens `doc_id` and dismisses the drawer if open.
    pub fn open_document(&mut self, doc_id: &str, now_ms: f64) {
        if self.active_sheet == MobileSheet::WorkspaceDrawer {
            self.close_sheet(now_ms);
        }
        self.open_doc(doc_id, Origin::Direct(DirectKind::AllDocs));
    }

    /// Open the multi-document workspace drawer sheet.
    pub fn open_workspace_drawer(&mut self, trigger_a11y_id: Option<&str>, now_ms: f64) {
        self.open_sheet_from(MobileSheet::WorkspaceDrawer, trigger_a11y_id, now_ms);
    }

    /// Update the live document filter query inside the workspace drawer.
    pub fn set_drawer_filter(&mut self, query: impl Into<String>) {
        self.drawer_filter = query.into();
        let end = self.drawer_filter.encode_utf16().count();
        self.drawer_filter_selection = end..end;
        self.drawer_filter_reversed = false;
        self.drawer_filter_preedit = None;
    }

    /// Update the active workspace's live sync status indicator.
    pub fn set_sync_status(&mut self, status: WorkspaceSyncStatus) {
        self.active_workspace_mut().sync_status = status;
    }

    pub fn open_settings(&mut self) {
        self.navigate_target(NavTarget::Settings, Origin::Direct(DirectKind::Home));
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
        self.active_sheet = sheet;
        self.closing_sheet = None;
        self.sheet_scroll_y = 0.0;
        self.sheet_extent = SheetScrollExtent::default();
        self.sheet_trigger_a11y_id = trigger_a11y_id.map(str::to_string);
        self.focused_a11y_id = Some("app.sheet.dialog".to_string());
        self.sheet_motion.open(now_ms);
    }

    pub fn close_sheet(&mut self, now_ms: f64) {
        if self.active_sheet != MobileSheet::None {
            let closed = self.active_sheet;
            self.closing_sheet = Some(closed);
            self.active_sheet = MobileSheet::None;
            self.release_collab_sheet(closed);
            self.pending_delete_target = None;
            self.focused_a11y_id = self.sheet_trigger_a11y_id.take();
            self.sheet_motion.close(now_ms);
        }
    }

    pub fn settle_animations(&mut self, now_ms: f64) {
        self.sheet_motion.settle(now_ms);
        if !self.sheet_motion.snapshot_at(now_ms).is_open {
            self.closing_sheet = None;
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
                self.route = MobileRoute::Page(id);
            }
            NavTarget::Settings => {
                self.route = MobileRoute::Settings;
            }
        }
        self.restore_current_explorer_scroll();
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
        let live_clocks = self.live_doc_clocks();
        let ws = self.active_workspace();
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
        let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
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
        assert_eq!(SettingsGroupId::ALL.len(), 10);
        assert_eq!(settings.app_version, "0.27.5");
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

        let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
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
        let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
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
