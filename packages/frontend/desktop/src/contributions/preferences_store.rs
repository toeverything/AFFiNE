//! Host-neutral namespaced key-value preference store for contributed views.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
use crate::workbench::preferences::prefs_file;

#[derive(Clone)]
enum PrefsBacking {
    #[cfg(not(target_arch = "wasm32"))]
    File(PathBuf),
    #[cfg(target_arch = "wasm32")]
    WebLocalStorage,
    Memory(Rc<RefCell<BTreeMap<String, String>>>),
}

/// Host-neutral string key-value preference store scoped by caller namespace.
///
/// On native builds backed by a preferences file, entries persist inside the shell's JSON
/// preferences file under `ext.<namespace>.<key>`. On Web Desktop builds, entries persist in
/// `localStorage` under `affine.desktop.ext.<namespace>.<key>`. When no backing file is bound
/// (such as isolated unit tests), entries stay in process memory and never touch the user's
/// configuration directory.
#[derive(Clone)]
pub struct ShellPreferencesStore {
    backing: PrefsBacking,
}

impl super::WindowContributions<'_> {
    /// Host-neutral namespaced key-value preference store backed by the shell's preference
    /// storage (JSON preferences file on native, `localStorage` on Web Desktop, or isolated
    /// process memory when no preferences path is bound).
    pub fn preferences_kv(&self) -> ShellPreferencesStore {
        #[cfg(not(target_arch = "wasm32"))]
        {
            ShellPreferencesStore::for_path(self.shell.state.prefs_path.clone())
        }
        #[cfg(target_arch = "wasm32")]
        {
            ShellPreferencesStore::for_web()
        }
    }
}

