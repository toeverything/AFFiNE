//! Connected workspace lifecycle of the mobile shell.

use crate::{MobileShellView, MobileWorkspaceBridge, shell_actions::try_workspace_bridge};
use affine_client::{ClientError, ClientResult, SqliteSyncHost};
use affine_store::PeerSyncEvent;
use std::sync::Arc;
use ui::Context;

pub(crate) struct ConnectedWorkspace {
    pub(crate) workspace_id: String,
    pub(crate) host: SqliteSyncHost,
    pub(crate) now_ms: Box<dyn Fn() -> i64>,
    // A cloud move can keep the bridge between reads. Count only scheduled sync and media work.
    work: Arc<()>,
    _timer: ui::Task<()>,
}

impl ConnectedWorkspace {
    pub(crate) fn has_pending_work(&self) -> bool {
        Arc::strong_count(&self.work) > 1
    }

    pub(crate) fn save_before_detach(
        &self,
        bridge: &mut MobileWorkspaceBridge,
        now_ms: i64,
    ) -> ClientResult<()> {
        self.host.save_local_with(|runtime, store| {
            runtime
                .block_on(bridge.commit_to_store(store, now_ms))
                .map(|_| ())
        })
    }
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
        if bridge.session().space_id() != workspace_id {
            return Err(ClientError::Store(
                "select the workspace before connecting".into(),
            ));
        }
        self.prepare_workspace_detach(now_ms)?;
        host.connect(bridge.session_mut(), now_ms)?;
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
        self.connection = Some(ConnectedWorkspace {
            workspace_id: workspace_id.clone(),
            host: host.clone(),
            now_ms: Box::new(sync_time.clone()),
            work: Arc::new(()),
            _timer: cx.spawn(async move |view, cx| {
                loop {
                    clock.timer(SqliteSyncHost::INTERVAL).await;
                    let time = sync_time();
                    let Ok(Some(prepared)) = view.update(cx, |shell, _| {
                        if shell.state.active_workspace_id() != workspace_id {
                            return None;
                        }
                        let connection = shell.connection.as_ref()?;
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
                            if shell.state.active_workspace_id() == workspace_id
                                && let Some(bridge) = &shell.workspace_bridge
                                && ticked.as_ref().is_some_and(|(t, _)| Arc::ptr_eq(t, bridge))
                                && bridge
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .sync_into_state(&mut shell.state, time)
                            {
                                cx.notify();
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

    /// Write the media that the shell imported into the connected workspace to SQLite now,
    /// instead of at the next tick. A failed write stays queued for the tick.
    pub(crate) fn store_imported_media(&self, cx: &mut Context<Self>) {
        let (Some(connection), Some(shared)) = (&self.connection, &self.workspace_bridge) else {
            return;
        };
        let Some(ws) = self
            .state
            .workspace_store
            .iter()
            .find(|ws| ws.scope.workspace_id == connection.workspace_id)
        else {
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
        self.connection = None;
        self.workspace_bridge = None;
        Ok(())
    }

    pub(crate) fn detach_inactive_workspace(&mut self, now_ms: f64) -> bool {
        let Some(old) = self
            .connection
            .as_ref()
            .filter(|c| c.workspace_id != self.state.active_workspace_id())
        else {
            return true;
        };
        let index = self
            .state
            .workspace_store
            .iter()
            .position(|ws| ws.scope.workspace_id == old.workspace_id);
        if self.disconnect_workspace(now_ms as i64).is_ok() {
            return true;
        }
        if let Some(index) = index {
            self.state.select_workspace(index, now_ms);
        }
        false
    }
}
