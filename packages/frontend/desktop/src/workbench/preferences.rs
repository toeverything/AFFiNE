//! Desktop appearance, sidebar, and creation preferences.

use affine_client::{HostKind, WorkspaceSession};
use affine_store::{
    directory::DocMode,
    workspace_db::{PendingDocUpdate, WorkspaceDb},
};
use blocksuite_playground_doc::try_random_client_id;
use ui_i18n::Locale;

use super::DesktopShellView;
use crate::{
    doc_store::PageWidth,
    sidebar::SidebarState,
    split_view::{DesktopRoute, DocViewMode, SplitLayout},
    state::{EditorFontPreferences, ThemePreference},
};

#[cfg(target_arch = "wasm32")]
const LANGUAGE_STORAGE_KEY: &str = "affine.desktop.language";
#[cfg(target_arch = "wasm32")]
const SHOW_LINKED_DOC_STORAGE_KEY: &str = "affine.desktop.showLinkedDocInSidebar";
#[cfg(target_arch = "wasm32")]
const SIDEBAR_WIDTH_STORAGE_KEY: &str = "affine.desktop.sidebarWidth";
#[cfg(target_arch = "wasm32")]
const INSPECTOR_WIDTH_STORAGE_KEY: &str = "affine.desktop.inspectorWidth";

/// Sidebar choices that a restart keeps. Web keeps only `show_linked_doc`, as `0.27.5` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SidebarPrefs {
    open: bool,
    show_linked_doc: bool,
}

impl SidebarPrefs {
    /// The choices of `sidebar`. `docked_open` is the docked state that a narrow window
    /// keeps while its drawer covers the sidebar.
    pub(crate) fn of(sidebar: &SidebarState, docked_open: Option<bool>) -> Self {
        Self {
            open: docked_open.unwrap_or(sidebar.open),
            show_linked_doc: sidebar.show_linked_doc_in_sidebar(),
        }
    }
}

