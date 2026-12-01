//! Live document entry with lazy `PageDocSession` materialization.

use std::sync::{Arc, LazyLock};

use anyhow::Result;
use blocksuite_playground_doc::{read::PageSnapshot, session::PageDocSession};

use super::DesktopDocMeta;

/// Shared empty page snapshot returned by unloaded entries and released text projections.
pub(super) static EMPTY_SNAPSHOT: LazyLock<Arc<PageSnapshot>> = LazyLock::new(|| {
    Arc::new(PageSnapshot {
        doc_id: String::new(),
        root: None,
        detached: Vec::new(),
        surface_ref_registration: Default::default(),
        lookup: Default::default(),
    })
});

/// Hydration status of a [`LiveDocEntry`], distinguishing confirmed local documents from
/// entries awaiting remote sync (`DocumentLoading`) so unhydrated docs are never rendered as
/// editable blank pages that overwrite remote content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocHydrationState {
    Unchecked,
    Hydrated,
    DocumentLoading,
}

enum DocPayload {
    Unloaded {
        client_id: u64,
    },
    Loaded {
        session: Box<PageDocSession>,
        snapshot: Arc<PageSnapshot>,
    },
}

/// Live document entry pairing metadata with a lazily allocated CRDT `PageDocSession`.
pub struct LiveDocEntry {
    pub meta: DesktopDocMeta,
    payload: DocPayload,
    pub note_id: String,
    pub surface_id: String,
    pub revision: u64,
    pub hydration: DocHydrationState,
}

impl LiveDocEntry {
    /// Create an unloaded entry without allocating a `PageDocSession`.
    pub fn unloaded(meta: DesktopDocMeta, client_id: u64) -> Self {
        Self {
            meta,
            payload: DocPayload::Unloaded { client_id },
            note_id: String::new(),
            surface_id: String::new(),
            revision: 0,
            hydration: DocHydrationState::Unchecked,
        }
    }

    /// Create a loaded entry backed by an existing `PageDocSession` and `PageSnapshot`.
    pub fn loaded(
        meta: DesktopDocMeta,
        session: PageDocSession,
        snapshot: Arc<PageSnapshot>,
        hydration: DocHydrationState,
    ) -> Self {
        let revision = session.revision();
        Self {
            meta,
            payload: DocPayload::Loaded {
                session: Box::new(session),
                snapshot,
            },
            note_id: String::new(),
            surface_id: String::new(),
            revision,
            hydration,
        }
    }

    pub fn is_hydrated(&self) -> bool {
        self.hydration == DocHydrationState::Hydrated
    }

    pub fn is_loading(&self) -> bool {
        self.hydration == DocHydrationState::DocumentLoading
    }

    /// Whether this entry has materialized its `PageDocSession`.
    pub fn is_loaded(&self) -> bool {
        matches!(self.payload, DocPayload::Loaded { .. })
    }

    /// Return the current page snapshot, or the shared empty snapshot while unloaded.
    pub fn snapshot(&self) -> &Arc<PageSnapshot> {
        match &self.payload {
            DocPayload::Unloaded { .. } => &EMPTY_SNAPSHOT,
            DocPayload::Loaded { snapshot, .. } => snapshot,
        }
    }

    /// Return the materialized `PageDocSession` without allocating one.
    pub fn try_session(&self) -> Option<&PageDocSession> {
        match &self.payload {
            DocPayload::Unloaded { .. } => None,
            DocPayload::Loaded { session, .. } => Some(&**session),
        }
    }

    /// Return a mutable reference to the materialized `PageDocSession` without allocating one.
    pub fn try_session_mut(&mut self) -> Option<&mut PageDocSession> {
        match &mut self.payload {
            DocPayload::Unloaded { .. } => None,
            DocPayload::Loaded { session, .. } => Some(&mut **session),
        }
    }

    /// Materialize the `PageDocSession` on first write or hydration and return a mutable reference.
    pub fn ensure_session(&mut self) -> Result<&mut PageDocSession> {
        if let DocPayload::Unloaded { client_id } = self.payload {
            let session = PageDocSession::new(&self.meta.id, client_id)?;
            let snapshot = session.read_page_snapshot_arc()?;
            self.payload = DocPayload::Loaded {
                session: Box::new(session),
                snapshot,
            };
        }
        match &mut self.payload {
            DocPayload::Loaded { session, .. } => Ok(&mut **session),
            DocPayload::Unloaded { .. } => unreachable!(),
        }
    }

    /// Release the page body. The entry reads its content again before a view shows it.
    pub(super) fn unload(&mut self) {
        self.payload = DocPayload::Unloaded {
            client_id: self.client_id(),
        };
        self.revision = 0;
        self.hydration = DocHydrationState::Unchecked;
    }

    /// Process-unique session instance ID (`>= 1` when loaded, `0` while unloaded).
    pub fn session_instance_id(&self) -> u64 {
        match &self.payload {
            DocPayload::Unloaded { .. } => 0,
            DocPayload::Loaded { session, .. } => session.instance_id(),
        }
    }

    pub(crate) fn client_id(&self) -> u64 {
        match &self.payload {
            DocPayload::Unloaded { client_id } => *client_id,
            DocPayload::Loaded { session, .. } => session.client_id(),
        }
    }

    /// Encode this entry's CRDT state as a Yjs V1 update without materializing unloaded entries.
    pub(crate) fn encode_update_v1(&self) -> Result<Vec<u8>> {
        match &self.payload {
            DocPayload::Unloaded { .. } => Ok(vec![0, 0]),
            DocPayload::Loaded { session, .. } => Ok(session.encode_update_v1()?),
        }
    }

    /// Replace the cached snapshot of a loaded entry.
    pub fn set_snapshot(&mut self, next: Arc<PageSnapshot>) {
        if let DocPayload::Loaded { snapshot, .. } = &mut self.payload {
            *snapshot = next;
        }
    }

    /// Replace the underlying session of an entry, transitioning unloaded entries into `Loaded`.
    pub fn replace_session(&mut self, next: PageDocSession) {
        match &mut self.payload {
            DocPayload::Loaded { session, .. } => **session = next,
            DocPayload::Unloaded { .. } => {
                self.payload = DocPayload::Loaded {
                    session: Box::new(next),
                    snapshot: Arc::clone(&EMPTY_SNAPSHOT),
                };
            }
        }
    }

    pub(crate) fn try_session_and_snapshot_mut(
        &mut self,
    ) -> Option<(&mut PageDocSession, &Arc<PageSnapshot>)> {
        match &mut self.payload {
            DocPayload::Unloaded { .. } => None,
            DocPayload::Loaded { session, snapshot } => Some((&mut **session, snapshot)),
        }
    }

    #[cfg(test)]
    pub(crate) fn refresh_snapshot(&mut self) {
        if let DocPayload::Loaded { session, snapshot } = &mut self.payload {
            *snapshot = session.read_page_snapshot_arc().expect("snapshot");
            self.revision = session.revision();
        }
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
mod layout_tests {
    use super::{DocPayload, LiveDocEntry};

    #[test]
    fn live_doc_entry_layout_stays_compact() {
        assert!(std::mem::size_of::<DocPayload>() <= 16);
        assert!(std::mem::size_of::<LiveDocEntry>() <= 256);
    }
}
