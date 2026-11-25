//! Block search of the mounted workspace.
//!
//! A mount reads nothing for search. The first block search of the mount starts one thread that
//! owns the block index and a read-only connection to the workspace database, so a search and
//! the writes of the bridge never wait for each other, and the UI thread never decodes a page.
//! Before each search the thread makes the index equal to the database
//! (`WorkspaceBlockIndex::reconcile`): it reads only the pages whose clock changed, one page at
//! a time, and an unload or a switch stops it between two reads. Of the searches that wait, it
//! answers only the last one.
//!
//! The index file `<id>.memidx` lies beside `<id>.db`. The thread writes it after it answered a
//! search that found changed pages. A switch to another workspace and a memory warning end the
//! thread and free the index. The next search starts a thread again, which loads the file and
//! reads only the pages that changed since.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    thread::JoinHandle,
};

use affine_client::{
    ClientError, ClientResult,
    block_search::{BlockIndexOptions, WorkspaceBlockIndex, remove_sidecar, sidecar_path},
    search::BlockSearchHit,
};
use affine_store::sqlite::{SqliteDocStorage, resolve_workspace_db_path};
use tokio::{runtime::Handle, sync::oneshot};

use crate::state::{BlockSearch, BlockSearchFuture, BlockSearchState};

/// Recall of the mobile index. Pinyin readings of every Han term would grow the index of a
/// Chinese workspace several times, so the mobile index matches written text, with prefixes and
/// typos.
pub(crate) const MOBILE_INDEX_OPTIONS: BlockIndexOptions = BlockIndexOptions {
    pinyin: false,
    prefix: true,
    fuzzy: true,
};

/// What the worker does with its index file when it ends.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum ExitMode {
    /// Write the index file.
    Persist,
    /// Leave the index file as it is.
    SkipPersist,
    /// Delete the index file.
    DeleteSidecar,
}

type Reply = oneshot::Sender<ClientResult<Vec<BlockSearchHit>>>;

struct Search {
    query: String,
    reply: Reply,
}

struct MailboxState {
    pending: Option<Search>,
    busy: bool,
    closed: bool,
}

/// Single-slot latest-wins mailbox: a newer search supersedes an unstarted one.
struct Mailbox {
    state: Mutex<MailboxState>,
    wake: Condvar,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl Mailbox {
    fn new() -> Self {
        Self {
            state: Mutex::new(MailboxState {
                pending: None,
                busy: false,
                closed: false,
            }),
            wake: Condvar::new(),
        }
    }

    fn send(&self, search: Search) -> Result<(), Search> {
        let (result, replaced) = {
            let mut state = lock(&self.state);
            if state.closed {
                (Err(search), None)
            } else {
                let old = state.pending.replace(search);
                self.wake.notify_one();
                (Ok(()), old)
            }
        };
        drop(replaced);
        result
    }

    fn take(&self) -> Option<Search> {
        let mut state = lock(&self.state);
        loop {
            if let Some(search) = state.pending.take() {
                state.busy = true;
                return Some(search);
            }
            if state.closed {
                return None;
            }
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        self.wake.notify_all();
    }

    fn cancel(&self) {
        let dropped = {
            let mut state = lock(&self.state);
            state.closed = true;
            let pending = state.pending.take();
            self.wake.notify_all();
            pending
        };
        drop(dropped);
    }
}

struct FinishBusy<'a>(&'a Mailbox);

impl Drop for FinishBusy<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.busy = false;
        self.0.wake.notify_all();
    }
}

/// Shared cancellation and exit control of a worker and the earlier stopping worker it waits on.
struct WorkerControl {
    mailbox: Mailbox,
    /// Sending on it stops the database read that runs.
    cancel: Mutex<Option<oneshot::Sender<()>>>,
    exit: AtomicU8,
    previous: Mutex<Option<Arc<WorkerControl>>>,
}

impl WorkerControl {
    fn new(cancel: oneshot::Sender<()>, previous: Option<Arc<WorkerControl>>) -> Arc<Self> {
        Arc::new(Self {
            mailbox: Mailbox::new(),
            cancel: Mutex::new(Some(cancel)),
            exit: AtomicU8::new(ExitMode::Persist as u8),
            previous: Mutex::new(previous),
        })
    }

