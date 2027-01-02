//! SQLite and transport binding for a connected native shell.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use affine_store::PeerSyncEvent;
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
        debug_assert!(
            runtime.runtime_flavor() != tokio::runtime::RuntimeFlavor::CurrentThread,
            "SqliteSyncHost requires a multi-threaded Tokio runtime because Handle::spawn/block_on from worker threads cannot drive a current_thread runtime"
        );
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

    /// Clone the underlying store handle and Tokio runtime for off-lock async reads.
    pub fn clone_store_and_runtime(&self) -> (Arc<SqliteWorkspaceStore>, Handle) {
        (self.store.clone(), self.runtime.clone())
    }

    /// Read a blob on the store runtime without taking the session or transport lock.
    pub async fn read_blob(&self, key: &str) -> ClientResult<Option<Vec<u8>>> {
        let (store, key) = (self.store.clone(), key.to_owned());
        self.runtime
            .spawn(async move { Ok(store.get_blob(&key).await?.map(|blob| blob.data)) })
            .await
            .map_err(|e| ClientError::Store(e.to_string()))?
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
        session.flush_page_edits(now_ms, true)?;
        self.save_local_with(|runtime, store| {
            runtime
                .block_on(store.commit_session_mutations(session, None, now_ms, None))
                .map(|_| ())
        })
    }

    /// Run a local store operation on a worker without locking the transport.
    pub fn save_local_with<T: Send>(
        &self,
        save: impl FnOnce(&Handle, &SqliteWorkspaceStore) -> ClientResult<T> + Send,
    ) -> ClientResult<T> {
        let (runtime, store) = (&self.runtime, &self.store);
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .spawn_scoped(scope, move || save(runtime, store))
                .map_err(|e| ClientError::Store(e.to_string()))?
                .join()
                .map_err(|_| ClientError::Store("workspace save worker stopped".into()))?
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
        ) -> ClientResult<Vec<PeerSyncEvent>>
        + Send
        + 'static,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        let transport = self.transport.clone();
        let url = self.url.clone();
        self.run_local(session, move |session, runtime, store| {
            let mut transport = transport.lock().unwrap_or_else(|e| e.into_inner());
            run(session, runtime, store, &mut *transport, &url)
        })
        .await
    }

    /// Run a local store operation and return its result to the UI scheduler.
    pub async fn run_local<T: Send + 'static, R: Send + 'static>(
        &self,
        session: Arc<Mutex<T>>,
        run: impl FnOnce(&mut T, &Handle, &SqliteWorkspaceStore) -> ClientResult<R> + Send + 'static,
    ) -> ClientResult<R> {
        let store = self.store.clone();
        let runtime = self.runtime.clone();
        self.runtime
            .spawn_blocking(move || {
                let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
                run(&mut *session, &runtime, &store)
            })
            .await
            .map_err(|e| ClientError::Store(e.to_string()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EditorDocMode, HostKind, MemoryHostBridge};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn save_local_persists_the_session_for_reopen() {
        let store = Arc::new(SqliteWorkspaceStore::open_in_memory("local").await.unwrap());
        let host = SqliteSyncHost::new(
            store.clone(),
            Arc::new(Mutex::new(MemoryHostBridge::new(HostKind::Native, "test"))),
            String::new(),
            Handle::current(),
        );
        let mut session = store
            .load_workspace_session("user", 1, HostKind::Native, "", "", 1_000)
            .await
            .unwrap();
        let (doc, updates) = session
            .create_document("Local document", EditorDocMode::Page, None, 1_001)
            .unwrap();
        session.enqueue_pending_persist_updates(updates);
        host.save_local(&mut session, 1_002).unwrap();

        let mut reopened = store
            .load_workspace_session("user", 2, HostKind::Native, "", "", 1_003)
            .await
            .unwrap();
        store
            .open_or_hydrate_document(&mut reopened, doc.id.as_str(), 1_004)
            .await
            .unwrap();
        assert!(reopened.is_doc_loaded(doc.id.as_str()));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "SqliteSyncHost requires a multi-threaded Tokio runtime")]
    fn new_rejects_current_thread_runtime() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let store = Arc::new(
            rt.block_on(async { SqliteWorkspaceStore::open_in_memory("local").await.unwrap() }),
        );
        let _host = SqliteSyncHost::new(
            store,
            Arc::new(Mutex::new(MemoryHostBridge::new(HostKind::Native, "test"))),
            String::new(),
            rt.handle().clone(),
        );
    }
}
