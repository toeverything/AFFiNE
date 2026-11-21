//! Sync of the two spaces of a signed-in account: the open workspace and the user space.
//!
//! The workspace peer belongs to [`WorkspaceSession`], which loads the root, the `db$` tables,
//! and the favorite table when the peer becomes ready. This module owns the subscriptions of
//! that peer and the whole user space peer, which carries the editor settings of the account.
//!
//! A cold start subscribes to the root, every `db$` table, the favorite table, and the visible
//! pages. At most [`MAX_HYDRATED_PAGES`] pages stay subscribed; the least recently shown page
//! leaves first, and the host can then release its hydrated document.

mod awareness;
mod blob_fetch;
mod blob_prefetch;
mod blob_prefetch_session;
#[cfg(test)]
mod blob_prefetch_tests;
mod blob_prewarm;
mod blob_queue;
mod blob_queue_pass;
#[cfg(test)]
mod blob_queue_tests;
mod progress;

use std::collections::{BTreeSet, VecDeque};

use affine_store::{
    AccountScope, DocAddress, DocRoute, PeerSyncEvent, UserspaceResource, WorkspaceResource,
    WorkspaceTableKind, workspace_db::WORKSPACE_DB_TABLE_NAMES,
};

pub(crate) use awareness::WorkspaceAwareness;
pub use awareness::{
    AWARENESS_MIN_INTERVAL_MS, AwarenessBridge, AwarenessEditor, AwarenessWorkspace, Collaborator,
};
pub use blob_fetch::{
    DESKTOP_FETCHED_BLOB_BUDGET_BYTES, FetchedBlobs, MOBILE_FETCHED_BLOB_BUDGET_BYTES,
    PendingBlobWriteBatch, WEB_FETCHED_BLOB_BUDGET_BYTES, blobs_to_download, blobs_to_upload,
    snapshot_blob_keys, sniff_blob_mime,
};
pub(crate) use blob_prefetch::BlobPrefetchRuntime;
pub use blob_prefetch::{
    BlobPrefetchPolicy, BlobPrefetchState, DESKTOP_PREFETCH_DISK_BUDGET_BYTES, DocBlobRefIndex,
    LocalBlobCatalog, MOBILE_PREFETCH_DISK_BUDGET_BYTES, MOBILE_WEB_RECENT_DOC_LIMIT,
    NetworkMetering, PREFETCH_SINGLE_IMAGE_MAX_BYTES, PREFETCH_STAGING_MAX_BYTES,
    PREFETCH_STAGING_MAX_ITEMS, PrefetchScope, PrefetchStaging, WEB_PREFETCH_DISK_BUDGET_BYTES,
    extract_image_blob_keys_from_updates_v1, snapshot_image_blob_keys,
};
#[cfg(not(target_family = "wasm"))]
pub use blob_prewarm::read_sqlite_blobs_batch_bounded;
pub use blob_prewarm::{
    BlobPersistTracker, BlobPrewarmBudget, BlobPrewarmResult, LocalBlobBatchOutcome,
    LocalBlobBatchReader, LocalBlobPrewarmPlan,
};
pub use blob_queue::{
    BlobPassReport, BlobSyncAccess, BlobSyncLimits, BlobSyncQueue, LocalBlobReader,
    MAX_CONCURRENT_BLOB_TRANSFERS, MAX_IN_FLIGHT_BLOB_BYTES, tick_waker,
};
pub use progress::WorkspaceSyncProgress;

use crate::{ClientError, ClientResult, remote::DocumentPeer, session::WorkspaceSession};

/// The most page bodies that stay subscribed and hydrated at once.
pub const MAX_HYDRATED_PAGES: usize = 16;

/// The workspace documents that a cold start subscribes to before any page.
pub fn cold_start_addresses(scope: &AccountScope, workspace_id: &str) -> Vec<DocAddress> {
    let tables = WORKSPACE_DB_TABLE_NAMES
        .iter()
        .map(|&table| WorkspaceResource::Table(WorkspaceTableKind::Database(table)));
    std::iter::once(WorkspaceResource::Root)
        .chain(tables)
        .chain([WorkspaceResource::UserFavorite])
        .map(|resource| workspace_address(scope, workspace_id, resource))
        .collect()
}

fn workspace_address(
    scope: &AccountScope,
    workspace_id: &str,
    resource: WorkspaceResource,
) -> DocAddress {
    DocAddress {
        scope: scope.clone(),
        route: DocRoute::Workspace {
            id: workspace_id.to_string(),
            resource,
        },
    }
}

