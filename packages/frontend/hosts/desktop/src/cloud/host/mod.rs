//! The `DesktopCloudHost` of each native window: account effects on the replicas, the replica
//! ticks, and the browser sign-in.
//!
//! The windows of one process share [`CloudShared`]: one replica, so one SQLite writer, for
//! each account workspace, and one access token for each account. Windows that open the same
//! account workspace at once wait for one open.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use affine_client::{
    ClientError, ClientResult,
    auth::{NativeCredential, NativeRefresh, TokenStamp},
    doc_sync::SyncWake,
    remote::{BlobPort, OpaqueEventHub, RemoteError},
    search::BlockSearchHit,
};
use affine_compat_v027::sync::is_reserved_event;
use affine_desktop::cloud::{AccountScope, cloud_shell_workspace_id};
use futures::channel::oneshot;
use tokio::runtime::Handle;

use super::{
    NativeCloud,
    refresh::{NativeAuth, REFRESH_WINDOW_MS},
    replica::{Replica, account_path},
    sockets::SocketHost,
    transport::ByteSocket,
};
use crate::{platform::unix_ms, search::BlockSearchService};

mod native_host;

pub use native_host::NativeCloudHost;

pub(super) type Key = (AccountScope, String);

/// The cloud state that every window of the process shares.
pub struct CloudShared {
    pub(crate) data_dir: PathBuf,
    pub(crate) runtime: Handle,
    pub(crate) sockets: Arc<dyn ByteSocket>,
    pub(crate) installation_id: String,
    pub(super) auth: NativeAuth,
    /// Each window's coordinator takes the confirmed result once.
    terminal: RefCell<BTreeMap<AccountScope, (TokenStamp, RemoteError)>>,
    /// Open the authorization page in the system browser.
    pub(crate) open_url: Rc<dyn Fn(&str)>,
    pub(crate) replicas: RefCell<BTreeMap<Key, Replica>>,
    /// The workspaces that a window opens now, with the windows that wait for the same open.
    pub(crate) opening: RefCell<BTreeMap<Key, Vec<oneshot::Sender<()>>>>,
    /// How many times each account dropped its replicas. An open that started before a drop
    /// drops its replica too.
    discards: RefCell<BTreeMap<AccountScope, u64>>,
    /// The replica that each window shows, with the documents in its panes and its peek.
    shown: RefCell<BTreeMap<u64, (Key, Vec<String>)>>,
    /// Block search of the replicas. Each index file is beside its replica database.
    search: BlockSearchService,
    /// The custom events of the connections of every replica.
    pub(crate) opaque_events: OpaqueEventHub,
    /// Frames, editor edits, and ticks with work for the next one wake the window clocks.
    pub(crate) wake: SyncWake,
}

impl CloudShared {
    pub(super) fn new(
        data_dir: PathBuf,
        runtime: Handle,
        sockets: Arc<dyn ByteSocket>,
        installation_id: String,
        open_url: Rc<dyn Fn(&str)>,
        auth: NativeAuth,
    ) -> Self {
        Self {
            search: BlockSearchService::new(runtime.clone()),
            data_dir,
            runtime,
            sockets,
            installation_id,
            auth,
            terminal: RefCell::default(),
            open_url,
            replicas: RefCell::default(),
            opening: RefCell::default(),
            discards: RefCell::default(),
            shown: RefCell::default(),
            opaque_events: OpaqueEventHub::new(is_reserved_event),
            wake: SyncWake::default(),
        }
    }

    fn discards_of(&self, scope: &AccountScope) -> u64 {
        self.discards.borrow().get(scope).copied().unwrap_or(0)
    }

    /// Write the edits of every replica to its database. Report the first failure.
    pub fn save(&self) -> ClientResult<()> {
        let now_ms = unix_ms();
        let mut result = Ok(());
        for replica in self.replicas.borrow_mut().values_mut() {
            let saved = replica.save(now_ms);
            if result.is_ok() {
                result = saved;
            }
        }
        result
    }

    /// Drop the replicas of `scope` with the edits that they did not push, and delete their
    /// databases, also the ones that no window opened in this process.
    fn discard_account(&self, scope: &AccountScope) -> ClientResult<()> {
        *self.discards.borrow_mut().entry(scope.clone()).or_default() += 1;
        let keys: Vec<_> = self
            .replicas
            .borrow()
            .keys()
            .filter(|(account, _)| account == scope)
            .cloned()
            .collect();
        for key in keys {
            if let Some(replica) = self.replicas.borrow_mut().remove(&key) {
                replica.discard();
            }
        }
        // The index holds the text of the pages. Its workers stop before the directory goes.
        self.search
            .discard_dir(&account_path(&self.data_dir, scope));
        match std::fs::remove_dir_all(account_path(&self.data_dir, scope)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(ClientError::Store(
                format!("Cannot delete the workspaces of the account: {error}"),
            )),
            _ => Ok(()),
        }
    }

