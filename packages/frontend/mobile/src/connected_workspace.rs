//! Connected workspace lifecycle of the mobile shell.

use crate::{
    MobileShellView, MobileWorkspaceBridge,
    host_sync_bridge::{CloudBlobPorts, WorkspaceKey},
    page_loads::PageLoads,
    shell_actions::try_workspace_bridge,
    state::{MobileAppState, WorkspaceData, workspace_account_scope},
    workspace_bridge::CloudBlobSync,
};
use affine_client::{
    AccountAccess, ClientError, ClientResult, SqliteSyncHost,
    doc_sync::{SyncWaiter, SyncWake},
    space_sync::{BlobPrewarmBudget, BlobSyncAccess, MOBILE_FETCHED_BLOB_BUDGET_BYTES},
};
use affine_store::{AccountScope, PeerSyncEvent, PeerSyncState};
use std::{
    cell::Cell,
    future::{Future, pending, poll_fn},
    pin::pin,
    rc::Rc,
    sync::{Arc, Weak},
    task::Poll,
    time::Duration,
};
use ui::Context;

/// Group wakes for one frame after a wake changes the workspace or shell.
const WAKE_SPACING: Duration = Duration::from_millis(16);

pub(crate) struct ConnectedWorkspace {
    pub(crate) workspace_id: String,
    /// Account of a cloud workspace. Two accounts can hold the same workspace ID.
    pub(crate) account: Option<AccountScope>,
    pub(crate) host: SqliteSyncHost,
    pub(crate) now_ms: Box<dyn Fn() -> i64>,
    // A cloud move can keep the bridge between reads. Count only scheduled sync and media work.
    pub(crate) work: Arc<()>,
    /// The workspace that a selection asked for while sync work kept this one attached.
    deferred: Option<WorkspaceKey>,
    /// A local edit of a workspace with a ready document peer or a host signal starts the next
    /// tick at once. The timer only keeps the connection alive and retries.
    pub(crate) wake: SyncWake,
    pub(crate) blob_wake: Option<SyncWake>,
    /// The loads of the pages that the shell shows (`page_loads.rs`).
    pub(crate) pages: PageLoads,
    /// Only a workspace that syncs with a document peer watches its edits: a local one keeps
    /// the timed save.
    _edits: Option<ui::Subscription>,
    _timer: ui::Task<()>,
    /// A read of stored card summaries runs (`stored_previews.rs`).
    pub(crate) preview_read_in_flight: bool,
    /// The scheduler time of the one wake that retries a failed summary read.
    pub(crate) preview_wake_at: Option<f64>,
}

impl ConnectedWorkspace {
    pub(crate) fn has_pending_work(&self) -> bool {
        Arc::strong_count(&self.work) > 1
    }

    /// Whether this is the connection that `identity` names.
    pub(crate) fn is_same(&self, identity: &Weak<()>) -> bool {
        identity
            .upgrade()
            .is_some_and(|work| Arc::ptr_eq(&work, &self.work))
    }

    /// Whether `ws` is the workspace of this connection: the same ID of the same account.
    pub(crate) fn is_workspace(&self, ws: &WorkspaceData) -> bool {
        ws.scope.workspace_id == self.workspace_id && workspace_account_scope(ws) == self.account
    }

    /// The shell's data of the connected workspace.
    pub(crate) fn workspace<'a>(&self, state: &'a MobileAppState) -> Option<&'a WorkspaceData> {
        state
            .workspace_store
            .iter()
            .find(|ws| self.is_workspace(ws))
    }

    pub(crate) fn save_before_detach(
        &self,
        bridge: &mut MobileWorkspaceBridge,
        now_ms: i64,
    ) -> ClientResult<()> {
        self.commit(bridge, now_ms).map(|_| ())
    }

    /// Write the queued media and the session mutations of `bridge` to SQLite, and checkpoint
    /// the WAL after rows were written. Returns the number of written rows.
    fn commit(&self, bridge: &mut MobileWorkspaceBridge, now_ms: i64) -> ClientResult<usize> {
        bridge.session_mut().flush_page_edits(now_ms, true)?;
        self.host.save_local_with(|runtime, store| {
            let written = runtime.block_on(bridge.commit_to_store(store, now_ms))?;
            if written > 0 {
                runtime.block_on(store.checkpoint())?;
            }
            Ok(written)
        })
    }
}

/// The shell's connection while it is the connection that `identity` names and its workspace is
/// the shown one. A tick runs only then.
pub(crate) fn current_connection<'a>(
    shell: &'a MobileShellView,
    identity: &Weak<()>,
) -> Option<&'a ConnectedWorkspace> {
    shell
        .connection
        .as_ref()
        .filter(|c| c.is_same(identity) && c.is_workspace(shell.state.active_workspace()))
}

/// Decide whether the mobile sync loop should reconcile the active editor's host-failed image set
/// and update `last_failed_state` in place (resetting when no editor target is mounted so a later
/// remount reconciles once).
fn should_reconcile_failed_blobs<K: Copy + PartialEq>(
    failed_key: Option<K>,
    last_failed_state: &mut Option<K>,
) -> bool {
    let Some(key) = failed_key else {
        *last_failed_state = None;
        return false;
    };
    if *last_failed_state == Some(key) {
        return false;
    }
    *last_failed_state = Some(key);
    true
}

/// Blob work can run before the timed save without consuming the document wake or its timer.
async fn wait_for_sync(
    docs: &mut SyncWaiter,
    blobs: &mut SyncWaiter,
    timer: impl Future<Output = ()>,
) -> (bool, bool) {
    let mut docs = pin!(docs.wait_or(timer));
    let mut blobs = pin!(blobs.wait_or(pending()));
    poll_fn(|cx| {
        if let Poll::Ready(woken) = docs.as_mut().poll(cx) {
            return Poll::Ready((true, woken));
        }
        blobs.as_mut().poll(cx).map(|woken| (false, woken))
    })
    .await
}

impl MobileShellView {
    pub fn connect_workspace(
        &mut self,
        bridge: MobileWorkspaceBridge,
        host: SqliteSyncHost,
        now_ms: i64,
        completed: impl FnMut(ClientResult<Vec<PeerSyncEvent>>) + 'static,
        cx: &mut Context<Self>,
    ) -> ClientResult<()> {
        self.connect_host_workspace(bridge, host, now_ms, Default::default(), completed, cx)
    }