pub struct DualSpaceSync {
    scope: AccountScope,
    workspace_id: String,
    userspace: Box<dyn DocumentPeer>,
    /// The cold start documents that the workspace should follow once started.
    cold: Vec<DocAddress>,
    /// The pages that should be followed, least recently shown first.
    hydrated_pages: VecDeque<String>,
    /// What the workspace peer confirmed. A subscription that failed is sent again later.
    subscribed: BTreeSet<DocAddress>,
    /// Pages that left the window, oldest first, until a call that reaches the peer returns
    /// them to the host. A page shown again before that stays hydrated and leaves this list.
    pending_evictions: Vec<String>,
}

impl DualSpaceSync {
    pub fn new(
        scope: AccountScope,
        workspace_id: impl Into<String>,
        userspace: Box<dyn DocumentPeer>,
    ) -> Self {
        Self {
            scope,
            workspace_id: workspace_id.into(),
            userspace,
            cold: Vec::new(),
            hydrated_pages: VecDeque::new(),
            subscribed: BTreeSet::new(),
            pending_evictions: Vec::new(),
        }
    }

    pub fn scope(&self) -> &AccountScope {
        &self.scope
    }

    pub fn editor_setting_address(&self) -> DocAddress {
        DocAddress {
            scope: self.scope.clone(),
            route: DocRoute::Userspace {
                id: self.scope.user_id.clone(),
                resource: UserspaceResource::EditorSetting,
            },
        }
    }

    pub fn userspace_peer_mut(&mut self) -> &mut dyn DocumentPeer {
        self.userspace.as_mut()
    }

    pub fn hydrated_pages(&self) -> impl Iterator<Item = &str> {
        self.hydrated_pages.iter().map(String::as_str)
    }

    pub fn subscribed(&self) -> &BTreeSet<DocAddress> {
        &self.subscribed
    }

    fn check_session(&self, session: &WorkspaceSession) -> ClientResult<()> {
        if session.sync_scope.as_ref() != Some(&self.scope) || session.space_id != self.workspace_id
        {
            return Err(ClientError::SyncOriginMismatch);
        }
        Ok(())
    }

    /// Follow the cold start documents and the visible pages, and load the editor settings.
    /// Returns the pages that left the hydration window.
    pub fn start(
        &mut self,
        session: &mut WorkspaceSession,
        visible_pages: &[String],
        now_ms: i64,
    ) -> ClientResult<Vec<String>> {
        self.check_session(session)?;
        self.cold = cold_start_addresses(&self.scope, &self.workspace_id);
        let setting = self.editor_setting_address();
        self.userspace
            .subscribe(std::slice::from_ref(&setting), now_ms)?;
        self.userspace.load(setting, now_ms)?;
        self.show_pages(session, visible_pages, now_ms)
    }

    /// Mark `pages` as shown. New pages are subscribed; pages beyond the hydration window are
    /// unsubscribed and returned so that the host can release them. Without a workspace peer
    /// the pages are kept, and the next call or [`Self::resubscribe`] subscribes them and
    /// returns the pages that left the window in the meantime.
    pub fn show_pages(
        &mut self,
        session: &mut WorkspaceSession,
        pages: &[String],
        now_ms: i64,
    ) -> ClientResult<Vec<String>> {
        self.check_session(session)?;
        // The root is never a page, and a page listed twice counts once, so neither takes a
        // place in the window from another page.
        let mut seen = BTreeSet::new();
        let shown: Vec<&String> = pages
            .iter()
            .filter(|page| *page != &self.workspace_id && seen.insert(page.as_str()))
            .take(MAX_HYDRATED_PAGES)
            .collect();
        for page in shown {
            if let Some(pos) = self.hydrated_pages.iter().position(|p| p == page) {
                self.hydrated_pages.remove(pos);
            }
            self.pending_evictions.retain(|evicted| evicted != page);
            self.hydrated_pages.push_back(page.clone());
        }
        while self.hydrated_pages.len() > MAX_HYDRATED_PAGES {
            if let Some(page) = self.hydrated_pages.pop_front() {
                self.pending_evictions.push(page);
            }
        }
        self.sync_subscriptions(session, now_ms)?;
        Ok(std::mem::take(&mut self.pending_evictions))
    }

