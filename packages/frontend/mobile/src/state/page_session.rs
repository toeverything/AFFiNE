//! Editor session state of the open mobile `Page`: the current view mode, the `Read-only`
//! toggle, the table of contents, the journal week strip, document info, and same-day journal
//! conflicts.

use affine_client::{NavTarget, Origin};
use affine_i18n::Key;
use affine_store::directory::DocMode;
use playground::PlaygroundView;
use ui_i18n::Locale;
use ui_kit::notification::Notification;
use ui_tokens::IconDef;

use super::{
    MobileAppState, MobileDocRecord, MobileRoute, MobileSheet, MobileTab, doc_info::DocInfoContext,
};

/// One row of the `Table of contents` sheet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TocEntry {
    /// Heading block id, or `None` for the document title.
    pub heading: Option<String>,
    /// Heading level `1..=6`, or `0` for the document title.
    pub level: u8,
    pub text: String,
    pub active: bool,
}

impl TocEntry {
    pub(crate) const ROW_H: f32 = 44.0;
}

/// A place in the page that the editor scrolls to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PageReveal {
    /// An outline heading, or the title for `None`.
    Heading(Option<String>),
    /// A block hit of `Search`, which the editor also selects.
    Block { doc_id: String, block_id: String },
}

impl PageReveal {
    pub(crate) fn apply(self, editor: &mut PlaygroundView, cx: &mut ui::Context<PlaygroundView>) {
        match self {
            Self::Heading(heading) => editor.reveal_outline_heading(heading, cx),
            Self::Block { block_id, .. } => editor.reveal_linked_block(block_id, cx),
        }
    }
}

/// One row of the `DocActions` sheet, in the order of the `0.27.5` mobile page menu.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocAction {
    /// `Today's activity` of a journal.
    JournalActivity,
    /// `Default to Edgeless mode` / `Default to Page mode`, carrying the mode it sets.
    DefaultMode(DocMode),
    Favorite {
        favorited: bool,
    },
    ViewInfo,
    Toc,
    /// `Share` and `History` of a document in a cloud workspace.
    Share,
    History,
    /// `Comments` of a document in a cloud workspace whose host has a comment port.
    Comments,
    Export,
    JournalConflicts,
    Trash,
    /// A row that the app root adds (`WindowContributions::add_context_action`).
    Contributed {
        id: &'static str,
        label: &'static str,
        icon: IconDef,
    },
}

impl DocAction {
    pub const fn a11y_id(self) -> &'static str {
        match self {
            Self::JournalActivity => "mobile.sheet.doc_action.journal_activity",
            Self::DefaultMode(_) => "mobile.sheet.doc_action.default_mode",
            Self::Favorite { .. } => "mobile.sheet.doc_action.favorite",
            Self::ViewInfo => "mobile.sheet.doc_action.view_info",
            Self::Toc => "mobile.sheet.doc_action.toc",
            Self::Share => "mobile.sheet.doc_action.share",
            Self::History => "mobile.sheet.doc_action.history",
            Self::Comments => "mobile.sheet.doc_action.comments",
            Self::Export => "mobile.sheet.doc_action.export",
            Self::JournalConflicts => "mobile.sheet.doc_action.journal_conflicts",
            Self::Trash => "mobile.sheet.doc_action.trash",
            Self::Contributed { id, .. } => id,
        }
    }

    pub fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::JournalActivity => Key::MobileShellTodayActivity.t(locale),
            Self::DefaultMode(DocMode::Edgeless) => Key::MobileShellDefaultToEdgeless.t(locale),
            Self::DefaultMode(DocMode::Page) => Key::MobileShellDefaultToPage.t(locale),
            Self::Favorite { favorited: true } => Key::MobileShellRemoveFromFavorites.t(locale),
            Self::Favorite { favorited: false } => Key::MobileShellAddToFavorites.t(locale),
            Self::ViewInfo => Key::ShellWorkbenchViewInfo.t(locale),
            Self::Toc => Key::MobileShellViewToc.t(locale),
            Self::Share => Key::MobileCollabShareTitle.t(locale),
            Self::History => Key::MobileCollabHistoryTitle.t(locale),
            Self::Comments => Key::MobileDiscussionCommentsTitle.t(locale),
            Self::Export => Key::MobileShellExportTitle.t(locale),
            Self::JournalConflicts => Key::MobileShellJournalConflicts.t(locale),
            Self::Trash => Key::MobileShellMoveToTrash.t(locale),
            Self::Contributed { label, .. } => label,
        }
    }

    pub const fn danger(self) -> bool {
        matches!(self, Self::JournalConflicts | Self::Trash)
    }
}