    fn cancel_self(&self) {
        self.mailbox.cancel();
        let cancel = lock(&self.cancel).take();
        if let Some(cancel) = cancel {
            let _ = cancel.send(());
        }
    }

    fn clear_previous(&self) {
        let dropped = lock(&self.previous).take();
        drop(dropped);
    }
}

fn propagate_delete(start: &Arc<WorkerControl>) {
    let mut current = Some(start.clone());
    while let Some(control) = current {
        control
            .exit
            .store(ExitMode::DeleteSidecar as u8, Ordering::Release);
        control.cancel_self();
        current = lock(&control.previous).clone();
    }
}

fn propagate_abandon(start: &Arc<WorkerControl>) {
    let mut current = Some(start.clone());
    while let Some(control) = current {
        let _ = control.exit.compare_exchange(
            ExitMode::Persist as u8,
            ExitMode::SkipPersist as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        control.cancel_self();
        current = lock(&control.previous).clone();
    }
}

/// The database of the mount and the runtime of its connection pool.
#[derive(Clone)]
struct Target {
    db: PathBuf,
    workspace_id: String,
    runtime: Handle,
}

struct Searcher {
    target: Option<Target>,
    worker: Option<Worker>,
    stopping: BTreeMap<PathBuf, Worker>,
    unload_epoch: Arc<AtomicU64>,
}

impl Default for Searcher {
    fn default() -> Self {
        Self {
            target: None,
            worker: None,
            stopping: BTreeMap::new(),
            unload_epoch: Arc::new(AtomicU64::new(0)),
        }
    }
}

struct PendingSearch {
    receiver: oneshot::Receiver<ClientResult<Vec<BlockSearchHit>>>,
    fatal_failed: Arc<AtomicBool>,
    unload_epoch: Arc<AtomicU64>,
    request_epoch: u64,
}

impl Searcher {
    fn search(&mut self, query: String) -> Option<PendingSearch> {
        let target = self.target.clone()?;
        self.stopping.retain(|_, worker| !worker.has_ended());
        // A thread that ended on its own answers nothing. Start another one.
        if self.worker.as_ref().is_some_and(Worker::has_ended) {
            self.end_worker(false);
        }
        let db = target.db.clone();
        let worker = self
            .worker
            .get_or_insert_with(|| Worker::start(target.clone(), self.stopping.remove(&db)));
        let (reply, receiver) = oneshot::channel();
        let search = Search { query, reply };
        let worker = match worker.send(search) {
            Ok(()) => worker,
            Err(returned) => {
                self.end_worker(false);
                let worker = self
                    .worker
                    .get_or_insert_with(|| Worker::start(target, self.stopping.remove(&db)));
                let _ = worker.send(returned);
                worker
            }
        };
        Some(PendingSearch {
            receiver,
            fatal_failed: worker.fatal_failed.clone(),
            unload_epoch: self.unload_epoch.clone(),
            request_epoch: self.unload_epoch.load(Ordering::Acquire),
        })
    }

    /// End the active worker and move it into `stopping`. When `cancel_now` is true (memory
    /// warning), any in-flight reconcile cancels immediately without persisting.
    fn end_worker(&mut self, cancel_now: bool) {
        if let Some(worker) = self.worker.take() {
            let db = worker.db.clone();
            let stopped = if cancel_now {
                worker.abandon()
            } else {
                worker.stop()
            };
            if let Some(previous) = self.stopping.insert(db, stopped) {
                previous.abandon_and_join();
            }
        }
    }

    fn take_discard_workers(&mut self, db: &Path) -> Vec<Worker> {
        self.unload_epoch.fetch_add(1, Ordering::AcqRel);
        let mut workers = Vec::new();
        if self.worker.as_ref().is_some_and(|worker| worker.db == db)
            && let Some(worker) = self.worker.take()
        {
            workers.push(worker);
        }
        if let Some(worker) = self.stopping.remove(db) {
            workers.push(worker);
        }
        workers
    }

    fn take_all_workers(&mut self) -> Vec<Worker> {
        self.unload_epoch.fetch_add(1, Ordering::AcqRel);
        self.target = None;
        let mut workers = Vec::new();
        if let Some(worker) = self.worker.take() {
            workers.push(worker);
        }
        workers.extend(std::mem::take(&mut self.stopping).into_values());
        workers
    }
}

/// The block search of the mounts of one [`super::HostSyncBridge`].
#[derive(Default)]
pub(super) struct MountSearch {
    searcher: Rc<RefCell<Searcher>>,
}

impl MountSearch {
    /// The source of the mount of database `db`. Nothing is read before its first search.
    pub(super) fn attach(&self, db: PathBuf, workspace_id: &str, runtime: Handle) -> BlockSearch {
        let mut searcher = self.searcher.borrow_mut();
        searcher.end_worker(false);
        searcher.target = Some(Target {
            db,
            workspace_id: workspace_id.to_owned(),
            runtime,
        });
        let searcher = Rc::downgrade(&self.searcher);
        Rc::new(move |query| -> BlockSearchFuture {
            let pending = searcher
                .upgrade()
                .and_then(|searcher| searcher.borrow_mut().search(query));
            Box::pin(async move {
                let Some(pending) = pending else {
                    return Ok(Vec::new());
                };
                match pending.receiver.await {
                    Ok(result) => result,
                    Err(_) => {
                        let ended = pending.fatal_failed.load(Ordering::Acquire)
                            || pending.unload_epoch.load(Ordering::Acquire)
                                != pending.request_epoch;
                        if ended {
                            Err(ClientError::Store("block search ended".into()))
                        } else {
                            Err(ClientError::Host("block search canceled".into()))
                        }
                    }
                }
            })
        })
    }

    /// Bind the host discard callback when absent and drain any queued workspace discards.
    pub(super) fn sync_discards(&self, base_dir: &Path, block_search: &mut BlockSearchState) {
        if !block_search.has_discard_sink() {
            self.bind_discard(base_dir, block_search);
        } else {
            self.drain_discards(base_dir, block_search);
        }
    }

    /// Attach a synchronous sidecar-discard callback to `block_search` and drain queued discards.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn bind_discard(&self, base_dir: &Path, block_search: &mut BlockSearchState) {
        let searcher = Rc::downgrade(&self.searcher);
        let base_dir = base_dir.to_path_buf();
        let sink: Rc<dyn Fn(&str, &str)> = Rc::new(move |peer_dir, space_id| {
            if let Some(searcher) = searcher.upgrade()
                && let Ok(db) =
                    resolve_workspace_db_path(&base_dir, "workspace", peer_dir, space_id)
            {
                discard_with_searcher(&searcher, &db);
            }
        });
        block_search.set_discard_sink(Some(sink));
    }

    /// Drain any discards queued before the bridge bound its sink.
    pub(super) fn drain_discards(&self, base_dir: &Path, block_search: &mut BlockSearchState) {
        for (peer_dir, space_id) in block_search.take_pending_discards() {
            self.discard_workspace(base_dir, &peer_dir, &space_id);
        }
    }

    /// Cancel workers for `(peer_dir, space_id)` and delete `<space_id>.memidx`.
    pub(super) fn discard_workspace(&self, base_dir: &Path, peer_dir: &str, space_id: &str) {
        if let Ok(db) = resolve_workspace_db_path(base_dir, "workspace", peer_dir, space_id) {
            self.discard(&db);
        }
    }

    /// Cancel every active and stopping worker of `db` and delete its `<id>.memidx` sidecar.
    pub(super) fn discard(&self, db: &Path) {
        discard_with_searcher(&self.searcher, db);
    }

    /// The mount left: its thread stops.
    pub(super) fn release(&self) {
        let mut searcher = self.searcher.borrow_mut();
        searcher.unload_epoch.fetch_add(1, Ordering::AcqRel);
        searcher.end_worker(false);
        searcher.target = None;
    }

    /// Free the index of the mount on memory warning. The next search loads it again.
    pub(super) fn unload(&self) {
        let mut searcher = self.searcher.borrow_mut();
        searcher.unload_epoch.fetch_add(1, Ordering::AcqRel);
        searcher.end_worker(true);
    }

    /// Stop and join all active and stopping search workers before closing SQLite handles.
    pub(super) fn shut_down(&self) {
        let workers = self.searcher.borrow_mut().take_all_workers();
        for worker in workers {
            worker.abandon_and_join();
        }
    }

    /// Whether a thread holds an index.
    pub(super) fn is_loaded(&self) -> bool {
        self.searcher.borrow().worker.is_some()
    }
}