    /// Send every wanted subscription again after the workspace peer reconnected or was bound.
    /// Returns the pages that left the window while no call reached the peer.
    pub fn resubscribe(
        &mut self,
        session: &mut WorkspaceSession,
        now_ms: i64,
    ) -> ClientResult<Vec<String>> {
        self.check_session(session)?;
        self.subscribed.clear();
        let setting = self.editor_setting_address();
        self.userspace
            .subscribe(std::slice::from_ref(&setting), now_ms)?;
        self.sync_subscriptions(session, now_ms)?;
        Ok(std::mem::take(&mut self.pending_evictions))
    }

    /// Forget the subscriptions of a connection that ended.
    pub fn on_disconnected(&mut self) {
        self.subscribed.clear();
    }

    /// Bring the confirmed subscriptions to the wanted ones: the cold start documents first,
    /// then the pages. Only an accepted request changes what counts as subscribed.
    fn sync_subscriptions(
        &mut self,
        session: &mut WorkspaceSession,
        now_ms: i64,
    ) -> ClientResult<()> {
        let pages: Vec<DocAddress> = self
            .hydrated_pages
            .iter()
            .map(|page| self.page_address(page))
            .collect();
        let wanted: BTreeSet<&DocAddress> = self.cold.iter().chain(&pages).collect();
        let stale: Vec<DocAddress> = self
            .subscribed
            .iter()
            .filter(|address| !wanted.contains(address))
            .cloned()
            .collect();
        let missing_cold: Vec<DocAddress> = self
            .cold
            .iter()
            .filter(|address| !self.subscribed.contains(*address))
            .cloned()
            .collect();
        let missing_pages: Vec<DocAddress> = pages
            .into_iter()
            .filter(|address| !self.subscribed.contains(address))
            .collect();
        if stale.is_empty() && missing_cold.is_empty() && missing_pages.is_empty() {
            return Ok(());
        }
        let peer = session
            .sync
            .as_deref_mut()
            .ok_or(ClientError::MissingDocumentPeer)?;
        if !stale.is_empty() {
            session.awareness.close_dropped(peer, now_ms);
            peer.unsubscribe(&stale, now_ms)?;
            session.awareness.unsubscribe(&stale);
            for address in &stale {
                self.subscribed.remove(address);
            }
        }
        for batch in [missing_cold, missing_pages] {
            if !batch.is_empty() {
                peer.subscribe(&batch, now_ms)?;
                self.subscribed.extend(batch);
            }
        }
        Ok(())
    }

    /// Drop every subscription of both spaces, for example before an account switch.
    pub fn stop(&mut self, session: &mut WorkspaceSession, now_ms: i64) -> ClientResult<()> {
        let all: Vec<DocAddress> = std::mem::take(&mut self.subscribed).into_iter().collect();
        self.hydrated_pages.clear();
        self.pending_evictions.clear();
        self.cold.clear();
        if self.check_session(session).is_ok()
            && let Some(peer) = session.sync.as_deref_mut()
            && !all.is_empty()
        {
            session.awareness.close_dropped(peer, now_ms);
            peer.unsubscribe(&all, now_ms)?;
            session.awareness.unsubscribe(&all);
        }
        let setting = self.editor_setting_address();
        self.userspace
            .unsubscribe(std::slice::from_ref(&setting), now_ms)?;
        Ok(())
    }

    /// Events of the user space peer for this account. Events for any other account or space
    /// are dropped.
    pub fn drain_userspace_events(&mut self) -> Vec<PeerSyncEvent> {
        let setting = self.editor_setting_address();
        self.userspace
            .drain_events()
            .into_iter()
            .filter(|event| event_address(event).is_none_or(|address| address == &setting))
            .collect()
    }

    fn page_address(&self, page: &str) -> DocAddress {
        workspace_address(
            &self.scope,
            &self.workspace_id,
            WorkspaceResource::Page(page.to_string()),
        )
    }
}

fn event_address(event: &PeerSyncEvent) -> Option<&DocAddress> {
    match event {
        PeerSyncEvent::Loaded { address, .. }
        | PeerSyncEvent::Missing { address }
        | PeerSyncEvent::Updated { address, .. }
        | PeerSyncEvent::AwarenessRequested { address }
        | PeerSyncEvent::Awareness { address, .. } => Some(address),
        PeerSyncEvent::Committed { receipt, .. } => Some(&receipt.address),
        PeerSyncEvent::AuthRequired { address } | PeerSyncEvent::PermissionRevoked { address } => {
            address.as_ref()
        }
        PeerSyncEvent::RequestFailed { address, .. } => address.as_ref(),
        PeerSyncEvent::Ready
        | PeerSyncEvent::Subscribed { .. }
        | PeerSyncEvent::Unsubscribed { .. }
        | PeerSyncEvent::Inventory { .. }
        | PeerSyncEvent::Deleted { .. }
        | PeerSyncEvent::Invalidated { .. }
        | PeerSyncEvent::Disconnected => None,
    }
}

