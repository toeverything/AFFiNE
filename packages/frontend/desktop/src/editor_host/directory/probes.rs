//! Load known synced documents and probe cold surface candidates.

use std::collections::{HashMap, HashSet};

#[cfg(not(target_family = "wasm"))]
use std::rc::Rc;

#[cfg(not(target_family = "wasm"))]
use std::{
    fs::{self, File, Metadata},
    io::{Read, Seek, SeekFrom},
    time::SystemTime,
};

#[cfg(not(target_family = "wasm"))]
use blocksuite_playground_doc::session::PageDocSession;

use crate::doc_store::DesktopDocStore;
#[cfg(not(target_family = "wasm"))]
use crate::{sqlite_loader::SqliteLazyBacking, workbench::DesktopShellView};

#[cfg(not(target_family = "wasm"))]
use super::{DesktopDirectory, surface_targets};

#[derive(Default)]
pub(super) struct Probes {
    meta_rev: Option<u64>,
    missing_synced: HashSet<String>,
    synced_retries: HashMap<String, (u64, u8)>,
    synced_pass: u64,
    #[cfg(not(target_family = "wasm"))]
    sqlite: Option<Option<SqliteDiskStamp>>,
    #[cfg(not(target_family = "wasm"))]
    pub(super) surface_targets: HashMap<String, HashSet<String>>,
    #[cfg(not(target_family = "wasm"))]
    surface_retries: HashMap<String, (u64, u8)>,
    #[cfg(not(target_family = "wasm"))]
    surface_pass: u64,
    #[cfg(not(target_family = "wasm"))]
    pub(super) running: bool,
    #[cfg(not(target_family = "wasm"))]
    completed: Option<BatchResult>,
}

#[cfg(not(target_family = "wasm"))]
#[derive(Clone, PartialEq, Eq)]
pub(super) struct SqliteDiskStamp {
    pub(super) database: Option<FileStamp>,
    pub(super) wal: Option<(FileStamp, Option<WalFrames>)>,
}

#[cfg(not(target_family = "wasm"))]
#[derive(Clone, PartialEq, Eq)]
pub(super) struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    identity_and_change: (u64, u64, i64, i64),
}

#[cfg(not(target_family = "wasm"))]
#[derive(Clone, PartialEq, Eq)]
pub(super) struct WalFrames {
    salt: [u8; 8],
    last_checksum: Option<[u8; 8]>,
}

fn record_retry(retries: &mut HashMap<String, (u64, u8)>, id: &str, pass: u64) {
    if let Some((next_pass, attempts)) = retries.get_mut(id) {
        *attempts = attempts.saturating_add(1);
        let stride = 1u64 << u32::from(attempts.saturating_sub(1).min(8));
        *next_pass = pass.saturating_add(stride);
        return;
    }
    retries.insert(id.to_owned(), (pass.saturating_add(1), 1));
}

impl Probes {
    pub(super) fn begin_synced_pass(&mut self) {
        #[cfg(not(target_family = "wasm"))]
        if self.completed.is_some() {
            return;
        }
        self.synced_pass += 1;
    }

    fn check_stamp(&mut self, store: &DesktopDocStore, checked: &mut bool) {
        if *checked {
            return;
        }
        *checked = true;
        let meta_rev = store.derived.meta_rev;
        let meta_changed = self.meta_rev != Some(meta_rev);
        #[cfg(not(target_family = "wasm"))]
        let sqlite = store
            .sqlite_backing
            .as_ref()
            .map(|backing| SqliteDiskStamp::read(&backing.path));
        #[cfg(not(target_family = "wasm"))]
        let disk_changed = self.sqlite.as_ref() != Some(&sqlite);
        #[cfg(target_family = "wasm")]
        let disk_changed = false;

        if meta_changed || disk_changed {
            self.missing_synced.clear();
            self.synced_retries.clear();
            self.meta_rev = Some(meta_rev);
        }

        #[cfg(not(target_family = "wasm"))]
        if disk_changed {
            self.surface_targets.clear();
            self.surface_retries.clear();
            self.completed = None;
            self.sqlite = Some(sqlite);
        } else if meta_changed {
            // Keep cold disk results for unhydrated docs across metadata revisions.
            self.surface_targets
                .retain(|id, _| store.get_doc(id).is_some_and(|entry| !entry.is_hydrated()));
            self.surface_retries
                .retain(|id, _| store.get_doc(id).is_some_and(|entry| !entry.is_hydrated()));
        }
    }

