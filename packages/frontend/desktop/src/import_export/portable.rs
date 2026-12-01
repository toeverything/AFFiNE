use std::collections::BTreeMap;

use affine_store::directory::DocMode;

#[derive(Debug, Eq, PartialEq)]
pub(super) enum SnapshotKind {
    WorkspaceDb,
    Zip,
    Unsupported,
}

pub(super) fn snapshot_kind(bytes: &[u8]) -> SnapshotKind {
    if bytes.starts_with(b"SQLite format 3\0") {
        SnapshotKind::WorkspaceDb
    } else if bytes.starts_with(super::mini_zip::LOCAL) {
        SnapshotKind::Zip
    } else {
        SnapshotKind::Unsupported
    }
}

pub(super) struct PortableDoc {
    pub id: String,
    pub client: u64,
    pub update_v1: Vec<u8>,
    pub mode: DocMode,
    pub create_date_ms: i64,
    pub tags: Vec<String>,
}

pub(super) struct PortableBlob {
    pub bytes: Vec<u8>,
}

pub(super) struct PortableDocBundle {
    pub docs: Vec<PortableDoc>,
    pub blobs: BTreeMap<String, PortableBlob>,
}

/// Compensate an interrupted batch in reverse order, including the write that failed.
pub(super) fn apply_batch<T, Item>(
    target: &mut T,
    items: &[Item],
    mut apply: impl FnMut(&mut T, &Item) -> anyhow::Result<()>,
    mut rollback: impl FnMut(&mut T, &Item) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    for (index, item) in items.iter().enumerate() {
        if let Err(error) = apply(target, item) {
            let mut rollback_error = None;
            for item in items[..=index].iter().rev() {
                if let Err(error) = rollback(target, item) {
                    rollback_error.get_or_insert(error);
                }
            }
            return Err(match rollback_error {
                Some(rollback) => {
                    error.context(format!("Cannot roll back the import: {rollback:#}"))
                }
                None => error,
            });
        }
    }
    Ok(())
}
