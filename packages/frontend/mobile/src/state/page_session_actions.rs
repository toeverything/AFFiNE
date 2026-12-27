//! Journal conflicts, page reveals, journal strip navigation, and document tag updates
//! for [`MobileAppState`].

use affine_client::{NavTarget, Origin};
use affine_store::directory::DocMode;
use playground::{directory::EditorDocMode, overlays::OpenDocRequest};

use super::{
    MobileAppState, MobileDocRecord, MobileRoute, MobileSheet, MobileTab, page_session::PageReveal,
};

impl MobileAppState {
    /// Untrashed journals of the active workspace that share the journal date of `doc_id`, when
    /// there is more than one.
    pub fn journal_conflicts(&self, doc_id: &str) -> Vec<&MobileDocRecord> {
        self.doc_by_id(doc_id)
            .and_then(|d| d.journal_date.as_deref())
            .map_or_else(Vec::new, |date| self.journal_conflicts_on(date))
    }

    pub(super) fn journals_on(&self, date: &str) -> impl Iterator<Item = &MobileDocRecord> {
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

    /// Open the target of a reference in the mode of the reference, as `0.27.5`
    /// `DocLinkClicked` does. The editor then selects the blocks or the elements of the
    /// reference. A link to elements opens Edgeless mode, and a link to blocks opens Page mode.
    /// The primary mode of the document stays.
    pub(crate) fn open_doc_reference(&mut self, request: OpenDocRequest, origin: Origin) {
        let OpenDocRequest {
            doc_id,
            mode,
            block_ids,
            element_ids,
            ..
        } = request;
        let mode = mode
            .map(|mode| match mode {
                EditorDocMode::Page => DocMode::Page,
                EditorDocMode::Edgeless => DocMode::Edgeless,
            })
            .or_else(|| (!element_ids.is_empty()).then_some(DocMode::Edgeless))
            .or_else(|| (!block_ids.is_empty()).then_some(DocMode::Page));
        if let Some(mode) = mode {
            self.page_session.view_mode = Some((doc_id.clone(), mode));
        }
        if !block_ids.is_empty() || !element_ids.is_empty() {
            self.page_session.pending_reveal = Some(PageReveal::Selection {
                doc_id: doc_id.clone(),
                block_ids,
                element_ids,
            });
        }
        self.open_doc(&doc_id, origin);
    }

    /// Names one visit of a route in one visit of a workspace. A return to the same route is
    /// another visit.
    pub(crate) fn visit(&self) -> (u64, u64) {
        (self.workspace_visit, self.route_visit.0)
    }

    /// After a route change: a reveal leaves with its page, and `Search` sends its query again
    /// when it shows next, because the documents can change meanwhile.
    pub(super) fn settle_route_change(&mut self, now_ms: f64) {
        if self.route_visit.1 != self.route {
            self.route_visit = (self.route_visit.0 + 1, self.route.clone());
        }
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
        if let Some(target) =
            (self.page_session.pending_reveal.as_ref()).and_then(PageReveal::doc_id)
        {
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
