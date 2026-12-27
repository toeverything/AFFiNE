//! Desktop appearance, sidebar, and creation preferences.

#[cfg(test)]
mod save_filters_tests;
mod shell;
#[cfg(test)]
mod tests;

#[cfg(not(target_arch = "wasm32"))]
use blocksuite_playground_doc::try_random_client_id;
use ui_i18n::Locale;

use super::{DesktopShellView, editor_prefs, local_workspace};
use crate::sidebar::SidebarState;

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