/// The JSON preference file of the native desktop app. Each value has its own key, so a
/// write keeps the keys that it does not change.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod prefs_file {
    use std::path::Path;

    use serde_json::{Map, Value};

    pub(super) const LANGUAGE: &str = "language";
    pub(super) const SIDEBAR_OPEN: &str = "sidebar_open";
    pub(super) const SHOW_LINKED_DOC: &str = "show_linked_doc_in_sidebar";
    pub(super) const SIDEBAR_WIDTH: &str = "sidebar_width";
    pub(super) const INSPECTOR_WIDTH: &str = "inspector_width";

    /// The preferences of `path`. A missing, unreadable, or corrupt file reads as empty.
    pub(crate) fn read(path: &Path) -> Map<String, Value> {
        match std::fs::read(path).map(|raw| serde_json::from_slice(&raw)) {
            Ok(Ok(Value::Object(prefs))) => prefs,
            _ => Map::new(),
        }
    }

    fn write_map(path: &Path, prefs: &Map<String, Value>) -> bool {
        let Ok(bytes) = serde_json::to_vec_pretty(prefs) else {
            return false;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let nonce = super::try_random_client_id().unwrap_or(0);
        let tmp = path.with_extension(format!("tmp.{}.{nonce:x}", std::process::id()));
        if std::fs::write(&tmp, &bytes).is_ok() && std::fs::rename(&tmp, path).is_ok() {
            return true;
        }
        let _ = std::fs::remove_file(&tmp);
        std::fs::write(path, &bytes).is_ok()
    }

    /// Sets `entries` in the preferences of `path` and tells whether the file has them. A
    /// complete new file replaces the old file in one rename.
    pub(crate) fn write(path: &Path, entries: &[(&str, Value)]) -> bool {
        let mut prefs = read(path);
        for (key, value) in entries {
            prefs.insert((*key).to_owned(), value.clone());
        }
        write_map(path, &prefs)
    }

    /// Removes `key` from the preferences of `path` and tells whether the file reflects it.
    pub(crate) fn remove(path: &Path, key: &str) -> bool {
        let mut prefs = read(path);
        if prefs.remove(key).is_none() {
            return true;
        }
        write_map(path, &prefs)
    }

    pub(super) fn platform_path(
        os: &str,
        read_var: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> Option<std::path::PathBuf> {
        use std::path::PathBuf;

        let read_path = |name| {
            read_var(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        let base = if let Some(xdg) = read_path("XDG_CONFIG_HOME") {
            xdg
        } else if let Some(local) = (os == "windows")
            .then(|| read_path("LOCALAPPDATA"))
            .flatten()
        {
            local
        } else {
            let home = read_path("HOME")?;
            if os == "macos" {
                home.join("Library").join("Application Support")
            } else {
                home.join(".config")
            }
        };
        Some(base.join("affine-desktop").join("preferences.json"))
    }
}

/// The preference file of this user. Unit tests get none, so that they never touch the
/// user's configuration. They pass a temporary path to the functions that take one.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn default_prefs_path() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        let explicit = std::env::var_os("AFFINE_DESKTOP_PREFS_PATH").filter(|v| !v.is_empty());
        explicit.map(std::path::PathBuf::from).or_else(|| {
            prefs_file::platform_path(std::env::consts::OS, |name| std::env::var_os(name))
        })
    }
}

pub(crate) fn load_language_from(path: Option<&std::path::Path>) -> String {
    #[cfg(target_arch = "wasm32")]
    let code = {
        let _ = path;
        crate::wasm_entry::web_local_storage_get(LANGUAGE_STORAGE_KEY)
    };
    #[cfg(not(target_arch = "wasm32"))]
    let code = path.and_then(|path| {
        let prefs = prefs_file::read(path);
        prefs.get(prefs_file::LANGUAGE)?.as_str().map(str::to_owned)
    });
    code.and_then(|code| Locale::parse_exact(&code))
        .map_or("en", Locale::code)
        .to_owned()
}

pub(crate) fn save_language_to(path: Option<&std::path::Path>, code: &str) -> String {
    let canonical = Locale::parse_exact(code)
        .map_or("en", Locale::code)
        .to_owned();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        crate::wasm_entry::web_local_storage_set(LANGUAGE_STORAGE_KEY, &canonical);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = path {
        let _ = prefs_file::write(path, &[(prefs_file::LANGUAGE, canonical.clone().into())]);
    }
    canonical
}

/// Applies the stored sidebar choices and panel widths in one native preferences read.
pub(crate) fn restore_sidebar_and_panel_widths(
    path: Option<&std::path::Path>,
    state: &mut crate::DesktopAppState,
) {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        if let Some(value) = crate::wasm_entry::web_local_storage_get(SHOW_LINKED_DOC_STORAGE_KEY) {
            state
                .sidebar
                .set_show_linked_doc_in_sidebar(value != "false");
        }
        if let Some(width) = crate::wasm_entry::web_local_storage_get(SIDEBAR_WIDTH_STORAGE_KEY)
            .and_then(|raw| raw.parse::<f32>().ok())
        {
            state.sidebar.set_width(width);
        }
        if let Some(width) = crate::wasm_entry::web_local_storage_get(INSPECTOR_WIDTH_STORAGE_KEY)
            .and_then(|raw| raw.parse::<f32>().ok())
        {
            state.set_inspector_width(width);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = path {
        let prefs = prefs_file::read(path);
        let flag = |key| prefs.get(key).and_then(serde_json::Value::as_bool);
        let width = |key| {
            prefs
                .get(key)
                .and_then(serde_json::Value::as_f64)
                .map(|v| v as f32)
        };
        if let Some(open) = flag(prefs_file::SIDEBAR_OPEN) {
            state.sidebar.open = open;
        }
        if let Some(show) = flag(prefs_file::SHOW_LINKED_DOC) {
            state.sidebar.set_show_linked_doc_in_sidebar(show);
        }
        if let Some(width) = width(prefs_file::SIDEBAR_WIDTH) {
            state.sidebar.set_width(width);
        }
        if let Some(width) = width(prefs_file::INSPECTOR_WIDTH) {
            state.set_inspector_width(width);
        }
    }
}

/// Stores the sidebar choices that differ from `before` and tells whether the store has
/// them. Other windows can change the other choices meanwhile, so an unchanged choice is
/// never written.
pub(crate) fn save_sidebar(
    path: Option<&std::path::Path>,
    before: SidebarPrefs,
    after: SidebarPrefs,
) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        if before.show_linked_doc != after.show_linked_doc {
            crate::wasm_entry::web_local_storage_set(
                SHOW_LINKED_DOC_STORAGE_KEY,
                if after.show_linked_doc {
                    "true"
                } else {
                    "false"
                },
            );
        }
        true
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(path) = path else {
            return true;
        };
        let mut entries = Vec::new();
        if before.open != after.open {
            entries.push((prefs_file::SIDEBAR_OPEN, after.open.into()));
        }
        if before.show_linked_doc != after.show_linked_doc {
            entries.push((prefs_file::SHOW_LINKED_DOC, after.show_linked_doc.into()));
        }
        entries.is_empty() || prefs_file::write(path, &entries)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum PanelWidthPref {
    Sidebar,
    Inspector,
}

impl PanelWidthPref {
    #[cfg(target_arch = "wasm32")]
    fn storage_key(self) -> &'static str {
        match self {
            Self::Sidebar => SIDEBAR_WIDTH_STORAGE_KEY,
            Self::Inspector => INSPECTOR_WIDTH_STORAGE_KEY,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn prefs_key(self) -> &'static str {
        match self {
            Self::Sidebar => prefs_file::SIDEBAR_WIDTH,
            Self::Inspector => prefs_file::INSPECTOR_WIDTH,
        }
    }
}

/// Persists a committed left or right sidebar width to local storage or preferences JSON.
pub(crate) fn save_panel_width(path: Option<&std::path::Path>, kind: PanelWidthPref, width: f32) {
    if !width.is_finite() {
        return;
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        crate::wasm_entry::web_local_storage_set(kind.storage_key(), &width.to_string());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = path {
        let _ = prefs_file::write(path, &[(kind.prefs_key(), f64::from(width).into())]);
    }
}

impl DesktopShellView {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn use_web_chrome(&mut self, host: Option<crate::wasm_entry::WebDesktopHost>) {
        self.state.web_chrome = true;
        self.was_split = self.state.split.is_split();
        self.web_host = host;
    }

    /// Stores the sidebar choices when they differ from the stored ones.
    pub(super) fn save_sidebar_if_changed(&mut self) {
        let prefs = SidebarPrefs::of(&self.state.sidebar, self.docked_sidebar_open);
        // A failed write keeps the old snapshot, so a later frame writes the choices again.
        if prefs != self.saved_sidebar
            && save_sidebar(self.state.prefs_path.as_deref(), self.saved_sidebar, prefs)
        {
            self.saved_sidebar = prefs;
        }
    }

    pub(crate) fn save_preferences(&self, before: (DocMode, ThemePreference)) {
        #[cfg(not(target_arch = "wasm32"))]
        let _ = before;
        #[cfg(target_arch = "wasm32")]
        self.save_host_preferences(before);
    }

    pub(crate) fn save_editor_font_preference(&self, before: &EditorFontPreferences) {
        let font = &self.state.editor_font;
        if before == font {
            return;
        }
        super::editor_prefs::save_editor_font_to(self.state.prefs_path.as_deref(), before, font);
    }

    pub(crate) fn save_full_width_preference(&self, before: bool) {
        let full_width = self.state.full_width_layout();
        if full_width != before {
            crate::wasm_entry::save_full_width_layout(full_width);
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn save_host_preferences(&self, before: (DocMode, ThemePreference)) {
        if let Some(host) = &self.web_host {
            let mode = self.state.default_doc_mode;
            let theme = self.state.theme_preference;
            let mode = (mode != before.0).then(|| {
                match mode {
                    DocMode::Page => "page",
                    DocMode::Edgeless => "edgeless",
                }
                .to_owned()
            });
            let theme = (theme != before.1).then(|| {
                match theme {
                    ThemePreference::System => "system",
                    ThemePreference::Light => "light",
                    ThemePreference::Dark => "dark",
                }
                .to_owned()
            });
            if mode.is_some() || theme.is_some() {
                host.save_preferences(mode, theme);
            }
        }
    }

    pub(crate) fn apply_doc_page_width(
        &mut self,
        doc_id: &str,
        width: PageWidth,
        cx: &mut ui::Context<Self>,
    ) {
        self.sync_editors(cx);
        if self.state.store.set_doc_page_width(doc_id, width) {
            self.flush_persistence();
            cx.notify();
        }
    }

    pub(crate) fn flush_persistence(&mut self) {
        let _ = self.save_persistence();
    }

    /// Write the local workspaces and the connected session now, and report a failed write of
    /// the connected session.
    pub(crate) fn save_persistence(&mut self) -> affine_client::ClientResult<()> {
        self.save_local_workspaces();
        #[cfg(not(target_family = "wasm"))]
        return self.save_connected_workspace();
        #[cfg(target_family = "wasm")]
        Ok(())
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn set_system_theme(
        &mut self,
        theme: ui_tokens::ThemeMode,
        cx: &mut ui::Context<Self>,
    ) {
        let previous = self.state.theme;
        self.state.set_system_theme(theme);
        if self.state.theme != previous {
            cx.notify();
        }
    }

    pub(crate) fn rename_active_workspace(
        &mut self,
        new_name: &str,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if !self.state.store.rename_workspace(new_name) {
            return false;
        }
        self.flush_persistence();
        cx.notify();
        true
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_async_local_workspace_delete(
        &mut self,
        cx: &mut ui::Context<Self>,
    ) -> Option<
        Result<
            (
                String,
                crate::doc_store::WorkspaceArchiveSnapshot,
                std::rc::Rc<dyn crate::doc_store::WorkspaceArchivePort>,
            ),
            (),
        >,
    > {
        if self.state.store.is_readonly_sqlite() {
            return None;
        }
        self.sync_editors(cx);
        let port = self.state.store.archive_port()?;
        match self.state.store.prepare_local_workspace_archive() {
            Ok(Some((ws_id, snapshot))) => Some(Ok((ws_id, snapshot, port))),
            Ok(None) => None,
            Err(_) => Some(Err(())),
        }
    }

    pub(crate) fn delete_active_workspace(&mut self, cx: &mut ui::Context<Self>) -> bool {
        let active_id = self.state.store.active_workspace().id.clone();
        self.finish_delete_workspace_by_id(&active_id, cx)
    }

    pub fn finish_delete_workspace_by_id(
        &mut self,
        workspace_id: &str,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if !self
            .state
            .store
            .workspaces
            .iter()
            .any(|ws| ws.id == workspace_id)
        {
            return false;
        }
        let is_active = self.state.store.active_workspace().id == workspace_id;
        if is_active && self.state.store.is_readonly_sqlite() {
            return false;
        }
        if is_active {
            self.sync_editors(cx);
        }
        let doc_ids = self.state.store.workspace_doc_ids_for(workspace_id);
        let was_last = is_active && self.state.store.workspaces.len() <= 1;
        if is_active {
            #[cfg(not(target_family = "wasm"))]
            if self.disconnect_workspace().is_err() {
                return false;
            }
        }
        let Some(deleted_id) = self.state.store.commit_delete_workspace_by_id(workspace_id) else {
            return false;
        };
        self.cloud
            .workspace_avatars
            .remove_local_workspace(&deleted_id, cx);
        self.state.parked_layouts.remove(&deleted_id);
        self.editor_host.clear_workspace_blobs(&deleted_id);
        if is_active {
            self.explorer_order_cache.borrow_mut().clear();
            let next_ws = self.state.store.active_workspace().id.clone();
            if was_last {
                self.state.parked_layouts.clear();
                self.state.split = SplitLayout::single(
                    self.state.current_scope(),
                    DesktopRoute::AllDocs,
                    DocViewMode::Page,
                );
            } else {
                let next_layout = self
                    .state
                    .parked_layouts
                    .remove(&next_ws)
                    .unwrap_or_else(|| {
                        let route = self
                            .state
                            .store
                            .visible_docs()
                            .first()
                            .map_or(DesktopRoute::AllDocs, |doc| {
                                DesktopRoute::Doc(doc.id.clone())
                            });
                        SplitLayout::single(self.state.current_scope(), route, DocViewMode::Page)
                    });
                self.state.split = next_layout;
            }
            self.state.peek_view.close();
            self.state.sidebar.scroll_y = 0.0;
            self.state.sidebar.expanded_groups.clear();
            self.state.reconcile_doc_routes();
        }
        if let Some(local) = &mut self.local {
            local.workspaces.sessions.borrow_mut().remove(&deleted_id);
            for doc_id in &doc_ids {
                local.workspaces.store.delete_doc(&deleted_id, doc_id);
            }
            local.workspaces.store.clear_workspace_blobs(&deleted_id);
            local.workspaces.store.set_tabs(&deleted_id, "");
            local.workspaces.store.set_explorer_prefs(&deleted_id, "");
            if was_last
                && let Ok(client_id) = try_random_client_id()
                && let Ok(root_bytes) = self.state.store.directory.db().root().encode_update_v1()
                && let Ok(mut db) = WorkspaceDb::from_root_update_v1(
                    &self.state.store.active_workspace().id,
                    "local-user",
                    client_id,
                    &root_bytes,
                    &[],
                )
            {
                let next_ws = self.state.store.active_workspace().id.clone();
                let _ = db.drain_pending_updates();
                let host_kind = if self.state.web_chrome {
                    HostKind::Web
                } else {
                    HostKind::Native
                };
                if let Ok(mut session) = WorkspaceSession::from_local_workspace_db(
                    db,
                    client_id,
                    host_kind,
                    self.state.logical_clock_ms,
                ) {
                    session.enqueue_pending_persist_updates(vec![PendingDocUpdate {
                        doc_id: next_ws.clone(),
                        update: root_bytes,
                    }]);
                    local.workspaces.sessions.borrow_mut().insert(
                        next_ws,
                        super::local_workspace::LocalSession::new(session, Default::default()),
                    );
                }
            }
            if is_active {
                local.bound = None;
            }
            self.save_local_workspaces();
            if is_active {
                self.sync_explorer_prefs(cx);
            }
        }
        cx.notify();
        true
    }

    pub(crate) fn set_display_language(
        &mut self,
        code: &str,
        cx: &mut ui::Context<Self>,
    ) -> String {
        let canonical = save_language_to(self.state.prefs_path.as_deref(), code);
        if self.state.display_language != canonical {
            self.state.display_language = canonical.clone();
            #[cfg(target_arch = "wasm32")]
            crate::wasm_entry::language_pools::request_language_pools(Locale::parse(&canonical));
            cx.notify();
        }
        canonical
    }

    /// Export the active workspace on this thread.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn export_active_workspace_backup(
        &mut self,
        cx: &mut ui::Context<Self>,
    ) -> anyhow::Result<crate::doc_store::WorkspaceBackup> {
        let mut export = self.start_active_workspace_export(cx)?;
        let blobs = self.start_active_workspace_files(&mut export);
        export.into_backup(Some(&blobs), self.state.logical_clock_ms)
    }

    /// Copy the active workspace as the memory holds it, with the changes of the open editors.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn start_active_workspace_export(
        &mut self,
        cx: &mut ui::Context<Self>,
    ) -> anyhow::Result<crate::doc_store::WorkspaceExport> {
        self.sync_editors(cx);
        crate::doc_store::WorkspaceExport::start(&mut self.state.store)
    }

    /// Copy the files of the active workspace that the editors hold, and let `export` read the
    /// stored files of a local workspace later. A cloud workspace has none in the local store.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn start_active_workspace_files(
        &self,
        export: &mut crate::doc_store::WorkspaceExport,
    ) -> std::collections::BTreeMap<String, Vec<u8>> {
        let ws = self.state.store.active_workspace();
        if let Some(local) = &self.local
            && ws.kind == crate::doc_store::WorkspaceKind::Local
            && export.needs_local_files()
        {
            export.set_local_files(local.workspaces.store.blob_reader(&ws.id));
        }
        self.editor_host.workspace_blobs_snapshot(&ws.id)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::path::Path;

    use super::{
        SidebarPrefs, load_language_from, prefs_file, restore_sidebar_and_panel_widths,
        save_language_to, save_sidebar,
    };
    use crate::{DesktopAppState, workbench::interaction_tests::Workbench};
    use ui_tokens::ThemeMode;

    #[test]
    fn preferences_path_uses_platform_home_and_respects_config_overrides() {
        assert_eq!(
            super::default_prefs_path(),
            None,
            "tests never read the user's file"
        );
        for (os, xdg, local, home, expected) in [
            (
                "macos",
                "",
                "",
                "home",
                Some("home/Library/Application Support"),
            ),
            ("linux", "", "local", "home", Some("home/.config")),
            ("macos", "xdg", "", "home", Some("xdg")),
            ("linux", "xdg", "", "home", Some("xdg")),
            ("windows", "xdg", "local", "home", Some("xdg")),
            ("windows", "", "local", "home", Some("local")),
            ("linux", "", "", "", None),
        ] {
            let path = prefs_file::platform_path(os, |name| {
                [
                    ("XDG_CONFIG_HOME", xdg),
                    ("LOCALAPPDATA", local),
                    ("HOME", home),
                ]
                .into_iter()
                .find_map(|(key, value)| (key == name).then(|| value.into()))
            });
            assert_eq!(
                path,
                expected.map(|base| Path::new(base)
                    .join("affine-desktop")
                    .join("preferences.json")),
                "{os}"
            );
        }
    }

    #[test]
    fn preference_file_round_trips_each_key_and_reads_corrupt_json_as_defaults() {
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let dir = std::env::temp_dir().join(format!("affine-prefs-{nonce:x}"));
        let path = dir.join("nested").join("preferences.json");
        let restored = |path: &Path| {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            restore_sidebar_and_panel_widths(Some(path), &mut state);
            (
                SidebarPrefs::of(&state.sidebar, None),
                load_language_from(Some(path)),
            )
        };
        let defaults = SidebarPrefs {
            open: true,
            show_linked_doc: true,
        };
        assert_eq!(restored(&path), (defaults, "en".to_owned()));

        for (raw, expected) in [
            (None, defaults),
            (Some("{ not json"), defaults),
            (Some("[true]"), defaults),
            (
                Some(r#"{"sidebar_open": "no", "show_linked_doc_in_sidebar": false}"#),
                SidebarPrefs {
                    open: true,
                    show_linked_doc: false,
                },
            ),
        ] {
            let _ = std::fs::remove_dir_all(&dir);
            if let Some(raw) = raw {
                std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
                std::fs::write(&path, raw).expect("seed");
            }
            assert_eq!(restored(&path).0, expected, "{raw:?}");
        }

        std::fs::write(&path, r#"{"theme": "dark", "language": "ja"}"#).expect("seed");
        let closed = SidebarPrefs {
            open: false,
            show_linked_doc: false,
        };
        assert!(save_sidebar(Some(&path), defaults, closed));
        assert_eq!(save_language_to(Some(&path), "zh-Hans"), "zh-Hans");
        assert_eq!(restored(&path), (closed, "zh-Hans".to_owned()));
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("saved")).expect("valid JSON");
        assert_eq!(
            saved["theme"], "dark",
            "a write keeps the keys that it does not set"
        );
        let names: Vec<_> = std::fs::read_dir(path.parent().expect("parent"))
            .expect("dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names, ["preferences.json"], "no temporary file stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sidebar_open_and_linked_docs_survive_a_restart_but_a_narrow_drawer_does_not() {
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let path = std::env::temp_dir().join(format!("affine-sidebar-prefs-{nonce:x}.json"));
        std::fs::write(&path, r#"{"language": "fr", "theme": "kept"}"#).expect("seed");
        let start = |width: u32| {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.bind_prefs_path(path.clone());
            Workbench::with_state(state, width, 780)
        };
        let sidebar = |app: &Workbench| {
            app.shell(|view, _, _| {
                let sidebar = &view.state.sidebar;
                (sidebar.open, sidebar.show_linked_doc_in_sidebar())
            })
        };

        let app = start(1100);
        assert_eq!(sidebar(&app), (true, true));
        app.click("desktop.sidebar.settings");
        app.click("desktop.settings.appearance.show_linked_doc");
        app.click("desktop.settings.close");
        app.shell(|view, _, cx| view.toggle_sidebar(cx));
        app.window.request_frame();
        assert_eq!(sidebar(&app), (false, false));
        drop(app);

        // A window narrower than 700 px closes the sidebar into a drawer and stores nothing.
        let narrow = start(600);
        assert_eq!(sidebar(&narrow), (false, false));
        narrow.shell(|view, _, cx| {
            view.state.sidebar.open = true;
            cx.notify();
        });
        narrow.window.request_frame();
        drop(narrow);

        let app = start(1100);
        assert_eq!(sidebar(&app), (false, false));
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("saved")).expect("valid JSON");
        assert_eq!(
            (saved["language"].as_str(), saved["theme"].as_str()),
            (Some("fr"), Some("kept"))
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn two_windows_store_only_the_sidebar_choice_that_each_one_changed() {
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let path = std::env::temp_dir().join(format!("affine-two-windows-{nonce:x}.json"));
        let opened = SidebarPrefs {
            open: true,
            show_linked_doc: true,
        };
        // Window A hides linked docs. Window B, which still shows them, closes the sidebar.
        let a = SidebarPrefs {
            show_linked_doc: false,
            ..opened
        };
        let b = SidebarPrefs {
            open: false,
            ..opened
        };
        assert!(save_sidebar(Some(&path), opened, a));
        assert!(save_sidebar(Some(&path), opened, b));
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        restore_sidebar_and_panel_widths(Some(&path), &mut state);
        assert_eq!(
            SidebarPrefs::of(&state.sidebar, None),
            SidebarPrefs {
                open: false,
                show_linked_doc: false,
            }
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_failed_sidebar_write_is_written_again_after_the_folder_recovers() {
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let blocker = std::env::temp_dir().join(format!("affine-blocked-prefs-{nonce:x}"));
        let path = blocker.join("preferences.json");
        std::fs::write(&blocker, "a file where the folder must be").expect("blocker");
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.bind_prefs_path(path.clone());
        let app = Workbench::with_state(state, 1100, 780);
        let render = || {
            app.shell(|_, _, cx| cx.notify());
            app.window.request_frame();
        };

        app.shell(|view, _, cx| view.toggle_sidebar(cx));
        render();
        assert!(
            !path.exists(),
            "the write fails while a file blocks the folder"
        );

        std::fs::remove_file(&blocker).expect("remove blocker");
        render();
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        restore_sidebar_and_panel_widths(Some(&path), &mut state);
        assert!(
            !state.sidebar.open,
            "the next frame writes the closed sidebar"
        );
        let _ = std::fs::remove_dir_all(&blocker);
    }
}

/// `Save` of the `All Docs` filters on a connected SQLite workspace whose write fails.
#[cfg(test)]
mod save_filters_tests {
    #![cfg(not(target_family = "wasm"))]

    use ui_tokens::ThemeMode;

    use crate::DesktopAppState;

    /// A connected SQLite workspace whose save fails after `close` and works again after a
    /// connection to a store that `open` returns.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn saved_filters_retry_after_a_failed_sqlite_write_and_reopen_with_one_collection() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore};
        use affine_store::workspace_db::{CollectionFilter, WorkspaceDbTableName};
        use ui::{AppContext as _, Application, HeadlessPlatform};

        use crate::DesktopShellView;

        const SPACE: &str = "ws-affine-desktop";
        let dir = std::env::temp_dir().join(format!("desktop-save-filters-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || async {
            Arc::new(
                SqliteWorkspaceStore::open(&dir, "workspace", "local", SPACE)
                    .await
                    .unwrap(),
            )
        };
        let host = |store: &Arc<SqliteWorkspaceStore>| {
            SqliteSyncHost::new(
                store.clone(),
                Arc::new(Mutex::new(MemoryHostBridge::new(
                    HostKind::Native,
                    "desktop",
                ))),
                "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket".into(),
                tokio::runtime::Handle::current(),
            )
        };
        let store = open().await;
        let session = Arc::new(Mutex::new(
            store
                .load_workspace_session(
                    "desktop",
                    41,
                    HostKind::Native,
                    "local",
                    "https://app.affine.pro",
                    1_000,
                )
                .await
                .unwrap(),
        ));
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let shell = app.update(|cx| cx.new(|cx| DesktopShellView::new(state, cx)));
        let connect = |host: SqliteSyncHost| {
            app.update(|cx| {
                shell.update(cx, |view, cx| {
                    // The failed store keeps the old connection from saving on a switch.
                    view.connection = None;
                    view.state.switch_workspace(0);
                    view.connect_workspace(session.clone(), host, 1_000, |_| {}, cx)
                        .unwrap();
                })
            })
        };
        let save = |pending: Option<&str>, name: &str| {
            let filters = vec![CollectionFilter {
                kind: "system".into(),
                key: "docPrimaryMode".into(),
                method: "is".into(),
                value: Some("edgeless".into()),
            }];
            app.update(|cx| {
                shell.update(cx, |view, _| {
                    view.save_filters_collection(pending, name, filters)
                })
            })
        };
        connect(host(&store));

        // A failed write keeps the collection pending, and a closed prompt deletes it.
        store.close().await;
        let Err(Some(dropped)) = save(None, "Dropped") else {
            panic!("the closed store must fail the write");
        };
        app.update(|cx| shell.update(cx, |view, _| view.discard_filters_collection(&dropped)));
        let store = open().await;
        connect(host(&store));

        // A retry after a failed write stores the same collection.
        store.close().await;
        let Err(Some(kept)) = save(None, "Boards") else {
            panic!("the closed store must fail the write");
        };
        let store = open().await;
        connect(host(&store));
        assert_eq!(save(Some(&kept), "Boards"), Ok(kept.clone()));
        app.update(|cx| shell.update(cx, |view, _| view.disconnect_workspace().unwrap()));
        store.close().await;

        let reopened = open().await;
        let session = reopened
            .load_workspace_session(
                "desktop",
                43,
                HostKind::Native,
                "local",
                "https://app.affine.pro",
                2_000,
            )
            .await
            .unwrap();
        {
            let directory = session.directory().lock_directory();
            let db = directory.db();
            let saved: Vec<_> = db
                .root()
                .navigation_collections()
                .unwrap()
                .unwrap_or_default()
                .into_iter()
                .filter(|collection| [&dropped, &kept].contains(&&collection.id))
                .collect();
            assert_eq!(saved.len(), 1, "{saved:?}");
            assert_eq!(
                (saved[0].id.as_str(), saved[0].name.as_str()),
                (kept.as_str(), "Boards")
            );
            assert_eq!(saved[0].filters[0].value.as_deref(), Some("edgeless"));
            let pinned: Vec<String> = db
                .db_table(WorkspaceDbTableName::PinnedCollections)
                .unwrap()
                .list_rows::<serde_json::Value>()
                .unwrap()
                .into_iter()
                .filter_map(|row| row["collectionId"].as_str().map(str::to_owned))
                .filter(|id| id == &dropped || id == &kept)
                .collect();
            assert_eq!(pinned, std::slice::from_ref(&kept));
        }
        reopened.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }
}
