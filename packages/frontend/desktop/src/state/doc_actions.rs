//! Document, folder, and journal lifecycle mutations on [`DesktopAppState`].

use affine_client::nav::{LocationChoice, LocationRef, Origin};
use affine_store::directory::DocMode;

use super::DesktopAppState;
use crate::split_view::{DesktopRoute, DocViewMode};

impl DesktopAppState {
    pub(crate) fn duplicate_header_doc(&mut self, doc_id: &str) -> Option<String> {
        use affine_client::ClientError;
        use affine_store::directory::DocId;
        use blocksuite_playground_doc::{session::PageDocSession, try_random_client_id};

        if self.store.is_readonly_sqlite()
            || !self.is_openable_doc(doc_id)
            || !self.store.ensure_doc_hydrated(doc_id).ok()?
        {
            return None;
        }
        let now = self.next_timestamp_ms();
        let now = self.store.doc_time_ms(now);
        let source = self.store.get_doc(doc_id)?;
        let client_id = try_random_client_id().ok()?;
        let id = format!("doc-{client_id:x}");
        let mut page = PageDocSession::new(&id, client_id).ok()?;
        page.apply_remote_update_v1(&source.encode_update_v1().ok()?)
            .ok()?;
        let root = source.snapshot().root.as_ref()?;
        let title = duplicated_doc_title(&source.meta.title);
        page.set_block_title_text(&root.id, &title, now.max(0) as u64)
            .ok()?;
        let typed_id = DocId::new(id.clone()).ok()?;
        let mut meta = source.meta.clone();
        let note_id = source.note_id.clone();
        let surface_id = source.surface_id.clone();
        meta.id.clone_from(&id);
        meta.title = title;
        meta.is_favorite = false;
        meta.journal_date = None;
        meta.page_width = None;
        meta.updated_date_ms = Some(now);
        meta.updated_at_ms = now;
        let update = page.encode_update_v1().ok()?;
        let tags = meta.tags.clone();
        let written = self.store.with_session_mirroring(now, |session| {
            let empty_page = PageDocSession::new(&id, client_id)
                .map_err(|error| ClientError::Store(error.to_string()))?;
            session.register_shell_page(typed_id, &meta.title, meta.default_mode, now)?;
            session.set_document_tags(&id, &meta.tags, now)?;
            session.register_loaded_doc(id.clone(), empty_page);
            session.merge_local_doc_update(&id, &update, now)
        });
        let mirrored = match written {
            Some(result) => {
                let (merged, mirrors) = result.ok()?;
                merged.then_some(())?;
                self.store.mark_writer_started(&id);
                self.store
                    .apply_directory_mirrors_for_created_page(&id, mirrors, now)
            }
            None => false,
        };
        self.store.register_seeded(meta, page, note_id, surface_id);
        if !mirrored && self.store.directory.db().root().is_meta_initialized() {
            let _ = self.store.directory.db_mut().set_page_tags(&id, &tags);
        }
        self.store.index_doc_links(&id);
        Some(id)
    }

    pub(crate) fn open_doc_in_split_with_mode(&mut self, doc_id: String, mode: DocViewMode) {
        if self.store.get_doc(&doc_id).is_none() {
            return;
        }
        let scope = self.current_scope();
        self.split
            .open_in_split(scope, DesktopRoute::Doc(doc_id), mode);
    }

    pub(crate) fn rename_header_doc(&mut self, doc_id: &str, title: &str) -> bool {
        if self.store.is_readonly_sqlite()
            || !self
                .store
                .get_doc(doc_id)
                .is_some_and(|doc| doc.meta.title != title)
            || !self.is_openable_doc(doc_id)
        {
            return false;
        }
        let now = self.next_timestamp_ms();
        self.store.rename_doc(doc_id, title, now)
    }

    pub fn open_split_edgeless_for_active_doc(&mut self) {
        if self
            .split
            .active()
            .active_route()
            .doc_id()
            .is_some_and(|id| !self.is_openable_doc(id))
        {
            return;
        }
        let scope = self.current_scope();
        self.split.split_active_doc_opposite_mode(scope);
    }

    pub fn create_new_doc(&mut self, mode: DocMode) -> String {
        if self.store.is_readonly_sqlite() {
            return String::new();
        }
        let now = self.next_timestamp_ms();
        let title = self.resolve_new_doc_title(mode);
        let id = self.store.create_doc(title, mode, None, now);
        if !id.is_empty() {
            let theme = self
                .editor_settings
                .edgeless_default_theme
                .to_doc_property_value(self.theme);
            self.store.set_doc_edgeless_color_theme(&id, theme);
            self.open_doc_in_active_pane(&id);
        }
        id
    }

