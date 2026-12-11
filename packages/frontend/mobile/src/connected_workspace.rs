//! Connected workspace lifecycle of the mobile shell.

use crate::{
    MobileShellView, MobileWorkspaceBridge,
    host_sync_bridge::WorkspaceKey,
    shell_actions::try_workspace_bridge,
    state::{MobileAppState, WorkspaceData, workspace_account_scope},
};
use affine_client::{ClientError, ClientResult, SqliteSyncHost, doc_sync::SyncWake};
use affine_store::{AccountScope, PeerSyncEvent, PeerSyncState};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, Weak},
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
    work: Arc<()>,
    /// The workspace that a selection asked for while sync work kept this one attached.
    deferred: Option<WorkspaceKey>,
    /// A local edit of a workspace with a ready document peer or a host signal starts the next
    /// tick at once. The timer only keeps the connection alive and retries.
    wake: SyncWake,
    /// Only a workspace that syncs with a document peer watches its edits: a local one keeps
    /// the timed save.
    _edits: Option<ui::Subscription>,
    _timer: ui::Task<()>,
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

impl MobileShellView {
    pub fn connect_workspace(
        &mut self,
        mut bridge: MobileWorkspaceBridge,
        host: SqliteSyncHost,
        now_ms: i64,
        mut completed: impl FnMut(ClientResult<Vec<PeerSyncEvent>>) + 'static,
        cx: &mut Context<Self>,
    ) -> ClientResult<()> {
        let workspace_id = self.state.active_workspace_id().to_owned();
        let account = workspace_account_scope(self.state.active_workspace());
        if bridge.session().space_id() != workspace_id {
            return Err(ClientError::Store(
                "select the workspace before connecting".into(),
            ));
        }
        self.prepare_workspace_detach(now_ms)?;
        host.connect(bridge.session_mut(), now_ms)?;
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
        let wake = SyncWake::default();
        self.set_editor_awareness_workspace(awareness.map(|workspace| (workspace, wake.clone())));
        let mut waiter = wake.waiter();
        // The CRDT generation that the sync already holds: a newer one is a local edit.
        let seen = Rc::new(Cell::new(self.state.active_workspace().crdt_generation()));
        let edits = synced.then(|| {
            let (wake, seen) = (wake.clone(), seen.clone());
            let shell = cx.entity();
            cx.observe(&shell, move |shell, _, cx| {
                shell.release_hidden_editor_awareness(cx);
                let generation = shell.state.active_workspace().crdt_generation();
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
            wake,
            _edits: edits,
            _timer: cx.spawn(async move |view, cx| {
                let mut woken = false;
                loop {
                    // A wake ticks at once; wakes during the next frame join the tick after it.
                    if woken {
                        clock.timer(WAKE_SPACING).await;
                    }
                    woken = waiter.wait_or(clock.timer(SqliteSyncHost::INTERVAL)).await;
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
                        Some(merged.map(|_| Some((Arc::clone(shared), connection.work.clone()))))
                    }) else {
                        break;
                    };
                    let (ticked, result) = match prepared {
                        Ok(Some((bridge, work))) => {
                            let result = host
                                .run_tick(
                                    Arc::clone(&bridge),
                                    move |bridge, runtime, store, transport, url| {
                                        runtime.block_on(
                                            bridge.on_sync_tick(store, transport, url, time),
                                        )
                                    },
                                )
                                .await;
                            (Some((bridge, work)), result)
                        }
                        Ok(None) => continue,
                        Err(error) => (None, Err(error)),
                    };
                    if view
                        .update(cx, |shell, cx| {
                            // Project only into the binding that ran this tick, and repaint only
                            // when the projection changed something the shell shows.
                            if current_connection(shell, &identity).is_some()
                                && let Some(bridge) = &shell.workspace_bridge
                                && ticked.as_ref().is_some_and(|(t, _)| Arc::ptr_eq(t, bridge))
                            {
                                let changed = bridge
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .sync_into_state(&mut shell.state, time);
                                // The projection is no local edit: it wakes no tick.
                                seen.set(shell.state.active_workspace().crdt_generation());
                                let resumed = shell.maybe_resume_waiting_sign_out(cx);
                                if changed || resumed {
                                    cx.notify();
                                }
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                    drop(ticked);
                    completed(result);
                }
            }),
        });
        Ok(())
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
        let (host, bridge) = (connection.host.clone(), Arc::clone(shared));
        cx.spawn(async move |_, _| {
            let _ = host
                .run_local(bridge, move |bridge, runtime, store| {
                    let _work = work;
                    runtime.block_on(bridge.store_pending_blobs(store))
                })
                .await;
        })
        .detach();
    }

    pub fn disconnect_workspace(&mut self, now_ms: i64) -> ClientResult<()> {
        self.prepare_workspace_detach(now_ms)?;
        self.clear_history_revert();
        self.set_editor_awareness_workspace(None);
        self.connection = None;
        self.workspace_bridge = None;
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
