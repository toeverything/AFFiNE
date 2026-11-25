//! Connected workspace lifecycle of the mobile shell.

use crate::{
    MobileShellView, MobileWorkspaceBridge,
    host_sync_bridge::{CloudBlobPorts, WorkspaceKey},
    shell_actions::try_workspace_bridge,
    state::{MobileAppState, WorkspaceData, workspace_account_scope},
    workspace_bridge::CloudBlobSync,
};
use affine_client::{
    AccountAccess, ClientError, ClientResult, SqliteSyncHost,
    doc_sync::{SyncWaiter, SyncWake},
    space_sync::BlobSyncAccess,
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

/// The shortest time between two ticks that wakes start, so that a stream of edits costs at
/// most one tick a frame.
const WAKE_SPACING: Duration = Duration::from_millis(16);

pub(crate) struct ConnectedWorkspace {
    pub(crate) workspace_id: String,
    /// Account of a cloud workspace. Two accounts can hold the same workspace ID.
    account: Option<AccountScope>,
    pub(crate) host: SqliteSyncHost,
    pub(crate) now_ms: Box<dyn Fn() -> i64>,
    // A cloud move can keep the bridge between reads. Count only scheduled sync and media work.
    pub(crate) work: Arc<()>,
    /// The workspace that a selection asked for while sync work kept this one attached.
    deferred: Option<WorkspaceKey>,
    /// A local edit of a workspace with a ready document peer or a host signal starts the next
    /// tick at once. The timer only keeps the connection alive and retries.
    wake: SyncWake,
    blob_wake: Option<SyncWake>,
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
fn current_connection<'a>(
    shell: &'a MobileShellView,
    identity: &Weak<()>,
) -> Option<&'a ConnectedWorkspace> {
    shell.connection.as_ref().filter(|c| {
        identity.upgrade().is_some_and(|w| Arc::ptr_eq(&w, &c.work))
            && c.is_workspace(shell.state.active_workspace())
    })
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
        let blob_wake = SyncWake::default();
        let mut blob_waiter = blob_wake.waiter();
        let mut blobs = blob_ports.map(|ports| {
            bridge.enable_blob_sync();
            CloudBlobSync::new(ports, blob_wake.clone(), host.clone())
        });
        let synced = bridge.session().document_peer().is_some();
        let awareness = bridge.session().awareness_workspace();
        self.mount_workspace_bridge(bridge, now_ms);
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
        let work = Arc::new(());
        let identity = Arc::downgrade(&work);
        self.set_editor_awareness_workspace(awareness.map(|workspace| (workspace, wake.clone())));
        let mut waiter = wake.waiter();
        if wake.generation() != 0 {
            // The host can receive events before the shell finishes mounting.
            wake.wake();
        }
        if blobs.is_some() && self.visible_blob_page().is_some() {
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
            _edits: edits,
            preview_read_in_flight: false,
            preview_wake_at: None,
            _timer: cx.spawn(async move |view, cx| {
                let mut woken = false;
                let mut last_tick = start;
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
                    if docs {
                        last_tick = clock.now();
                        let time = sync_time();
                        let Ok(Some(prepared)) = view.update(cx, |shell, _| {
                            let connection = current_connection(shell, &identity)?;
                            let shared = shell.workspace_bridge.as_ref()?;
                            if connection.has_pending_work() {
                                return Some(Ok(None));
                            }
                            let Ok(mut bridge) = try_workspace_bridge(shared) else {
                                return Some(Ok(None));
                            };
                            let merged = bridge.sync_from_state(&shell.state, time);
                            Some(
                                merged.map(|_| Some((Arc::clone(shared), connection.work.clone()))),
                            )
                        }) else {
                            break;
                        };
                        match prepared {
                            Ok(Some((bridge, work))) => {
                                result = Some(
                                    host.run_tick(
                                        Arc::clone(&bridge),
                                        move |bridge, runtime, store, transport, url| {
                                            runtime.block_on(
                                                bridge.on_sync_tick(store, transport, url, time),
                                            )
                                        },
                                    )
                                    .await,
                                );
                                ticked = Some((bridge, work));
                            }
                            Ok(None) => continue,
                            Err(error) => result = Some(Err(error)),
                        }
                        last_tick = clock.now();
                    }
                    let projected = view.update(cx, |shell, cx| {
                        let work = current_connection(shell, &identity)?.work.clone();
                        let shared = shell.workspace_bridge.as_ref()?;
                        let Ok(mut bridge) = try_workspace_bridge(shared) else {
                            return Some(None);
                        };
                        let time = sync_time();
                        let mut changed = false;
                        if ticked.as_ref().is_some_and(|(t, _)| Arc::ptr_eq(t, shared)) {
                            changed = bridge.sync_into_state(&mut shell.state, time);
                            seen.set(shell.state.active_workspace().crdt_generation());
                        }
                        let mut fetched = Vec::new();
                        let mut needs_flush = false;
                        if let Some(blobs) = &mut blobs {
                            let access = shell.workspace_blob_access();
                            let page = shell.visible_blob_page().map(str::to_owned);
                            if access != BlobSyncAccess::Paused
                                && !bridge.session().has_pending_blob_writes()
                            {
                                fetched = blobs.project(
                                    &mut bridge,
                                    shell.state.active_workspace_mut(),
                                    page.as_deref(),
                                );
                            }
                            if result.as_ref().is_none_or(Result::is_ok)
                                || access == BlobSyncAccess::Paused
                            {
                                match blobs.poll(&mut bridge, access, page.as_deref(), time) {
                                    Ok(true) if bridge.session().has_pending_blob_writes() => {
                                        needs_flush = true;
                                    }
                                    Ok(true) if access != BlobSyncAccess::Paused => {
                                        fetched.extend(blobs.project(
                                            &mut bridge,
                                            shell.state.active_workspace_mut(),
                                            page.as_deref(),
                                        ));
                                    }
                                    Ok(_) => {}
                                    Err(error) => result = Some(Err(error)),
                                }
                            }
                        }
                        let save = needs_flush.then(|| (Arc::clone(shared), work));
                        // The cards of the pages that a committed flush wrote check their clocks.
                        let written = bridge.take_written_docs();
                        drop(bridge);
                        if !fetched.is_empty()
                            && let Some(editor) = shell.page_editor()
                            && editor.read(cx).active_page_id() == shell.state.page_doc_id()
                        {
                            editor.update(cx, |editor, cx| {
                                editor.edit_document(cx, |doc| doc.blobs.extend_synced(fetched));
                            });
                        }
                        if !written.is_empty() {
                            shell.recheck_preview_cards(written, cx);
                        }
                        let resumed = shell.maybe_resume_waiting_sign_out(cx);
                        if changed || resumed {
                            cx.notify();
                        }
                        Some(save)
                    });
                    let Ok(Some(save)) = projected else {
                        break;
                    };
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

    fn visible_blob_page(&self) -> Option<&str> {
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

    /// Load page `doc_id` of the connected workspace from SQLite into its session and show it.
    /// Returns `true` when the page was not in the session and now is. The call waits for a
    /// running sync tick, and fails while the shell shows another workspace.
    pub fn hydrate_connected_doc(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<bool> {
        let (Some(connection), Some(shared)) = (&self.connection, &self.workspace_bridge) else {
            return Err(ClientError::Store("no workspace is connected".into()));
        };
        // A page loads only into the session of the shown workspace.
        if !connection.is_workspace(self.state.active_workspace()) {
            return Err(ClientError::Store(
                "the connected workspace is not the shown one".into(),
            ));
        }
        let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
        if bridge.session().doc_revision(doc_id).is_some() {
            return Ok(false);
        }
        let session = bridge.session_mut();
        connection.host.save_local_with(|runtime, store| {
            runtime
                .block_on(store.open_or_hydrate_document(session, doc_id, now_ms))
                .map(|_| ())
        })?;
        bridge.sync_into_state(&mut self.state, now_ms);
        drop(bridge);
        if self.visible_blob_page() == Some(doc_id)
            && let Some(wake) = &connection.blob_wake
        {
            wake.wake();
        }
        Ok(true)
    }

    /// Load `doc_id` from SQLite and keep its state in the shell cache, so a shell edit of it
    /// merges as an editor edit does. Returns whether the cache holds the state.
    pub(crate) fn cache_connected_doc(&mut self, doc_id: &str, now_ms: i64) -> bool {
        if self.hydrate_connected_doc(doc_id, now_ms).is_err() {
            return false;
        }
        let Some(shared) = &self.workspace_bridge else {
            return false;
        };
        let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
        bridge.cache_doc_bytes(&mut self.state, doc_id);
        self.state
            .active_workspace()
            .doc_crdt_updates()
            .contains_key(doc_id)
    }

    /// Commit the shell's edits of the connected workspace to SQLite now. Returns the number of
    /// written rows. The call waits for a running sync tick.
    pub fn flush_connected_workspace(&mut self, now_ms: i64) -> ClientResult<usize> {
        let (Some(connection), Some(shared)) = (&self.connection, &self.workspace_bridge) else {
            return Err(ClientError::Store("no workspace is connected".into()));
        };
        let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ws) = connection.workspace(&self.state) {
            bridge.sync_from_workspace(ws, now_ms)?;
        }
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
        self.clear_history_revert();
        self.set_editor_awareness_workspace(None);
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