type ViewModeSegment = (DocMode, Key, &'static str);

/// View modes of the `Page | Edgeless` switch at the top of the `DocActions` sheet.
pub const VIEW_MODE_SWITCH: [ViewModeSegment; 2] = [
    (
        DocMode::Page,
        Key::MobileShellModePage,
        "mobile.sheet.doc_action.mode.page",
    ),
    (
        DocMode::Edgeless,
        Key::MobileShellModeEdgeless,
        "mobile.sheet.doc_action.mode.edgeless",
    ),
];

/// Session state of the open page editor. Each value is keyed by the document it belongs to, so
/// another document opens with its own defaults, as a new editor does.
#[derive(Clone, Debug, Default)]
pub struct PageSession {
    view_mode: Option<(String, DocMode)>,
    pub(crate) doc_info: Option<DocInfoContext>,
    readonly_doc: Option<String>,
    /// Outline of the open page, refreshed from the editor while the `Toc` sheet is open.
    pub toc: Vec<TocEntry>,
    pub(crate) toc_key: Option<(String, u64)>,
    /// What the editor shows once it shows its document.
    pending_reveal: Option<PageReveal>,
    /// Journal whose conflict operations the `JournalConflictOps` sheet shows.
    conflict_target: Option<String>,
    /// `(doc, date)`: a date of the week the journal strip of the doc shows, when the strip
    /// moved away from the week of the journal date.
    journal_week: Option<(String, String)>,
    pub(crate) journal_month_expanded: bool,
    pub(crate) journal_month_scroll_y: f32,
    pub(crate) immersive: Option<super::page_chrome::ImmersiveChrome>,
    /// What the open `Today's activity` lists.
    pub(crate) journal_activity: Option<super::JournalActivity>,
    /// Whether the keyboard toolbar or one of its panels of the page editor shows, which owns
    /// the bottom edge in place of the tab bar.
    pub(crate) keyboard_toolbar_visible: bool,
    /// The field of the property value or the cell that `Doc Info` edits.
    pub(crate) property_field: super::TextFieldState,
    /// Where the value in `property_field` belongs.
    pub(crate) property_field_target: Option<super::doc_info::PropertyFieldTarget>,
    /// The content offsets of the top and the bottom of the row of the field of `Doc Info` in
    /// the last layout, which the sheet keeps above the keyboard.
    pub(crate) property_field_span: std::cell::Cell<Option<(f32, f32)>>,
}

impl PageSession {
    pub(crate) fn reset_journal_calendar(&mut self) -> bool {
        let changed = self.journal_week.take().is_some() || self.journal_month_expanded;
        self.journal_month_expanded = false;
        self.journal_month_scroll_y = 0.0;
        changed
    }

    pub(crate) fn release_toc(&mut self) {
        self.toc_key = None;
        self.toc = Vec::new();
    }

    /// The block that the editor selects once it shows its document.
    pub(crate) fn pending_reveal_block(&self) -> Option<&str> {
        match &self.pending_reveal {
            Some(PageReveal::Block { block_id, .. }) => Some(block_id),
            _ => None,
        }
    }
}

impl MobileAppState {
    pub(crate) fn activate_doc_info_crumb(&mut self, index: usize, now_ms: f64) -> bool {
        let Some(action) = self
            .page_session
            .doc_info
            .as_ref()
            .and_then(|info| info.breadcrumb.crumbs.get(index))
            .map(|crumb| crumb.action.clone())
        else {
            return false;
        };
        match action {
            affine_client::BreadcrumbAction::None => return false,
            affine_client::BreadcrumbAction::OpenLocationSheet { .. } => {
                self.open_sheet_from(
                    MobileSheet::LocationAndTrail,
                    Some("mobile.page.more_btn"),
                    now_ms,
                );
            }
            _ => {
                self.close_sheet(now_ms);
                self.click_breadcrumb(&action, now_ms);
            }
        }
        true
    }

    pub(crate) fn activate_doc_info_backlink(&mut self, index: usize, now_ms: f64) -> bool {
        let Some(info) = self.page_session.doc_info.as_ref() else {
            return false;
        };
        let Some(item) = info.backlinks.items.get(index) else {
            return false;
        };
        let source = item.source_doc_id.clone();
        let origin = Origin::Backlink {
            source_doc_id: info.doc_id.clone(),
            block_id: Some(item.source_block_id.clone()),
        };
        self.close_sheet(now_ms);
        self.open_doc(&source, origin);
        true
    }

    /// Document of the current `Page` route.
    pub fn page_doc_id(&self) -> Option<&str> {
        match &self.route {
            MobileRoute::Page(id) => Some(id),
            _ => None,
        }
    }

    /// Mode the editor shows `doc_id` in: the mode picked in this session, else the document's
    /// primary mode.
    pub fn page_view_mode(&self, doc_id: &str) -> DocMode {
        match &self.page_session.view_mode {
            Some((id, mode)) if id == doc_id => *mode,
            _ => self
                .doc_by_id(doc_id)
                .map_or(DocMode::Page, |d| d.primary_mode),
        }
    }

    /// `EditorModeSwitch`: show `doc_id` in `mode` without changing its primary mode, and close
    /// the menu.
    pub fn set_page_view_mode(&mut self, doc_id: &str, mode: DocMode, now_ms: f64) {
        self.page_session.view_mode = Some((doc_id.to_string(), mode));
        self.close_sheet(now_ms);
    }

    pub(crate) fn doc_role_allows_write(&self, doc_id: &str) -> bool {
        self.active_workspace()
            .doc_roles
            .get(doc_id)
            .is_none_or(|role| role.can_write())
    }

    /// Whether the active workspace permits a write to this document.
    pub(crate) fn can_write_doc(&self, ws_id: &str, doc_id: &str) -> bool {
        let ws = self.active_workspace();
        ws.scope.workspace_id == ws_id
            && !self.active_workspace_read_only()
            && ws.doc(doc_id).is_some()
            && self.doc_role_allows_write(doc_id)
    }

    /// Whether the header shows the `Read-only` / `Editing` toggle: an untrashed document outside a
    /// write fence in Page mode, or in Edgeless mode with `enable_mobile_edgeless_editing`
    /// (Edgeless is read-only on mobile without it).
    pub fn page_toggles_readonly(&self, doc_id: &str) -> bool {
        self.can_write_doc(self.active_workspace_id(), doc_id)
            && self.doc_by_id(doc_id).is_some_and(|d| !d.trashed)
            && (self.page_view_mode(doc_id) == DocMode::Page
                || self.settings.enable_mobile_edgeless_editing)
    }

    /// Whether a cloud switch holds the write fence of workspace `ws_id`. The fence keeps the
    /// local workspace equal to the copy that the switch checks against its cloud target.
    pub fn is_workspace_write_fenced(&self, ws_id: &str) -> bool {
        self.cloud.local_write_fenced_ws_id.as_deref() == Some(ws_id)
    }

    /// Whether a cloud switch holds the write fence of the active workspace.
    pub fn is_active_workspace_write_fenced(&self) -> bool {
        self.is_workspace_write_fenced(self.active_workspace_id())
    }

    pub(crate) fn active_workspace_read_only(&self) -> bool {
        self.active_workspace().catalog_read_only || self.is_active_workspace_write_fenced()
    }

    /// Whether the editor gates Page-mode edits of `doc_id`.
    pub fn page_readonly(&self, doc_id: &str) -> bool {
        !self.can_write_doc(self.active_workspace_id(), doc_id)
            || self.doc_by_id(doc_id).is_none_or(|d| d.trashed)
            || (self.page_toggles_readonly(doc_id)
                && self.page_session.readonly_doc.as_deref() == Some(doc_id))
    }

    /// Flip the `Read-only` mode of the open page. Returns whether the toggle applies.
    pub fn toggle_page_readonly(&mut self) -> bool {
        let Some(doc_id) = self.page_doc_id().map(str::to_string) else {
            return false;
        };
        if !self.page_toggles_readonly(&doc_id) {
            return false;
        }
        let session = &mut self.page_session;
        session.readonly_doc = match session.readonly_doc.take() {
            Some(id) if id == doc_id => None,
            _ => Some(doc_id),
        };
        true
    }

    /// Set the primary mode of an untrashed document of the active workspace and show it in that
    /// mode, as `Default to Edgeless mode` / `Default to Page mode` does.
    pub fn set_doc_primary_mode_scoped(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        mode: DocMode,
    ) -> bool {
        if !self.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let ws = self.active_workspace_mut();
        if ws.scope.workspace_id != ws_id || !ws.doc(doc_id).is_some_and(|d| !d.trashed) {
            return false;
        }
        if let Some(doc) = ws.doc_mut(doc_id) {
            doc.primary_mode = mode;
            doc.clock += 1;
        }
        self.page_session.view_mode = Some((doc_id.to_string(), mode));
        let locale = self.locale();
        let message = match mode {
            DocMode::Edgeless => Key::MobileShellDefaultModeEdgelessMessage,
            DocMode::Page => Key::MobileShellDefaultModePageMessage,
        };
        self.notify(
            Notification::success(Key::MobileShellDefaultModeChangedTitle.t(locale))
                .message(message.t(locale)),
            self.last_now_ms,
        );
        true
    }

    /// Whether `doc_id` can be exported (`Doc_Copy = Doc_Read`): native host export is enabled,
    /// the document exists outside the trash, the active account/workspace is active and unsealed,
    /// and the document role allows reading (not `DocRole::Unknown`). Read-only workspaces,
    /// write-fenced workspaces, `DocRole::Reader`, and `toggle_page_readonly` view locks all permit
    /// export.
    pub(crate) fn can_export_doc(&self, doc_id: &str) -> bool {
        self.export.host_supported
            && !cfg!(target_family = "wasm")
            && self.doc_by_id(doc_id).is_some_and(|doc| !doc.trashed)
            && self
                .active_workspace()
                .doc_roles
                .get(doc_id)
                .is_none_or(|role| *role != super::DocRole::Unknown)
            && self.export_account_active()
    }

    pub(crate) fn can_export_current_doc(&self) -> bool {
        self.page_doc_id()
            .is_some_and(|doc_id| self.can_export_doc(doc_id))
    }

    /// Rows of the `DocActions` sheet for `doc_id`.
    pub fn doc_actions(&self, doc_id: &str) -> Vec<DocAction> {
        let Some(doc) = self.doc_by_id(doc_id) else {
            return Vec::new();
        };
        let writable = self.can_write_doc(self.active_workspace_id(), doc_id) && !doc.trashed;
        let mut rows = Vec::new();
        if doc.journal_date.is_some() {
            rows.push(DocAction::JournalActivity);
        }
        rows.extend([
            DocAction::DefaultMode(match doc.primary_mode {
                DocMode::Page => DocMode::Edgeless,
                DocMode::Edgeless => DocMode::Page,
            }),
            DocAction::Favorite {
                favorited: doc.is_favorite,
            },
            DocAction::ViewInfo,
            DocAction::Toc,
        ]);
        if writable && self.active_workspace_is_cloud() {
            rows.extend([DocAction::Share, DocAction::History]);
        }
        if self.comment_key(doc_id).is_some() {
            rows.push(DocAction::Comments);
        }
        rows.extend(self.context_actions.iter().copied());
        if self.can_export_doc(doc_id) {
            rows.push(DocAction::Export);
        }
        if doc
            .journal_date
            .as_deref()
            .is_some_and(|date| self.has_journal_conflicts_on(date))
        {
            rows.push(DocAction::JournalConflicts);
        }
        rows.push(DocAction::Trash);
        rows
    }

    /// Whether `action` in `DocActions` for `doc_id` is enabled and clickable.
    ///
    /// Matches JS `0.27.5` `page-header-more-button.tsx`: `DefaultMode` and `Trash` require
    /// document write permission (and untrashed), while `Favorite` is allowed on read-only
    /// documents as long as the workspace itself is writable and the document is not trashed.
    pub(crate) fn doc_action_enabled(&self, doc_id: &str, action: DocAction) -> bool {
        let Some(doc) = self.doc_by_id(doc_id) else {
            return false;
        };
        let ws_id = self.active_workspace_id();
        let writable = self.can_write_doc(ws_id, doc_id) && !doc.trashed;
        match action {
            DocAction::DefaultMode(_) | DocAction::Trash => writable,
            DocAction::Favorite { .. } => self.can_favorite_target(
                ws_id,
                &affine_store::workspace_db::FavoriteRef::new(
                    affine_store::workspace_db::FavoriteKind::Doc,
                    doc_id,
                ),
            ),
            _ => true,
        }
    }

    /// Untrashed journals of the active workspace that share the journal date of `doc_id`, when
    /// there is more than one.
    pub fn journal_conflicts(&self, doc_id: &str) -> Vec<&MobileDocRecord> {
        self.doc_by_id(doc_id)
            .and_then(|d| d.journal_date.as_deref())
            .map_or_else(Vec::new, |date| self.journal_conflicts_on(date))
    }

    fn journals_on(&self, date: &str) -> impl Iterator<Item = &MobileDocRecord> {
        self.active_workspace().journals_on(date)
    }

    /// First untrashed journal of the active workspace for `date`.
    pub(crate) fn first_journal_on(&self, date: &str) -> Option<&MobileDocRecord> {
        self.journals_on(date).next()
    }

    /// Whether at least two untrashed journals share this date.
    pub(crate) fn has_journal_conflicts_on(&self, date: &str) -> bool {
        self.active_workspace().has_journal_conflicts_on(date)
    }

    /// Untrashed journals of the active workspace for `date`, when there is more than one.
    pub fn journal_conflicts_on(&self, date: &str) -> Vec<&MobileDocRecord> {
        self.active_workspace().journal_conflicts_on(date)
    }

    /// Journals the `JournalConflicts` sheet lists: those of the open journal's date on a page,
    /// or of the selected date on the `Journals` tab.
    pub fn listed_journal_conflicts(&self) -> Vec<&MobileDocRecord> {
        match &self.route {
            MobileRoute::Page(id) => self.journal_conflicts(id),
            MobileRoute::Journals => self.journal_conflicts_on(&self.selected_journal_date),
            _ => Vec::new(),
        }
    }

    /// Remove the journal date of `doc_id` (`removeJournalDate`).
    pub fn remove_journal_date_scoped(&mut self, ws_id: &str, doc_id: &str) -> bool {
        if !self.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let ws = self.active_workspace_mut();
        if ws.scope.workspace_id != ws_id
            || !ws.doc(doc_id).is_some_and(|d| d.journal_date.is_some())
        {
            return false;
        }
        if let Some(doc) = ws.doc_mut(doc_id) {
            doc.journal_date = None;
            doc.clock += 1;
        }
        true
    }

    /// Open the `Remove journal mark` / `Move to trash` sheet of one conflicting journal.
    pub fn open_journal_conflict_ops(&mut self, doc_id: &str, now_ms: f64) {
        if !self.can_write_doc(self.active_workspace_id(), doc_id) {
            return;
        }
        self.page_session.conflict_target = Some(doc_id.to_string());
        self.open_sheet_from(
            MobileSheet::JournalConflictOps,
            Some("mobile.page.more_btn"),
            now_ms,
        );
    }

    pub fn journal_conflict_target(&self) -> Option<&str> {
        self.page_session.conflict_target.as_deref()
    }

    /// Open the `Delete doc?` confirmation that moves an untrashed document of the active
    /// workspace to trash, as `0.27.5` `useTrashModalHelper` does before the journal conflict
    /// `Move to trash` writes anything.
    pub fn request_trash_doc_scoped(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        trigger_a11y_id: Option<&str>,
        now_ms: f64,
    ) -> bool {
        let ws = self.active_workspace();
        if !self.can_write_doc(ws_id, doc_id) || !ws.doc(doc_id).is_some_and(|d| !d.trashed) {
            return false;
        }
        self.pending_delete_target = Some((ws_id.to_string(), doc_id.to_string()));
        self.open_sheet_from(MobileSheet::ConfirmTrashDoc, trigger_a11y_id, now_ms);
        true
    }

    /// Close the outline and scroll the editor to `heading` (`None` is the title).
    pub fn reveal_toc_entry(&mut self, heading: Option<String>, now_ms: f64) {
        self.page_session.pending_reveal = Some(PageReveal::Heading(heading));
        self.close_sheet(now_ms);
    }

    /// Open document `doc_id` in Page mode and select block `block_id` in it once the editor shows
    /// it. The primary mode of the document stays.
    pub fn open_doc_block(&mut self, doc_id: &str, block_id: &str, origin: Origin) {
        // The reveal is in place before the route changes, so the route facts name the block.
        self.page_session.view_mode = Some((doc_id.to_owned(), DocMode::Page));
        self.page_session.pending_reveal = Some(PageReveal::Block {
            doc_id: doc_id.to_owned(),
            block_id: block_id.to_owned(),
        });
        self.open_doc(doc_id, origin);
    }

    /// After a route change: a reveal leaves with its page, and `Search` sends its query again
    /// when it shows next, because the documents can change meanwhile.
    pub(super) fn settle_route_change(&mut self, now_ms: f64) {
        if self.route != MobileRoute::Search {
            self.block_search.sent = None;
        }
        if self.page_doc_id().is_none() {
            self.page_session.pending_reveal = None;
        }
        if self.active_sheet == MobileSheet::Contributed
            && matches!(
                self.contrib_sheet_presentation,
                crate::contributions::ContributedPresentation::BottomDock {
                    captures_input: false
                }
            )
            && self.contrib_sheet_bound_doc_id.as_deref() != self.page_doc_id()
        {
            self.close_contributed_sheet(false, now_ms);
        }
    }

    /// The reveal for the editor of `doc_id`. A block reveal waits until the content of a
    /// stored page loaded, and a block reveal of another document leaves.
    pub(crate) fn take_page_reveal(&mut self, doc_id: &str) -> Option<PageReveal> {
        if let Some(PageReveal::Block { doc_id: target, .. }) = &self.page_session.pending_reveal {
            if target != doc_id {
                self.page_session.pending_reveal = None;
                return None;
            }
            let ws = self.active_workspace();
            if ws.store_backed && ws.doc_crdt_revision(doc_id).is_none() {
                return None;
            }
        }
        self.page_session.pending_reveal.take()
    }

    /// A date of the week that the journal strip of `doc_id` shows, or `None` when the document
    /// is no journal.
    pub fn journal_strip_date(&self, doc_id: &str) -> Option<String> {
        let date = self.doc_by_id(doc_id)?.journal_date.clone()?;
        Some(match &self.page_session.journal_week {
            Some((id, week)) if id == doc_id => week.clone(),
            _ => date,
        })
    }

    /// Whether the journal strip of `doc_id` shows `Today`: the journal is of another day, or
    /// the strip shows a week without today.
    pub fn journal_strip_shows_today(&self, doc_id: &str) -> bool {
        let Some(week_date) = self.journal_strip_date(doc_id) else {
            return false;
        };
        let today = self.today_date.as_str();
        self.doc_by_id(doc_id)
            .is_some_and(|d| d.journal_date.as_deref() != Some(today))
            || !crate::views::week_days_for_date(&week_date)
                .iter()
                .any(|(_, date)| date == today)
    }

    /// Move the journal strip of the open journal by `weeks` weeks without opening a journal.
    pub fn shift_journal_strip(&mut self, weeks: i64) -> bool {
        let Some(doc_id) = self.page_doc_id().map(str::to_string) else {
            return false;
        };
        let Some(date) = self.journal_strip_date(&doc_id) else {
            return false;
        };
        let week = if self.page_session.journal_month_expanded {
            crate::views::shift_iso_month(&date, weeks)
        } else {
            crate::views::shift_iso_date(&date, weeks * 7)
        };
        self.page_session.journal_week = Some((doc_id, week));
        self.page_session.journal_month_scroll_y = 0.0;
        true
    }

    pub(crate) fn toggle_journal_calendar(&mut self) -> bool {
        if self
            .page_doc_id()
            .is_none_or(|id| self.journal_strip_date(id).is_none())
        {
            return false;
        }
        self.page_session.journal_month_expanded = !self.page_session.journal_month_expanded;
        self.page_session.journal_month_scroll_y = 0.0;
        true
    }

    /// Show the first journal of `date`, or its placeholder.
    pub fn open_journal_date(&mut self, date: &str, now_ms: f64) -> bool {
        let journal_id = self.first_journal_on(date).map(|doc| doc.id.clone());
        self.show_journal_date(date, journal_id, now_ms)
    }

    pub(crate) fn show_journal_date(
        &mut self,
        date: &str,
        journal_id: Option<String>,
        now_ms: f64,
    ) -> bool {
        self.select_journal_date(date);
        if journal_id.is_some() && self.page_doc_id() == journal_id.as_deref() {
            // The open journal stays; only the strip returns to its week.
            let tab_changed = self.active_tab != MobileTab::Journals;
            self.active_tab = MobileTab::Journals;
            return self.page_session.journal_week.take().is_some() || tab_changed;
        }
        self.page_session.journal_week = None;
        self.page_scroll_y = 0.0;
        self.last_now_ms = now_ms;
        let target = journal_id.map_or(NavTarget::Journals, NavTarget::Doc);
        if self
            .page_doc_id()
            .is_some_and(|id| self.journal_strip_date(id).is_some())
        {
            // The date picker replaces the journal page and keeps the route before it.
            if target == NavTarget::Journals {
                self.navigate_back_or_replace(target, now_ms);
            } else {
                let ws = self.active_workspace_mut();
                let scope = ws.scope.clone();
                ws.history
                    .replace_current(scope, target, Origin::Journal, None);
                self.sync_route_from_history();
            }
        } else {
            self.navigate_target(target, Origin::Journal);
        }
        true
    }

    /// Whether an untrashed journal of the active workspace has the journal date `date`.
    pub fn has_journal_on(&self, date: &str) -> bool {
        self.active_workspace().has_journal_on(date)
    }

    /// Set the tag IDs of an untrashed document of the active workspace.
    pub fn set_doc_tags_scoped(&mut self, ws_id: &str, doc_id: &str, tags: Vec<String>) -> bool {
        if !self.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let ws = self.active_workspace_mut();
        if ws.scope.workspace_id != ws_id
            || !ws.doc(doc_id).is_some_and(|d| !d.trashed && d.tags != tags)
        {
            return false;
        }
        if let Some(doc) = ws.doc_mut(doc_id) {
            doc.tags = tags;
            doc.clock += 1;
        }
        true
    }

    /// Tag IDs of `doc_id` with `tag_id` added, or removed when the document has it.
    pub fn toggled_doc_tags(&self, doc_id: &str, tag_id: &str) -> Option<Vec<String>> {
        let doc = self.doc_by_id(doc_id)?;
        let mut tags = doc.tags.clone();
        if let Some(pos) = tags.iter().position(|t| t == tag_id) {
            tags.remove(pos);
        } else {
            tags.push(tag_id.to_string());
        }
        Some(tags)
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{DirectKind, Origin};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{Locale, showcase::seed_showcase_state};

    #[test]
    fn a_block_reveal_opens_page_mode_waits_for_stored_content_and_leaves_with_its_page() {
        let block = |doc: &str| PageReveal::Block {
            doc_id: doc.into(),
            block_id: "b1".into(),
        };
        let mut s = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let search = Origin::Direct(DirectKind::Search);
        s.open_doc_block("doc-arch", "b1", search.clone());
        assert_eq!(s.route, MobileRoute::Page("doc-arch".into()));
        // An editor of another document drops the reveal.
        assert_eq!(s.take_page_reveal("doc-sync"), None);
        assert_eq!(s.take_page_reveal("doc-arch"), None);

        // A store-backed page reveals only once its content loaded; the reveal is taken once.
        s.active_workspace_mut().store_backed = true;
        s.open_doc_block("doc-arch", "b1", search);
        assert_eq!(s.take_page_reveal("doc-arch"), None);
        s.active_workspace_mut()
            .set_doc_crdt_update("doc-arch", vec![0, 0]);
        assert_eq!(s.take_page_reveal("doc-arch"), Some(block("doc-arch")));
        assert_eq!(s.take_page_reveal("doc-arch"), None);

        // A block opens in Page mode, and the primary mode stays.
        s.active_workspace_mut()
            .doc_mut("doc-arch")
            .unwrap()
            .primary_mode = DocMode::Edgeless;
        s.page_session.view_mode = None;
        assert_eq!(s.page_view_mode("doc-arch"), DocMode::Edgeless);
        let search = Origin::Direct(DirectKind::Search);
        s.open_doc_block("doc-arch", "b1", search.clone());
        assert_eq!(s.page_view_mode("doc-arch"), DocMode::Page);
        assert_eq!(
            s.doc_by_id("doc-arch").unwrap().primary_mode,
            DocMode::Edgeless
        );

        // A reveal that no editor took leaves with the page.
        s.switch_tab(MobileTab::Home, 0.0);
        s.open_doc("doc-arch", search);
        assert_eq!(s.take_page_reveal("doc-arch"), None);

        // An outline reveal goes to the editor that shows the page.
        s.reveal_toc_entry(Some("h1".into()), 0.0);
        assert_eq!(
            s.take_page_reveal("doc-arch"),
            Some(PageReveal::Heading(Some("h1".into())))
        );
    }

    #[test]
    fn view_mode_primary_mode_and_readonly_toggle_follow_the_open_doc_and_edgeless_flag() {
        let mut s = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let ws = s.active_workspace_id().to_string();
        s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        assert_eq!(s.page_view_mode("doc-arch"), DocMode::Page);
        assert!(s.page_toggles_readonly("doc-arch") && !s.page_readonly("doc-arch"));

        assert!(s.toggle_page_readonly());
        assert!(s.page_readonly("doc-arch"));
        assert!(!s.page_readonly("doc-sync"), "another doc opens editable");

        s.set_page_view_mode("doc-arch", DocMode::Edgeless, 0.0);
        assert_eq!(s.page_view_mode("doc-arch"), DocMode::Edgeless);
        assert_eq!(s.doc_by_id("doc-arch").unwrap().primary_mode, DocMode::Page);
        assert!(!s.page_toggles_readonly("doc-arch") && !s.toggle_page_readonly());
        s.settings.enable_mobile_edgeless_editing = true;
        assert!(s.page_toggles_readonly("doc-arch") && s.toggle_page_readonly());
        assert!(!s.page_readonly("doc-arch"));
        s.settings.enable_mobile_edgeless_editing = false;

        assert!(s.set_doc_primary_mode_scoped(&ws, "doc-sync", DocMode::Edgeless));
        assert_eq!(
            s.doc_by_id("doc-sync").unwrap().primary_mode,
            DocMode::Edgeless
        );
        assert_eq!(s.page_view_mode("doc-sync"), DocMode::Edgeless);
        assert_eq!(s.page_view_mode("doc-arch"), DocMode::Page);
        assert!(!s.set_doc_primary_mode_scoped("ws-other", "doc-sync", DocMode::Page));
        assert!(!s.set_doc_primary_mode_scoped(&ws, "doc-trash", DocMode::Edgeless));
        assert!(s.page_readonly("doc-trash"));
    }

    #[test]
    fn journal_date_index_matches_linear_scan_across_mutations_clones_and_empty_dates() {
        let mut s = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let make_doc = |id: &str, trashed: bool, journal_date: Option<&str>| MobileDocRecord {
            id: id.into(),
            title: id.into(),
            body_preview: String::new(),
            tags: Vec::new(),
            updated_date_ms: None,
            updated_at_ms: 0,
            is_favorite: false,
            trashed,
            journal_date: journal_date.map(str::to_string),
            primary_mode: DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        };

        let ws = s.active_workspace_mut();
        ws.docs_mut().extend([
            make_doc("j-single", false, Some("2026-12-01")),
            make_doc("j-conflict-1", false, Some("2026-12-02")),
            make_doc("j-conflict-trashed", true, Some("2026-12-02")),
            make_doc("j-conflict-2", false, Some("2026-12-02")),
            make_doc("j-conflict-3", false, Some("2026-12-02")),
            make_doc("j-empty-a", false, Some("")),
            make_doc("j-empty-b", false, Some("")),
        ]);

        let assert_matches_linear = |state: &MobileAppState, dates: &[&str]| {
            for &date in dates {
                let expected: Vec<&str> = state
                    .active_workspace()
                    .docs()
                    .iter()
                    .filter(|d| !d.trashed && d.journal_date.as_deref() == Some(date))
                    .map(|d| d.id.as_str())
                    .collect();
                assert_eq!(
                    state.has_journal_on(date),
                    !expected.is_empty(),
                    "has {date}"
                );
                assert_eq!(
                    state.first_journal_on(date).map(|d| d.id.as_str()),
                    expected.first().copied(),
                    "first {date}"
                );
                let indexed: Vec<&str> = state.journals_on(date).map(|d| d.id.as_str()).collect();
                assert_eq!(indexed, expected, "list {date}");
                assert_eq!(
                    state.has_journal_conflicts_on(date),
                    expected.len() > 1,
                    "has_conflicts {date}"
                );
                let expected_conflicts = if expected.len() > 1 {
                    expected
                } else {
                    Vec::new()
                };
                let indexed_conflicts: Vec<&str> = state
                    .journal_conflicts_on(date)
                    .iter()
                    .map(|d| d.id.as_str())
                    .collect();
                assert_eq!(indexed_conflicts, expected_conflicts, "conflicts {date}");
            }
        };

        let dates = ["2026-12-01", "2026-12-02", "2026-12-03", ""];
        assert_matches_linear(&s, &dates);

        // Warm doc_index and check journal_date_index does not bump index_builds,
        // nor does doc_mut invalidate doc_index.
        let _ = s.active_workspace().doc("j-conflict-1");
        let builds_before = s.active_workspace().derived.stats().index_builds;
        assert!(s.has_journal_on("2026-12-02"));
        assert_eq!(
            s.active_workspace().derived.stats().index_builds,
            builds_before
        );

        // doc_mut mutating trashed and journal_date invalidates journal_dates immediately
        // without clearing doc_index.
        s.active_workspace_mut()
            .doc_mut("j-conflict-1")
            .unwrap()
            .trashed = true;
        s.active_workspace_mut()
            .doc_mut("j-conflict-2")
            .unwrap()
            .journal_date = Some("2026-12-03".into());
        assert_matches_linear(&s, &dates);
        let _ = s.active_workspace().doc("j-conflict-1");
        assert_eq!(
            s.active_workspace().derived.stats().index_builds,
            builds_before
        );

        // docs_mut add/remove invalidates journal_dates immediately.
        s.active_workspace_mut()
            .docs_mut()
            .retain(|d| d.id != "j-empty-a");
        s.active_workspace_mut()
            .docs_mut()
            .push(make_doc("j-new", false, Some("2026-12-01")));
        assert_matches_linear(&s, &dates);

        // WorkspaceData::clone() preserves doc_index without incrementing index_builds.
        assert!(s.active_workspace().doc("j-new").is_some());
        let cloned = s.active_workspace().clone();
        let cloned_builds_before = cloned.derived.stats().index_builds;
        assert!(cloned.doc("j-new").is_some());
        assert_eq!(cloned.derived.stats().index_builds, cloned_builds_before);
        assert!(cloned.has_journal_on("2026-12-01"));
    }

    #[test]
    fn doc_action_labels_match_js_page_header_more_menu() {
        for (action, en, zh) in [
            (
                DocAction::Favorite { favorited: false },
                "Add to favourites",
                "加入收藏",
            ),
            (
                DocAction::Favorite { favorited: true },
                "Remove from favourites",
                "从收藏中移除",
            ),
            (DocAction::ViewInfo, "View Info", "查看信息"),
            (DocAction::Export, "Export", "导出"),
            (DocAction::Toc, "View table of contents", "查看目录"),
            (DocAction::JournalActivity, "Today's activity", "今日活动"),
            (DocAction::Trash, "Move to trash", "移动到回收站"),
            (
                DocAction::DefaultMode(DocMode::Edgeless),
                "Default to Edgeless mode",
                "默认为无界模式",
            ),
            (
                DocAction::DefaultMode(DocMode::Page),
                "Default to Page mode",
                "默认为文档模式",
            ),
        ] {
            assert_eq!(action.label(Locale::En), en, "{action:?} En");
            assert_eq!(action.label(Locale::ZhHans), zh, "{action:?} ZhHans");
        }
        assert_eq!(DocAction::Trash.label(Locale::ZhHk), "移至回收站");
        assert_eq!(
            DocAction::Favorite { favorited: false }.label(Locale::Fr),
            "Ajouter aux Favoris"
        );
    }

    #[test]
    fn can_export_doc_gates_menu_sheet_and_export_together() {
        let mut s = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        assert!(!s.can_export_doc("doc-arch"));
        assert!(!s.doc_actions("doc-arch").contains(&DocAction::Export));
        s.open_sheet(MobileSheet::Export, 1.0);
        assert_eq!(s.active_sheet, MobileSheet::None);

        s.export.host_supported = true;
        assert!(s.can_export_doc("doc-arch"));
        assert!(s.doc_actions("doc-arch").contains(&DocAction::Export));

        // Author view-lock (toggle_page_readonly) still permits export.
        assert!(s.toggle_page_readonly());
        assert!(s.can_export_doc("doc-arch"));
        assert!(s.doc_actions("doc-arch").contains(&DocAction::Export));
        assert!(s.toggle_page_readonly());

        // `Doc_Copy = Doc_Read`: Reader, catalog_read_only, and local write fence all permit export.
        s.active_workspace_mut()
            .set_doc_role("doc-arch", crate::state::DocRole::Reader);
        assert!(s.can_export_doc("doc-arch"));
        assert!(s.doc_actions("doc-arch").contains(&DocAction::Export));
        s.open_sheet(MobileSheet::Export, 2.0);
        assert_eq!(s.active_sheet, MobileSheet::Export);
        s.close_sheet(3.0);

        s.active_workspace_mut().catalog_read_only = true;
        assert!(s.can_export_doc("doc-arch"));
        assert!(s.doc_actions("doc-arch").contains(&DocAction::Export));
        s.active_workspace_mut().catalog_read_only = false;

        let ws_id = s.active_workspace_id().to_string();
        s.cloud.local_write_fenced_ws_id = Some(ws_id);
        assert!(s.can_export_doc("doc-arch"));
        assert!(s.doc_actions("doc-arch").contains(&DocAction::Export));
        s.cloud.local_write_fenced_ws_id = None;

        // `DocRole::Unknown`, missing, or trashed documents disable export and refuse opening the sheet.
        s.active_workspace_mut()
            .set_doc_role("doc-arch", crate::state::DocRole::Unknown);
        assert!(!s.can_export_doc("doc-arch"));
        assert!(!s.doc_actions("doc-arch").contains(&DocAction::Export));
        s.open_sheet(MobileSheet::Export, 4.0);
        assert_eq!(s.active_sheet, MobileSheet::None);
        s.active_workspace_mut()
            .set_doc_role("doc-arch", crate::state::DocRole::Manager);

        assert!(!s.can_export_doc("missing-doc"));
        s.active_workspace_mut()
            .doc_mut("doc-arch")
            .unwrap()
            .trashed = true;
        assert!(!s.can_export_doc("doc-arch"));
        assert!(!s.doc_actions("doc-arch").contains(&DocAction::Export));
        s.open_sheet(MobileSheet::Export, 5.0);
        assert_eq!(s.active_sheet, MobileSheet::None);
    }

    #[test]
    fn doc_actions_preserve_disabled_write_rows_and_allow_reader_favorite() {
        for (case, role, catalog_ro, trashed, expect_write, expect_fav) in [
            (
                "writable",
                crate::state::DocRole::Manager,
                false,
                false,
                true,
                true,
            ),
            (
                "reader",
                crate::state::DocRole::Reader,
                false,
                false,
                false,
                true,
            ),
            (
                "catalog_ro",
                crate::state::DocRole::Manager,
                true,
                false,
                false,
                false,
            ),
            (
                "trashed",
                crate::state::DocRole::Manager,
                false,
                true,
                false,
                false,
            ),
        ] {
            let mut s = crate::seed_showcase_state(
                crate::Locale::En,
                ui_tokens::ThemeMode::Light,
                "2026-12-15",
            );
            let ws_id = s.active_workspace_id().to_string();
            s.active_workspace_mut().set_doc_role("doc-arch", role);
            s.active_workspace_mut().catalog_read_only = catalog_ro;
            s.active_workspace_mut()
                .doc_mut("doc-arch")
                .unwrap()
                .trashed = trashed;

            let actions = s.doc_actions("doc-arch");
            let default_mode = actions
                .iter()
                .copied()
                .find(|a| matches!(a, DocAction::DefaultMode(_)))
                .expect(case);
            let favorite = actions
                .iter()
                .copied()
                .find(|a| matches!(a, DocAction::Favorite { .. }))
                .expect(case);
            assert!(actions.contains(&DocAction::Trash), "{case}");
            assert_eq!(
                s.doc_action_enabled("doc-arch", default_mode),
                expect_write,
                "{case}"
            );
            assert_eq!(
                s.doc_action_enabled("doc-arch", DocAction::Trash),
                expect_write,
                "{case}"
            );
            assert_eq!(
                s.doc_action_enabled("doc-arch", favorite),
                expect_fav,
                "{case}"
            );
            assert_eq!(
                s.toggle_favorite_scoped(&ws_id, "doc-arch"),
                expect_fav,
                "{case}"
            );
        }
    }
}
