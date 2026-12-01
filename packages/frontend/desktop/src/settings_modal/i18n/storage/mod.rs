//! Localized copy of the workspace storage page: the storage row, the storage use, the backup
//! export, and the unused blob list with its messages.
//!
//! A template marks each value that the page puts in with `{n}`, `{kept}`, `{size}`,
//! `{path}`, `{name}`, or `{reason}`.

pub(super) mod cjk;
pub(super) mod european;

/// Localized strings of the workspace storage page for one display language. The storage use
/// and the backup export show only on native builds.
#[derive(Clone, Copy)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) struct StorageStrings {
    pub backup_title: &'static str,
    pub backup_detail: &'static str,
    pub server_title: &'static str,
    pub server_detail: &'static str,
    pub device_title: &'static str,
    pub device_detail: &'static str,
    pub memory_title: &'static str,
    pub memory_detail: &'static str,

    pub browser_storage: &'static str,
    pub sync_cloud_desc: &'static str,
    pub storage_use: &'static str,
    pub workspace: &'static str,
    pub documents: &'static str,
    pub blobs: &'static str,
    pub loaded_blobs: &'static str,
    pub loading: &'static str,
    pub usage_unavailable: &'static str,
    pub blob_usage: &'static str,

    pub quick_export: &'static str,
    pub quick_export_desc: &'static str,
    pub exporting: &'static str,
    pub exported: &'static str,
    pub save_failed: &'static str,

    pub unused_blobs: &'static str,
    pub selected: &'static str,
    pub select_all: &'static str,
    pub delete: &'static str,
    pub deleting: &'static str,
    pub checking: &'static str,
    pub retry: &'static str,
    pub empty: &'static str,
    pub previous: &'static str,
    pub next: &'static str,
    pub delete_title: &'static str,
    pub delete_warning: &'static str,
    pub cancel: &'static str,
    pub deleted: &'static str,
    pub deleted_kept: &'static str,
    pub delete_failed: &'static str,

    pub changed: &'static str,
    pub read_only: &'static str,
    pub cannot_delete: &'static str,
    pub list_failed: &'static str,
    pub check_failed: &'static str,
    pub not_synced: &'static str,
    pub docs_loading: &'static str,
    pub docs_missing: &'static str,
    pub cloud_unavailable: &'static str,
}

pub(crate) const EN: StorageStrings = StorageStrings {
    backup_title: "Read-only SQLite backup",
    backup_detail: "This workspace opens from a backup file. Changes are not saved to it.",
    server_title: "{name} is configured for server sync",
    server_detail: "Local changes are saved on this device and sync with the configured server when connected.",
    device_title: "{name} is saved on this device",
    device_detail: "Changes are saved on this device only. They do not sync to AFFiNE Cloud.",
    memory_title: "{name} is an in-memory session",
    memory_detail: "This session is not connected to storage. When it ends, your changes are lost.",

    browser_storage: "This workspace is saved in IndexedDB in this browser. It does not sync to AFFiNE Cloud.",
    sync_cloud_desc: "Access this workspace from your other devices.",
    storage_use: "Storage use",
    workspace: "Workspace",
    documents: "{n} documents",
    blobs: "Blobs",
    loaded_blobs: "Loaded blobs",
    loading: "Loading…",
    usage_unavailable: "Storage use unavailable",
    blob_usage: "{n} blobs, {size}",

    quick_export: "Quick Export",
    quick_export_desc: "Export every document of this workspace without its files. The backup is smaller.",
    exporting: "Exporting…",
    exported: "Exported {path} ({size})",
    save_failed: "Could not save the backup. {reason}",

    unused_blobs: "Unused blobs",
    selected: "{n} selected",
    select_all: "Select all ({n})",
    delete: "Delete",
    deleting: "Deleting…",
    checking: "Checking which blobs are in use…",
    retry: "Retry",
    empty: "There are no unused blobs.",
    previous: "Previous",
    next: "Next",
    delete_title: "Delete blob files ({n})",
    delete_warning: "Deleted blobs cannot be restored. Make sure that no document needs them.",
    cancel: "Cancel",
    deleted: "Deleted {n} blobs.",
    deleted_kept: "Deleted {n} blobs. {kept} blobs are in use again and stay.",
    delete_failed: "Could not delete {n} blobs. {reason}",

    changed: "The workspace changed. Try again.",
    read_only: "This workspace is read-only.",
    cannot_delete: "This storage cannot delete files.",
    list_failed: "Cannot list the files of this workspace. {reason}",
    check_failed: "Cannot check which blobs are in use. {reason}",
    not_synced: "This workspace is not synced. Wait for sync, and then try again.",
    docs_loading: "{n} documents are still loading. Wait until they load, and then try again.",
    docs_missing: "{n} documents have not finished loading. Open them, and then try again.",
    cloud_unavailable: "This device cannot confirm that its copy of each document of a cloud workspace is current, so it does not list or delete the unused blobs of this workspace.",
};