#[cfg(test)]
mod tests {
    use affine_store::{DocDiff, workspace_db::WorkspaceDbTableName};

    use super::*;
    use crate::{
        HostKind,
        test_ports::{PeerCall, RecordingPeer, scope},
    };

    pub(super) fn cloud_session(peer: &RecordingPeer) -> WorkspaceSession {
        let mut session = WorkspaceSession::new(
            "ws-1",
            "alice",
            7,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            0,
        )
        .unwrap();
        session.bind_document_peer(Box::new(peer.handle())).unwrap();
        session
    }

    fn pages(range: std::ops::Range<usize>) -> Vec<String> {
        range.map(|i| format!("page-{i}")).collect()
    }

    #[test]
    fn cold_start_subscribes_tables_and_visible_pages_within_the_hydration_window() {
        let alice = scope("alice");
        let workspace = RecordingPeer::default();
        let userspace = RecordingPeer::default();
        let mut session = cloud_session(&workspace);
        let mut sync = DualSpaceSync::new(alice.clone(), "ws-1", Box::new(userspace.handle()));

        let evicted = sync.start(&mut session, &pages(0..3), 0).unwrap();
        assert!(evicted.is_empty());
        let cold = cold_start_addresses(&alice, "ws-1");
        assert_eq!(cold.len(), 2 + WORKSPACE_DB_TABLE_NAMES.len());
        assert!(cold.contains(&workspace_address(
            &alice,
            "ws-1",
            WorkspaceResource::Table(WorkspaceTableKind::Database(
                WorkspaceDbTableName::DocProperties
            ))
        )));
        let page_addresses: Vec<_> = pages(0..3).iter().map(|p| sync.page_address(p)).collect();
        assert_eq!(
            workspace.take_calls(),
            vec![
                PeerCall::Subscribe(cold),
                PeerCall::Subscribe(page_addresses)
            ]
        );
        let setting = sync.editor_setting_address();
        assert_eq!(
            setting.space(),
            affine_store::SpaceKind::Userspace("alice".into())
        );
        assert_eq!(
            userspace.take_calls(),
            vec![
                PeerCall::Subscribe(vec![setting.clone()]),
                PeerCall::Load(setting)
            ]
        );

        // Showing 20 more pages keeps the 16 most recent and releases the rest, oldest first.
        let evicted = sync.show_pages(&mut session, &pages(3..23), 1).unwrap();
        assert_eq!(evicted, pages(0..3));
        assert_eq!(sync.hydrated_pages().count(), MAX_HYDRATED_PAGES);
        assert_eq!(
            sync.hydrated_pages()
                .map(str::to_string)
                .collect::<Vec<_>>(),
            pages(3..19)
        );
        // Pages past the first 16 of one call are never subscribed.
        assert!(!sync.subscribed().contains(&sync.page_address("page-20")));

        // The root and repeated pages take no place in the window.
        let mut crowded: Vec<String> = vec!["ws-1".into(); 20];
        crowded.extend(std::iter::repeat_n("page-30".to_string(), 20));
        crowded.extend(pages(40..56));
        let evicted = sync.show_pages(&mut session, &crowded, 2).unwrap();
        assert_eq!(evicted, pages(3..19));
        let mut expected = vec!["page-30".to_string()];
        expected.extend(pages(40..55));
        assert_eq!(
            sync.hydrated_pages()
                .map(str::to_string)
                .collect::<Vec<_>>(),
            expected
        );
        assert!(!sync.subscribed().contains(&sync.page_address("ws-1")));

        // Showing a hydrated page again only makes it the most recent.
        let evicted = sync.show_pages(&mut session, &pages(40..41), 3).unwrap();
        assert!(evicted.is_empty());
        assert_eq!(sync.hydrated_pages().last(), Some("page-40"));
    }

