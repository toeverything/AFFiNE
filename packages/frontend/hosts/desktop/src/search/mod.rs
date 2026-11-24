//! Block search of the workspaces that the windows show.
//!
//! A workspace gets a worker thread at the first search in it. The worker owns the block index
//! and a read-only connection to the workspace database, so a search and a document write
//! never wait for each other. Before each search the worker makes the index equal to the
//! database. The index file is beside the database, so each account has its own.

mod window;
mod worker;

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

use affine_client::{
    ClientResult,
    block_search::{remove_sidecar, sidecar_path},
    search::BlockSearchHit,
};
use futures::channel::oneshot;
use tokio::runtime::Handle;

pub(crate) use window::{attach, local_db};
use worker::{Search, Worker};

use crate::platform::unix_ms;

/// How long a quit waits for the workers to write their index files.
const QUIT_SAVE: Duration = Duration::from_millis(300);

/// The block search workers of the workspace databases under one directory tree.
pub(crate) struct BlockSearchService {
    runtime: Handle,
    workers: RefCell<BTreeMap<PathBuf, Resident>>,
    /// The workers that write their index file and end. A new worker of the same database
    /// waits for the old one.
    stopping: RefCell<BTreeMap<PathBuf, Worker>>,
}

struct Resident {
    worker: Worker,
    /// The windows that search the workspace.
    windows: BTreeSet<u64>,
}

impl BlockSearchService {
    pub(crate) fn new(runtime: Handle) -> Self {
        Self {
            runtime,
            workers: RefCell::default(),
            stopping: RefCell::default(),
        }
    }

    /// Search the workspace `workspace_id` of database `db` for window `window`. The first
    /// search starts the worker, which loads the index file. Before each search the worker
    /// reads the pages that changed in the database.
    pub(crate) fn search(
        &self,
        db: &Path,
        workspace_id: &str,
        window: u64,
        query: String,
    ) -> oneshot::Receiver<ClientResult<Vec<BlockSearchHit>>> {
        let (reply, hits) = oneshot::channel();
        let mut workers = self.workers.borrow_mut();
        let resident = workers.entry(db.to_owned()).or_insert_with(|| Resident {
            worker: Worker::start(
                db.to_owned(),
                workspace_id.to_owned(),
                self.runtime.clone(),
                self.stopping.borrow_mut().remove(db),
            ),
            windows: BTreeSet::new(),
        });
        resident.windows.insert(window);
        // A newer search replaces an unstarted one in the mailbox.
        resident.worker.send(Search { query, reply });
        hits
    }

    /// Window `window` left the workspace that it searched. A worker writes its index file
    /// and ends when no window searches its workspace.
    pub(crate) fn release_window(&self, window: u64) {
        let mut workers = self.workers.borrow_mut();
        let unused: Vec<PathBuf> = workers
            .iter_mut()
            .filter_map(|(db, resident)| {
                (resident.windows.remove(&window) && resident.windows.is_empty())
                    .then(|| db.clone())
            })
            .collect();
        let mut stopping = self.stopping.borrow_mut();
        stopping.retain(|_, worker| !worker.is_finished());
        for db in unused {
            if let Some(resident) = workers.remove(&db) {
                stopping.insert(db, resident.worker.stop());
            }
        }
    }

    /// End the worker of `db` without a write, and delete the index file.
    pub(crate) fn discard(&self, db: &Path) {
        let resident = self.workers.borrow_mut().remove(db);
        let stopping = self.stopping.borrow_mut().remove(db);
        for worker in resident
            .map(|resident| resident.worker)
            .into_iter()
            .chain(stopping)
        {
            worker.delete();
        }
        if let Err(error) = remove_sidecar(&sidecar_path(db)) {
            eprintln!("AFFiNE could not delete a search index: {error}");
        }
    }

    /// End every worker whose database is in directory `dir` without a write, and delete
    /// their index files.
    pub(crate) fn discard_dir(&self, dir: &Path) {
        let inside = |db: &&PathBuf| db.parent() == Some(dir);
        let open: Vec<PathBuf> = self
            .workers
            .borrow()
            .keys()
            .filter(inside)
            .chain(self.stopping.borrow().keys().filter(inside))
            .cloned()
            .collect();
        for db in open {
            self.discard(&db);
        }
    }

    /// Let every worker write its index file and close its database, and wait at most
    /// [`QUIT_SAVE`] for all of them. A worker that is not done by then ends without the
    /// write and keeps the index file that it has.
    pub(crate) fn shut_down(&self) {
        let residents = std::mem::take(&mut *self.workers.borrow_mut());
        let stopping = std::mem::take(&mut *self.stopping.borrow_mut());
        let workers: Vec<Worker> = residents
            .into_values()
            .map(|resident| resident.worker.stop())
            .chain(stopping.into_values())
            .collect();
        let deadline = unix_ms().saturating_add(QUIT_SAVE.as_millis() as i64);
        for worker in workers {
            let left = u64::try_from(deadline.saturating_sub(unix_ms())).unwrap_or(0);
            if worker.wait(Duration::from_millis(left)) {
                worker.join();
            } else {
                worker.abandon();
            }
        }
    }
}

#[cfg(test)]
impl BlockSearchService {
    /// Wait until every active worker has answered its latest search.
    pub(crate) fn wait_idle(&self) {
        for resident in self.workers.borrow().values() {
            resident.worker.wait_idle();
        }
    }

    /// Wait until every worker that stops ended.
    pub(crate) fn join_stopped(&self) {
        for worker in std::mem::take(&mut *self.stopping.borrow_mut()).into_values() {
            worker.join();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