    pub(crate) fn connect_host_workspace(
        &mut self,
        mut bridge: MobileWorkspaceBridge,
        host: SqliteSyncHost,
        now_ms: i64,
        (wake, blob_ports): (SyncWake, Option<CloudBlobPorts>),
        mut completed: impl FnMut(ClientResult<Vec<PeerSyncEvent>>) + 'static,
        cx: &mut Context<Self>,
    ) -> ClientResult<()> {
        if !bridge.is_for(self.state.active_workspace()) {
            return Err(ClientError::Store(
                "select the workspace of the account before connecting".into(),
            ));
        }
        let workspace_id = self.state.active_workspace_id().to_owned();
        let account = workspace_account_scope(self.state.active_workspace());
        self.prepare_workspace_detach(now_ms)?;
        host.connect(bridge.session_mut(), now_ms)?;
        bridge
            .session_mut()
            .set_fetched_blob_budget(MOBILE_FETCHED_BLOB_BUDGET_BYTES);
        bridge
            .session_mut()
            .set_local_blob_batch_reader(CloudBlobSync::batch_reader(host.clone()));
        let blob_wake = SyncWake::default();
        let mut blob_waiter = blob_wake.waiter();
        let mut blobs = blob_ports.map(|ports| {
            bridge.enable_blob_sync();
            CloudBlobSync::new(ports, blob_wake.clone(), host.clone())
        });
        let synced = bridge.session().document_peer().is_some();
        let awareness = bridge.session().awareness_workspace();
        let work = Arc::new(());
        let identity = Arc::downgrade(&work);
        let pages = PageLoads::new(bridge.session(), identity.clone(), cx);
        self.prune_removed_pending_created_docs();
        let had_pending_created = self
            .pending_created_docs
            .contains_key(&WorkspaceKey::of(self.state.active_workspace()));
        let seeded_onboarding = self.mount_workspace_bridge(bridge, now_ms).is_some();
        self.page_editor.blob_bridge = self.workspace_bridge.as_ref().map(Arc::downgrade);
        self.state.active_workspace_mut().store_backed = true;
        let clock = cx.background_executor().clone();
        let start = clock.now();
        let sync_time = {
            let clock = clock.clone();
            move || {
                now_ms
                    .saturating_add(clock.now().saturating_duration_since(start).as_millis() as i64)
            }
        };
        self.set_editor_awareness_workspace(awareness.map(|workspace| (workspace, wake.clone())));
        let mut waiter = wake.waiter();
        if wake.generation() != 0 || seeded_onboarding || had_pending_created {
            // The host can receive events before the shell finishes mounting, onboarding
            // just seeded documents and blobs, or created docs queued while disconnected
            // should persist and sync right away.
            wake.wake();
        }
        if blobs.is_some() && (self.visible_blob_page().is_some() || seeded_onboarding) {
            blob_wake.wake();
        }
        // The CRDT generation that the sync already holds: a newer one is a local edit.
        let seen = Rc::new(Cell::new(self.state.active_workspace().crdt_generation()));
        let edits = synced.then(|| {
            let (wake, seen) = (wake.clone(), seen.clone());
            let blob_wake = blob_wake.clone();
            let watches_page = blobs.is_some();
            let mut visible = self.visible_blob_page().map(str::to_owned);
            let mut access = BlobSyncAccess::Paused;
            let shell = cx.entity();
            cx.observe(&shell, move |shell, _, cx| {
                shell.release_hidden_editor_awareness(cx);
                let generation = shell.state.active_workspace().crdt_generation();
                let mut blob_changed = false;
                if watches_page {
                    let page = shell.visible_blob_page();
                    if page != visible.as_deref() {
                        visible = page.map(str::to_owned);
                        blob_changed = true;
                    }
                    let next = shell.workspace_blob_access();
                    blob_changed |= next != std::mem::replace(&mut access, next);
                }
                if blob_changed {
                    blob_wake.wake();
                }
                if seen.replace(generation) != generation && shell.workspace_peer_may_push() {
                    wake.wake();
                }
            })
        });
        self.connection = Some(ConnectedWorkspace {
            workspace_id,
            account,
            host: host.clone(),
            now_ms: Box::new(sync_time.clone()),
            work,
            deferred: None,
            wake: wake.clone(),
            blob_wake: blobs.is_some().then(|| blob_wake.clone()),
            pages,
            _edits: edits,
            preview_read_in_flight: false,
            preview_wake_at: None,
            _timer: cx.spawn(async move |view, cx| {
                let mut woken = false;
                let mut last_tick = start;
                let mut last_failed_state: Option<(u64, ui::EntityId, u64, u64)> = None;
                loop {
                    if woken {
                        clock.timer(WAKE_SPACING).await;
                    }
                    let until_tick = SqliteSyncHost::INTERVAL
                        .saturating_sub(clock.now().saturating_duration_since(last_tick));
                    let (docs, woke) =
                        wait_for_sync(&mut waiter, &mut blob_waiter, clock.timer(until_tick)).await;
                    woken = woke;
                    let mut ticked = None;
                    let mut result = None;
                    let mut active = false;
                    if docs {
                        last_tick = clock.now();
                        let time = sync_time();
                        let Ok(Some(prepared)) = view.update(cx, |shell, _| {
                            let connection = current_connection(shell, &identity)?;
                            let shared = Arc::clone(shell.workspace_bridge.as_ref()?);
                            if connection.has_pending_work() {
                                return Some(Ok(None));
                            }
                            let work = connection.work.clone();
                            let merged = {
                                let Ok(mut bridge) = try_workspace_bridge(&shared) else {
                                    return Some(Ok(None));
                                };
                                let merged =
                                    shell.sync_connected_workspace_bridge(&mut bridge, time);
                                shell.follow_shown_page(&mut bridge, time);
                                merged
                            };
                            Some(merged.map(|merged| Some((merged, shared, work))))
                        }) else {
                            break;
                        };
                        match prepared {
                            Ok(Some((merged, bridge, work))) => {
                                active |= merged > 0;
                                let tick_result = host
                                    .run_tick(
                                        Arc::clone(&bridge),
                                        move |bridge, runtime, store, transport, url| {
                                            runtime.block_on(
                                                bridge.on_sync_tick(store, transport, url, time),
                                            )
                                        },
                                    )
                                    .await;
                                active |= match &tick_result {
                                    Ok(events) => !events.is_empty(),
                                    Err(_) => true,
                                };
                                result = Some(tick_result);
                                ticked = Some((bridge, work));
                            }
                            Ok(None) => continue,
                            Err(error) => {
                                active = true;
                                result = Some(Err(error));
                            }
                        }
                        last_tick = clock.now();
                    }
                    let mut prewarm_done = if blobs.is_some() {
                        let plan = view
                            .update(cx, |shell, _| {
                                current_connection(shell, &identity)?;
                                let doc_id = shell.visible_blob_page()?.to_owned();
                                let shared = shell.workspace_bridge.as_ref()?;
                                let mut bridge = try_workspace_bridge(shared).ok()?;
                                let plan = blobs
                                    .as_mut()?
                                    .prepare_visible_prewarm(&mut bridge, &doc_id)?;
                                Some((doc_id, plan))
                            })
                            .ok()
                            .flatten();
                        plan.map(|(doc_id, plan)| {
                            let outcome = plan.execute(&BlobPrewarmBudget::default());
                            (doc_id, plan, outcome)
                        })
                    } else {
                        None
                    };
                    let projected = view.update(cx, |shell, cx| {
                        let work = current_connection(shell, &identity)?.work.clone();
                        let shared = shell.workspace_bridge.as_ref()?;
                        let Ok(mut bridge) = try_workspace_bridge(shared) else {
                            return Some((None, true));
                        };
                        let time = sync_time();
                        let mut changed = false;
                        if ticked.as_ref().is_some_and(|(t, _)| Arc::ptr_eq(t, shared)) {
                            changed = bridge.sync_into_state(&mut shell.state, time);
                            seen.set(shell.state.active_workspace().crdt_generation());
                        }
                        let mut fetched = Vec::new();
                        let mut blobs_evicted = false;
                        let mut needs_flush = false;
                        let mut blob_active = false;
                        if let Some(blobs) = &mut blobs {
                            let access = shell.workspace_blob_access();
                            let page = shell.visible_blob_page().map(str::to_owned);
                            if let Some((doc_id, plan, outcome)) = prewarm_done.take() {
                                fetched.extend(blobs.commit_visible_prewarm(
                                    &mut bridge,
                                    shell.state.active_workspace_mut(),
                                    &doc_id,
                                    plan,
                                    outcome,
                                ));
                            }
                            if access != BlobSyncAccess::Paused
                                && !bridge.session().has_pending_blob_writes()
                            {
                                fetched.extend(blobs.project(
                                    &mut bridge,
                                    shell.state.active_workspace_mut(),
                                    page.as_deref(),
                                ));
                                blobs_evicted |= blobs.take_evicted();
                            } else if page.is_none() {
                                blobs.project(
                                    &mut bridge,
                                    shell.state.active_workspace_mut(),
                                    None,
                                );
                                blobs_evicted |= blobs.take_evicted();
                            }
                            if result.as_ref().is_none_or(Result::is_ok)
                                || access == BlobSyncAccess::Paused
                            {
                                match blobs.poll(&mut bridge, access, page.as_deref(), time) {
                                    Ok(true) if bridge.session().has_pending_blob_writes() => {
                                        needs_flush = true;
                                        blob_active = true;
                                    }
                                    Ok(true) if access != BlobSyncAccess::Paused => {
                                        fetched.extend(blobs.project(
                                            &mut bridge,
                                            shell.state.active_workspace_mut(),
                                            page.as_deref(),
                                        ));
                                        blobs_evicted |= blobs.take_evicted();
                                        blob_active = true;
                                    }
                                    Ok(true) => {
                                        blob_active = true;
                                    }
                                    Ok(false) => {}
                                    Err(error) => {
                                        result = Some(Err(error));
                                        blob_active = true;
                                    }
                                }
                            }
                        }
                        let save = needs_flush.then(|| (Arc::clone(shared), work));
                        // The cards of the pages that a committed flush wrote check their clocks.
                        let written = bridge.take_written_docs();
                        let wrote_docs = !written.is_empty();
                        let missing: Vec<String> = (shell.state.active_workspace())
                            .needed_pages()
                            .iter()
                            .filter(|id| bridge.session().is_remote_doc_missing(id))
                            .cloned()
                            .collect();
                        let blob_rev = bridge.session().fetched_blob_revision();
                        let fetched_any = !fetched.is_empty();
                        let editor_target = shell.page_editor().filter(|editor| {
                            editor.read(cx).active_page_id() == shell.state.page_doc_id()
                        });
                        let failed_key = editor_target.as_ref().map(|editor| {
                            let pv = editor.read(cx);
                            (
                                blob_rev,
                                editor.entity_id(),
                                pv.page_generation(),
                                pv.doc_rev(),
                            )
                        });
                        let failed_snapshot =
                            should_reconcile_failed_blobs(failed_key, &mut last_failed_state)
                                .then(|| bridge.session().failed_blobs().clone());
                        drop(bridge);
                        if (fetched_any || blobs_evicted || failed_snapshot.is_some())
                            && let Some(editor) = editor_target
                        {
                            let ws_ref = shell.state.active_workspace();
                            let doc_id_opt = shell.state.page_doc_id().map(str::to_owned);
                            editor.update(cx, |editor, cx| {
                                if blobs_evicted && let Some(doc_id) = doc_id_opt.as_deref() {
                                    editor.edit_document(cx, |doc| {
                                        MobileWorkspaceBridge::sync_doc_local_blobs(
                                            doc, doc_id, ws_ref,
                                        );
                                    });
                                } else if !fetched.is_empty() {
                                    editor
                                        .edit_document(cx, |doc| doc.blobs.extend_synced(fetched));
                                }
                                if let Some(failed) = failed_snapshot.as_ref() {
                                    editor.reconcile_host_failed_image_blobs(failed, cx);
                                }
                            });
                        }
                        changed |= shell.retry_page_loads(&written, &missing);
                        changed |= shell.run_page_commands(cx);
                        if wrote_docs {
                            shell.recheck_preview_cards(written, cx);
                        }
                        let resumed = shell.maybe_resume_waiting_sign_out(cx);
                        if changed || resumed {
                            cx.notify();
                        }
                        Some((
                            save,
                            changed || resumed || fetched_any || wrote_docs || blob_active,
                        ))
                    });
                    let Ok(Some((save, projected_active))) = projected else {
                        break;
                    };
                    active |= projected_active;
                    if let Some((bridge, work)) = save {
                        let saved = host
                            .run_local(bridge, move |bridge, runtime, store| {
                                let _work = work;
                                runtime
                                    .block_on(store.flush_cloud_blob_results(bridge.session_mut()))
                            })
                            .await;
                        match saved {
                            Ok(()) => blob_wake.wake(),
                            Err(error) => result = Some(Err(error)),
                        }
                    }
                    drop(ticked);
                    if let Some(result) = result {
                        completed(result);
                    }
                    woken = woke && active;
                }
            }),
        });
        Ok(())
    }