    fn close(&self, key: &Key) -> ClientResult<()> {
        let replica = self.replicas.borrow_mut().remove(key);
        match replica {
            Some(replica) => replica.close(unix_ms()),
            None => Ok(()),
        }
    }

    /// Write the edits of every replica and close their sockets and databases.
    pub fn close_all(&self) -> ClientResult<()> {
        self.auth.cancel_refreshes();
        self.search.shut_down();
        let replicas = std::mem::take(&mut *self.replicas.borrow_mut());
        let now_ms = unix_ms();
        // Close every replica, and report the first failure.
        let mut result = Ok(());
        for replica in replicas.into_values() {
            let closed = replica.close(now_ms);
            if result.is_ok() {
                result = closed;
            }
        }
        result
    }

    fn each(
        &self,
        scope: &AccountScope,
        workspace: Option<&str>,
        mut act: impl FnMut(&mut Replica) -> ClientResult<()>,
    ) -> ClientResult<()> {
        let mut result = Ok(());
        for ((account, id), replica) in self.replicas.borrow_mut().iter_mut() {
            if account == scope && workspace.is_none_or(|wanted| wanted == id) {
                let applied = act(replica);
                if result.is_ok() {
                    result = applied;
                }
            }
        }
        result
    }

    pub(super) fn account_epoch(&self, scope: &AccountScope) -> Option<u64> {
        self.auth
            .token(scope)
            .map(|token| token.stamp.session_epoch)
            .or_else(|| {
                self.terminal
                    .borrow()
                    .get(scope)
                    .map(|(stamp, _)| stamp.session_epoch)
            })
    }

    pub(super) fn confirmed_failure(
        &self,
        scope: &AccountScope,
        epoch: Option<u64>,
        failure: &RemoteError,
    ) -> bool {
        self.terminal
            .borrow()
            .get(scope)
            .is_some_and(|(stamp, error)| Some(stamp.session_epoch) == epoch && error == failure)
    }

    fn connection_allowed(
        &self,
        scope: &AccountScope,
        token: &NativeCredential,
        now_ms: i64,
    ) -> bool {
        !token.expires_within(now_ms, REFRESH_WINDOW_MS)
            || (self.auth.backing_off(scope, now_ms) && !token.expires_within(now_ms, 0))
    }

    pub(super) fn publish_token(
        &self,
        scope: &AccountScope,
        token: &NativeCredential,
        now_ms: i64,
    ) {
        if let Err(error) = self.each(scope, None, |replica| {
            if replica.wants_sync {
                replica.resume(Some(token.access_token.clone()), Some(token.stamp), now_ms)?;
            }
            Ok(())
        }) {
            eprintln!("AFFiNE could not resume a cloud workspace: {error:#}");
        }
    }

    pub(super) fn stop_account(
        &self,
        scope: &AccountScope,
        observed: TokenStamp,
        error: RemoteError,
        now_ms: i64,
    ) {
        self.auth.remove(scope);
        if let Err(stop_error) = self.each(scope, None, |replica| replica.stop(now_ms)) {
            eprintln!("AFFiNE could not stop a cloud workspace: {stop_error:#}");
        }
        self.terminal
            .borrow_mut()
            .insert(scope.clone(), (observed, error));
    }

    /// The replicas that `sends` lets send in this tick.
    fn sending_replicas(&self, sends: &dyn Fn(&AccountScope, &str) -> bool) -> BTreeSet<Key> {
        self.replicas
            .borrow()
            .keys()
            .filter(|(scope, id)| sends(scope, id))
            .cloned()
            .collect()
    }

    /// Refresh the credentials and the sockets of the replicas in `sending` only, so an account
    /// that may not send makes no refresh request and no reconnect.
    fn refresh_sockets(self: &Rc<Self>, sending: &BTreeSet<Key>, now_ms: i64) {
        self.auth.settle_flights();
        let mut stale = BTreeMap::new();
        let mut checks = BTreeMap::new();
        for (key, replica) in self.replicas.borrow().iter() {
            if !sending.contains(key) {
                continue;
            }
            let scope = &key.0;
            let Some(token) = self.auth.token(scope) else {
                continue;
            };
            if let Some(observed) = replica.suspicious_credential()
                && observed != token.stamp
            {
                stale.insert(scope.clone(), token);
            } else if replica.needs_connection(now_ms)
                && !self.connection_allowed(scope, &token, now_ms)
            {
                checks.insert(
                    scope.clone(),
                    (
                        token.stamp,
                        NativeRefresh::BeforeExpiry {
                            now_ms,
                            window_ms: REFRESH_WINDOW_MS,
                        },
                    ),
                );
            } else if let Some(observed) = replica.suspicious_credential() {
                checks
                    .entry(scope.clone())
                    .or_insert((observed, NativeRefresh::Rejected));
            }
        }
        for (scope, token) in stale {
            checks.remove(&scope);
            self.publish_token(&scope, &token, now_ms);
        }
        for (scope, (stamp, reason)) in checks {
            self.start_refresh(&scope, stamp, now_ms, reason, true);
        }
    }