    pub(super) fn load_synced_doc(
        &mut self,
        store: &mut DesktopDocStore,
        checked_stamp: &mut bool,
        doc_id: &str,
    ) -> bool {
        if store
            .get_doc(doc_id)
            .is_some_and(|entry| entry.is_hydrated())
        {
            self.missing_synced.remove(doc_id);
            self.synced_retries.remove(doc_id);
            return true;
        }
        self.check_stamp(store, checked_stamp);
        if self.missing_synced.contains(doc_id)
            || self
                .synced_retries
                .get(doc_id)
                .is_some_and(|&(next_pass, _)| self.synced_pass < next_pass)
        {
            return false;
        }
        #[cfg(all(test, not(target_family = "wasm")))]
        if store.sqlite_backing.is_some() && store.get_doc(doc_id).is_some() {
            super::tests::record_cold_read();
        }
        match store.ensure_doc_hydrated(doc_id) {
            Ok(true) => {
                self.synced_retries.remove(doc_id);
                true
            }
            Ok(false) => {
                self.synced_retries.remove(doc_id);
                self.missing_synced.insert(doc_id.to_owned());
                false
            }
            Err(_) => {
                if store.get_doc(doc_id).is_none_or(|entry| entry.is_loading()) {
                    self.synced_retries.remove(doc_id);
                    self.missing_synced.insert(doc_id.to_owned());
                } else {
                    record_retry(&mut self.synced_retries, doc_id, self.synced_pass);
                }
                false
            }
        }
    }
}

#[cfg(not(target_family = "wasm"))]
const SURFACE_BATCH: usize = 24;

#[cfg(not(target_family = "wasm"))]
struct SurfaceBatch {
    stamp: SqliteDiskStamp,
    backing: SqliteLazyBacking,
    candidates: Vec<String>,
    missing: HashSet<String>,
}

#[cfg(not(target_family = "wasm"))]
struct SurfaceProbe {
    id: String,
    targets: Option<HashSet<String>>,
    owner: Option<(HashSet<String>, Vec<u8>)>,
}

#[cfg(not(target_family = "wasm"))]
struct BatchResult {
    stamp: SqliteDiskStamp,
    probes: Vec<SurfaceProbe>,
}

#[cfg(not(target_family = "wasm"))]
impl SurfaceBatch {
    fn read(self) -> BatchResult {
        let mut missing = self.missing;
        let mut probes = Vec::with_capacity(self.candidates.len());
        for id in self.candidates {
            #[cfg(test)]
            super::tests::record_cold_read();
            let (targets, owner) = match self.backing.load_doc_update(&id) {
                Ok(Some(bytes)) => {
                    let targets = cold_surface_targets(&id, &bytes).unwrap_or_default();
                    let matches: HashSet<_> =
                        missing.extract_if(|id| targets.contains(id)).collect();
                    let owner = (!matches.is_empty()).then_some((matches, bytes));
                    (Some(targets), owner)
                }
                Ok(None) => (Some(HashSet::new()), None),
                Err(_) => (None, None),
            };
            probes.push(SurfaceProbe { id, targets, owner });
            if missing.is_empty() {
                break;
            }
        }
        BatchResult {
            stamp: self.stamp,
            probes,
        }
    }
}

#[cfg(not(target_family = "wasm"))]
impl Probes {
    fn next_batch(
        &self,
        store: &DesktopDocStore,
        missing: &HashSet<String>,
    ) -> Option<SurfaceBatch> {
        if self.running || missing.is_empty() {
            return None;
        }
        let backing = store.sqlite_backing.as_ref()?;
        let stamp = self.sqlite.as_ref()?.clone()?;
        let candidates: Vec<_> = store
            .views()
            .visible
            .iter()
            .filter(|id| {
                store.get_doc(id).is_some_and(|entry| !entry.is_hydrated())
                    && self
                        .surface_retries
                        .get(id.as_str())
                        .is_none_or(|&(next_pass, _)| self.surface_pass >= next_pass)
                    && self
                        .surface_targets
                        .get(id.as_str())
                        .is_none_or(|targets| !targets.is_disjoint(missing))
            })
            .take(SURFACE_BATCH)
            .cloned()
            .collect();
        if candidates.is_empty() {
            return None;
        }
        Some(SurfaceBatch {
            stamp,
            backing: backing.clone(),
            candidates,
            missing: missing.clone(),
        })
    }

    fn merge_batch(
        &mut self,
        store: &mut DesktopDocStore,
        missing: &mut HashSet<String>,
        batch: BatchResult,
    ) -> bool {
        if self.sqlite.as_ref().and_then(Option::as_ref) != Some(&batch.stamp) {
            return false;
        }
        let mut hydrated = false;
        for SurfaceProbe { id, targets, owner } in batch.probes {
            let Some(mut targets) = targets else {
                record_retry(&mut self.surface_retries, &id, self.surface_pass);
                continue;
            };
            self.surface_retries.remove(&id);
            if let Some((selected, bytes)) = owner
                && !selected.is_disjoint(missing)
                && store
                    .get_doc(&id)
                    .is_some_and(|entry| !entry.is_hydrated() && !entry.meta.trashed)
            {
                if store.hydrate_doc(&id, Some(bytes)) == Ok(true) {
                    missing.retain(|id| !targets.contains(id));
                    hydrated = true;
                } else {
                    targets.clear();
                }
            }
            self.surface_targets.insert(id, targets);
        }
        hydrated
    }
}

