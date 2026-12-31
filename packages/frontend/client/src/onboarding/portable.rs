//! Portable document bundle types and transactional batch rollback helper.

use std::collections::BTreeMap;

use affine_store::directory::DocMode;

use crate::{ClientError, ClientResult};

#[derive(Debug, Eq, PartialEq)]
pub enum SnapshotKind {
    WorkspaceDb,
    Zip,
    Unsupported,
}

pub fn snapshot_kind(bytes: &[u8]) -> SnapshotKind {
    if bytes.starts_with(b"SQLite format 3\0") {
        SnapshotKind::WorkspaceDb
    } else if bytes.starts_with(super::mini_zip::LOCAL) {
        SnapshotKind::Zip
    } else {
        SnapshotKind::Unsupported
    }
}

#[derive(Clone, Debug)]
pub struct PortableDoc {
    pub id: String,
    pub client: u64,
    pub update_v1: Vec<u8>,
    pub mode: DocMode,
    pub create_date_ms: i64,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct PortableBlob {
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct PortableDocBundle {
    pub docs: Vec<PortableDoc>,
    pub blobs: BTreeMap<String, PortableBlob>,
}

/// Compensate an interrupted batch in reverse order, including the write that failed.
pub fn apply_batch<T, Item>(
    target: &mut T,
    items: &[Item],
    mut apply: impl FnMut(&mut T, &Item) -> ClientResult<()>,
    mut rollback: impl FnMut(&mut T, &Item) -> ClientResult<()>,
) -> ClientResult<()> {
    for (index, item) in items.iter().enumerate() {
        if let Err(error) = apply(target, item) {
            let mut rollback_error = None;
            for item in items[..=index].iter().rev() {
                if let Err(err) = rollback(target, item) {
                    rollback_error.get_or_insert(err);
                }
            }
            return Err(match rollback_error {
                Some(rb) => ClientError::Store(format!(
                    "Cannot roll back the import: {rb} (original error: {error})"
                )),
                None => error,
            });
        }
    }
    Ok(())
}
