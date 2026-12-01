//! Desktop appearance and creation preferences.

use affine_client::{HostKind, WorkspaceSession, i18n::find_language};
use affine_store::{
    directory::DocMode,
    workspace_db::{PendingDocUpdate, WorkspaceDb},
};
use blocksuite_playground_doc::try_random_client_id;

use super::DesktopShellView;
use crate::{
    doc_store::PageWidth,
    split_view::{DesktopRoute, DocViewMode, SplitLayout},
    state::{EditorFontPreferences, ThemePreference},
};

#[cfg(target_arch = "wasm32")]
const LANGUAGE_STORAGE_KEY: &str = "affine.desktop.language";

#[cfg(not(target_arch = "wasm32"))]
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct NativePreferences {
    #[serde(default)]
    language: String,
}

#[cfg(not(target_arch = "wasm32"))]
fn platform_prefs_path(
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

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn default_prefs_path() -> Option<std::path::PathBuf> {
    if let Some(explicit) = std::env::var_os("AFFINE_DESKTOP_PREFS_PATH").filter(|v| !v.is_empty())
    {
        return Some(std::path::PathBuf::from(explicit));
    }
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        platform_prefs_path(std::env::consts::OS, |name| std::env::var_os(name))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::path::Path;

    use super::platform_prefs_path;

    #[test]
    fn preferences_path_uses_platform_home_and_respects_config_overrides() {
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
            let path = platform_prefs_path(os, |name| {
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
}

pub(crate) fn load_language_from(path: Option<&std::path::Path>) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        crate::wasm_entry::web_local_storage_get(LANGUAGE_STORAGE_KEY)
            .and_then(|code| find_language(&code).map(|meta| meta.code.to_owned()))
            .unwrap_or_else(|| "en".to_owned())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(path) = path else {
            return "en".to_owned();
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return "en".to_owned();
        };
        serde_json::from_str::<NativePreferences>(&raw)
            .ok()
            .and_then(|prefs| find_language(&prefs.language).map(|meta| meta.code.to_owned()))
            .unwrap_or_else(|| "en".to_owned())
    }
}

pub(crate) fn save_language_to(path: Option<&std::path::Path>, code: &str) -> String {
    let canonical = find_language(code)
        .map(|meta| meta.code)
        .unwrap_or("en")
        .to_owned();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        crate::wasm_entry::web_local_storage_set(LANGUAGE_STORAGE_KEY, &canonical);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = path
        && let Ok(bytes) = serde_json::to_vec_pretty(&NativePreferences {
            language: canonical.clone(),
        })
    {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let nonce = try_random_client_id().unwrap_or(0);
        let tmp = path.with_extension(format!("tmp.{}.{nonce:x}", std::process::id()));
        if std::fs::write(&tmp, &bytes).is_ok() {
            if std::fs::rename(&tmp, path).is_err() {
                let _ = std::fs::write(path, &bytes);
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::write(path, &bytes);
        }
    }
    canonical
}

impl DesktopShellView {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn use_web_chrome(&mut self, host: Option<crate::wasm_entry::WebDesktopHost>) {
        self.state.web_chrome = true;
        self.was_split = self.state.split.is_split();
        self.web_host = host;
    }

    pub(crate) fn save_preferences(&self, before: (DocMode, ThemePreference)) {
        #[cfg(not(target_arch = "wasm32"))]
        let _ = before;
        #[cfg(target_arch = "wasm32")]
        self.save_host_preferences(before);
    }

    pub(crate) fn save_editor_font_preference(&self, before: EditorFontPreferences) {
        crate::wasm_entry::save_editor_font(before, self.state.editor_font);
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
        self.save_local_workspaces();
        #[cfg(not(target_family = "wasm"))]
        let _ = self.save_connected_workspace();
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

    pub(crate) fn delete_active_workspace(&mut self, cx: &mut ui::Context<Self>) -> bool {
        if self.state.store.is_readonly_sqlite() {
            return false;
        }
        self.sync_editors(cx);
        let doc_ids = self.state.store.workspace_doc_ids();
        let was_last = self.state.store.workspaces.len() <= 1;
        #[cfg(not(target_family = "wasm"))]
        if self.disconnect_workspace().is_err() {
            return false;
        }
        let Some(deleted_id) = self.state.store.delete_active_workspace() else {
            return false;
        };
        self.state.parked_layouts.remove(&deleted_id);
        self.editor_host.clear_workspace_blobs(&deleted_id);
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
                    &next_ws,
                    "local-user",
                    client_id,
                    &root_bytes,
                    &[],
                )
            {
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
            local.bound = None;
            self.save_local_workspaces();
            self.sync_explorer_prefs(cx);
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
            cx.notify();
        }
        canonical
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn export_active_workspace_backup(
        &mut self,
        cx: &mut ui::Context<Self>,
    ) -> anyhow::Result<crate::doc_store::WorkspaceBackup> {
        self.sync_editors(cx);
        let ws_id = self.state.store.active_workspace().id.clone();
        let mut blobs = std::collections::BTreeMap::new();
        if let Some(local) = &self.local {
            for (key, bytes) in local.workspaces.store.load_blobs(&ws_id) {
                blobs.insert(key, (*bytes).clone());
            }
        }
        for (key, bytes) in self.editor_host.workspace_blobs_snapshot(&ws_id) {
            blobs.insert(key, bytes);
        }
        let now_ms = self.state.logical_clock_ms;
        self.state
            .store
            .export_workspace_backup_with_blobs(&blobs, now_ms)
    }
}