#[cfg(not(target_family = "wasm"))]
impl DesktopDirectory {
    pub(super) fn probe_surfaces(
        &self,
        store: &mut DesktopDocStore,
        missing: &mut HashSet<String>,
        cx: &ui::Context<DesktopShellView>,
    ) -> bool {
        let mut catalog = self.catalog.borrow_mut();
        let probes = &mut catalog.probes;
        if missing.is_empty() || store.sqlite_backing.is_none() {
            probes.completed = None;
            return false;
        }
        probes.check_stamp(store, &mut false);
        let completed = probes.completed.take();
        if completed.is_none() && !probes.running {
            probes.surface_pass += 1;
        }
        let hydrated = completed.is_some_and(|batch| probes.merge_batch(store, missing, batch));
        if let Some(batch) = probes.next_batch(store, missing) {
            probes.running = true;
            let catalog = Rc::downgrade(&self.catalog);
            let workspace = self.workspace_id.clone();
            let task = cx.background_executor().spawn(async move { batch.read() });
            cx.spawn(async move |view, cx| {
                let result = task.await;
                let Some(catalog) = catalog.upgrade() else {
                    return;
                };
                let _ = view.update(cx, |shell, cx| {
                    let active = shell.state().store.active_workspace().id == workspace;
                    {
                        let mut catalog = catalog.borrow_mut();
                        catalog.probes.running = false;
                        catalog.probes.completed = active.then_some(result);
                    }
                    if active {
                        shell.sync_editors_from_observer(cx);
                    }
                });
            })
            .detach();
        }
        hydrated
    }

    #[cfg(test)]
    pub(super) fn finish_surface_probes(
        &self,
        store: &mut DesktopDocStore,
        missing: &mut HashSet<String>,
    ) -> usize {
        let mut catalog = self.catalog.borrow_mut();
        let probes = &mut catalog.probes;
        probes.check_stamp(store, &mut false);
        probes.surface_pass += 1;
        let mut reads = 0;
        while let Some(batch) = probes.next_batch(store, missing) {
            let result = batch.read();
            reads += result.probes.len();
            probes.merge_batch(store, missing, result);
        }
        reads
    }
}

#[cfg(not(target_family = "wasm"))]
impl SqliteDiskStamp {
    pub(super) fn read(path: &std::path::Path) -> Self {
        // Use metadata for the main file. Closing another handle can release SQLite's locks.
        let database = fs::metadata(path).ok().map(|meta| FileStamp::from(&meta));
        let mut wal_path = path.as_os_str().to_owned();
        wal_path.push("-wal");
        let wal = File::open(wal_path).ok().and_then(|mut file| {
            let stamp = FileStamp::from(&file.metadata().ok()?);
            let frames = WalFrames::read(&mut file, stamp.len);
            Some((stamp, frames))
        });
        Self { database, wal }
    }
}

#[cfg(not(target_family = "wasm"))]
impl From<&Metadata> for FileStamp {
    fn from(meta: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;

        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            identity_and_change: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        }
    }
}

#[cfg(not(target_family = "wasm"))]
impl WalFrames {
    fn read(file: &mut File, len: u64) -> Option<Self> {
        const HEADER_LEN: u64 = 32;
        const FRAME_HEADER_LEN: u64 = 24;
        let mut header = [0; HEADER_LEN as usize];
        file.read_exact(&mut header).ok()?;
        let page_size = u32::from_be_bytes(header[8..12].try_into().ok()?);
        let salt = header[16..24].try_into().ok()?;
        let frame_len = FRAME_HEADER_LEN + u64::from(page_size);
        let frames = len.saturating_sub(HEADER_LEN) / frame_len;
        let mut read_frame = |index| -> Option<[u8; FRAME_HEADER_LEN as usize]> {
            file.seek(SeekFrom::Start(HEADER_LEN + index * frame_len))
                .ok()?;
            let mut frame = [0; FRAME_HEADER_LEN as usize];
            file.read_exact(&mut frame).ok()?;
            Some(frame)
        };
        let mut last_checksum = None;
        if frames > 0 {
            let tail = read_frame(frames - 1)?;
            if tail[8..16] == salt {
                last_checksum = tail[16..24].try_into().ok();
            } else {
                // After a checkpoint, SQLite can reuse the file and leave old frames at the end.
                // Find the last frame with the current salt in the new prefix.
                let mut start = 0;
                let mut end = frames - 1;
                while start < end {
                    let mid = start + (end - start) / 2;
                    let frame = read_frame(mid)?;
                    if frame[8..16] == salt {
                        last_checksum = frame[16..24].try_into().ok();
                        start = mid + 1;
                    } else {
                        end = mid;
                    }
                }
            }
        }
        Some(Self {
            salt,
            last_checksum,
        })
    }
}

#[cfg(not(target_family = "wasm"))]
fn cold_surface_targets(id: &str, bytes: &[u8]) -> Option<HashSet<String>> {
    let mut page = PageDocSession::new(id, 1).ok()?;
    page.apply_remote_update_v1(bytes).ok()?;
    let snapshot = page.read_page_snapshot().ok()?;
    Some(surface_targets(&snapshot).map(str::to_owned).collect())
}
