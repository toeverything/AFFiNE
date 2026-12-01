//! Queued document updates and deletions waiting on local media writes.

use affine_store::workspace_db::PendingDocUpdate;

use super::merge_frames;

/// A queued deletion followed by the updates that came after it.
pub(super) struct DeferredDoc {
    pub(super) doc_id: String,
    pub(super) delete: bool,
    // Each chunk holds a power of two updates. A zero count marks a merge failure.
    pub(super) updates: Vec<(u32, Vec<u8>)>,
}

impl DeferredDoc {
    fn push_update(&mut self, update: Vec<u8>) {
        self.updates.push((1, update));
        while let [.., (left_count, left), (right_count, right)] = self.updates.as_mut_slice() {
            if *left_count == 0 || left_count != right_count {
                break;
            }
            let Some(count) = left_count.checked_add(*right_count) else {
                break;
            };
            match merge_frames(&[&*left, &*right]) {
                Ok(merged) => {
                    *left_count = count;
                    *left = merged;
                    self.updates.pop();
                }
                Err(_) => {
                    *left_count = 0;
                    break;
                }
            }
        }
    }

    pub(super) fn drain_updates(
        updates: &mut [(u32, Vec<u8>)],
    ) -> impl Iterator<Item = Vec<u8>> + '_ {
        updates
            .chunk_by_mut(|(left, _), (right, _)| *left != 0 && *right != 0)
            .flat_map(|chunks| {
                let mut frames: Vec<_> = chunks
                    .iter_mut()
                    .map(|(_, frame)| std::mem::take(frame))
                    .collect();
                if frames.len() > 1
                    && let Ok(merged) = merge_frames(&frames)
                {
                    frames.clear();
                    frames.push(merged);
                }
                frames
            })
    }
}

/// Add the updates and then the deletions of one save to `deferred`.
pub(super) fn defer_writes(
    deferred: &mut Vec<DeferredDoc>,
    updates: Vec<PendingDocUpdate>,
    deleted: Vec<String>,
) {
    fn entry(deferred: &mut Vec<DeferredDoc>, doc_id: String) -> &mut DeferredDoc {
        let index = match deferred.iter().position(|doc| doc.doc_id == doc_id) {
            Some(index) => index,
            None => {
                deferred.push(DeferredDoc {
                    doc_id,
                    delete: false,
                    updates: Vec::new(),
                });
                deferred.len() - 1
            }
        };
        &mut deferred[index]
    }
    for PendingDocUpdate { doc_id, update } in updates {
        entry(deferred, doc_id).push_update(update);
    }
    for doc_id in deleted {
        let doc = entry(deferred, doc_id);
        doc.delete = true;
        doc.updates.clear();
    }
}
