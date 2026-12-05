//! Connected workspace lifecycle of the mobile shell.

use crate::{MobileShellView, MobileWorkspaceBridge};
use affine_client::{ClientError, ClientResult, SqliteSyncHost};
use affine_store::PeerSyncEvent;
use std::sync::{Arc, Mutex};
use ui::Context;

pub(crate) struct ConnectedWorkspace {
    pub(crate) workspace_id: String,
    pub(crate) host: SqliteSyncHost,
    pub(crate) now_ms: Box<dyn Fn() -> i64>,
    _timer: ui::Task<()>,
}

impl ConnectedWorkspace {
    pub(crate) fn save_before_detach(
        &self,
        bridge: Arc<Mutex<MobileWorkspaceBridge>>,
        now_ms: i64,
    ) -> ClientResult<()> {
        ui::block_on(
            self.host
                .run_tick(bridge, move |bridge, runtime, store, _, _| {
                    runtime.block_on(bridge.commit_to_store(store, now_ms))?;
                    Ok(Vec::new())
                }),
        )?;
        Ok(())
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
            _timer: cx.spawn(async move |view, cx| {
                loop {
                    clock.timer(SqliteSyncHost::INTERVAL).await;
                    let time = sync_time();
                    let Ok(Some(prepared)) = view.update(cx, |shell, _| {
                        if shell.state.active_workspace_id() != workspace_id {
                            return None;
                        }
                        let shared = shell.workspace_bridge.as_ref()?;
                        let merged = shared
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .sync_from_state(&shell.state, time);
                        Some(merged.map(|_| Arc::clone(shared)))
                    }) else {
                        break;
                    };
                    let (ticked, result) = match prepared {
                        Ok(bridge) => {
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
                            (Some(bridge), result)
                        }
                        Err(error) => (None, Err(error)),
                    };
                    if view
                        .update(cx, |shell, cx| {
                            // Project only into the binding that ran this tick, and repaint only
                            // when the projection changed something the shell shows.
                            if shell.state.active_workspace_id() == workspace_id
                                && let Some(bridge) = &shell.workspace_bridge
                                && ticked.as_ref().is_some_and(|t| Arc::ptr_eq(t, bridge))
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
                    completed(result);
                }
            }),
        });
        Ok(())
    }

    /// Write the media that the shell imported into the connected workspace to SQLite now,
    /// instead of at the next tick. A failed write stays queued for the tick.
    pub(crate) fn store_imported_media(&self, cx: &mut Context<Self>) {
        let (Some(connection), Some(bridge)) = (&self.connection, &self.workspace_bridge) else {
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
        bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .queue_local_blobs(ws);
        let (host, bridge) = (connection.host.clone(), Arc::clone(bridge));
        cx.spawn(async move |_, _| {
            let _ = host
                .run_tick(bridge, |bridge, runtime, store, _, _| {
                    runtime.block_on(bridge.store_pending_blobs(store))?;
                    Ok(Vec::new())
                })
                .await;
        })
        .detach();
    }

    pub fn disconnect_workspace(&mut self, now_ms: i64) -> ClientResult<()> {
        self.prepare_workspace_detach(now_ms)?;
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
