//! Host archive port and data models for locally archived (deleted) workspaces.

use std::{collections::BTreeMap, future::Future, pin::Pin, sync::Arc};

use super::DesktopWorkspace;

/// Future returned by [`WorkspaceArchivePort`] operations on the UI executor.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub type ArchiveFuture<'a, T> = Pin<Box<dyn Future<Output = anyhow::Result<T>> + 'a>>;

/// Summary metadata for a single locally archived workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub struct ArchivedWorkspace {
    pub archive_id: String,
    pub original_workspace_id: Option<String>,
    pub name: String,
    pub archived_at_ms: i64,
    pub doc_count: usize,
    pub file_size_bytes: u64,
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
impl ArchivedWorkspace {
    /// Human-readable binary byte size summary for UI display.
    pub fn formatted_size(&self) -> String {
        match self.file_size_bytes {
            b if b >= 1024 * 1024 => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
            b if b >= 1024 => format!("{:.1} KB", b as f64 / 1024.0),
            b => format!("{b} B"),
        }
    }
}

/// Decoded payload returned after atomically restoring an archived workspace.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub struct RestoredWorkspace {
    pub workspace: DesktopWorkspace,
    pub docs: BTreeMap<String, Vec<Vec<u8>>>,
    pub blobs: BTreeMap<String, Arc<Vec<u8>>>,
    pub restored_at_ms: i64,
}

/// Snapshot captured from an active local workspace right before it is removed.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub struct WorkspaceArchiveSnapshot {
    pub workspace_id: String,
    pub name: String,
    pub docs: Vec<(String, Vec<u8>)>,
    pub archived_at_ms: i64,
}

/// Port supplied by the native desktop host to list, restore, archive, and permanently delete
/// archived local workspaces.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub trait WorkspaceArchivePort {
    /// List archived local workspaces ordered newest-first (`archived_at_ms` descending).
    fn list_archived_workspaces(&self) -> ArchiveFuture<'_, Vec<ArchivedWorkspace>>;

    /// Atomically restore an archived workspace back into active local workspaces.
    fn restore_archived_workspace<'a>(
        &'a self,
        archive_id: &'a str,
    ) -> ArchiveFuture<'a, RestoredWorkspace>;

    /// Permanently delete an archived workspace directory and any search sidecars.
    fn delete_archived_workspace_permanently<'a>(
        &'a self,
        archive_id: &'a str,
    ) -> ArchiveFuture<'a, ()>;

    /// Persist a local workspace into the archive before its active database is removed.
    fn archive_local_workspace(
        &self,
        _snapshot: WorkspaceArchiveSnapshot,
    ) -> ArchiveFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Monotonic counter incremented when archives are created, restored, or deleted.
    fn archive_revision(&self) -> u64 {
        0
    }

    /// Store or clear the most recent error encountered while archiving a local workspace.
    fn set_last_archive_error(&self, _error: Option<String>) {}

    /// Return the most recent error recorded while archiving a local workspace, if any.
    fn last_archive_error(&self) -> Option<String> {
        None
    }
}

impl super::DesktopDocStore {
    /// Record an archive failure message for the UI when local archiving or export fails.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn record_archive_error(&self, error: impl Into<String>) {
        if let Some(port) = &self.archive_port {
            port.set_last_archive_error(Some(error.into()));
        }
    }

    /// Prepare an archive snapshot of the active local workspace before async archival and delete.
    ///
    /// Returns `Ok(None)` when no archive is required (read-only, non-local, or no archive port).
    /// Records the error on the port and returns `Err` if exporting the active workspace fails.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn prepare_local_workspace_archive(
        &mut self,
    ) -> anyhow::Result<Option<(String, WorkspaceArchiveSnapshot)>> {
        if self.is_readonly_sqlite() || self.workspaces.is_empty() {
            return Ok(None);
        }
        if self.active_workspace().kind != super::WorkspaceKind::Local {
            return Ok(None);
        }
        let Some(port) = self.archive_port() else {
            return Ok(None);
        };
        port.set_last_archive_error(None);
        match self.export_workspace_updates() {
            Ok((workspace_id, name, docs)) => Ok(Some((
                workspace_id.clone(),
                WorkspaceArchiveSnapshot {
                    workspace_id,
                    name,
                    docs,
                    archived_at_ms: self.writer_now(),
                },
            ))),
            Err(err) => {
                port.set_last_archive_error(Some(format!("{err:#}")));
                Err(err)
            }
        }
    }
}
