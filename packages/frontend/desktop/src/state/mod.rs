//! Complete deterministic state for the AFFiNE Desktop shell (`DesktopAppState`).

use std::collections::{BTreeMap, BTreeSet};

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
mod doc_actions;
mod doc_width;
mod editor_settings;
mod modals;
pub(crate) use modals::CollectionSaveOutcome;
mod navigation_scope;
mod peek;
#[cfg(test)]
mod tests;

pub(crate) use calendar::{day_noon_utc_ms, parse_day};
#[cfg(test)]
use doc_actions::duplicated_doc_title;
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
    /// Monotonic generation bumped each time the settings dialog opens.
    pub(crate) settings_open_gen: u64,
    pub collection_editor: Option<CollectionEditor>,
    doc_routes_revision: Option<u64>,
    /// Documents of each workspace that a link opened while the workspace held none of them.
    missing_targets: BTreeMap<String, BTreeSet<String>>,
    /// Newly seeded local workspace blobs queued for persistence on `bind_local_workspaces_with_blobs`.
    pub(crate) pending_seed_blobs: BTreeMap<String, crate::workbench::StoredBlobs>,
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
            settings_open_gen: 0,
            collection_editor: None,
            doc_routes_revision: None,
            missing_targets: BTreeMap::new(),
            pending_seed_blobs: BTreeMap::new(),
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