impl ShellPreferencesStore {
    /// Create an isolated in-memory preference store that never reads or writes disk or
    /// browser storage.
    pub fn in_memory() -> Self {
        Self {
            backing: PrefsBacking::Memory(Rc::new(RefCell::new(BTreeMap::new()))),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn for_path(path: Option<PathBuf>) -> Self {
        match path {
            Some(path) => Self {
                backing: PrefsBacking::File(path),
            },
            None => Self::in_memory(),
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn for_web() -> Self {
        Self {
            backing: PrefsBacking::WebLocalStorage,
        }
    }

    /// Read a string preference for `(namespace, key)`, or `None` when unset or invalid.
    pub fn get_extension_pref(&self, namespace: &str, key: &str) -> Option<String> {
        let storage_key = format_storage_key(namespace, key)?;
        match &self.backing {
            #[cfg(not(target_arch = "wasm32"))]
            PrefsBacking::File(path) => prefs_file::read(path)
                .get(&storage_key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            #[cfg(target_arch = "wasm32")]
            PrefsBacking::WebLocalStorage => {
                crate::wasm_entry::web_local_storage_get(&format!("affine.desktop.{storage_key}"))
            }
            PrefsBacking::Memory(map) => map.borrow().get(&storage_key).cloned(),
        }
    }

    /// Persist a string preference for `(namespace, key)`. Returns `false` if `namespace` or
    /// `key` is invalid or if the underlying store could not write the entry.
    pub fn set_extension_pref(&self, namespace: &str, key: &str, value: &str) -> bool {
        let Some(storage_key) = format_storage_key(namespace, key) else {
            return false;
        };
        match &self.backing {
            #[cfg(not(target_arch = "wasm32"))]
            PrefsBacking::File(path) => {
                prefs_file::write(path, &[(&storage_key, serde_json::Value::from(value))])
            }
            #[cfg(target_arch = "wasm32")]
            PrefsBacking::WebLocalStorage => crate::wasm_entry::web_local_storage_set_checked(
                &format!("affine.desktop.{storage_key}"),
                value,
            ),
            PrefsBacking::Memory(map) => {
                map.borrow_mut().insert(storage_key, value.to_owned());
                true
            }
        }
    }

    /// Remove a stored preference for `(namespace, key)`. Returns `false` if `namespace` or
    /// `key` is invalid or if the underlying store could not persist the removal.
    pub fn remove_extension_pref(&self, namespace: &str, key: &str) -> bool {
        let Some(storage_key) = format_storage_key(namespace, key) else {
            return false;
        };
        match &self.backing {
            #[cfg(not(target_arch = "wasm32"))]
            PrefsBacking::File(path) => prefs_file::remove(path, &storage_key),
            #[cfg(target_arch = "wasm32")]
            PrefsBacking::WebLocalStorage => crate::wasm_entry::web_local_storage_remove(&format!(
                "affine.desktop.{storage_key}"
            )),
            PrefsBacking::Memory(map) => {
                map.borrow_mut().remove(&storage_key);
                true
            }
        }
    }
}

fn is_valid_namespace(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn is_valid_key(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

fn format_storage_key(namespace: &str, key: &str) -> Option<String> {
    if !is_valid_namespace(namespace) || !is_valid_key(key) {
        return None;
    }
    Some(format!("ext.{namespace}.{key}"))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use blocksuite_playground_doc::try_random_client_id;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, WindowContributions, editor_host::tests::open_test_shell};

    #[test]
    fn preferences_store_validates_keys_and_isolates_in_memory() {
        let store_a = ShellPreferencesStore::in_memory();
        let store_b = ShellPreferencesStore::in_memory();

        for (ns, key) in [
            ("", "k"),
            ("ns", ""),
            ("a.b", "c"),
            ("bad space", "k"),
            ("ns", "bad/key"),
            ("ns", "bad:key"),
        ] {
            assert!(!store_a.set_extension_pref(ns, key, "v"), "{ns}/{key}");
            assert_eq!(store_a.get_extension_pref(ns, key), None, "{ns}/{key}");
            assert!(!store_a.remove_extension_pref(ns, key), "{ns}/{key}");
        }

        assert!(store_a.set_extension_pref("contrib_panel", "pinned.mode", "compact"));
        assert_eq!(
            store_a
                .get_extension_pref("contrib_panel", "pinned.mode")
                .as_deref(),
            Some("compact")
        );
        assert_eq!(
            store_b.get_extension_pref("contrib_panel", "pinned.mode"),
            None
        );
        assert!(store_a.remove_extension_pref("contrib_panel", "pinned.mode"));
        assert_eq!(
            store_a.get_extension_pref("contrib_panel", "pinned.mode"),
            None
        );
    }

    #[test]
    fn preferences_store_persists_across_shell_instances_and_preserves_builtin_keys() {
        let nonce = try_random_client_id().unwrap_or(1);
        let dir = std::env::temp_dir().join(format!(
            "affine-contrib-prefs-{}-{nonce:x}",
            std::process::id()
        ));
        let prefs_path = dir.join("preferences.json");
        let _ = std::fs::remove_dir_all(&dir);

        // First shell instance writes a built-in language pref and a namespaced extension pref.
        let mut state_a = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state_a.bind_prefs_path(prefs_path.clone());
        let (_platform_a, app_a, handle_a, _window_a) = open_test_shell(state_a, 1280, 800);
        let store_a = app_a.update(|cx| {
            handle_a
                .update(cx, |shell, _, cx| {
                    shell.set_display_language("fr", cx);
                    let slots = WindowContributions { shell };
                    slots.preferences_kv()
                })
                .unwrap()
        });
        assert!(store_a.set_extension_pref("contrib_ext_a", "layout", "wide"));
        assert!(store_a.set_extension_pref("contrib_ext_b", "layout", "narrow"));

        // Second independent shell instance bound to the same preferences file reads both back.
        let mut state_b = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state_b.bind_prefs_path(prefs_path.clone());
        let (_platform_b, app_b, handle_b, _window_b) = open_test_shell(state_b, 1280, 800);
        let (lang_b, store_b) = app_b.update(|cx| {
            handle_b
                .update(cx, |shell, _, _| {
                    let lang = shell.state.display_language.clone();
                    let slots = WindowContributions { shell };
                    (lang, slots.preferences_kv())
                })
                .unwrap()
        });
        assert_eq!(lang_b, "fr");
        assert_eq!(
            store_b
                .get_extension_pref("contrib_ext_a", "layout")
                .as_deref(),
            Some("wide")
        );
        assert_eq!(
            store_b
                .get_extension_pref("contrib_ext_b", "layout")
                .as_deref(),
            Some("narrow")
        );

        // Removing one key keeps the other namespace and built-in keys intact.
        assert!(store_b.remove_extension_pref("contrib_ext_a", "layout"));
        assert_eq!(store_a.get_extension_pref("contrib_ext_a", "layout"), None);
        assert_eq!(
            store_a
                .get_extension_pref("contrib_ext_b", "layout")
                .as_deref(),
            Some("narrow")
        );
        assert_eq!(
            crate::workbench::preferences::load_language_from(Some(&prefs_path)),
            "fr"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
