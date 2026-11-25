//! Shared cache for the mobile shell and contribution preferences.

use serde_json::{Map, Value};
use std::{cell::RefCell, rc::Rc};

#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};

#[derive(Default)]
struct PrefsBacking {
    #[cfg(not(target_arch = "wasm32"))]
    path: Option<PathBuf>,
    cache: Map<String, Value>,
}

/// Host-neutral string key-value preference store scoped by caller namespace.
///
/// On native builds once a host binds a preferences path, the file is loaded once into an
/// in-memory cache so reads never perform disk I/O during rendering, while writes and removals
/// update the cache and atomically flush to disk under `ext.<namespace>.<key>`. Before a path
/// is bound (or in isolated unit tests and Wasm builds), entries stay in process memory.
#[derive(Clone)]
pub struct ShellPreferencesStore {
    backing: Rc<RefCell<PrefsBacking>>,
}

impl ShellPreferencesStore {
    /// Create an isolated in-memory preference store that never reads or writes disk.
    pub fn in_memory() -> Self {
        Self {
            backing: Rc::default(),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn bind_path(&self, path: PathBuf) {
        let mut backing = self.backing.borrow_mut();
        if backing.path.as_ref() == Some(&path) {
            return;
        }
        let mut cache = read_json_map(&path);
        if backing.path.is_none() && !backing.cache.is_empty() {
            cache.append(&mut backing.cache);
            let _ = write_json_map(&path, &cache);
        }
        *backing = PrefsBacking {
            path: Some(path),
            cache,
        };
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn value(&self, key: &str) -> Option<Value> {
        self.backing.borrow().cache.get(key).cloned()
    }

    pub(crate) fn set_values(&self, values: impl IntoIterator<Item = (String, Value)>) -> bool {
        let mut values = values.into_iter().peekable();
        if values.peek().is_none() {
            return true;
        }
        let mut backing = self.backing.borrow_mut();
        backing.cache.extend(values);
        backing.flush()
    }

    /// Read a string preference for `(namespace, key)`, or `None` when unset or invalid.
    /// Always reads from memory with zero disk I/O.
    pub fn get_extension_pref(&self, namespace: &str, key: &str) -> Option<String> {
        let storage_key = format_storage_key(namespace, key)?;
        self.backing
            .borrow()
            .cache
            .get(&storage_key)
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    /// Persist a string preference for `(namespace, key)`. Returns `false` if `namespace` or
    /// `key` is invalid or if the underlying store could not write the entry.
    pub fn set_extension_pref(&self, namespace: &str, key: &str, value: &str) -> bool {
        let Some(storage_key) = format_storage_key(namespace, key) else {
            return false;
        };
        self.set_values([(storage_key, Value::from(value))])
    }

    /// Remove a stored preference for `(namespace, key)`. Returns `false` if `namespace` or
    /// `key` is invalid or if the underlying store could not persist the removal.
    pub fn remove_extension_pref(&self, namespace: &str, key: &str) -> bool {
        let Some(storage_key) = format_storage_key(namespace, key) else {
            return false;
        };
        let mut backing = self.backing.borrow_mut();
        backing.cache.remove(&storage_key);
        backing.flush()
    }
}

impl PrefsBacking {
    fn flush(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = &self.path {
            return write_json_map(path, &self.cache);
        }
        true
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

#[cfg(not(target_arch = "wasm32"))]
fn read_json_map(path: &Path) -> Map<String, Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
fn write_json_map(path: &Path, map: &Map<String, Value>) -> bool {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && std::fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    let Ok(json) = serde_json::to_vec_pretty(map) else {
        return false;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_err() {
        return false;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}