fn discard_with_searcher(searcher: &RefCell<Searcher>, db: &Path) {
    let workers = searcher.borrow_mut().take_discard_workers(db);
    for worker in workers {
        worker.delete();
    }
    if let Err(error) = remove_sidecar(&sidecar_path(db)) {
        eprintln!("AFFiNE could not delete a search index: {error}");
    }
}

impl Drop for MountSearch {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// A worker that stops when its mailbox closes or its cancel signal fires.
struct Worker {
    db: PathBuf,
    control: Arc<WorkerControl>,
    fatal_failed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Start the thread of `target`. It first waits for `previous`, which can still write the
    /// index file of the same database.
    fn start(target: Target, previous: Option<Worker>) -> Self {
        let (cancel, cancelled) = oneshot::channel();
        let previous_control = previous.as_ref().map(|worker| worker.control.clone());
        let control = WorkerControl::new(cancel, previous_control);
        let fatal_failed = Arc::new(AtomicBool::new(false));
        let db = target.db.clone();
        let thread = std::thread::Builder::new()
            .name("affine-block-search".into())
            .spawn({
                let control = control.clone();
                let fatal_failed = fatal_failed.clone();
                move || {
                    if let Some(previous) = previous {
                        previous.join();
                    }
                    control.clear_previous();
                    run(&target, &control, cancelled, &fatal_failed);
                    control.mailbox.cancel();
                }
            })
            .map_err(|error| eprintln!("AFFiNE could not start block search: {error}"))
            .ok();
        if thread.is_none() {
            fatal_failed.store(true, Ordering::Release);
            control.mailbox.cancel();
        }
        Self {
            db,
            control,
            fatal_failed,
            thread,
        }
    }