    fn workspace_blob_access(&self) -> BlobSyncAccess {
        let Some(account) = self.connection.as_ref().and_then(|c| c.account.as_ref()) else {
            return BlobSyncAccess::Paused;
        };
        if self.state.cloud.effective_access(account) != AccountAccess::Active
            || self
                .state
                .cloud
                .is_workspace_sealed(account, self.state.active_workspace_id())
        {
            BlobSyncAccess::Paused
        } else if self.state.active_workspace_read_only() {
            BlobSyncAccess::ReadOnly
        } else {
            BlobSyncAccess::ReadWrite
        }
    }

    pub(crate) fn visible_blob_page(&self) -> Option<&str> {
        if self.public_view.is_some() {
            return None;
        }
        self.state.page_doc_id()
    }

    /// Whether a local edit has a ready peer to go to now. An offline peer gets the edit at the
    /// timed tick, so offline typing does not write SQLite at each frame. While a tick holds the
    /// bridge the edit wakes the tick after it.
    fn workspace_peer_may_push(&self) -> bool {
        let Some(shared) = &self.workspace_bridge else {
            return false;
        };
        try_workspace_bridge(shared).map_or(true, |bridge| {
            bridge
                .session()
                .document_peer()
                .is_some_and(|peer| peer.state() == PeerSyncState::Ready)
        })
    }

    /// Start the next sync tick of the connected workspace at once, for example when the host
    /// transport received a frame.
    pub fn wake_workspace_sync(&self) {
        if let Some(connection) = &self.connection {
            connection.wake.wake();
        }
    }

    /// Commit the shell's edits of the connected workspace to SQLite now. Returns the number of
    /// written rows. The call waits for a running sync tick.
    pub fn flush_connected_workspace(&mut self, now_ms: i64) -> ClientResult<usize> {
        let Some(shared) = self.workspace_bridge.clone() else {
            return Err(ClientError::Store("no workspace is connected".into()));
        };
        if self.connection.is_none() {
            return Err(ClientError::Store("no workspace is connected".into()));
        }
        let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
        self.sync_connected_workspace_bridge(&mut bridge, now_ms)?;
        let Some(connection) = &self.connection else {
            return Err(ClientError::Store("no workspace is connected".into()));
        };
        connection.commit(&mut bridge, now_ms)
    }