    #[test]
    fn pages_shown_before_the_peer_is_bound_are_subscribed_afterwards() {
        let workspace = RecordingPeer::default();
        let mut session = WorkspaceSession::new(
            "ws-1",
            "alice",
            7,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            0,
        )
        .unwrap();
        let mut sync =
            DualSpaceSync::new(scope("alice"), "ws-1", Box::new(RecordingPeer::default()));
        let screen = vec!["screen".to_string()];
        assert_eq!(
            sync.show_pages(&mut session, &screen, 0),
            Err(ClientError::MissingDocumentPeer)
        );
        assert!(sync.subscribed().is_empty());
        session
            .bind_document_peer(Box::new(workspace.handle()))
            .unwrap();
        let expected = vec![PeerCall::Subscribe(vec![sync.page_address("screen")])];
        sync.show_pages(&mut session, &screen, 1).unwrap();
        assert_eq!(workspace.take_calls(), expected);
        // A reconnect sends the same subscription again.
        sync.on_disconnected();
        assert_eq!(sync.resubscribe(&mut session, 2), Ok(Vec::new()));
        assert_eq!(workspace.take_calls(), expected);
        sync.show_pages(&mut session, &screen, 3).unwrap();
        assert!(workspace.take_calls().is_empty());
    }

    #[test]
    fn pages_released_without_a_peer_reach_the_host_once_a_later_call_reaches_it() {
        for retry in ["show_pages", "resubscribe"] {
            let workspace = RecordingPeer::default();
            let mut session = cloud_session(&workspace);
            let mut sync =
                DualSpaceSync::new(scope("alice"), "ws-1", Box::new(RecordingPeer::default()));
            assert_eq!(sync.start(&mut session, &pages(0..16), 0), Ok(Vec::new()));

            // The peer goes away. Two calls each change the window and fail.
            session.sync = None;
            sync.on_disconnected();
            for (shown, now_ms) in [(pages(16..32), 1), (pages(3..4), 2)] {
                assert_eq!(
                    sync.show_pages(&mut session, &shown, now_ms),
                    Err(ClientError::MissingDocumentPeer),
                    "{retry}"
                );
            }
            let shown_again = sync.show_pages(&mut session, &pages(5..6), 3);
            assert_eq!(shown_again, Err(ClientError::MissingDocumentPeer));

            // Pages 3 and 5 came back into the window, so pages 16 and 17 left it.
            let mut expected = pages(0..16);
            expected.retain(|page| page != "page-3" && page != "page-5");
            expected.extend(pages(16..18));
            session
                .bind_document_peer(Box::new(workspace.handle()))
                .unwrap();
            let released = match retry {
                "show_pages" => sync.show_pages(&mut session, &[], 4),
                _ => sync.resubscribe(&mut session, 4),
            };
            assert_eq!(released, Ok(expected), "{retry}");
            assert_eq!(sync.show_pages(&mut session, &[], 5), Ok(Vec::new()));
            let hydrated: BTreeSet<DocAddress> = sync
                .hydrated_pages()
                .map(|page| sync.page_address(page))
                .collect();
            let subscribed_pages: BTreeSet<DocAddress> = sync
                .subscribed()
                .iter()
                .filter(|address| !sync.cold.contains(address))
                .cloned()
                .collect();
            assert_eq!(subscribed_pages, hydrated, "{retry}");
            assert_eq!(hydrated.len(), MAX_HYDRATED_PAGES);
        }
    }

    #[test]
    fn userspace_events_of_other_accounts_are_dropped() {
        let alice = scope("alice");
        let userspace = RecordingPeer::default();
        let mut sync = DualSpaceSync::new(alice.clone(), "ws-1", Box::new(userspace.handle()));
        let mine = sync.editor_setting_address();
        let mut theirs = mine.clone();
        theirs.scope = scope("bob");
        let loaded = |address: DocAddress| PeerSyncEvent::Loaded {
            address,
            diff: DocDiff {
                state_vector_v1: vec![0],
                update_v1: vec![0, 0],
            },
            timestamp_ms: 1,
        };
        userspace.push_event(loaded(theirs));
        userspace.push_event(loaded(mine.clone()));
        userspace.push_event(PeerSyncEvent::Ready);
        assert_eq!(
            sync.drain_userspace_events(),
            vec![loaded(mine), PeerSyncEvent::Ready]
        );
    }

    #[test]
    fn a_session_of_another_account_or_workspace_is_refused() {
        let workspace = RecordingPeer::default();
        let mut session = cloud_session(&workspace);
        for (user, ws) in [("bob", "ws-1"), ("alice", "ws-2")] {
            let mut sync = DualSpaceSync::new(scope(user), ws, Box::new(RecordingPeer::default()));
            assert_eq!(
                sync.start(&mut session, &[], 0),
                Err(ClientError::SyncOriginMismatch)
            );
        }
        assert!(workspace.take_calls().is_empty());
    }
}
