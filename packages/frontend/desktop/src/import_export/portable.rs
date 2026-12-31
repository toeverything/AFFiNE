#[allow(unused_imports)]
pub(super) use affine_client::onboarding::portable::{
    PortableBlob, PortableDoc, PortableDocBundle, SnapshotKind, snapshot_kind,
};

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
