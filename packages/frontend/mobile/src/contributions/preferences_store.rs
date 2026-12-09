//! Host-neutral namespaced key-value preference store for mobile contributions.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};

#[derive(Clone)]
enum PrefsBacking {
    #[cfg(not(target_arch = "wasm32"))]
    File {
        path: PathBuf,
        cache: serde_json::Map<String, serde_json::Value>,
    },
    Memory(BTreeMap<String, String>),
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
            backing: Rc::new(RefCell::new(PrefsBacking::Memory(BTreeMap::new()))),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn bind_path(&self, path: PathBuf) {
        let mut backing = self.backing.borrow_mut();
        let mut cache = read_json_map(&path);
        let mut dirty = false;
        if let PrefsBacking::Memory(pending) = &*backing {
            for (k, v) in pending {
                cache.insert(k.clone(), serde_json::Value::from(v.as_str()));
                dirty = true;
            }
        }
        if dirty {
            let _ = write_json_map(&path, &cache);
        }
        *backing = PrefsBacking::File { path, cache };
    }

    /// Read a string preference for `(namespace, key)`, or `None` when unset or invalid.
    /// Always reads from memory with zero disk I/O.
    pub fn get_extension_pref(&self, namespace: &str, key: &str) -> Option<String> {
        let storage_key = format_storage_key(namespace, key)?;
        match &*self.backing.borrow() {
            #[cfg(not(target_arch = "wasm32"))]
            PrefsBacking::File { cache, .. } => cache
                .get(&storage_key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            PrefsBacking::Memory(map) => map.get(&storage_key).cloned(),
        }
    }

    /// Persist a string preference for `(namespace, key)`. Returns `false` if `namespace` or
    /// `key` is invalid or if the underlying store could not write the entry.
    pub fn set_extension_pref(&self, namespace: &str, key: &str, value: &str) -> bool {
        let Some(storage_key) = format_storage_key(namespace, key) else {
            return false;
        };
        match &mut *self.backing.borrow_mut() {
            #[cfg(not(target_arch = "wasm32"))]
            PrefsBacking::File { path, cache } => {
                cache.insert(storage_key, serde_json::Value::from(value));
                write_json_map(path, cache)
            }
            PrefsBacking::Memory(map) => {
                map.insert(storage_key, value.to_owned());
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
        match &mut *self.backing.borrow_mut() {
            #[cfg(not(target_arch = "wasm32"))]
            PrefsBacking::File { path, cache } => {
                cache.remove(&storage_key);
                write_json_map(path, cache)
            }
            PrefsBacking::Memory(map) => {
                map.remove(&storage_key);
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

#[cfg(not(target_arch = "wasm32"))]
fn read_json_map(path: &Path) -> serde_json::Map<String, serde_json::Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|val| val.as_object().cloned())
        .unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
fn write_json_map(path: &Path, map: &serde_json::Map<String, serde_json::Value>) -> bool {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && std::fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    let Ok(json) = serde_json::to_string_pretty(&serde_json::Value::Object(map.clone())) else {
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
