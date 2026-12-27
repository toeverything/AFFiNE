//! The workspace that the shell showed last, kept across launches in
//! `<base_dir>/workspaces/shell-active-workspace.json`.
//!
//! The file names IDs only. A launch selects the workspace only when the shell lists it.

use std::path::{Path, PathBuf};

use affine_store::{AccountScope, CanonicalOrigin};
use serde::{Deserialize, Serialize};

use super::WorkspaceKey;

const FILE_NAME: &str = "shell-active-workspace.json";

#[derive(Deserialize, Serialize)]
struct Stored {
    space_id: String,
    /// Server origin and user ID of a cloud workspace.
    account: Option<(String, String)>,
}

fn path(base_dir: &Path) -> PathBuf {
    base_dir.join("workspaces").join(FILE_NAME)
}

pub(super) fn read(base_dir: &Path) -> Option<WorkspaceKey> {
    let bytes = std::fs::read(path(base_dir)).ok()?;
    let stored: Stored = serde_json::from_slice(&bytes).ok()?;
    let account = match stored.account {
        None => None,
        Some((origin, user_id)) => Some(AccountScope {
            origin: CanonicalOrigin::parse(&origin).ok()?,
            user_id,
        }),
    };
    Some(WorkspaceKey {
        account,
        space_id: stored.space_id,
    })
}

/// Replace the file in one rename, so a crash leaves the old or the new workspace.
pub(super) fn write(base_dir: &Path, key: &WorkspaceKey) {
    let stored = Stored {
        space_id: key.space_id.clone(),
        account: key
            .account
            .as_ref()
            .map(|scope| (scope.origin.as_str().to_owned(), scope.user_id.clone())),
    };
    let Ok(bytes) = serde_json::to_vec(&stored) else {
        return;
    };
    let target = path(base_dir);
    let staged = target.with_extension("json.tmp");
    if std::fs::write(&staged, bytes).is_ok() {
        let _ = std::fs::rename(&staged, &target);
    }
}