    /// Flush pending edits of the open replica for `shell_id` to SQLite, then return its
    /// database path and workspace ID.
    fn flush_replica_of_shell(&self, shell_id: &str) -> Option<(PathBuf, String)> {
        let mut replicas = self.replicas.borrow_mut();
        let ((scope, id), replica) = replicas
            .iter_mut()
            .find(|((scope, id), _)| cloud_shell_workspace_id(scope, id) == shell_id)?;
        if let Err(error) = replica.save(unix_ms()) {
            eprintln!("AFFiNE could not flush a cloud workspace before search: {error:#}");
        }
        let db = account_path(&self.data_dir, scope).join(format!("{id}.db"));
        Some((db, id.clone()))
    }

    /// Search the blocks of the open replica that a shell shows as workspace `shell_id`.
    pub(crate) fn search_blocks(
        &self,
        shell_id: &str,
        window: u64,
        query: String,
    ) -> Option<oneshot::Receiver<ClientResult<Vec<BlockSearchHit>>>> {
        let (db, id) = self.flush_replica_of_shell(shell_id)?;
        Some(self.search.search(&db, &id, window, query))
    }
}

impl NativeCloud {
    /// Search the blocks of the open replica that a shell shows as workspace `shell_id`.
    pub(crate) fn search_blocks(
        &self,
        shell_id: &str,
        window: u64,
        query: String,
    ) -> Option<oneshot::Receiver<ClientResult<Vec<BlockSearchHit>>>> {
        self.shared.search_blocks(shell_id, window, query)
    }

    /// Window `window` left the workspace that it searched.
    pub(crate) fn release_block_search(&self, window: u64) {
        self.shared.search.release_window(window);
    }
}

/// Delete the database and index files of one replica, and its account directory once it is
/// empty.
fn remove_replica_files(shared: &CloudShared, scope: &AccountScope, id: &str) -> ClientResult<()> {
    let account = account_path(&shared.data_dir, scope);
    shared.search.discard(&account.join(format!("{id}.db")));
    for suffix in ["db", "db-wal", "db-shm"] {
        match std::fs::remove_file(account.join(format!("{id}.{suffix}"))) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(ClientError::Store(format!(
                    "Cannot delete the workspace of the account: {error}"
                )));
            }
            _ => {}
        }
    }
    // Another workspace of the account that opens now keeps the directory.
    let _ = std::fs::remove_dir(account);
    Ok(())
}

/// Wake the windows that wait for the open of `key` when the open ends.
struct ReleaseWaiters<'a> {
    shared: &'a CloudShared,
    key: &'a Key,
}

impl Drop for ReleaseWaiters<'_> {
    fn drop(&mut self) {
        let waiters = self.shared.opening.borrow_mut().remove(self.key);
        for done in waiters.unwrap_or_default() {
            let _ = done.send(());
        }
    }
}

/// Makes the blob port of a replica pass.
pub(crate) type BlobPorts = Rc<dyn Fn() -> Box<dyn BlobPort>>;

#[cfg(test)]
mod tests {
    use affine_client::auth::AuthEffect;
    use affine_desktop::cloud::DesktopCloudHost;
    use futures::executor::block_on;

    use super::*;
    use crate::{
        cloud::tests::{NOW, Server, fresh_dir, runtime, scope, shared},
        search::tests::add_page,
    };

