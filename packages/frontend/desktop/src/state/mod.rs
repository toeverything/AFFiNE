//! Complete deterministic state for the AFFiNE Desktop shell (`DesktopAppState`).

use std::collections::{BTreeMap, BTreeSet};

use affine_client::nav::{LocationChoice, LocationRef, Origin};
use affine_i18n::Key;
use affine_store::{AccountScope, directory::DocMode, workspace_db::WorkspaceCollection};
use ui_tokens::ThemeMode;

use crate::{
    doc_store::DesktopDocStore,
    draft_store::{ComposerDraftStore, DesktopDraftBackend, MemoryDraftBackend},
    peek_view::PeekViewState,
    quick_search::QuickSearchState,
    sidebar::SidebarState,
    split_view::{DesktopRoute, DocViewMode, SplitLayout},
};

mod calendar;
mod doc_width;
mod editor_settings;
mod navigation_scope;
mod peek;

pub(crate) use calendar::{day_noon_utc_ms, parse_day};
pub use editor_settings::{
    EdgelessDefaultTheme, EditorSettings, NewDocDateTitleFormat, OpenLinkMode,
    resolve_doc_edgeless_theme,
};
pub(crate) use navigation_scope::NavigationScope;

/// Active tab of the right inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocInspectorTab {
    Comments,
    Outline,
    Info,
    Frame,
    Journal,
    /// A tab that the app root adds (`WindowContributions::add_sidebar_tab`), by its ID.
    Contributed(&'static str),
}

/// Active top-level modal overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopModal {
    Settings,
    /// The server administration dialog (`admin_modal`).
    Admin,
    /// The dialog that names a new workspace (`create_workspace_modal`).
    CreateWorkspace,
}

/// The open `EditCollection` dialog and the collection that it edits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionEditor {
    /// The collection as it was when the dialog opened. `Reset` returns to its rules.
    pub(crate) init: WorkspaceCollection,
    pub(crate) value: WorkspaceCollection,
    /// `Rules` mode, or `Pages` mode when `false`.
    pub(crate) rules: bool,
    pub(crate) preview: bool,
    pub(crate) include_open: bool,
    pub(crate) search: String,
    /// Keys the text fields of one opening of the dialog.
    pub(crate) session: i64,
    /// Counts the `Reset` clicks. The condition fields show the restored values because each
    /// reset keys them again.
    pub(crate) resets: u64,
}

