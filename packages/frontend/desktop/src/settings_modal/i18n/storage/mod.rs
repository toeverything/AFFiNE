//! Localized copy of the workspace storage page: the storage row, the storage use, the backup
//! export, and the unused blob list with its messages.
//!
//! A template marks each value that the page puts in with `{n}`, `{kept}`, `{size}`,
//! `{path}`, `{name}`, or `{reason}`.

pub(super) mod cjk;
pub(super) mod european;

use crate::i18n::{Locale, LocaleCache, compact_pool, compact_strings};

compact_strings! {
    /// Localized strings of the workspace storage page for one display language. The storage use
    /// and the backup export show only on native builds.
    #[derive(Clone, Copy)]
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) struct StorageStrings {
        pub backup_title: str,
        pub backup_detail: str,
        pub server_title: str,
        pub server_detail: str,
        pub device_title: str,
        pub device_detail: str,
        pub memory_title: str,
        pub memory_detail: str,

        pub browser_storage: str,
        pub sync_cloud_desc: str,
        pub storage_use: str,
        pub workspace: str,
        pub documents: str,
        pub blobs: str,
        pub loaded_blobs: str,
        pub loading: str,
        pub usage_unavailable: str,
        pub blob_usage: str,

        pub quick_export: str,
        pub quick_export_desc: str,
        pub exporting: str,
        pub exported: str,
        pub save_failed: str,

        pub unused_blobs: str,
        pub selected: str,
        pub select_all: str,
        pub delete: str,
        pub deleting: str,
        pub checking: str,
        pub retry: str,
        pub empty: str,
        pub previous: str,
        pub next: str,
        pub delete_title: str,
        pub delete_warning: str,
        pub deleted: str,
        pub deleted_kept: str,
        pub delete_failed: str,

        pub changed: str,
        pub read_only: str,
        pub cannot_delete: str,
        pub list_failed: str,
        pub check_failed: str,
        pub not_synced: str,
        pub docs_loading: str,
        pub docs_missing: str,
        pub cloud_unavailable: str,
    }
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

/// Return the copy table of `locale`, falling back to English.
pub(super) fn strings(locale: Locale) -> &'static StorageStrings {
    static TABLES: LocaleCache<StorageStrings> = LocaleCache::new();
    TABLES.get(locale, &EN, pool, StorageStrings::decode)
}

fn pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::ZhHans => cjk::ZH_HANS,
        Locale::ZhHant => cjk::ZH_HANT,
        Locale::Ja => cjk::JA,
        Locale::Ko => cjk::KO,
        Locale::Fr => european::FR,
        Locale::De => european::DE,
        Locale::Es => european::ES,
        Locale::PtBr => european::PT_BR,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            StorageStrings::named_texts,
            pool,
            StorageStrings::decode,
            strings,
            &[],
        );
    }
}