    fn send(&self, search: Search) -> Result<(), Search> {
        self.control.mailbox.send(search)
    }

    fn stop(self) -> Self {
        self.control.mailbox.close();
        self
    }

    fn abandon(self) -> Self {
        propagate_abandon(&self.control);
        self
    }

    fn join(self) {
        if let Some(thread) = self.stop().thread {
            let _ = thread.join();
        }
    }

    fn abandon_and_join(self) {
        propagate_abandon(&self.control);
        if let Some(thread) = self.thread {
            let _ = thread.join();
        }
    }

    fn delete(self) {
        propagate_delete(&self.control);
        self.join();
    }

    /// Whether the thread ended or did not start.
    fn has_ended(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

fn run(
    target: &Target,
    control: &WorkerControl,
    mut cancelled: oneshot::Receiver<()>,
    fatal_failed: &AtomicBool,
) {
    let exit_mode = || control.exit.load(Ordering::Acquire);
    let persists = || exit_mode() == ExitMode::Persist as u8;
    let sidecar = sidecar_path(&target.db);
    if !persists() {
        if exit_mode() == ExitMode::DeleteSidecar as u8 {
            let _ = remove_sidecar(&sidecar);
        }
        return;
    }
    let Ok(mut index) = WorkspaceBlockIndex::open(Some(sidecar.clone()), MOBILE_INDEX_OPTIONS)
    else {
        fatal_failed.store(true, Ordering::Release);
        return;
    };
    // The connection pool of the database starts its tasks on the runtime.
    let _runtime = target.runtime.enter();
    // The bridge writes the database. This connection only reads it.
    let storage = SqliteDocStorage::open_read_only(target.db.to_string_lossy());
    while let Some(Search { query, reply }) = control.mailbox.take() {
        let _busy = FinishBusy(&control.mailbox);
        if reply.is_closed() {
            continue;
        }
        if !persists() {
            break;
        }
        // Make the index equal to the database. A failed read keeps the index as it is.
        let ended = target.runtime.block_on(async {
            tokio::select! {
                _ = index.reconcile(&storage, &target.workspace_id) => false,
                _ = &mut cancelled => true,
            }
        });
        if ended || !persists() {
            break;
        }
        if reply.is_closed() {
            continue;
        }
        let _ = reply.send(index.search(&query));
        if !persists() {
            break;
        }
        // Mobile systems end a hidden app without notice, so the file follows each change.
        if let Err(error) = index.persist() {
            eprintln!("AFFiNE could not write a search index: {error}");
        }
        if exit_mode() == ExitMode::DeleteSidecar as u8 {
            let _ = remove_sidecar(&sidecar);
            break;
        }
    }
    target.runtime.block_on(storage.close());
    match exit_mode() {
        mode if mode == ExitMode::Persist as u8 => {
            if let Err(error) = index.persist() {
                eprintln!("AFFiNE could not write a search index: {error}");
            }
            if exit_mode() == ExitMode::DeleteSidecar as u8 {
                let _ = remove_sidecar(&sidecar);
            }
        }
        mode if mode == ExitMode::DeleteSidecar as u8 => {
            let _ = remove_sidecar(&sidecar);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use affine_client::{HostBridge, SqliteSyncHost, SqliteWorkspaceStore};
    use affine_store::{
        AccountScope, CanonicalOrigin,
        workspace_db::{
            PendingDocUpdate,
            root_doc::{PageIdSource, WorkspaceRootDoc},
        },
    };
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        MobileLocale, MobileShellView,
        host_sync_bridge::{HostSyncBridge, LocalWorkspace, StoreRuntime},
        register_mobile_fonts, seed_showcase_state,
    };

    fn fresh_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mobile-block-search-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn seed_page_db(runtime: &Handle, db: &Path, workspace: &str, doc: &str, text: &str) {
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        runtime.block_on(async {
            let storage = SqliteDocStorage::new(db.to_string_lossy());
            storage.connect().await.unwrap();
            let stored = storage.get_doc_readonly(workspace).await.unwrap();
            let stored = stored.map(|record| record.bin).unwrap_or_default();
            let mut root = WorkspaceRootDoc::from_update_v1(workspace, 77, &stored).unwrap();
            root.initialize_meta().unwrap();
            root.create_page(PageIdSource::Explicit(doc), doc, 1_000)
                .unwrap();
            let mut page = PageDocSession::new(doc, 78).unwrap();
            page.add_block("page", BlockSpec::Page { title: doc.into() }, None, None, 1)
                .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("page"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: text.into(),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
            let updates = [
                (workspace, root.encode_update_v1().unwrap()),
                (doc, page.encode_update_v1().unwrap()),
            ]
            .map(|(doc_id, update)| PendingDocUpdate {
                doc_id: doc_id.to_owned(),
                update,
            });
            storage
                .push_updates_batch(&updates, None, 1_000)
                .await
                .unwrap();
            storage.close().await;
        });
    }

    #[test]
    fn a_search_replaces_a_thread_that_ended_on_its_own() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let dir = fresh_dir("ended");
        let ended = std::thread::spawn(|| ());
        while !ended.is_finished() {
            std::thread::yield_now();
        }
        let db = dir.join("absent.db");
        for thread in [Some(ended), None] {
            let control = WorkerControl::new(oneshot::channel().0, None);
            control.mailbox.cancel();
            let mut searcher = Searcher {
                target: Some(Target {
                    db: db.clone(),
                    workspace_id: "ws".into(),
                    runtime: runtime.handle().clone(),
                }),
                worker: Some(Worker {
                    db: db.clone(),
                    control,
                    fatal_failed: Arc::new(AtomicBool::new(false)),
                    thread,
                }),
                ..Searcher::default()
            };
            let pending = searcher.search("quasar".into()).unwrap();
            let hits = pending
                .receiver
                .blocking_recv()
                .expect("a live thread answers");
            assert!(hits.unwrap().is_empty());
            for worker in searcher.take_all_workers() {
                worker.abandon_and_join();
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mailbox_keeps_only_the_latest_query_across_a_72_query_burst() {
        let mailbox = Mailbox::new();
        let mut receivers =
            Vec::<oneshot::Receiver<ClientResult<Vec<BlockSearchHit>>>>::with_capacity(72);
        for index in 0..72 {
            let (reply, receiver) = oneshot::channel();
            assert!(
                mailbox
                    .send(Search {
                        query: format!("query-{index}"),
                        reply,
                    })
                    .is_ok()
            );
            receivers.push(receiver);
            if index > 0 {
                assert!(matches!(
                    receivers[index - 1].try_recv(),
                    Err(oneshot::error::TryRecvError::Closed)
                ));
            }
        }
        let latest = mailbox.take().expect("latest query");
        assert_eq!(latest.query, "query-71");
        assert!(!latest.reply.is_closed());
        drop(FinishBusy(&mailbox));
        mailbox.close();
        assert!(mailbox.take().is_none());
    }

    #[test]
    fn burst_of_72_searches_answers_the_final_query_without_dropping_it() {
        let dir = fresh_dir("burst-72");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let db = dir.join("ws.db");
        seed_page_db(runtime.handle(), &db, "ws", "doc-a", "alpha quasar");
        seed_page_db(runtime.handle(), &db, "ws", "doc-b", "final supernova");

        let mount = MountSearch::default();
        let search = mount.attach(db, "ws", runtime.handle().clone());
        let mut pending = Vec::with_capacity(71);
        for _ in 0..71 {
            pending.push(search("quasar".into()));
        }
        let last = search("supernova".into());
        let hits = runtime.block_on(last).expect("final query must succeed");
        let docs: Vec<_> = hits.into_iter().map(|hit| hit.doc_id).collect();
        assert_eq!(docs, ["doc-b"]);

        // Canceled queries resolve as `block search canceled`, never as a fatal store error.
        for fut in pending {
            if let Err(err) = runtime.block_on(fut) {
                assert_eq!(err, ClientError::Host("block search canceled".into()));
            }
        }
        mount.shut_down();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_and_abandon_propagate_through_chained_previous_workers_and_discard_removes_sidecar() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let dir = fresh_dir("chain-discard");
        let db = dir.join("ws.db");
        let sidecar = sidecar_path(&db);

        let blocked_worker = |expected_exit: ExitMode| {
            let (cancel, cancelled) = oneshot::channel();
            let (exited_tx, exited_rx) = mpsc::channel();
            let control = WorkerControl::new(cancel, None);
            let saw_cancel = Arc::new(AtomicBool::new(false));
            let saw_exit = Arc::new(AtomicU8::new(ExitMode::Persist as u8));
            let thread = std::thread::spawn({
                let control = control.clone();
                let saw_cancel = saw_cancel.clone();
                let saw_exit = saw_exit.clone();
                move || {
                    let _ = cancelled.blocking_recv();
                    saw_cancel.store(true, Ordering::Release);
                    saw_exit.store(control.exit.load(Ordering::Acquire), Ordering::Release);
                    assert_eq!(control.exit.load(Ordering::Acquire), expected_exit as u8);
                    let _ = exited_tx.send(());
                }
            });
            let worker = Worker {
                db: db.clone(),
                control,
                fatal_failed: Arc::new(AtomicBool::new(false)),
                thread: Some(thread),
            };
            (worker, saw_cancel, saw_exit, exited_rx)
        };

        let target = Target {
            db: db.clone(),
            workspace_id: "ws".into(),
            runtime: runtime.handle().clone(),
        };

        // Chain W1 <- W2 <- W3 with delete: cancels W1 and deletes any sidecar without hanging.
        std::fs::write(&sidecar, b"stale").unwrap();
        let (w1, w1_canceled, w1_exit, w1_exited) = blocked_worker(ExitMode::DeleteSidecar);
        let w2 = Worker::start(target.clone(), Some(w1));
        let w3 = Worker::start(target.clone(), Some(w2));
        w3.delete();
        let _ = remove_sidecar(&sidecar);
        assert!(w1_exited.recv_timeout(Duration::from_secs(2)).is_ok());
        assert!(w1_canceled.load(Ordering::Acquire));
        assert_eq!(
            w1_exit.load(Ordering::Acquire),
            ExitMode::DeleteSidecar as u8
        );
        assert!(!sidecar.exists());

        // Chain W1 <- W2 with abandon: cancels W1 and sets SkipPersist without writing sidecar.
        let (w1, w1_canceled, w1_exit, w1_exited) = blocked_worker(ExitMode::SkipPersist);
        let w1_control = w1.control.clone();
        let w2 = Worker::start(target, Some(w1));
        w2.abandon_and_join();
        assert!(w1_exited.recv_timeout(Duration::from_secs(2)).is_ok());
        assert!(w1_canceled.load(Ordering::Acquire));
        assert_eq!(w1_exit.load(Ordering::Acquire), ExitMode::SkipPersist as u8);
        assert_eq!(
            w1_control.exit.load(Ordering::Acquire),
            ExitMode::SkipPersist as u8
        );
        assert!(!sidecar.exists());

        // Cloud account sign-out / workspace removal synchronously discards `.memidx`.
        let server_dir = "https_app.affine.pro";
        let cloud_db =
            resolve_workspace_db_path(&dir, "workspace", server_dir, "ws-cloud").unwrap();
        let cloud_sidecar = sidecar_path(&cloud_db);
        seed_page_db(
            runtime.handle(),
            &cloud_db,
            "ws-cloud",
            "d1",
            "secret quasar",
        );
        let mount = MountSearch::default();
        let search = mount.attach(cloud_db.clone(), "ws-cloud", runtime.handle().clone());
        assert_eq!(runtime.block_on(search("quasar".into())).unwrap().len(), 1);
        let control = mount
            .searcher
            .borrow()
            .worker
            .as_ref()
            .unwrap()
            .control
            .clone();
        {
            let mut state = lock(&control.mailbox.state);
            while state.busy || state.pending.is_some() {
                state = control
                    .mailbox
                    .wake
                    .wait(state)
                    .unwrap_or_else(|poison| poison.into_inner());
            }
        }
        assert!(cloud_sidecar.exists());

        let mut app_state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-08");
        mount.bind_discard(&dir, &mut app_state.block_search);
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice".into(),
        };
        app_state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
        app_state.cloud.accounts.get_mut(&scope).unwrap().server_id = server_dir.to_owned();
        app_state.add_joined_workspace(&scope, "ws-cloud", Some("Cloud WS".into()));
        app_state.remove_account_and_cloud_workspaces(&scope, false, 10.0);
        assert!(!cloud_sidecar.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    struct TestRuntime(Arc<tokio::runtime::Runtime>);

    impl StoreRuntime for TestRuntime {
        fn open_store(
            &self,
            base_dir: &Path,
            peer: &str,
            space_id: &str,
        ) -> ClientResult<SqliteWorkspaceStore> {
            self.0.block_on(SqliteWorkspaceStore::open(
                base_dir,
                "workspace",
                peer,
                space_id,
            ))
        }

        fn sync_host(
            &self,
            store: Arc<SqliteWorkspaceStore>,
            transport: Arc<Mutex<dyn HostBridge + Send>>,
            url: String,
        ) -> SqliteSyncHost {
            SqliteSyncHost::new(store, transport, url, self.0.handle().clone())
        }
    }

    #[test]
    fn host_sync_bridge_drop_stops_active_search_before_closing_sqlite() {
        let dir = fresh_dir("drop-order");
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap(),
        );
        let db = resolve_workspace_db_path(&dir, "workspace", "local", "ws-drop").unwrap();
        seed_page_db(
            runtime.handle(),
            &db,
            "ws-drop",
            "doc-1",
            "quasar drop order",
        );

        let state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-08");
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let window_slot = Rc::new(RefCell::new(None));
        let slot = window_slot.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).unwrap();
            let wh = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap();
            *slot.borrow_mut() = Some(wh);
        });
        let window = window_slot.borrow_mut().take().unwrap();
        platform.run_until_parked();

        let mut bridge = Some(HostSyncBridge::new(
            Box::new(TestRuntime(runtime.clone())),
            &dir,
        ));
        let search_source = app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    let entries = [LocalWorkspace {
                        space_id: "ws-drop".into(),
                        name: "Drop Test".into(),
                    }];
                    bridge
                        .as_mut()
                        .unwrap()
                        .mount(shell, &entries, 1_000, cx)
                        .unwrap();
                    shell.state.block_search.source.clone().unwrap()
                })
                .unwrap()
        });

        // Dispatch a live search so the search worker thread and its SQLite handle are active,
        // then drop `HostSyncBridge` immediately while search may still be active.
        let pending = search_source("quasar".into());
        assert!(bridge.as_ref().unwrap().block_search_loaded());
        drop(bridge);
        drop(pending);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