    #[test]
    fn block_search_keeps_accounts_apart_and_a_discard_deletes_the_index_files() {
        let dir = fresh_dir("block-search");
        let runtime = runtime();
        let server = Arc::new(Server::default());
        let shared = shared(&dir, &runtime, &server);
        let mut host = NativeCloudHost::new(shared.clone());
        // Both accounts open the workspace `ws-1`. Each replica gets a page of its own.
        let db = |user: &str| account_path(&dir, &scope(user)).join("ws-1.db");
        let index = |user: &str| db(user).with_extension("memidx");
        for user in ["alice", "bob"] {
            block_on(host.open_workspace(&scope(user), "ws-1")).expect("open");
            let page = format!("{user}-page");
            add_page(
                &runtime,
                &db(user),
                "ws-1",
                &page,
                &format!("{user} saw a quasar"),
            );
        }
        let found = |user: &str| -> Option<Vec<String>> {
            let hits = shared.search_blocks(
                &cloud_shell_workspace_id(&scope(user), "ws-1"),
                1,
                "quasar".into(),
            )?;
            let hits = block_on(hits).expect("answer").expect("search");
            Some(hits.into_iter().map(|hit| hit.doc_id).collect())
        };
        assert_ne!(
            cloud_shell_workspace_id(&scope("alice"), "ws-1"),
            cloud_shell_workspace_id(&scope("bob"), "ws-1")
        );
        assert!(!index("alice").exists(), "an index exists before a search");
        assert_eq!(found("alice").expect("alice"), ["alice-page"]);
        assert_eq!(found("bob").expect("bob"), ["bob-page"]);
        shared.search.release_window(1);
        shared.search.join_stopped();
        assert!(index("alice").is_file() && index("bob").is_file());
        assert_eq!(found("alice").expect("alice"), ["alice-page"]);

        block_on(host.apply_account_effect(
            AuthEffect::DiscardUnsynced {
                scope: scope("alice"),
            },
            NOW,
        ))
        .expect("discard alice");
        assert!(!account_path(&dir, &scope("alice")).exists());
        assert!(
            found("alice").is_none(),
            "the discarded replica is searched"
        );
        assert!(index("bob").is_file());
        assert_eq!(found("bob").expect("bob"), ["bob-page"]);

        // An open that a discard overtakes deletes the index with the database.
        std::fs::write(db("bob").with_extension("memidx.tmp"), b"partial").expect("write");
        remove_replica_files(&shared, &scope("bob"), "ws-1").expect("remove");
        assert!(!index("bob").exists());
        assert!(!db("bob").with_extension("memidx.tmp").exists());
        assert!(!db("bob").exists());

        let _ = host.0.close_all();
        std::fs::remove_dir_all(dir).expect("clean up");
    }

    #[test]
    fn cloud_block_search_flushes_pending_updates_before_the_periodic_tick() {
        use affine_client::EditorDocMode;
        use blocksuite_playground_doc::{
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        let dir = fresh_dir("block-search-flush");
        let runtime = runtime();
        let server = Arc::new(Server::default());
        let shared = shared(&dir, &runtime, &server);
        let mut host = NativeCloudHost::new(shared.clone());
        let workspace = block_on(host.open_workspace(&scope("alice"), "ws-1")).expect("open");
        let shell_id = cloud_shell_workspace_id(&scope("alice"), "ws-1");

        // Create a page in the session without running `tick_web_workspace`.
        let doc_id = {
            let mut session = workspace.session.lock().expect("session");
            let (doc, updates) = session
                .create_document("Cloud note", EditorDocMode::Page, None, NOW)
                .expect("create");
            session.enqueue_pending_persist_updates(updates);
            doc.id.as_str().to_owned()
        };

        // Queue a paragraph edit in `editor_updates` (`PendingUpdates`) without waiting for the
        // 250 ms periodic replica tick.
        let mut page = PageDocSession::new(&doc_id, 91).expect("page");
        page.add_block(
            "page",
            BlockSpec::Page {
                title: "Cloud note".into(),
            },
            None,
            None,
            1,
        )
        .expect("page block");
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .expect("note block");
        page.add_block(
            "para",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "crimson supernova".into(),
            },
            Some("note"),
            None,
            3,
        )
        .expect("paragraph");
        workspace
            .editor_updates
            .lock()
            .expect("editor updates")
            .push_back((doc_id.clone(), page.encode_update_v1().expect("encode")));

        let hits = shared
            .search_blocks(&shell_id, 1, "supernova".into())
            .expect("cloud search");
        let hits = block_on(hits).expect("answer").expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].doc_id, doc_id);
        assert!(
            workspace
                .editor_updates
                .lock()
                .expect("editor updates")
                .is_empty()
        );

        // A second incremental edit in `PendingUpdates` also hits immediately without a tick.
        page.insert_text("para", "prop:text", 0, "obsidian nebula ", 4)
            .expect("insert");
        workspace
            .editor_updates
            .lock()
            .expect("editor updates")
            .push_back((doc_id.clone(), page.encode_update_v1().expect("encode")));

        let hits = shared
            .search_blocks(&shell_id, 1, "nebula".into())
            .expect("cloud search");
        let hits = block_on(hits).expect("answer").expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].doc_id, doc_id);

        let _ = host.0.close_all();
        std::fs::remove_dir_all(dir).expect("clean up");
    }
}
