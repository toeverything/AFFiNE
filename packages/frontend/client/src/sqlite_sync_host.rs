//! SQLite and transport binding for a connected native shell.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use affine_store::sync::SpaceSyncEvent;
use tokio::runtime::Handle;

use crate::{ClientError, ClientResult, HostBridge, SqliteWorkspaceStore, WorkspaceSession};

#[derive(Clone)]
pub struct SqliteSyncHost {
    store: Arc<SqliteWorkspaceStore>,
    transport: Arc<Mutex<dyn HostBridge + Send>>,
    url: String,
    runtime: Handle,
}

impl SqliteSyncHost {
    pub const INTERVAL: Duration = Duration::from_secs(1);

    pub fn new(
        store: Arc<SqliteWorkspaceStore>,
        transport: Arc<Mutex<dyn HostBridge + Send>>,
        url: String,
        runtime: Handle,
    ) -> Self {
        Self {
            store,
            transport,
            url,
            runtime,
        }
    }

    /// Return the path of the writable database file, if this host has one.
    pub fn writable_database_path(&self) -> Option<&str> {
        let storage = self.store.storage();
        let path = storage.path();
        (!storage.is_read_only() && path != ":memory:").then_some(path)
    }

    pub fn connect(&self, session: &mut WorkspaceSession, now_ms: i64) -> ClientResult<()> {
        if session.space_id() != self.store.space_id() || self.store.storage().is_read_only() {
            return Err(ClientError::Store(
                "sync requires the writable store for this workspace".into(),
            ));
        }
        let mut transport = self.transport.lock().unwrap_or_else(|e| e.into_inner());
        session.connect_sync(&mut *transport, &self.url, now_ms)
    }

    /// Commit the old session before its shell releases the writable store.
    pub fn save_local(&self, session: &mut WorkspaceSession, now_ms: i64) -> ClientResult<()> {
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .spawn_scoped(scope, || {
                    self.runtime
                        .block_on(self.store.commit_session_mutations(session, None, now_ms))
                })
                .map_err(|e| ClientError::Store(e.to_string()))?
                .join()
                .map_err(|_| ClientError::Store("workspace save worker stopped".into()))?
                .map(|_| ())
        })
    }

    /// Run SQLite on its host runtime. The UI scheduler owns the interval and receives the result.
    pub async fn run_tick<T: Send + 'static>(
        &self,
        session: Arc<Mutex<T>>,
        run: impl FnOnce(
            &mut T,
            &Handle,
            &SqliteWorkspaceStore,
            &mut dyn HostBridge,
            &str,
        ) -> ClientResult<Vec<SpaceSyncEvent>>
        + Send
        + 'static,
    ) -> ClientResult<Vec<SpaceSyncEvent>> {
        let host = self.clone();
        self.runtime
            .spawn_blocking(move || {
                let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
                let mut transport = host.transport.lock().unwrap_or_else(|e| e.into_inner());
                run(
                    &mut *session,
                    &host.runtime,
                    &host.store,
                    &mut *transport,
                    &host.url,
                )
            })
            .await
            .map_err(|e| ClientError::Store(e.to_string()))?
    }
}