    /// Write the media that the shell imported into the connected workspace to SQLite now,
    /// instead of at the next tick. A failed write stays queued for the tick.
    pub(crate) fn store_imported_media(&self, cx: &mut Context<Self>) {
        let (Some(connection), Some(shared)) = (&self.connection, &self.workspace_bridge) else {
            return;
        };
        let Some(ws) = connection.workspace(&self.state) else {
            return;
        };
        // A tick or a media write already owns the bridge. The next tick queues these bytes
        // from the workspace if the current operation does not write them.
        if connection.has_pending_work() {
            return;
        }
        let Ok(mut bridge) = try_workspace_bridge(shared) else {
            return;
        };
        bridge.queue_local_blobs(ws);
        let work = connection.work.clone();
        let wake = connection
            .account
            .is_some()
            .then(|| connection.wake.clone());
        let (host, bridge) = (connection.host.clone(), Arc::clone(shared));
        cx.spawn(async move |_, _| {
            let result = host
                .run_local(bridge, move |bridge, runtime, store| {
                    let _work = work;
                    runtime.block_on(bridge.store_pending_blobs(store))
                })
                .await;
            if result.is_ok()
                && let Some(wake) = wake
            {
                wake.wake();
            }
        })
        .detach();
    }

    pub fn disconnect_workspace(&mut self, now_ms: i64) -> ClientResult<()> {
        self.prepare_workspace_detach(now_ms)?;
        self.prune_removed_pending_created_docs();
        self.clear_history_revert();
        self.set_editor_awareness_workspace(None);
        self.page_editor.blob_bridge = None;
        self.connection = None;
        self.workspace_bridge = None;
        self.state.home.write_binding = None;
        Ok(())
    }

    pub(crate) fn detach_inactive_workspace(&mut self, now_ms: f64) -> bool {
        let Some(old) = self
            .connection
            .as_ref()
            .filter(|c| !c.is_workspace(self.state.active_workspace()))
        else {
            return true;
        };
        let index = self
            .state
            .workspace_store
            .iter()
            .position(|ws| old.is_workspace(ws));
        let wanted = WorkspaceKey::of(self.state.active_workspace());
        if self.disconnect_workspace(now_ms as i64).is_ok() {
            return true;
        }
        if let Some(index) = index {
            self.state.select_workspace(index, now_ms);
        }
        // The host switches once the sync work ends.
        if let Some(connection) = self.connection.as_mut() {
            connection.deferred = Some(wanted);
        }
        false
    }

    /// The workspace that a selection asked for while sync work kept the shown one attached.
    pub(crate) fn take_deferred_switch(&mut self) -> Option<WorkspaceKey> {
        self.connection.as_mut()?.deferred.take()
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::WAKE_SPACING;
    use crate::{
        Locale, MobileShellView, MobileWorkspaceBridge, seed_showcase_state, show_session_workspace,
    };
    use affine_client::{
        HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore,
        remote::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteResult},
    };
    use affine_store::{DocAddress, DocRoute, PeerSyncEvent, PeerSyncState, WorkspaceResource};
    use blocksuite_playground_doc::{
        client_id_from_seed, read::BlockContent, session::PageDocSession,
    };
    use std::{
        cell::Cell,
        rc::Rc,
        sync::{Arc, Mutex},
        time::Duration,
    };
    use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
    use ui_tokens::ThemeMode;

    const SERVER: &str = "affine-cloud";
    const WS_URL: &str = "https://app.affine.pro";
    const WS_ID: &str = "ws-wake-spacing";

    #[derive(Clone, Default)]
    struct FakeDocumentPeer {
        events: Arc<Mutex<Vec<PeerSyncEvent>>>,
    }

    impl FakeDocumentPeer {
        fn push_event(&self, event: PeerSyncEvent) {
            self.events.lock().unwrap().push(event);
        }
    }

