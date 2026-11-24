//! Persistent per-account cloud workspace name cache for the native desktop host.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use affine_desktop::cloud::WorkspaceNameStore;
use affine_store::{AccountScope, blob::compute_sha256_hex};

const MAX_CACHED_WORKSPACES: usize = 256;
const MAX_WORKSPACE_NAME_CHARS: usize = 256;

pub(crate) struct NativeWorkspaceNameStore {
    dir: PathBuf,
}

impl NativeWorkspaceNameStore {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path_for(&self, scope: &AccountScope) -> PathBuf {
        let mut key = String::with_capacity(scope.origin.as_str().len() + scope.user_id.len() + 1);
        key.push_str(scope.origin.as_str());
        key.push('\0');
        key.push_str(&scope.user_id);
        self.dir
            .join(format!("{}.json", compute_sha256_hex(key.as_bytes())))
    }

    fn read_map(path: &Path) -> BTreeMap<String, String> {
        let Ok(bytes) = fs::read(path) else {
            return BTreeMap::new();
        };
        let Ok(parsed) = serde_json::from_slice::<BTreeMap<String, String>>(&bytes) else {
            return BTreeMap::new();
        };
        parsed
            .into_iter()
            .filter_map(|(id, name)| {
                let trimmed = sanitize_name(&name)?;
                (!id.is_empty()).then_some((id, trimmed))
            })
            .take(MAX_CACHED_WORKSPACES)
            .collect()
    }
}

fn sanitize_name(name: &str) -> Option<String> {
    let trimmed: String = name.trim().chars().take(MAX_WORKSPACE_NAME_CHARS).collect();
    (!trimmed.is_empty()).then_some(trimmed)
}

impl WorkspaceNameStore for NativeWorkspaceNameStore {
    fn load_scope(&self, scope: &AccountScope) -> BTreeMap<String, String> {
        Self::read_map(&self.path_for(scope))
    }

    fn save_name(&mut self, scope: &AccountScope, workspace_id: &str, name: &str) {
        if workspace_id.is_empty() {
            return;
        }
        let Some(trimmed) = sanitize_name(name) else {
            return;
        };
        let path = self.path_for(scope);
        let mut entries = Self::read_map(&path);
        if entries.get(workspace_id) == Some(&trimmed) {
            return;
        }
        if entries.len() >= MAX_CACHED_WORKSPACES
            && !entries.contains_key(workspace_id)
            && let Some(oldest) = entries.keys().next().cloned()
        {
            entries.remove(&oldest);
        }
        entries.insert(workspace_id.to_owned(), trimmed);
        if fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&entries) else {
            return;
        };
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }

    fn remove_name(&mut self, scope: &AccountScope, workspace_id: &str) {
        if workspace_id.is_empty() {
            return;
        }
        let path = self.path_for(scope);
        let mut entries = Self::read_map(&path);
        if entries.remove(workspace_id).is_none() {
            return;
        }
        if entries.is_empty() {
            let _ = fs::remove_file(&path);
            let _ = fs::remove_file(path.with_extension("json.tmp"));
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&entries) else {
            return;
        };
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }

    fn clear_scope(&mut self, scope: &AccountScope) {
        let path = self.path_for(scope);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(path.with_extension("json.tmp"));
    }
}

#[cfg(test)]
mod tests {
    use affine_store::CanonicalOrigin;

    use super::*;

    fn scope(user: &str) -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse("https://app.example.test").expect("origin"),
            user_id: user.into(),
        }
    }

    #[test]
    fn native_workspace_name_store_persists_isolates_and_clears_per_account() {
        let dir = std::env::temp_dir().join(format!(
            "affine-native-ws-names-{}",
            uuid::Uuid::new_v4().as_hyphenated()
        ));
        let mut store = NativeWorkspaceNameStore::new(dir.clone());
        let alice = scope("alice");
        let bob = scope("bob");

        assert!(store.load_scope(&alice).is_empty());
        store.save_name(&alice, "ws-1", "  Engineering  ");
        store.save_name(&alice, "ws-2", "Design");
        store.save_name(&bob, "ws-1", "Bob Private");

        let reloaded = NativeWorkspaceNameStore::new(dir.clone());
        assert_eq!(
            reloaded.load_scope(&alice),
            BTreeMap::from([
                ("ws-1".into(), "Engineering".into()),
                ("ws-2".into(), "Design".into()),
            ])
        );
        assert_eq!(
            reloaded.load_scope(&bob),
            BTreeMap::from([("ws-1".into(), "Bob Private".into())])
        );

        store.remove_name(&alice, "ws-1");
        assert_eq!(
            reloaded.load_scope(&alice),
            BTreeMap::from([("ws-2".into(), "Design".into())])
        );

        store.clear_scope(&alice);
        assert!(reloaded.load_scope(&alice).is_empty());
        assert_eq!(
            reloaded.load_scope(&bob),
            BTreeMap::from([("ws-1".into(), "Bob Private".into())])
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