/// Three-state desktop appearance preference (`System` / `Light` / `Dark`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub const fn resolve(self, system_theme: ThemeMode) -> ThemeMode {
        match self {
            Self::System => system_theme,
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorFontPreferences {
    pub style: playground::EditorFontStyle,
    pub(crate) custom_family: Option<ui::SharedString>,
    size: u8,
}

impl Default for EditorFontPreferences {
    fn default() -> Self {
        Self {
            style: playground::EditorFontStyle::Sans,
            custom_family: None,
            size: playground::EDITOR_FONT_SIZE_DEFAULT as u8,
        }
    }
}

impl EditorFontPreferences {
    pub const SIZES: std::ops::RangeInclusive<u8> =
        playground::EDITOR_FONT_SIZE_MIN as u8..=playground::EDITOR_FONT_SIZE_MAX as u8;

    pub fn size(&self) -> u8 {
        self.size
    }

    pub fn set_size(&mut self, size: u8) {
        if Self::SIZES.contains(&size) {
            self.size = size;
        }
    }
}

/// Complete deterministic state of the AFFiNE Desktop shell.
pub struct DesktopAppState {
    pub theme: ThemeMode,
    pub theme_preference: ThemePreference,
    pub system_theme: ThemeMode,
    pub display_language: String,
    pub(crate) prefs_path: Option<std::path::PathBuf>,
    pub default_doc_mode: DocMode,
    pub editor_font: EditorFontPreferences,
    pub editor_settings: EditorSettings,
    pub today_date: String,
    pub logical_clock_ms: i64,
    pub store: DesktopDocStore,
    cloud_nav_scope: Option<(String, AccountScope)>,
    pub draft_store: ComposerDraftStore<DesktopDraftBackend>,
    /// Populated when an on-disk workspace's isolated draft directory failed to initialize.
    pub draft_store_error: Option<String>,
    pub sidebar: SidebarState,
    pub split: SplitLayout,
    pub(crate) web_chrome: bool,
    /// Workbench layouts of the inactive workspaces, keyed by workspace ID.
    pub parked_layouts: BTreeMap<String, SplitLayout>,
    pub quick_search: QuickSearchState,
    pub peek_view: PeekViewState,
    pub inspector_tab: Option<DocInspectorTab>,
    pub inspector_width: f32,
    pub modal: Option<DesktopModal>,
    /// The settings dialog opens on the members of the workspace instead of its first page.
    pub(crate) settings_opens_members: bool,
    pub collection_editor: Option<CollectionEditor>,
    doc_routes_revision: Option<u64>,
    /// Documents of each workspace that a link opened while the workspace held none of them.
    missing_targets: BTreeMap<String, BTreeSet<String>>,
}

impl DesktopAppState {
    pub const MIN_INSPECTOR_WIDTH: f32 = crate::views_extra::WORKBENCH_SIDEBAR_WIDTH;
    pub const MAX_INSPECTOR_WIDTH: f32 = 1400.0;

    /// Set the right sidebar width clamped to the JS `0.27.5` `workbench-root` bounds.
    pub fn set_inspector_width(&mut self, width: f32) {
        if width.is_finite() {
            self.inspector_width =
                width.clamp(Self::MIN_INSPECTOR_WIDTH, Self::MAX_INSPECTOR_WIDTH);
        }
    }

    /// The shell language, read from the stored display language tag.
    pub fn locale(&self) -> crate::Locale {
        crate::Locale::parse(&self.display_language)
    }

    /// Seed a deterministic showcase desktop workspace ready for interactive use or offscreen rendering.
    pub fn seed_showcase(theme: ThemeMode, today_date: &str) -> Self {
        let store = DesktopDocStore::seed_showcase(today_date);
        let mut state = Self::from_doc_store_in_memory(store, theme, today_date);
        state.add_showcase_draft();
        state
    }

    /// Add the showcase welcome draft with one attachment to the active workspace.
    pub(crate) fn add_showcase_draft(&mut self) {
        let ws_id = self.store.active_workspace().id.clone();
        let target_doc = self.store.visible_docs().first().map(|d| d.id.clone());
        let _ = self.draft_store.upsert_draft(
            "draft-welcome",
            ws_id,
            target_doc,
            "Local scratchpad draft",
            "Physically isolated from <spaceId>.db until explicitly published.",
            1_764_300_950,
        );
        let _ = self.draft_store.attach_bytes(
            "draft-welcome",
            "diagram.png",
            "image/png",
            b"affine-desktop-draft-blob-v1",
            1_764_300_951,
        );
    }

    /// Construct a desktop shell state from any [`DesktopDocStore`].
    ///
    /// For on-disk SQLite workspaces (native targets), unpublished drafts are persisted via
    /// [`crate::draft_store::DiskDraftBackend`] in a physically isolated sibling directory
    /// outside `<spaceId>.db` / `.affine`. If disk draft directory validation or initialization
    /// fails, mounts [`DesktopDraftBackend::Unavailable`] and records [`Self::draft_store_error`]
    /// so subsequent draft saves truthfully return `Err` instead of silently falling back to RAM.
    /// Pure in-memory stores use `MemoryDraftBackend`.
    pub fn from_doc_store(store: DesktopDocStore, theme: ThemeMode, today_date: &str) -> Self {
        #[cfg(not(target_family = "wasm"))]
        if let Some(b) = store.sqlite_backing.as_ref() {
            let open_res: crate::draft_store::DraftStoreResult<
                ComposerDraftStore<DesktopDraftBackend>,
            > = crate::draft_store::validate_workspace_segment(&b.space_id).and_then(|()| {
                let draft_dir = b
                    .path
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join(".affine-desktop-drafts")
                    .join(&b.space_id);
                let backend = crate::draft_store::DiskDraftBackend::open(&draft_dir)?;
                ComposerDraftStore::open(DesktopDraftBackend::Disk(backend))
            });
            return match open_res {
                Ok(draft_store) => Self::from_doc_store_and_drafts(
                    store,
                    draft_store,
                    None,
                    crate::workbench::preferences::default_prefs_path(),
                    theme,
                    today_date,
                ),
                Err(err) => {
                    let reason = err.to_string();
                    let unavailable = DesktopDraftBackend::Unavailable {
                        namespace: "unavailable://affine-desktop-composer-drafts".to_string(),
                        reason: reason.clone(),
                    };
                    let draft_store = ComposerDraftStore::from_fresh_backend(unavailable);
                    Self::from_doc_store_and_drafts(
                        store,
                        draft_store,
                        Some(reason),
                        crate::workbench::preferences::default_prefs_path(),
                        theme,
                        today_date,
                    )
                }
            };
        }
        Self::from_doc_store_in_memory(store, theme, today_date)
    }

    /// Construct a desktop shell state backed by a persistent [`crate::draft_store::DiskDraftBackend`].
    #[cfg(not(target_family = "wasm"))]
    pub fn from_doc_store_with_draft_dir(
        store: DesktopDocStore,
        draft_dir: impl Into<std::path::PathBuf>,
        theme: ThemeMode,
        today_date: &str,
    ) -> crate::draft_store::DraftStoreResult<Self> {
        let backend = crate::draft_store::DiskDraftBackend::open(draft_dir)?;
        let draft_store = ComposerDraftStore::open(DesktopDraftBackend::Disk(backend))?;
        Ok(Self::from_doc_store_and_drafts(
            store,
            draft_store,
            None,
            crate::workbench::preferences::default_prefs_path(),
            theme,
            today_date,
        ))
    }

    /// Construct a desktop shell state with a pure in-memory draft store (tests / read-only inspection / wasm32).
    pub fn from_doc_store_in_memory(
        store: DesktopDocStore,
        theme: ThemeMode,
        today_date: &str,
    ) -> Self {
        let backend = MemoryDraftBackend::isolated_desktop_default();
        let draft_store =
            ComposerDraftStore::from_fresh_backend(DesktopDraftBackend::Memory(backend));
        Self::from_doc_store_and_drafts(store, draft_store, None, None, theme, today_date)
    }

    /// `prefs_path` is the preference file of a state that the app opens from disk. A state in
    /// memory has none, so that it never reads or writes the user's preferences.
    fn from_doc_store_and_drafts(
        mut store: DesktopDocStore,
        draft_store: ComposerDraftStore<DesktopDraftBackend>,
        draft_store_error: Option<String>,
        prefs_path: Option<std::path::PathBuf>,
        theme: ThemeMode,
        today_date: &str,
    ) -> Self {
        let scope = NavigationScope::local(&store.active_workspace().id).owned();
        let split = SplitLayout::single(scope, initial_route(&store), DocViewMode::Page);
        store.use_system_calendar(today_date);
        let theme_preference = match theme {
            ThemeMode::Light => ThemePreference::Light,
            ThemeMode::Dark => ThemePreference::Dark,
        };
        let display_language =
            crate::workbench::preferences::load_language_from(prefs_path.as_deref());
        let editor_settings =
            crate::workbench::editor_prefs::load_editor_settings_from(prefs_path.as_deref());

        let editor_font =
            crate::workbench::editor_prefs::load_editor_font_from(prefs_path.as_deref());

        Self {
            theme,
            theme_preference,
            system_theme: theme,
            display_language,
            prefs_path,
            default_doc_mode: DocMode::Page,
            editor_font,
            editor_settings,
            today_date: today_date.to_string(),
            logical_clock_ms: calendar::initial_logical_clock_ms(today_date),
            store,
            cloud_nav_scope: None,
            draft_store,
            draft_store_error,
            sidebar: SidebarState::default(),
            split,
            web_chrome: false,
            parked_layouts: BTreeMap::new(),
            quick_search: QuickSearchState::default(),
            peek_view: PeekViewState::default(),
            inspector_tab: None,
            inspector_width: Self::MIN_INSPECTOR_WIDTH,
            modal: None,
            settings_opens_members: false,
            collection_editor: None,
            doc_routes_revision: None,
            missing_targets: BTreeMap::new(),
        }
    }

    /// Make workspace `index` active with its own workbench layout.
    ///
    /// Panes, tabs, and history belong to one workspace: the layout of the old workspace is
    /// parked and the new workspace gets its parked layout back, or a fresh single pane.
    pub fn switch_workspace(&mut self, index: usize) {
        let old_id = self.store.active_workspace().id.clone();
        self.store.switch_workspace(index);
        let new_id = self.store.active_workspace().id.clone();
        if new_id == old_id {
            return;
        }
        self.quick_search.clear_block_matches();
        let next = self.parked_layouts.remove(&new_id).unwrap_or_else(|| {
            SplitLayout::single(
                self.current_scope(),
                initial_route(&self.store),
                DocViewMode::Page,
            )
        });
        let previous = std::mem::replace(&mut self.split, next);
        self.parked_layouts.insert(old_id, previous);
        self.doc_routes_revision = None;
        self.sidebar.scroll_y = 0.0;
        self.peek_view.close();
        self.reconcile_doc_routes();
    }

    pub fn set_theme_preference(&mut self, pref: ThemePreference) {
        self.theme_preference = pref;
        self.theme = pref.resolve(self.system_theme);
    }

    pub fn set_system_theme(&mut self, system_theme: ThemeMode) {
        self.system_theme = system_theme;
        if self.theme_preference == ThemePreference::System {
            self.theme = system_theme;
        }
    }

    /// Bind an explicit JSON preferences file path and reload persisted preferences from it.
    pub fn bind_prefs_path(&mut self, path: std::path::PathBuf) {
        self.display_language = crate::workbench::preferences::load_language_from(Some(&path));
        self.editor_settings =
            crate::workbench::editor_prefs::load_editor_settings_from(Some(&path));
        self.editor_font = crate::workbench::editor_prefs::load_editor_font_from(Some(&path));
        self.prefs_path = Some(path);
    }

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
        meta.updated_at_ms = now;
        let update = page.encode_update_v1().ok()?;
        let tags = meta.tags.clone();
        let written = self.store.with_session(now, |session| {
            let empty_page = PageDocSession::new(&id, client_id)
                .map_err(|error| ClientError::Store(error.to_string()))?;
            session.register_shell_page(typed_id, &meta.title, meta.default_mode, now)?;
            session.set_document_tags(&id, &meta.tags, now)?;
            session.register_loaded_doc(id.clone(), empty_page);
            session.merge_local_doc_update(&id, &update, now)
        });
        if let Some(result) = &written {
            result.as_ref().ok()?.then_some(())?;
            self.store.mark_writer_started(&id);
        }
        self.store.register_seeded(meta, page, note_id, surface_id);
        if written.is_none() && self.store.directory.db().root().is_meta_initialized() {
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
    }

    fn open_journal_doc(&mut self, index: usize, id: String, replace: bool) {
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

    pub fn open_quick_search(&mut self) {
        self.modal = None;
        self.peek_view.close();
        self.quick_search.locale = self.locale();
        self.quick_search.open();
        self.quick_search.color_mode = self.theme_preference;
        self.quick_search.font_style = self.editor_font.style;
        self.quick_search.today_journal_exists = self.journal_doc_id(&self.today_date).is_some();
    }

    pub fn open_settings(&mut self) {
        self.quick_search.close();
        self.peek_view.close();
        self.modal = Some(DesktopModal::Settings);
        self.settings_opens_members = false;
    }

    /// Open the settings dialog on the members of the active workspace.
    pub(crate) fn open_workspace_members(&mut self) {
        self.open_settings();
        self.settings_opens_members = true;
    }

    pub fn close_modal(&mut self) {
        self.modal = None;
    }

    /// Open `EditCollection` in `Rules` mode, in `Pages` mode, or in the mode that the
    /// collection's filters choose when `rules` is `None`.
    pub fn open_collection_editor(&mut self, id: &str, rules: Option<bool>) -> bool {
        let Some(init) = self.store.collection_record(id) else {
            return false;
        };
        self.quick_search.close();
        self.peek_view.close();
        let session = self.next_timestamp_ms();
        self.collection_editor = Some(CollectionEditor {
            session,
            rules: rules.unwrap_or(!init.filters.is_empty()),
            include_open: !init.allow_list.is_empty(),
            value: init.clone(),
            init,
            preview: true,
            search: String::new(),
            resets: 0,
        });
        true
    }

    /// Write the edited collection and close the dialog. A blank name keeps it open.
    pub fn save_collection_editor(&mut self) -> bool {
        match self.collection_editor.take() {
            Some(editor) if editor.value.name.trim().is_empty() => {
                self.collection_editor = Some(editor);
                false
            }
            Some(editor) => self.store.update_collection(editor.value),
            None => false,
        }
    }

    pub fn toggle_inspector(&mut self) {
        self.inspector_tab = match self.inspector_tab {
            Some(_) => None,
            None => Some(DocInspectorTab::Outline),
        };
    }

    pub(crate) fn route_title(&self, route: &DesktopRoute) -> String {
        let locale = self.locale();
        match route {
            DesktopRoute::Doc(id) => self
                .store
                .get_doc(id)
                .filter(|e| !e.meta.title.is_empty())
                .map_or_else(
                    || Key::ShellWorkbenchUntitled.t(locale).to_string(),
                    |e| e.meta.title.clone(),
                ),
            DesktopRoute::AllDocs => Key::ShellWorkbenchAllDocsHeader.t(locale).to_string(),
            DesktopRoute::Journals => Key::ShellWorkbenchJournals.t(locale).to_string(),
            DesktopRoute::Collection(id) => self
                .store
                .collections
                .iter()
                .find(|c| c.id == *id)
                .map(|c| c.name.clone())
                .unwrap_or_else(|| Key::ShellWorkbenchCollection.t(locale).to_string()),
            DesktopRoute::Tag(tag) => self.store.tag_label(tag),
            DesktopRoute::Trash => Key::ShellWorkbenchTrash.t(locale).to_string(),
            DesktopRoute::Contributed(id) => id.clone(),
        }
    }
}

/// Title of a duplicated document, as `getDuplicatedDocTitle` of `0.27.5` builds it: a
/// trailing `(n)` becomes `(n+1)`, and any other title gets `(1)`.
fn duplicated_doc_title(title: &str) -> String {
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

fn is_openable_doc(store: &DesktopDocStore, doc_id: &str) -> bool {
    store
        .get_doc(doc_id)
        .is_some_and(|entry| !entry.meta.trashed)
}

/// First route of a workspace that has no layout yet.
fn initial_route(store: &DesktopDocStore) -> DesktopRoute {
    if is_openable_doc(store, "doc-arch") {
        DesktopRoute::Doc("doc-arch".into())
    } else if let Some(first) = store.visible_docs().first() {
        DesktopRoute::Doc(first.id.clone())
    } else {
        DesktopRoute::AllDocs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PeekAction, quick_search::QuickSearchItem};

    #[tokio::test]
    async fn duplicate_queues_the_workspace_root_and_survives_local_reopen() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, SqliteWorkspaceStore};
        use affine_store::{DocRoute, WorkspaceResource, directory::DocId};
        use blocksuite_playground_doc::read::BlockContent;

        use crate::doc_store::SessionWriter;
        mod memory_peer {
            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../client/tests/support/document_peer.rs"
            ));
        }
        let peer = memory_peer::MemoryDocumentPeer::default();

        const SERVER: &str = "test-server";
        const ORIGIN: &str = "https://example.com";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let space = state.store.active_workspace().id.clone();
        let now = state.logical_clock_ms;
        let sqlite = SqliteWorkspaceStore::open_in_memory(&space).await.unwrap();
        let mut session = sqlite
            .load_workspace_session("desktop", 41, HostKind::Native, SERVER, ORIGIN, now)
            .await
            .unwrap();
        session.bind_document_peer(Box::new(peer.clone())).unwrap();
        let session = Arc::new(Mutex::new(session));
        state.store.bind_writer(SessionWriter::new(
            space.clone(),
            session.clone(),
            Default::default(),
            now,
        ));

        let source_tags = state.store.get_doc("doc-arch").unwrap().meta.tags.clone();
        assert!(!source_tags.is_empty());
        let copy = state.duplicate_header_doc("doc-arch").expect("copy");
        let title = "AFFiNE Desktop Shell Architecture(1)";
        state.store.unbind_writer();
        let mut session = Arc::into_inner(session).unwrap().into_inner().unwrap();
        let queued = peer.take_pushes();
        // One root update registers the page and one sets its tags.
        assert_eq!(
            queued
                .iter()
                .filter(|push| matches!(&push.address.route,
            DocRoute::Workspace { id, resource: WorkspaceResource::Root } if id == &space))
                .count(),
            2
        );
        assert!(queued.iter().any(|push| matches!(&push.address.route,
            DocRoute::Workspace { id, resource: WorkspaceResource::Page(page) } if id == &space && page == &copy)));
        sqlite
            .flush_session_mutations(&mut session, Some(SERVER), state.logical_clock_ms)
            .await
            .unwrap();
        drop(session);

        let reopened = sqlite
            .load_workspace_session("desktop", 42, HostKind::Native, SERVER, ORIGIN, now)
            .await
            .unwrap();
        let entry = reopened
            .directory()
            .lock_directory()
            .get_doc(&DocId::new(copy.clone()).unwrap())
            .unwrap()
            .expect("copy in persisted directory");
        assert_eq!(entry.title, title);
        assert_eq!(entry.tags, source_tags);
        let row = reopened
            .directory()
            .lock_directory()
            .db()
            .root()
            .get_page(&copy)
            .unwrap()
            .unwrap();
        assert_eq!(row.updated_date_ms, Some(state.logical_clock_ms));
        let page = sqlite.load_doc_session(&copy, 42).await.unwrap().unwrap();
        let root = page.read_page_snapshot().unwrap().root.unwrap();
        assert!(matches!(&root.content, BlockContent::Page { title: text } if text.plain == title));
    }

    #[test]
    fn duplicate_keeps_the_tags_of_its_source_without_a_session() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let tags = state.store.get_doc("doc-arch").unwrap().meta.tags.clone();
        assert!(!tags.is_empty());
        let copy = state.duplicate_header_doc("doc-arch").expect("copy");
        assert_eq!(state.store.get_doc(&copy).unwrap().meta.tags, tags);
        let page = state.store.directory.db().root().get_page(&copy).unwrap();
        assert_eq!(page.expect("copy in meta.pages").tags, tags);
    }

    #[test]
    fn duplicated_doc_title_numbers_a_trailing_sequence_like_0_27_5() {
        // Expected titles are the output of `getDuplicatedDocTitle`
        // (`packages/frontend/core/src/modules/doc/services/duplicate-title.ts`) for each input.
        for (title, expected) in [
            ("", "(1)"),
            ("Foo", "Foo(1)"),
            ("Foo(1)", "Foo(2)"),
            ("Foo (2)", "Foo (3)"),
            ("Foo(9)", "Foo(10)"),
            (" Foo ", " Foo (1)"),
            ("Foo (1) ", "Foo (1) (1)"),
            ("Foo(x)", "Foo(x)(1)"),
            ("Foo()", "Foo()(1)"),
            ("(3)", "(4)"),
            ("a(1)(2)", "a(1)(3)"),
            ("Foo(007)", "Foo(8)"),
            ("Foo\u{ff08}1\u{ff09}", "Foo\u{ff08}1\u{ff09}(1)"),
            ("Foo(1", "Foo(1(1)"),
            ("中文(5)", "中文(6)"),
            ("Foo(\u{661})", "Foo(\u{661})(1)"),
            ("Foo(-1)", "Foo(-1)(1)"),
        ] {
            assert_eq!(duplicated_doc_title(title), expected, "{title:?}");
        }
    }

    #[test]
    fn sidebar_folder_crud_and_trash_lifecycle() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        let folder_id = state.create_folder("Q4 Release", Some("f-eng".into()));
        assert!(state.store.docs_in_folder(&folder_id).is_empty());

        let doc_id = state.create_new_doc(DocMode::Page);
        state.store.move_doc_to_folder(&doc_id, Some(&folder_id));
        assert_eq!(state.store.docs_in_folder(&folder_id).len(), 1);
        assert!(state.store.remove_doc_from_folder(&doc_id, &folder_id));
        assert!(state.store.docs_in_folder(&folder_id).is_empty());

        // Trash -> Restore -> Trash -> Permanent Delete
        assert!(state.trash_doc(&doc_id));
        assert!(state.store.trashed_docs().iter().any(|d| d.id == doc_id));
        assert!(state.restore_doc(&doc_id));
        assert!(!state.store.trashed_docs().iter().any(|d| d.id == doc_id));
        assert!(state.trash_doc(&doc_id));
        assert!(state.permanently_delete_doc(&doc_id));
        assert!(state.store.get_doc(&doc_id).is_none());
    }

    #[test]
    fn new_page_stores_an_empty_title_and_displays_untitled() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let id = state.create_new_doc(DocMode::Page);
        let doc = state.store.get_doc(&id).expect("new page");
        assert!(doc.meta.title.is_empty());
        let (title, _) = doc
            .try_session()
            .expect("session")
            .read_editable_text("root")
            .expect("page title");
        assert!(title.is_empty());
        assert_eq!(
            state.route_title(state.split.active().active_route()),
            "Untitled"
        );
    }

    #[test]
    fn split_view_shares_live_crdt_doc_across_page_and_edgeless_panes() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_split_edgeless_for_active_doc();
        assert_eq!(state.split.panes.len(), 2);
        assert_eq!(state.split.panes[0].active_mode(), DocViewMode::Page);
        assert_eq!(state.split.panes[1].active_mode(), DocViewMode::Edgeless);
        assert_eq!(
            state.split.panes[0].active_route().doc_id(),
            Some("doc-arch")
        );
        assert_eq!(
            state.split.panes[1].active_route().doc_id(),
            Some("doc-arch")
        );

        let rev_before = state.store.get_doc("doc-arch").unwrap().revision;
        let block_id = state
            .store
            .append_paragraph(
                "doc-arch",
                "Live synced paragraph across split panes",
                1_764_302_000,
            )
            .expect("append paragraph");
        let live = state.store.get_doc("doc-arch").unwrap();
        assert!(live.revision > rev_before);
        let root = live.snapshot().root.as_ref().unwrap();
        assert!(root.walk().any(|n| n.id == block_id));
    }

    #[test]
    fn peek_view_opens_its_document_in_the_current_pane() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_peek_view("doc-board");
        assert!(state.peek_view.is_open());
        assert_eq!(state.peek_view.doc_id.as_deref(), Some("doc-board"));
        state.apply_peek_action(PeekAction::OpenInCurrentPane);
        assert!(!state.peek_view.is_open());
        assert_eq!(
            state.split.active().active_route().doc_id(),
            Some("doc-board")
        );
    }

    #[test]
    fn theme_preference_three_states_and_large_workspace_search() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.set_system_theme(ThemeMode::Dark);
        state.set_theme_preference(ThemePreference::System);
        assert_eq!(state.theme, ThemeMode::Dark);
        state.set_theme_preference(ThemePreference::Light);
        assert_eq!(state.theme, ThemeMode::Light);
        state.set_theme_preference(ThemePreference::Dark);
        assert_eq!(state.theme, ThemeMode::Dark);

        for i in 0..165 {
            state.store.create_doc(
                format!("Bulk Spec Document {i:03}"),
                DocMode::Page,
                None,
                1_764_310_000 + i,
            );
        }
        assert!(state.store.visible_docs().len() >= 165);
        state.open_quick_search();
        state.quick_search.set_query("Bulk Spec Document 160");
        let items = state.quick_search.items(&state.store);
        assert!(items.iter().any(|item| matches!(
            item,
            QuickSearchItem::Doc { title, .. } if title == "Bulk Spec Document 160"
        )));

        // A color mode change sets the preference and the resolved theme together.
        state.set_theme_preference(ThemePreference::Light);
        state.set_theme_preference(ThemePreference::Dark);
        assert_eq!(state.theme, ThemeMode::Dark);
        assert_eq!(state.theme_preference, ThemePreference::Dark);

        // External DesktopDocStore constructed via from_doc_store starts with zero synthetic drafts.
        let external = DesktopAppState::from_doc_store(
            DesktopDocStore::seed_showcase("2026-11-28"),
            ThemeMode::Light,
            "2026-11-28",
        );
        assert_eq!(external.draft_store.draft_count(), 0);
    }

    #[test]
    fn rename_doc_splices_real_nanoid_root_title_in_place() {
        let mut store = DesktopDocStore::seed_showcase("2026-11-28");
        let doc_id = "doc-nanoid-root";
        let mut session = blocksuite_playground_doc::session::PageDocSession::new(
            doc_id,
            blocksuite_playground_doc::client_id_from_seed(42),
        )
        .unwrap();
        session
            .add_block(
                "xK9mP2qR7v",
                blocksuite_playground_doc::schema::BlockSpec::Page {
                    title: "Initial Title".into(),
                },
                None,
                None,
                100,
            )
            .unwrap();
        store.register_seeded(
            crate::doc_store::DesktopDocMeta {
                id: doc_id.into(),
                title: "Initial Title".into(),
                summary: String::new(),
                default_mode: DocMode::Page,
                page_width: None,
                tags: Vec::new(),
                is_favorite: false,
                trashed: false,
                journal_date: None,
                updated_date_ms: None,
                updated_at_ms: 100,
                outgoing_refs: Vec::new(),
            },
            session,
            String::new(),
            String::new(),
        );

        assert!(store.rename_doc(doc_id, "Updated NanoID Title", 200));
        let updated = store.get_doc(doc_id).unwrap();
        assert_eq!(updated.meta.title, "Updated NanoID Title");
        let root = updated.snapshot().root.as_ref().unwrap();
        assert_eq!(root.id, "xK9mP2qR7v");
        match &root.content {
            blocksuite_playground_doc::read::BlockContent::Page { title } => {
                assert_eq!(title.plain, "Updated NanoID Title");
            }
            other => panic!("expected Page root block, got {other:?}"),
        }
    }

    #[test]
    fn switching_workspaces_isolates_docs_and_mutations() {
        let mut store = DesktopDocStore::seed_showcase("2026-11-28");
        assert_eq!(store.active_workspace_idx, 0);
        let original_title = store.get_doc("doc-arch").unwrap().meta.title.clone();

        // Switch to workspace 1 (Personal Notes) — must have its own isolated doc map.
        store.switch_workspace(1);
        assert_eq!(store.active_workspace_idx, 1);
        assert!(
            store.get_doc("doc-arch").is_none(),
            "workspace 1 must not share workspace 0's docs"
        );
        let b_id = store.create_doc("Workspace B Only", DocMode::Page, None, 1_764_330_000);
        assert!(store.rename_doc(&b_id, "Workspace B Renamed", 1_764_330_010));

        // Switch back to workspace 0 — completely unaffected.
        store.switch_workspace(0);
        assert_eq!(
            store.get_doc("doc-arch").unwrap().meta.title,
            original_title
        );
        assert!(store.get_doc(&b_id).is_none());

        // Switch back to workspace 1 — retains its own doc.
        store.switch_workspace(1);
        assert_eq!(
            store.get_doc(&b_id).unwrap().meta.title,
            "Workspace B Renamed"
        );
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn disk_draft_backend_persists_draft_and_attachment_across_reopen() {
        let temp_root = std::env::temp_dir().join("affine-desktop-draft-persist-test");
        let _ = std::fs::remove_dir_all(&temp_root);
        let payload = b"persisted-desktop-attachment-bytes-v1";

        let hash = {
            let store = DesktopDocStore::seed_showcase("2026-11-28");
            let mut state = DesktopAppState::from_doc_store_with_draft_dir(
                store,
                &temp_root,
                ThemeMode::Light,
                "2026-11-28",
            )
            .unwrap();
            assert_eq!(state.draft_store.draft_count(), 0);
            state
                .draft_store
                .upsert_draft(
                    "draft-persisted",
                    "ws-1",
                    Some("doc-arch".into()),
                    "Persisted Draft Title",
                    "Body survives restart",
                    1_764_340_000,
                )
                .unwrap();
            let (hash, _) = state
                .draft_store
                .attach_bytes(
                    "draft-persisted",
                    "spec.png",
                    "image/png",
                    payload,
                    1_764_340_010,
                )
                .unwrap();
            hash
        };

        // Reopen a brand new DesktopAppState pointing at the same isolated draft directory.
        let store2 = DesktopDocStore::seed_showcase("2026-11-28");
        let reopened = DesktopAppState::from_doc_store_with_draft_dir(
            store2,
            &temp_root,
            ThemeMode::Light,
            "2026-11-28",
        )
        .unwrap();
        let draft = reopened.draft_store.get_draft("draft-persisted").unwrap();
        assert_eq!(draft.title, "Persisted Draft Title");
        assert_eq!(draft.body_markdown, "Body survives restart");
        assert_eq!(
            reopened
                .draft_store
                .read_attachment(&hash)
                .unwrap()
                .as_slice(),
            payload
        );
        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn unwritable_disk_draft_dir_fails_closed_instead_of_falling_back_to_ram() {
        let temp_root = std::env::temp_dir().join("affine-desktop-unwritable-draft-test");
        let _ = std::fs::remove_dir_all(&temp_root);
        std::fs::create_dir_all(&temp_root).unwrap();
        // Create a regular file at `.affine-desktop-drafts` so `create_dir_all` fails reliably
        // regardless of OS permissions or root UID.
        std::fs::write(temp_root.join(".affine-desktop-drafts"), b"blocker").unwrap();

        let mut store = DesktopDocStore::seed_showcase("2026-11-28");
        store.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
            temp_root.join("sample.affine"),
            "ws-blocked".to_string(),
            0,
        ));
        let mut state = DesktopAppState::from_doc_store(store, ThemeMode::Light, "2026-11-28");
        assert!(
            state.draft_store_error.is_some(),
            "failed disk draft dir init must expose draft_store_error"
        );
        let save_err = state.draft_store.upsert_draft(
            "d-1",
            "ws-blocked",
            None,
            "Must Fail",
            "Should not pretend to persist in RAM",
            1_764_350_000,
        );
        assert!(
            matches!(
                save_err,
                Err(crate::draft_store::DraftStoreError::Backend(_))
            ),
            "saving draft when disk draft dir failed to open must return Err, got {save_err:?}"
        );

        // Path-traversal and forbidden-DB-suffix space_ids must fail closed without panicking.
        for bad_space_id in ["../escape", "evil.db", "ws.affine"] {
            let mut store_bad = DesktopDocStore::seed_showcase("2026-11-28");
            store_bad.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
                temp_root.join("sample.affine"),
                bad_space_id.to_string(),
                0,
            ));
            let mut state_bad =
                DesktopAppState::from_doc_store(store_bad, ThemeMode::Light, "2026-11-28");
            assert!(
                state_bad.draft_store_error.is_some(),
                "invalid space_id `{bad_space_id}` must expose draft_store_error"
            );
            assert!(
                state_bad
                    .draft_store
                    .upsert_draft("d-2", bad_space_id, None, "Bad", "Body", 1_764_350_001)
                    .is_err(),
                "saving draft for invalid space_id `{bad_space_id}` must return Err"
            );
        }
        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn readonly_sqlite_reads_uncompacted_updates_and_never_swallows_hydration_errors() {
        let db_path = std::env::temp_dir().join("affine-desktop-uncompacted-ro-test.affine");
        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));

        // Seed a SQLite workspace with a root doc + a page doc having BOTH snapshots AND uncompacted updates.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let doc_id = "doc-uncompacted";
        rt.block_on(async {
            let storage =
                affine_store::sqlite::SqliteDocStorage::new(db_path.to_string_lossy().into_owned());
            storage.connect().await.unwrap();
            let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(
                "ws-ro-test",
                affine_store::LOCAL_USER_ID,
                blocksuite_playground_doc::client_id_from_seed(11),
            );
            ws_db.initialize_meta().unwrap();
            let mut dir = affine_store::directory::WorkspaceDirectory::new(ws_db);
            dir.create_doc(affine_store::directory::CreateDocRequest {
                id: affine_store::directory::CreateDocId::explicit(
                    affine_store::directory::DocId::new(doc_id).unwrap(),
                ),
                title: "Uncompacted Doc".into(),
                mode: DocMode::Page,
                now_ms: 1_764_350_000,
            })
            .unwrap();
            let root_bin = dir.db().root().encode_update_v1().unwrap();
            storage.set_space_id("ws-ro-test").await.unwrap();
            storage
                .push_update("ws-ro-test", &root_bin, 1_764_350_000)
                .await
                .unwrap();
            let _ = storage.get_doc("ws-ro-test").await.unwrap();

            let mut page = blocksuite_playground_doc::session::PageDocSession::new(
                doc_id,
                blocksuite_playground_doc::client_id_from_seed(12),
            )
            .unwrap();
            page.add_block(
                "root-nano",
                blocksuite_playground_doc::schema::BlockSpec::Page {
                    title: "Uncompacted Doc".into(),
                },
                None,
                None,
                100,
            )
            .unwrap();
            page.add_block(
                "surf-nano",
                blocksuite_playground_doc::schema::BlockSpec::Surface,
                Some("root-nano"),
                None,
                101,
            )
            .unwrap();
            page.add_block(
                "note-nano",
                blocksuite_playground_doc::schema::BlockSpec::Note { xywh: None },
                Some("root-nano"),
                None,
                102,
            )
            .unwrap();
            let snap_bin = page.encode_update_v1().unwrap();
            storage
                .push_update(doc_id, &snap_bin, 1_764_350_001)
                .await
                .unwrap();
            // Compact initial state into `snapshots` table.
            let _ = storage.get_doc(doc_id).await.unwrap();

            let sv = page.encode_state_vector_v1().unwrap();
            page.add_block(
                "p-tail",
                blocksuite_playground_doc::schema::BlockSpec::Paragraph {
                    paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
                    text: "Uncompacted update row payload".into(),
                },
                Some("note-nano"),
                None,
                103,
            )
            .unwrap();
            let delta = page.encode_diff_v1(&sv).unwrap();
            // Push into `updates` table without compacting!
            storage
                .push_update(doc_id, &delta, 1_764_350_002)
                .await
                .unwrap();
            storage.checkpoint().await.unwrap();
            storage.close().await;
        });
        let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));

        let hash_before = crate::ContentHash::of_bytes(&std::fs::read(&db_path).unwrap());
        let (mut store, stats) = DesktopDocStore::open_sqlite_file(&db_path).unwrap();
        assert!(stats.total_docs >= 1);
        assert!(store.get_doc(doc_id).is_some());

        // Must hydrate BOTH snapshot + uncompacted update row without SQLITE_READONLY,
        // and backfill real `note_id` & `surface_id`.
        assert_eq!(store.ensure_doc_hydrated(doc_id), Ok(true));
        let entry = store.get_doc(doc_id).unwrap();
        assert_eq!(entry.note_id, "note-nano");
        assert_eq!(entry.surface_id, "surf-nano");
        assert!(entry.snapshot().block("p-tail").is_some());

        // Zero writeback on disk!
        let hash_after = crate::ContentHash::of_bytes(&std::fs::read(&db_path).unwrap());
        assert_eq!(hash_before, hash_after);

        // Now verify hydration error is propagated and NEVER falsely marks `hydrated = true`.
        let _ = std::fs::remove_file(&db_path);
        if let Some(backing) = store.sqlite_backing.as_mut() {
            backing.path = std::env::temp_dir().join("nonexistent-missing-workspace.affine");
        }
        store.docs.get_mut(doc_id).unwrap().hydration =
            crate::doc_store::DocHydrationState::Unchecked;
        assert!(store.ensure_doc_hydrated(doc_id).is_err());
        assert!(
            !store.get_doc(doc_id).unwrap().is_hydrated(),
            "failed hydration must NOT mark entry as hydrated"
        );
    }
}