    impl DocumentPeer for FakeDocumentPeer {
        fn state(&self) -> PeerSyncState {
            PeerSyncState::Ready
        }
        fn pending_pushes(&self) -> usize {
            0
        }
        fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn push(&mut self, _: PushUpdate, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn delete(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn discard(&mut self, _: &DocAddress) {}
        fn request_inventory(&mut self, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn request_awareness(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn publish_awareness(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
            std::mem::take(&mut *self.events.lock().unwrap())
        }
        fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            None
        }
    }

    #[test]
    fn idle_wakes_leave_the_first_remote_edit_immediate_and_later_edits_coalesce() {
        let dir = std::env::temp_dir().join(format!("affine-mobile-wake-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (store, mut session) = rt.block_on(async {
            let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                .await
                .unwrap();
            let session = store
                .load_workspace_session("u-wake", 9921, HostKind::Native, SERVER, WS_URL, 2_000)
                .await
                .unwrap();
            (Arc::new(store), session)
        });
        let peer = FakeDocumentPeer::default();
        session.bind_document_peer(Box::new(peer.clone())).unwrap();
        let mut bridge = MobileWorkspaceBridge::new(session);
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-12");
        show_session_workspace(&mut state, bridge.session());
        let doc = bridge
            .create_and_open_document_in_folder(&mut state, "Wake", None, None, 2_000)
            .unwrap()
            .id
            .as_str()
            .to_owned();
        let base_update = state
            .active_workspace()
            .doc_crdt_updates()
            .get(doc.as_str())
            .cloned()
            .unwrap();
        let mut seed_doc = PageDocSession::new(&doc, client_id_from_seed(101)).unwrap();
        seed_doc.apply_remote_update_v1(&base_update).unwrap();
        let block_id = seed_doc
            .read_page_snapshot()
            .unwrap()
            .root
            .as_ref()
            .unwrap()
            .walk()
            .find(|node| matches!(node.content, BlockContent::Paragraph { .. }))
            .unwrap()
            .id
            .clone();
        rt.block_on(bridge.commit_to_store(&store, 2_000)).unwrap();
        bridge.take_written_docs();

        let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
            HostKind::Native,
            "inst-wake-spacing",
        )));
        let host =
            SqliteSyncHost::new(store.clone(), transport, WS_URL.into(), rt.handle().clone());
        let address = DocAddress {
            scope: bridge.session().account_scope().unwrap().clone(),
            route: DocRoute::Workspace {
                id: WS_ID.into(),
                resource: WorkspaceResource::Page(doc.clone()),
            },
        };

        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let ticks = Rc::new(Cell::new(0usize));
        let ticks_cb = ticks.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let window = app.update(|cx| {
            crate::register_mobile_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut shell = MobileShellView::new(state, cx);
                    shell
                        .connect_workspace(
                            bridge,
                            host,
                            2_000,
                            move |result| {
                                result.unwrap();
                                ticks_cb.set(ticks_cb.get() + 1);
                            },
                            cx,
                        )
                        .unwrap();
                    shell
                })
            })
            .unwrap()
        });
        // The page that shows at the mount starts a tick of its own.
        while ticks.get() == 0 {
            platform.run_until_parked();
            std::thread::yield_now();
        }
        assert_eq!(ticks.replace(0), 1);
        let redraws = Rc::new(Cell::new(0usize));
        let _observer = app.update(|cx| {
            let count = redraws.clone();
            window
                .update(cx, |_, _, cx| {
                    cx.observe(&cx.entity(), move |_, _, _| count.set(count.get() + 1))
                })
                .unwrap()
        });

        let first_edit = Duration::from_micros(600);
        let half_frame = WAKE_SPACING / 2;
        let to_maintenance = SqliteSyncHost::INTERVAL - WAKE_SPACING * 2;
        // Time after the preceding step, edit, wakes, total ticks, notifications, text prefix.
        let steps = [
            (Duration::ZERO, "", 1usize, 1usize, 0usize, ""),
            (first_edit, "A", 1, 2, 1, "A"),
            (half_frame, "B", 2, 2, 1, "A"),
            (Duration::ZERO, "C", 1, 2, 1, "A"),
            (half_frame, "", 0, 3, 2, "BCA"),
            (WAKE_SPACING * 2, "", 0, 3, 2, "BCA"),
            (to_maintenance, "", 0, 4, 2, "BCA"),
        ];
        for (step, (advance, edit, wakes, expected_ticks, expected_redraws, prefix)) in
            steps.into_iter().enumerate()
        {
            platform.advance_clock(advance);
            if !edit.is_empty() {
                let current_update = app.update(|cx| {
                    window
                        .update(cx, |shell, _, _| {
                            shell
                                .state
                                .active_workspace()
                                .doc_crdt_updates()
                                .get(doc.as_str())
                                .cloned()
                                .unwrap()
                        })
                        .unwrap()
                });
                let mut remote =
                    PageDocSession::new(&doc, client_id_from_seed(9_001 + step as u64)).unwrap();
                remote.apply_remote_update_v1(&current_update).unwrap();
                let before = remote.encode_state_vector_v1().unwrap();
                remote
                    .insert_text(&block_id, "prop:text", 0, edit, 1)
                    .unwrap();
                let delta = remote.encode_diff_v1(&before).unwrap();
                peer.push_event(PeerSyncEvent::Updated {
                    address: address.clone(),
                    updates_v1: vec![delta],
                    timestamp_ms: 2_000,
                });
            }
            if wakes > 0 {
                app.update(|cx| {
                    window
                        .update(cx, |shell, _, _| {
                            for _ in 0..wakes {
                                shell.wake_workspace_sync();
                            }
                        })
                        .unwrap()
                });
            }
            for _ in 0..5_000 {
                platform.run_until_parked();
                if ticks.get() >= expected_ticks {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            for _ in 0..32 {
                platform.run_until_parked();
                std::thread::yield_now();
            }
            assert_eq!(ticks.get(), expected_ticks, "step {step} edit {edit:?}");
            assert_eq!(redraws.get(), expected_redraws, "step {step} edit {edit:?}");
            let update = app.update(|cx| {
                window
                    .update(cx, |shell, _, _| {
                        shell
                            .state
                            .active_workspace()
                            .doc_crdt_updates()
                            .get(doc.as_str())
                            .cloned()
                            .unwrap()
                    })
                    .unwrap()
            });
            let mut reader = PageDocSession::new(&doc, client_id_from_seed(999)).unwrap();
            reader.apply_remote_update_v1(&update).unwrap();
            let text = reader.read_editable_text(&block_id).unwrap().0.plain;
            assert!(
                text.starts_with(prefix),
                "step {step}: expected {prefix:?}, got {text:?}"
            );
        }

        drop((_observer, window, app));
        rt.block_on(store.close());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_from_workspace_writes_journal_date_and_retries_after_error() {
        use blocksuite_playground_doc::schema::BlockSpec;
        let dir = std::env::temp_dir().join(format!("affine-mobile-jretry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (store, session) = rt.block_on(async {
            let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                .await
                .unwrap();
            let session = store
                .load_workspace_session("u-jretry", 9922, HostKind::Native, SERVER, WS_URL, 2_000)
                .await
                .unwrap();
            (Arc::new(store), session)
        });
        let mut bridge = MobileWorkspaceBridge::new(session);
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-15");
        show_session_workspace(&mut state, bridge.session());
        let doc_id = "shell-journal-retry-1";
        let mut page = PageDocSession::new(doc_id, client_id_from_seed(77)).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "2026-12-15".into(),
            },
            None,
            None,
            2_000,
        )
        .unwrap();
        let update = page.encode_update_v1().unwrap();
        let ws = state.active_workspace_mut();
        ws.docs_mut().push(crate::state::MobileDocRecord {
            id: doc_id.into(),
            title: "2026-12-15".into(),
            body_preview: String::new(),
            tags: vec!["daily".into()],
            updated_date_ms: Some(2_500),
            updated_at_ms: 2_500,
            is_favorite: false,
            trashed: false,
            journal_date: Some("2026-12-15".into()),
            primary_mode: crate::state::DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        });
        ws.set_doc_crdt_update(doc_id, update);

        // Inject a failure on the first journal_date write after register_shell_page succeeds.
        bridge.fail_next_journal_date_write = true;
        assert!(
            bridge
                .sync_from_workspace(state.active_workspace(), 2_500)
                .is_err()
        );
        // Retry must still write journal_date even though meta.pages already has the doc.
        bridge
            .sync_from_workspace(state.active_workspace(), 2_501)
            .expect("retry sync_from_workspace");
        let journal = bridge
            .session()
            .directory()
            .lock_directory()
            .db()
            .db_table(affine_store::workspace_db::WorkspaceDbTableName::DocProperties)
            .and_then(|t| {
                t.get_row::<affine_store::workspace_db::DocPropertiesRow>(doc_id)
                    .ok()
                    .flatten()
            })
            .and_then(|row| row.journal);
        assert_eq!(journal.as_deref(), Some("2026-12-15"));

        rt.block_on(store.close());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn created_linked_doc_and_journal_persist_across_cold_restart_without_opening() {
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
        use playground::directory::{EditorDocMode, JournalDay, WorkspaceDocDirectory};

        let dir =
            std::env::temp_dir().join(format!("affine-mobile-create-cold-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();

        let linked_id: String;
        let journal_id: String;
        {
            let (store, mut session) = rt.block_on(async {
                let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                    .await
                    .unwrap();
                let session = store
                    .load_workspace_session("u-cold", 9923, HostKind::Native, SERVER, WS_URL, 3_000)
                    .await
                    .unwrap();
                (Arc::new(store), session)
            });
            session
                .bind_document_peer(Box::new(FakeDocumentPeer::default()))
                .unwrap();
            let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
                HostKind::Native,
                "inst-create-cold",
            )));
            let host =
                SqliteSyncHost::new(store.clone(), transport, WS_URL.into(), rt.handle().clone());
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let app = Application::with_platform(platform).run_embedded(|_| {});
            let window = app.update(|cx| {
                crate::register_mobile_fonts(cx).unwrap();
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut shell = MobileShellView::new(
                            seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-15"),
                            cx,
                        );
                        show_session_workspace(&mut shell.state, &session);
                        shell
                            .connect_workspace(
                                MobileWorkspaceBridge::new(session),
                                host,
                                3_000,
                                |_| {},
                                cx,
                            )
                            .unwrap();
                        shell
                    })
                })
                .unwrap()
            });

            let ids = app.update(|cx| {
                window
                    .update(cx, |shell, _, _| {
                        let mut dir_adapter = shell.editor_dir_adapter();
                        let linked = dir_adapter
                            .create_linked_doc("Unopened Edgeless", EditorDocMode::Edgeless, None)
                            .unwrap();
                        let mut page =
                            PageDocSession::new(linked.id.as_str(), client_id_from_seed(55))
                                .unwrap();
                        page.add_block(
                            "root",
                            BlockSpec::Page {
                                title: "Unopened Edgeless".into(),
                            },
                            None,
                            None,
                            3_100,
                        )
                        .unwrap();
                        page.add_block(
                            "note-1",
                            BlockSpec::Note { xywh: None },
                            Some("root"),
                            None,
                            3_100,
                        )
                        .unwrap();
                        page.add_block(
                            "p-1",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Persisted without opening".into(),
                            },
                            Some("note-1"),
                            None,
                            3_100,
                        )
                        .unwrap();
                        dir_adapter
                            .seed_created_doc(&linked.id, page.encode_update_v1().unwrap())
                            .unwrap();
                        let journal = dir_adapter
                            .ensure_journal_doc("2026-12-15", JournalDay::Today)
                            .unwrap();
                        let key = crate::host_sync_bridge::WorkspaceKey::of(
                            shell.state.active_workspace(),
                        );
                        crate::views::page_directory::sync_directory_snapshot(
                            &shell.state,
                            &shell.page_editor.dir,
                            None,
                        );
                        let created = shell.drain_editor_events_for_test(3_100.0);
                        assert_eq!(created.len(), 2);
                        let expected_ts = shell.doc_edit_time_ms(3_100.0);
                        assert!(expected_ts >= 3_000);
                        shell.record_created_editor_docs(created, 3_100.0);
                        assert!(!shell.pending_created_docs.contains_key(&key));

                        // Busy lock during persist_created_editor_docs: queue stays scoped and
                        // flushes via flush_connected_workspace without a second render() frame.
                        let unseeded_busy = dir_adapter
                            .create_linked_doc("Busy Unseeded", EditorDocMode::Page, None)
                            .unwrap();
                        let busy_created = shell.drain_editor_events_for_test(3_150.0);
                        assert_eq!(busy_created.len(), 1);
                        shell.enqueue_scoped_created_docs(busy_created);
                        {
                            let held = Arc::clone(shell.workspace_bridge.as_ref().unwrap());
                            let _hold = held.lock().unwrap();
                            shell.persist_created_editor_docs(3_150.0);
                        }
                        assert!(shell.pending_created_docs.contains_key(&key));

                        // Read-only workspace must ignore CreateDoc.
                        shell.state.active_workspace_mut().catalog_read_only = true;
                        let blocked = dir_adapter
                            .create_linked_doc("Blocked", EditorDocMode::Page, None)
                            .unwrap();
                        assert!(shell.drain_editor_events_for_test(3_200.0).is_empty());
                        assert!(shell.state.doc_by_id(blocked.id.as_str()).is_none());
                        shell.state.active_workspace_mut().catalog_read_only = false;

                        shell.flush_connected_workspace(3_250).unwrap();
                        assert!(!shell.pending_created_docs.contains_key(&key));
                        shell.disconnect_workspace(3_300).unwrap();
                        assert!(shell.pending_created_docs.is_empty());
                        (
                            linked.id.to_string(),
                            journal.id.to_string(),
                            unseeded_busy.id.to_string(),
                            expected_ts,
                        )
                    })
                    .unwrap()
            });
            linked_id = ids.0;
            journal_id = ids.1;
            let unseeded_busy_id = ids.2;
            let expected_ts = ids.3;
            drop((window, app));
            rt.block_on(store.close());

            // Cold restart: reopen SQLite store and load fresh WorkspaceSession.
            let (store2, session2) = rt.block_on(async {
                let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                    .await
                    .unwrap();
                let session = store
                    .load_workspace_session("u-cold", 9924, HostKind::Native, SERVER, WS_URL, 4_000)
                    .await
                    .unwrap();
                (Arc::new(store), session)
            });
            let mut bridge2 = MobileWorkspaceBridge::new(session2);
            let mut state2 = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-15");
            show_session_workspace(&mut state2, bridge2.session());
            bridge2.sync_into_state(&mut state2, 4_000);

            let linked_doc = state2.doc_by_id(&linked_id).expect("linked doc persisted");
            assert_eq!(linked_doc.title, "Unopened Edgeless");
            assert_eq!(linked_doc.primary_mode, crate::state::DocMode::Edgeless);
            assert_eq!(linked_doc.updated_date_ms, Some(expected_ts));
            rt.block_on(store2.open_or_hydrate_document(bridge2.session_mut(), &linked_id, 4_000))
                .unwrap();
            let hydrated = bridge2.session_mut().open_document(&linked_id).unwrap();
            let body = hydrated
                .read_page_snapshot()
                .unwrap()
                .root
                .unwrap()
                .walk()
                .find_map(|n| match &n.content {
                    BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                    _ => None,
                });
            assert_eq!(body.as_deref(), Some("Persisted without opening"));

            let journal_doc = state2
                .doc_by_id(&journal_id)
                .expect("journal doc persisted");
            assert_eq!(journal_doc.journal_date.as_deref(), Some("2026-12-15"));
            assert_eq!(journal_doc.primary_mode, crate::state::DocMode::Page);
            assert_eq!(journal_doc.updated_date_ms, Some(expected_ts));

            let busy_doc = state2
                .doc_by_id(&unseeded_busy_id)
                .expect("busy-lock unseeded doc persisted via flush");
            assert_eq!(busy_doc.title, "Busy Unseeded");
            assert_eq!(busy_doc.updated_date_ms, Some(3_250));

            rt.block_on(store2.close());
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
    }

    #[test]
    fn sync_from_workspace_does_not_resurrect_remotely_cleared_journal_date_on_local_edit() {
        use blocksuite_playground_doc::schema::BlockSpec;
        let dir = std::env::temp_dir().join(format!("affine-mobile-jnores-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (store, session) = rt.block_on(async {
            let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                .await
                .unwrap();
            let session = store
                .load_workspace_session("u-jnores", 9925, HostKind::Native, SERVER, WS_URL, 2_000)
                .await
                .unwrap();
            (Arc::new(store), session)
        });
        let mut bridge = MobileWorkspaceBridge::new(session);
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-15");
        show_session_workspace(&mut state, bridge.session());
        let doc_id = bridge
            .create_and_open_document(&mut state, "Journal", None, 2_100)
            .unwrap()
            .0
            .id
            .to_string();
        bridge
            .session_mut()
            .set_doc_journal_date(&doc_id, "2026-12-15", 2_100)
            .unwrap();
        bridge.sync_into_state(&mut state, 2_100);
        assert_eq!(
            state.doc_by_id(&doc_id).unwrap().journal_date.as_deref(),
            Some("2026-12-15")
        );

        // Remote clears journal_date in session while shell still holds old journal_date
        // and user makes a local body edit before projection runs.
        bridge
            .session_mut()
            .set_doc_journal_date(&doc_id, None::<&str>, 2_200)
            .unwrap();
        let mut page = PageDocSession::new(&doc_id, client_id_from_seed(88)).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Journal".into(),
            },
            None,
            None,
            2_250,
        )
        .unwrap();
        state
            .active_workspace_mut()
            .set_doc_crdt_update(&doc_id, page.encode_update_v1().unwrap());
        bridge
            .sync_from_workspace(state.active_workspace(), 2_300)
            .unwrap();

        let journal = bridge
            .session()
            .directory()
            .lock_directory()
            .db()
            .db_table(affine_store::workspace_db::WorkspaceDbTableName::DocProperties)
            .and_then(|t| {
                t.get_row::<affine_store::workspace_db::DocPropertiesRow>(&doc_id)
                    .ok()
                    .flatten()
            })
            .and_then(|row| row.journal);
        assert_eq!(journal, None);

        rt.block_on(store.close());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_from_workspace_retries_unseeded_journal_date_across_projection_after_error() {
        let dir =
            std::env::temp_dir().join(format!("affine-mobile-junseed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (store, session) = rt.block_on(async {
            let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                .await
                .unwrap();
            let session = store
                .load_workspace_session("u-junseed", 9926, HostKind::Native, SERVER, WS_URL, 2_000)
                .await
                .unwrap();
            (Arc::new(store), session)
        });
        let mut bridge = MobileWorkspaceBridge::new(session);
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-15");
        show_session_workspace(&mut state, bridge.session());
        let doc_id = "unseeded-journal-retry".to_string();
        state
            .active_workspace_mut()
            .docs_mut()
            .push(crate::state::MobileDocRecord {
                id: doc_id.clone(),
                title: "2026-12-15".into(),
                body_preview: String::new(),
                tags: vec!["daily".into()],
                updated_date_ms: Some(2_500),
                updated_at_ms: 2_500,
                is_favorite: false,
                trashed: false,
                journal_date: Some("2026-12-15".into()),
                primary_mode: crate::state::DocMode::Page,
                clock: 1,
                outgoing_edges: Vec::new(),
                blocks: Vec::new(),
            });

        // Register unseeded journal with injected journal_date failure.
        bridge.fail_next_journal_date_write = true;
        assert!(
            bridge
                .register_created_docs(
                    state.active_workspace(),
                    &[(doc_id.clone(), Some("2026-12-15".into()))],
                    2_500,
                )
                .is_err()
        );
        // Projection runs while journal_date write is still failing, so db$docProperties lacks
        // the date and projection clears shell's journal_date.
        bridge.fail_next_journal_date_write = true;
        bridge.sync_into_state(&mut state, 2_550);
        assert_eq!(state.doc_by_id(&doc_id).unwrap().journal_date, None);

        // Next sync_from_workspace must still retry and persist the original journal_date.
        bridge
            .sync_from_workspace(state.active_workspace(), 2_600)
            .expect("retry pending journal_date across projection");
        let journal = bridge
            .session()
            .directory()
            .lock_directory()
            .db()
            .db_table(affine_store::workspace_db::WorkspaceDbTableName::DocProperties)
            .and_then(|t| {
                t.get_row::<affine_store::workspace_db::DocPropertiesRow>(&doc_id)
                    .ok()
                    .flatten()
            })
            .and_then(|row| row.journal);
        assert_eq!(journal.as_deref(), Some("2026-12-15"));

        rt.block_on(store.close());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pre_render_created_doc_and_journal_persist_via_flush_without_render() {
        use playground::directory::{EditorDocMode, JournalDay, WorkspaceDocDirectory};

        let dir =
            std::env::temp_dir().join(format!("affine-mobile-prerender-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();

        let (linked_id, journal_id): (String, String);
        {
            let (store, mut session) = rt.block_on(async {
                let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                    .await
                    .unwrap();
                let session = store
                    .load_workspace_session("u-pre", 9927, HostKind::Native, SERVER, WS_URL, 3_000)
                    .await
                    .unwrap();
                (Arc::new(store), session)
            });
            session
                .bind_document_peer(Box::new(FakeDocumentPeer::default()))
                .unwrap();
            let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
                HostKind::Native,
                "inst-pre-render",
            )));
            let host =
                SqliteSyncHost::new(store.clone(), transport, WS_URL.into(), rt.handle().clone());
            let app = Application::with_platform(HeadlessPlatform::new(390, 844, 1.0))
                .run_embedded(|_| {});
            let window = app.update(|cx| {
                crate::register_mobile_fonts(cx).unwrap();
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut shell = MobileShellView::new(
                            seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-15"),
                            cx,
                        );
                        show_session_workspace(&mut shell.state, &session);
                        shell
                            .connect_workspace(
                                MobileWorkspaceBridge::new(session),
                                host,
                                3_000,
                                |_| {},
                                cx,
                            )
                            .unwrap();
                        shell
                    })
                })
                .unwrap()
            });

            let ids = app.update(|cx| {
                window
                    .update(cx, |shell, _, _| {
                        crate::views::page_directory::sync_directory_snapshot(
                            &shell.state,
                            &shell.page_editor.dir,
                            None,
                        );
                        let mut dir_adapter = shell.editor_dir_adapter();
                        let linked = dir_adapter
                            .create_linked_doc("PreRender Linked", EditorDocMode::Page, None)
                            .unwrap();
                        let journal = dir_adapter
                            .ensure_journal_doc("2026-12-15", JournalDay::Today)
                            .unwrap();
                        // Do NOT run render() or manual drain; flush directly.
                        shell.flush_connected_workspace(3_150).unwrap();
                        (linked.id.to_string(), journal.id.to_string())
                    })
                    .unwrap()
            });
            linked_id = ids.0;
            journal_id = ids.1;
            drop((window, app));
            rt.block_on(store.close());
        }

        let (store2, session2) = rt.block_on(async {
            let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                .await
                .unwrap();
            let session = store
                .load_workspace_session("u-pre", 9928, HostKind::Native, SERVER, WS_URL, 4_000)
                .await
                .unwrap();
            (Arc::new(store), session)
        });
        let mut bridge2 = MobileWorkspaceBridge::new(session2);
        let mut state2 = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-15");
        show_session_workspace(&mut state2, bridge2.session());
        bridge2.sync_into_state(&mut state2, 4_000);
        assert_eq!(
            state2.doc_by_id(&linked_id).expect("linked").title,
            "PreRender Linked"
        );
        assert_eq!(
            state2
                .doc_by_id(&journal_id)
                .expect("journal")
                .journal_date
                .as_deref(),
            Some("2026-12-15")
        );
        rt.block_on(store2.close());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pre_render_created_doc_in_a_switched_to_b_persists_to_a_without_leaking_to_b() {
        use playground::directory::{EditorDocMode, WorkspaceDocDirectory};

        let dir =
            std::env::temp_dir().join(format!("affine-mobile-switch-leak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();

        let created_id: String;
        {
            let (store, mut session) = rt.block_on(async {
                let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                    .await
                    .unwrap();
                let session = store
                    .load_workspace_session(
                        "u-switch",
                        9929,
                        HostKind::Native,
                        SERVER,
                        WS_URL,
                        3_000,
                    )
                    .await
                    .unwrap();
                (Arc::new(store), session)
            });
            session
                .bind_document_peer(Box::new(FakeDocumentPeer::default()))
                .unwrap();
            let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
                HostKind::Native,
                "inst-switch-leak",
            )));
            let host =
                SqliteSyncHost::new(store.clone(), transport, WS_URL.into(), rt.handle().clone());
            let app = Application::with_platform(HeadlessPlatform::new(390, 844, 1.0))
                .run_embedded(|_| {});
            let window = app.update(|cx| {
                crate::register_mobile_fonts(cx).unwrap();
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut shell = MobileShellView::new(
                            seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-15"),
                            cx,
                        );
                        show_session_workspace(&mut shell.state, &session);
                        shell
                            .connect_workspace(
                                MobileWorkspaceBridge::new(session),
                                host,
                                3_000,
                                |_| {},
                                cx,
                            )
                            .unwrap();
                        shell
                    })
                })
                .unwrap()
            });

            created_id = app.update(|cx| {
                window
                    .update(cx, |shell, _, _| {
                        crate::views::page_directory::sync_directory_snapshot(
                            &shell.state,
                            &shell.page_editor.dir,
                            None,
                        );
                        let mut dir_adapter = shell.editor_dir_adapter();
                        let linked = dir_adapter
                            .create_linked_doc("Workspace A Only", EditorDocMode::Page, None)
                            .unwrap();
                        // Switch to workspace B before any render() drain, then detach A.
                        shell.state.select_workspace(1, 3_150.0);
                        shell.disconnect_workspace(3_200).unwrap();
                        // Next frame drain on workspace B must not receive A's doc.
                        assert!(shell.drain_editor_events_for_test(3_250.0).is_empty());
                        assert!(
                            shell.state.workspace_store[1]
                                .doc(linked.id.as_str())
                                .is_none()
                        );
                        assert!(shell.pending_created_docs.is_empty());
                        linked.id.to_string()
                    })
                    .unwrap()
            });
            drop((window, app));
            rt.block_on(store.close());
        }

        let (store2, session2) = rt.block_on(async {
            let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                .await
                .unwrap();
            let session = store
                .load_workspace_session("u-switch", 9930, HostKind::Native, SERVER, WS_URL, 4_000)
                .await
                .unwrap();
            (Arc::new(store), session)
        });
        let mut bridge2 = MobileWorkspaceBridge::new(session2);
        let mut state2 = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-15");
        show_session_workspace(&mut state2, bridge2.session());
        bridge2.sync_into_state(&mut state2, 4_000);
        assert_eq!(
            state2.doc_by_id(&created_id).expect("persisted in A").title,
            "Workspace A Only"
        );
        rt.block_on(store2.close());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_blob_reconcile_runs_on_first_tick_skips_steady_state_and_replays_after_unmount() {
        use super::should_reconcile_failed_blobs;

        let mut last = None;
        let key = (0u64, 1usize, 1u64, 1u64);
        // New sync task with a reused editor reconciles once even when failed_blobs is empty.
        assert!(should_reconcile_failed_blobs(Some(key), &mut last));
        assert_eq!(last, Some(key));
        // Steady-state frames with the same key skip reconciliation.
        assert!(!should_reconcile_failed_blobs(Some(key), &mut last));
        // Leaving the page / unmounting the editor resets tracking without cloning.
        assert!(!should_reconcile_failed_blobs(None, &mut last));
        assert_eq!(last, None);
        // Remounting reconciles once again even with the same key.
        assert!(should_reconcile_failed_blobs(Some(key), &mut last));
        assert_eq!(last, Some(key));
    }

    #[test]
    fn pending_created_docs_survive_disconnected_persist_reconnect_and_cold_reopen() {
        const SERVER: &str = "srv-offline-queue";
        const WS_ID: &str = "ws-offline-queue";
        const WS_URL: &str = "https://app.affine.pro";

        let dir = std::env::temp_dir().join(format!(
            "affine-mobile-offline-queue-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        let (linked_id, journal_id);
        {
            let (store, mut session) = rt.block_on(async {
                let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                    .await
                    .unwrap();
                let session = store
                    .load_workspace_session(
                        "u-offline",
                        9941,
                        HostKind::Native,
                        SERVER,
                        WS_URL,
                        3_000,
                    )
                    .await
                    .unwrap();
                (Arc::new(store), session)
            });
            session
                .bind_document_peer(Box::new(FakeDocumentPeer::default()))
                .unwrap();
            let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
                HostKind::Native,
                "inst-offline-queue",
            )));
            let host =
                SqliteSyncHost::new(store.clone(), transport, WS_URL.into(), rt.handle().clone());
            let platform = ui::HeadlessPlatform::new(390, 844, 1.0);
            let app = ui::Application::with_platform(platform).run_embedded(|_| {});
            let window = app.update(|cx| {
                crate::register_mobile_fonts(cx).unwrap();
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut shell = MobileShellView::new(
                            seed_showcase_state(
                                Locale::En,
                                ui_tokens::ThemeMode::Light,
                                "2026-12-15",
                            ),
                            cx,
                        );
                        show_session_workspace(&mut shell.state, &session);
                        shell
                    })
                })
                .unwrap()
            });

            let ids = app.update(|cx| {
                window
                    .update(cx, |shell, _, cx| {
                        let scope = shell.state.active_workspace().scope.clone();
                        let key = crate::host_sync_bridge::WorkspaceKey::of(
                            shell.state.active_workspace(),
                        );
                        // Create unseeded linked doc + journal while disconnected (connection == None).
                        let ws = shell.state.active_workspace_mut();
                        ws.docs_mut().insert(
                            0,
                            crate::state::MobileDocRecord {
                                id: "doc-offline-linked".into(),
                                title: "Offline Linked".into(),
                                body_preview: String::new(),
                                tags: Vec::new(),
                                updated_date_ms: Some(3_050),
                                updated_at_ms: 3_050,
                                is_favorite: false,
                                trashed: false,
                                journal_date: None,
                                primary_mode: crate::state::DocMode::Page,
                                clock: 1,
                                outgoing_edges: Vec::new(),
                                blocks: Vec::new(),
                            },
                        );
                        ws.docs_mut().insert(
                            0,
                            crate::state::MobileDocRecord {
                                id: "doc-offline-journal".into(),
                                title: "Offline Journal".into(),
                                body_preview: String::new(),
                                tags: Vec::new(),
                                updated_date_ms: Some(3_060),
                                updated_at_ms: 3_060,
                                is_favorite: false,
                                trashed: false,
                                journal_date: Some("2026-12-15".into()),
                                primary_mode: crate::state::DocMode::Page,
                                clock: 1,
                                outgoing_edges: Vec::new(),
                                blocks: Vec::new(),
                            },
                        );
                        shell.record_created_editor_docs(
                            vec![
                                (scope.clone(), ("doc-offline-linked".into(), None)),
                                (
                                    scope,
                                    ("doc-offline-journal".into(), Some("2026-12-15".into())),
                                ),
                            ],
                            3_060.0,
                        );
                        assert_eq!(shell.pending_created_docs.get(&key).map(Vec::len), Some(2));
                        // Disconnect while still in workspace_store must keep queue intact.
                        shell.disconnect_workspace(3_100).unwrap();
                        assert_eq!(shell.pending_created_docs.get(&key).map(Vec::len), Some(2));

                        // Reconnect: mount_workspace_bridge must register pending docs BEFORE
                        // sync_into_state prunes non-session docs!
                        shell
                            .connect_workspace(
                                MobileWorkspaceBridge::new(session),
                                host,
                                3_200,
                                |_| {},
                                cx,
                            )
                            .unwrap();
                        assert!(!shell.pending_created_docs.contains_key(&key));
                        assert!(shell.state.doc_by_id("doc-offline-linked").is_some());
                        assert!(shell.state.doc_by_id("doc-offline-journal").is_some());
                        shell.flush_connected_workspace(3_250).unwrap();
                        shell.disconnect_workspace(3_300).unwrap();
                        (
                            "doc-offline-linked".to_owned(),
                            "doc-offline-journal".to_owned(),
                        )
                    })
                    .unwrap()
            });
            linked_id = ids.0;
            journal_id = ids.1;
            drop((window, app));
            rt.block_on(store.close());
        }

        // Cold reopen from SQLite must retain both docs created while disconnected.
        let (store2, session2) = rt.block_on(async {
            let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
                .await
                .unwrap();
            let session = store
                .load_workspace_session("u-offline", 9942, HostKind::Native, SERVER, WS_URL, 4_000)
                .await
                .unwrap();
            (Arc::new(store), session)
        });
        let mut bridge2 = MobileWorkspaceBridge::new(session2);
        let mut state2 = seed_showcase_state(Locale::En, ui_tokens::ThemeMode::Light, "2026-12-15");
        show_session_workspace(&mut state2, bridge2.session());
        bridge2.sync_into_state(&mut state2, 4_000);
        assert_eq!(
            state2
                .doc_by_id(&linked_id)
                .expect("linked persisted")
                .title,
            "Offline Linked"
        );
        let jdoc = state2.doc_by_id(&journal_id).expect("journal persisted");
        assert_eq!(jdoc.title, "Offline Journal");
        assert_eq!(jdoc.journal_date.as_deref(), Some("2026-12-15"));
        rt.block_on(store2.close());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
