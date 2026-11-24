//! The block index of one workspace store and the plan that makes it equal to the store.
//!
//! The worker script reads the store. The index follows the rules of the native
//! `WorkspaceBlockIndex::reconcile`: the pages to index are the pages of the root document that
//! are not in the trash, and the clock of a page is the stamp of its content. A page whose stamp
//! differs from the indexed one is read again, also when the stamp is older.

use std::collections::{BTreeMap, BTreeSet};

use affine_block_search::{BlockIndex, BlockIndexOptions, BlockSearchHit, searchable_blocks};
use blocksuite_playground_doc::session::{PageDocSession, WorkspaceSession};

/// The stamp of a page that has no clock in the store.
const NO_CLOCK: i64 = i64::MIN;
/// The client ID of the sessions that decode a document. They never write.
const READER_CLIENT_ID: u64 = 1;
/// The most characters of a hit snippet.
const SNIPPET_CHARS: usize = 120;

/// What the index needs before a search.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Read the root document of this stamp and give it to [`Workspace::set_root`].
    Root(i64),
    /// Read these pages (ID and stamp) and give each to [`Workspace::index_doc`]. `removed`
    /// pages left the index.
    Pages {
        removed: usize,
        changed: Vec<(String, i64)>,
    },
}

pub(crate) struct Workspace {
    /// The workspace ID, which is also the ID of the root document.
    id: String,
    index: BlockIndex,
    /// The pages to index, as the root document of this stamp lists them. `None` pages when
    /// the root document does not decode.
    pages: Option<(i64, Option<BTreeSet<String>>)>,
}

impl Workspace {
    /// Open the index of `checkpoint`, or an empty one when there is none or it does not load.
    /// Returns the workspace and whether the checkpoint loaded.
    pub(crate) fn open(id: &str, checkpoint: &[u8]) -> Result<(Self, bool), String> {
        let options = BlockIndexOptions::default();
        let loaded = (!checkpoint.is_empty())
            .then(|| BlockIndex::from_checkpoint(options, checkpoint).ok())
            .flatten();
        let restored = loaded.is_some();
        let index = match loaded {
            Some(index) => index,
            None => BlockIndex::new(options)?,
        };
        let workspace = Self {
            id: id.to_owned(),
            index,
            pages: None,
        };
        Ok((workspace, restored))
    }

    /// Compare the index with `clocks`, the stamp of each document in the store. Pages that
    /// left the root document leave the index at once.
    pub(crate) fn plan(&mut self, clocks: &BTreeMap<String, i64>) -> Result<Plan, String> {
        let stamp_of = |doc_id: &str| clocks.get(doc_id).copied().unwrap_or(NO_CLOCK);
        let root_stamp = stamp_of(&self.id);
        let live = match &self.pages {
            Some((stamp, live)) if *stamp == root_stamp => live,
            _ => return Ok(Plan::Root(root_stamp)),
        };
        // Without a readable root document no page leaves the index and no new page enters
        // it. The indexed pages still follow their clocks.
        let mut removed = 0;
        let candidates: Vec<String> = match live {
            Some(live) => {
                let gone: Vec<String> = self
                    .index
                    .stamps()
                    .keys()
                    .filter(|doc_id| !live.contains(*doc_id))
                    .cloned()
                    .collect();
                for doc_id in gone {
                    self.index.remove_doc(&doc_id)?;
                    removed += 1;
                }
                live.iter().cloned().collect()
            }
            None => self.index.stamps().keys().cloned().collect(),
        };
        let changed = candidates
            .into_iter()
            .map(|doc_id| {
                let stamp = stamp_of(&doc_id);
                (doc_id, stamp)
            })
            .filter(|(doc_id, stamp)| self.index.stamps().get(doc_id) != Some(stamp))
            .collect();
        Ok(Plan::Pages { removed, changed })
    }

    /// Read the pages to index from the frames of the root document of `stamp`. Without a
    /// frame, as without a root document in the native database, the pages are unknown.
    pub(crate) fn set_root(&mut self, stamp: i64, frames: &[&[u8]]) {
        let pages = (|| {
            if frames.is_empty() {
                return None;
            }
            let mut root = WorkspaceSession::new(self.id.as_str(), READER_CLIENT_ID).ok()?;
            for frame in frames {
                root.apply_root_update_v1(frame).ok()?;
            }
            let pages = root.list_pages().ok()?;
            Some(
                pages
                    .into_iter()
                    .map(|page| page.id)
                    .filter(|id| {
                        id != &self.id && !id.starts_with("db$") && !id.starts_with("userdata$")
                    })
                    .collect(),
            )
        })();
        self.pages = Some((stamp, pages));
    }

    /// Index page `doc_id` of `stamp` from its frames. A page without content, or with content
    /// that does not decode, keeps a marker with no block, so only a new stamp reads it again.
    /// Returns the number of indexed blocks.
    pub(crate) fn index_doc(
        &mut self,
        doc_id: &str,
        stamp: i64,
        frames: &[&[u8]],
    ) -> Result<usize, String> {
        let blocks = (|| {
            if frames.is_empty() {
                return None;
            }
            let mut page = PageDocSession::new(doc_id, READER_CLIENT_ID).ok()?;
            for frame in frames {
                page.apply_remote_update_v1(frame).ok()?;
            }
            searchable_blocks(&page).ok()
        })()
        .unwrap_or_default();
        let count = blocks.len();
        self.index.replace_doc(doc_id, stamp, blocks)?;
        Ok(count)
    }

    pub(crate) fn search(&self, query: &str) -> Result<Vec<BlockSearchHit>, String> {
        self.index.search(query, SNIPPET_CHARS)
    }

    /// The bytes of the index and their change sequence, or `None` when nothing changed since
    /// the last [`Self::mark_persisted`].
    pub(crate) fn checkpoint(&mut self) -> Result<Option<(u64, Vec<u8>)>, String> {
        if !self.index.has_unpersisted_changes() {
            return Ok(None);
        }
        self.index.checkpoint().map(Some)
    }

    pub(crate) fn mark_persisted(&mut self, sequence: u64) {
        self.index.mark_persisted(sequence);
    }
}
