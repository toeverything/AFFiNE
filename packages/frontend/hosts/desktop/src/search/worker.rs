//! The thread that owns the block index of one workspace database.

use std::{
    path::PathBuf,
    pin::pin,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicU8, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread::JoinHandle,
    time::Duration,
};

use affine_client::{
    ClientResult,
    block_search::{BlockIndexOptions, WorkspaceBlockIndex, remove_sidecar, sidecar_path},
    search::BlockSearchHit,
};
use affine_store::sqlite::SqliteDocStorage;
use futures::{
    channel::oneshot,
    future::{Either, select},
};
use tokio::runtime::Handle;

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

pub(super) struct Search {
    pub(super) query: String,
    pub(super) reply: oneshot::Sender<ClientResult<Vec<BlockSearchHit>>>,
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

    fn send(&self, search: Search) {
        let replaced = {
            let mut state = lock(&self.state);
            if state.closed {
                Some(search)
            } else {
                let old = state.pending.replace(search);
                self.wake.notify_one();
                old
            }
        };
        drop(replaced);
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

    #[cfg(test)]
    fn wait_idle(&self) {
        let mut state = lock(&self.state);
        while state.pending.is_some() || state.busy {
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(|poison| poison.into_inner());
        }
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

pub(super) struct Worker {
    control: Arc<WorkerControl>,
    /// It closes when the thread closed the database and finished its index file.
    done: Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Start the worker of database `db`. It first waits for `previous`, the worker of the
    /// same database that still writes its index file.
    pub(super) fn start(
        db: PathBuf,
        workspace_id: String,
        runtime: Handle,
        previous: Option<Worker>,
    ) -> Self {
        let (cancel, cancelled) = oneshot::channel();
        let (finished, done) = mpsc::channel();
        let previous_control = previous.as_ref().map(|worker| worker.control.clone());
        let control = WorkerControl::new(cancel, previous_control);
        let thread = std::thread::Builder::new()
            .name("affine-block-search".into())
            .spawn({
                let control = control.clone();
                move || {
                    if let Some(previous) = previous {
                        previous.join();
                    }
                    control.clear_previous();
                    run(db, &workspace_id, &runtime, &control, cancelled);
                    control.mailbox.cancel();
                    drop(finished);
                }
            })
            .map_err(|error| eprintln!("AFFiNE could not start block search: {error}"))
            .ok();
        if thread.is_none() {
            control.mailbox.cancel();
        }
        Self {
            control,
            done,
            thread,
        }
    }

    /// Put `search` in the single-slot mailbox, replacing any unstarted earlier search.
    pub(super) fn send(&self, search: Search) {
        self.control.mailbox.send(search);
    }

    /// Let the worker answer its latest pending search, write its index file, and end.
    pub(super) fn stop(self) -> Self {
        self.control.mailbox.close();
        self
    }

    pub(super) fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Wait at most `budget` until the worker closed its database and finished its index
    /// file.
    pub(super) fn wait(&self, budget: Duration) -> bool {
        matches!(
            self.done.recv_timeout(budget),
            Err(RecvTimeoutError::Disconnected)
        )
    }

    /// Wait until the thread of the stopped worker ended.
    pub(super) fn join(self) {
        if let Some(thread) = self.stop().thread {
            let _ = thread.join();
        }
    }

    /// End the worker and any earlier worker it waits on, delete its index file, and wait.
    pub(super) fn delete(self) {
        propagate_delete(&self.control);
        self.join();
    }

    /// End the worker and any earlier worker it waits on without writing an index file, and
    /// do not wait for it. A worker that deletes its index file still deletes it.
    pub(super) fn abandon(self) {
        propagate_abandon(&self.control);
    }
}

fn run(
    db: PathBuf,
    workspace_id: &str,
    runtime: &Handle,
    control: &WorkerControl,
    mut cancelled: oneshot::Receiver<()>,
) {
    let exit_mode = || control.exit.load(Ordering::Acquire);
    let persists = || exit_mode() == ExitMode::Persist as u8;
    let sidecar = sidecar_path(&db);
    if !persists() {
        // The worker was ended before it started.
        if exit_mode() == ExitMode::DeleteSidecar as u8 {
            let _ = remove_sidecar(&sidecar);
        }
        return;
    }
    let Ok(mut index) =
        WorkspaceBlockIndex::open(Some(sidecar.clone()), BlockIndexOptions::default())
    else {
        return;
    };
    // The connection pool of the database starts its tasks on the runtime.
    let _runtime = runtime.enter();
    // The window sessions write the database. This connection only reads it.
    let storage = SqliteDocStorage::open_read_only(db.to_string_lossy());
    while let Some(Search { query, reply }) = control.mailbox.take() {
        let _busy = FinishBusy(&control.mailbox);
        if reply.is_canceled() {
            continue;
        }
        if !persists() {
            break;
        }
        // Make the index equal to the database. A failed read keeps the index as it is.
        let ended = {
            let read = pin!(index.reconcile(&storage, workspace_id));
            matches!(
                runtime.block_on(select(read, &mut cancelled)),
                Either::Right(_)
            )
        };
        if ended {
            break;
        }
        if reply.is_canceled() {
            continue;
        }
        let _ = reply.send(index.search(&query));
    }
    runtime.block_on(storage.close());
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
impl Worker {
    pub(super) fn wait_idle(&self) {
        self.control.mailbox.wait_idle();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use futures::executor::block_on;

    use super::*;

    #[test]
    fn mailbox_keeps_only_the_latest_query_across_a_72_query_burst() {
        let mailbox = Mailbox::new();
        let mut receivers = Vec::with_capacity(72);
        for index in 0..72 {
            let (reply, receiver) = oneshot::channel();
            mailbox.send(Search {
                query: format!("query-{index}"),
                reply,
            });
            receivers.push(receiver);
        }
        for (index, receiver) in receivers[..71].iter_mut().enumerate() {
            assert!(
                matches!(receiver.try_recv(), Err(oneshot::Canceled)),
                "query {index} should be canceled by a newer query"
            );
        }
        let latest = mailbox.take().expect("latest query");
        assert_eq!(latest.query, "query-71");
        assert!(!latest.reply.is_canceled());
        drop(FinishBusy(&mailbox));
        mailbox.close();
        assert!(mailbox.take().is_none());
    }

    #[test]
    fn delete_and_abandon_propagate_through_chained_previous_workers() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir =
            std::env::temp_dir().join(format!("affine-search-worker-chain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("ws.db");
        let sidecar = sidecar_path(&db);

        let blocked_worker = |expected_exit: ExitMode| {
            let (cancel, cancelled) = oneshot::channel();
            let (finished, done) = mpsc::channel();
            let (exited_tx, exited_rx) = mpsc::channel();
            let control = WorkerControl::new(cancel, None);
            let saw_cancel = Arc::new(AtomicBool::new(false));
            let saw_exit = Arc::new(AtomicU8::new(ExitMode::Persist as u8));
            let thread = std::thread::spawn({
                let control = control.clone();
                let saw_cancel = saw_cancel.clone();
                let saw_exit = saw_exit.clone();
                move || {
                    let _ = block_on(cancelled);
                    saw_cancel.store(true, Ordering::Release);
                    saw_exit.store(control.exit.load(Ordering::Acquire), Ordering::Release);
                    assert_eq!(control.exit.load(Ordering::Acquire), expected_exit as u8);
                    drop(finished);
                    let _ = exited_tx.send(());
                }
            });
            let worker = Worker {
                control,
                done,
                thread: Some(thread),
            };
            (worker, saw_cancel, saw_exit, exited_rx)
        };

        // Chain W1 <- W2 <- W3 with delete: cancels W1 and deletes any sidecar without hanging.
        let (w1, w1_canceled, w1_exit, w1_exited) = blocked_worker(ExitMode::DeleteSidecar);
        let w2 = Worker::start(db.clone(), "ws".into(), runtime.handle().clone(), Some(w1));
        let w3 = Worker::start(db.clone(), "ws".into(), runtime.handle().clone(), Some(w2));
        w3.delete();
        assert!(w1_exited.recv_timeout(Duration::from_secs(2)).is_ok());
        assert!(w1_canceled.load(Ordering::Acquire));
        assert_eq!(
            w1_exit.load(Ordering::Acquire),
            ExitMode::DeleteSidecar as u8
        );
        assert!(!sidecar.exists());

        // Chain W1 <- W2 with abandon: cancels W1 and sets SkipPersist without writing sidecar.
        let (w1, w1_canceled, w1_exit, w1_exited) = blocked_worker(ExitMode::SkipPersist);
        let w1_done = w1.control.clone();
        let w2 = Worker::start(db.clone(), "ws".into(), runtime.handle().clone(), Some(w1));
        w2.abandon();
        assert!(
            w1_exited.recv_timeout(Duration::from_secs(2)).is_ok(),
            "W1 was not canceled by abandon"
        );
        assert!(w1_canceled.load(Ordering::Acquire));
        assert_eq!(w1_exit.load(Ordering::Acquire), ExitMode::SkipPersist as u8);
        assert_eq!(
            w1_done.exit.load(Ordering::Acquire),
            ExitMode::SkipPersist as u8
        );
        assert!(!sidecar.exists());

        drop(runtime);
        let _ = std::fs::remove_dir_all(dir);
    }
}
