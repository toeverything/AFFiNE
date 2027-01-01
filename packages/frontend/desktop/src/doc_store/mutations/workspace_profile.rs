//! Workspace-level root profile (name, avatar) mutations for [`DesktopDocStore`].

use affine_client::ClientError;

use super::{
    DesktopDocStore, WorkspaceKind, read_root_workspace_name, read_root_workspace_profile,
    write_root_workspace_field,
};

impl DesktopDocStore {
    pub(crate) fn sync_active_workspace_name_from_root(&mut self) {
        let profile = read_root_workspace_profile(self.directory.db().root());
        self.project_workspace_avatar(profile.avatar);
        if let Some(name) = profile.name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                self.workspaces[self.active_workspace_idx].name = trimmed.to_owned();
                return;
            }
        }
        if self.workspaces[self.active_workspace_idx].kind == WorkspaceKind::Cloud {
            self.workspaces[self.active_workspace_idx].name = "Untitled".to_owned();
        }
    }

    fn project_workspace_avatar(&mut self, key: Option<String>) {
        if self.derived.active_workspace_avatar_key != key {
            self.derived.active_workspace_avatar_key = key;
            self.derived.workspace_avatar_generation =
                self.derived.workspace_avatar_generation.wrapping_add(1);
        }
    }

    pub(crate) fn set_workspace_avatar_key(&mut self, key: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!self.is_readonly_sqlite(), "The workspace is read-only.");
        self.write_workspace_root_field("avatar", key)?;
        self.project_workspace_avatar((!key.is_empty()).then(|| key.to_owned()));
        Ok(())
    }

    fn write_workspace_root_field(&mut self, field: &str, value: &str) -> anyhow::Result<()> {
        let now = self.writer_now();
        let diff = self.with_session(now, |session| {
            session.edit_workspace_root(now, |root| {
                write_root_workspace_field(root, field, value)
                    .map_err(|err| ClientError::Store(err.to_string()))
            })
        });
        let diff = match diff {
            Some(result) => result?,
            None => write_root_workspace_field(self.directory.db().root(), field, value)?,
        };
        if let Some(bytes) = diff {
            self.directory.db_mut().apply_remote_root_update(&bytes)?;
        }
        Ok(())
    }

    /// Rename the active workspace and write `meta.name` into `WorkspaceRootDoc`.
    pub fn rename_workspace(&mut self, new_name: &str) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        let root_name = read_root_workspace_name(self.directory.db().root());
        if self.workspaces[self.active_workspace_idx].name == trimmed
            && root_name.as_deref() == Some(trimmed)
        {
            return false;
        }
        if self.write_workspace_root_field("name", trimmed).is_err() {
            return false;
        }
        self.workspaces[self.active_workspace_idx].name = trimmed.to_owned();
        self.touch_meta();
        true
    }
}