    pub(crate) fn journal_doc_id(&self, date: &str) -> Option<&str> {
        // The store iterates its BTreeMap in document ID order.
        self.store
            .docs
            .values()
            .find(|entry| !entry.meta.trashed && entry.meta.journal_date.as_deref() == Some(date))
            .map(|entry| entry.meta.id.as_str())
    }

    pub(crate) fn select_journal_date(&mut self, date: &str) {
        if let Some(id) = self.journal_doc_id(date).map(str::to_owned) {
            self.open_journal_doc(self.split.active_pane, id, false);
            return;
        }
        let scope = self.current_scope();
        let pane = self.split.active_mut();
        let pick = Some(LocationChoice::Location(LocationRef::JournalDate(
            date.to_owned(),
        )));
        let route = DesktopRoute::Journals;
        if pane.active_route() != &route {
            pane.navigate(scope, route, None);
            if let Some(entry) = pane.history.current() {
                pane.history.pick_location(entry.seq, pick);
            }
        } else if pane
            .history
            .current()
            .is_none_or(|entry| entry.pick != pick)
        {
            pane.history
                .push(scope, route.to_nav_target(), Origin::Journal, pick);
            pane.scroll_y = 0.0;
        }
        pane.bump_journal_week_reset();
    }

    pub(super) fn open_journal_doc(&mut self, index: usize, id: String, replace: bool) {
        let pane = &self.split.panes[index];
        let replace = replace
            || (pane.active_route() == &DesktopRoute::Journals
                && self
                    .store
                    .get_doc(&id)
                    .and_then(|entry| entry.meta.journal_date.as_deref())
                    == Some(self.journal_date(pane)));
        let mode = self.openable_doc_mode(&id);
        let scope = self.current_scope();
        let pane = &mut self.split.panes[index];
        let route = DesktopRoute::Doc(id);
        if replace {
            pane.history
                .replace_current(scope, route.to_nav_target(), Origin::Journal, None);
            pane.active_tab_mut().route = route;
            pane.edgeless.camera_initialized = false;
            if let Some(mode) = mode {
                pane.set_mode(mode);
            }
            pane.scroll_y = 0.0;
        } else if pane.active_route() != &route {
            pane.navigate(scope, route, mode);
        }
        pane.bump_journal_week_reset();
    }

    pub(crate) fn create_journal(&mut self, date: &str) -> String {
        self.open_or_create_journal(date, false)
    }

    pub(crate) fn replace_with_today_journal(&mut self) {
        self.open_or_create_journal(&self.today_date.clone(), true);
    }

    fn open_or_create_journal(&mut self, date: &str, replace: bool) -> String {
        let id = if let Some(id) = self.journal_doc_id(date) {
            id.to_owned()
        } else if self.store.is_readonly_sqlite() {
            return String::new();
        } else {
            let now = self.next_timestamp_ms();
            self.store.open_or_create_journal(date, now)
        };
        if !id.is_empty() {
            self.open_journal_doc(self.split.active_pane, id.clone(), replace);
        }
        id
    }

    pub fn open_today_journal(&mut self) -> String {
        self.create_journal(&self.today_date.clone())
    }

    pub fn create_folder(&mut self, name: &str, parent_id: Option<String>) -> String {
        if self.store.is_readonly_sqlite() {
            return String::new();
        }
        let id = self.store.create_folder(name, parent_id);
        if !id.is_empty() {
            self.sidebar.expanded_folders.insert(id.clone());
        }
        id
    }

    pub fn trash_doc(&mut self, doc_id: &str) -> bool {
        if self.store.is_readonly_sqlite() {
            return false;
        }
        let now = self.next_timestamp_ms();
        let changed = self.store.trash_doc(doc_id, now);
        if changed {
            self.reconcile_doc_routes();
        }
        changed
    }

    pub fn restore_doc(&mut self, doc_id: &str) -> bool {
        if self.store.is_readonly_sqlite() {
            return false;
        }
        let now = self.next_timestamp_ms();
        self.store.restore_doc(doc_id, now)
    }

    pub fn permanently_delete_doc(&mut self, doc_id: &str) -> bool {
        if self.store.is_readonly_sqlite() {
            return false;
        }
        let changed = self.store.permanently_delete_doc(doc_id);
        if changed {
            self.reconcile_doc_routes();
        }
        changed
    }
}

/// Title of a duplicated document, as `getDuplicatedDocTitle` of `0.27.5` builds it: a
/// trailing `(n)` becomes `(n+1)`, and any other title gets `(1)`.
pub(super) fn duplicated_doc_title(title: &str) -> String {
    let numbered = title
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once('('))
        .filter(|(_, digits)| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
    match numbered {
        Some((base, digits)) => {
            let next = digits
                .parse::<u64>()
                .map_or(u64::MAX, |n| n.saturating_add(1));
            format!("{base}({next})")
        }
        None => format!("{title}(1)"),
    }
}
