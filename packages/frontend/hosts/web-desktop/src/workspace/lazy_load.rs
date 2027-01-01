use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future as _,
    pin::Pin,
    task::{Context, Poll, Waker},
};

use affine_client::{ClientResult, WorkspaceSession};
use affine_desktop::cloud::web::web_install_replica_doc;
use js_sys::{Array, Uint8Array};
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::socket::{WorkspaceIo, browser_error};

const HYDRATION_BATCH: usize = 4;
const MAX_DIRTY_RESIDENT: usize = 16;
const READ_RETRY_MS: i64 = 1_000;

pub(crate) struct StoredDoc {
    pub frames: Vec<Vec<u8>>,
    pub writes: Array,
    pub deletes: Array,
    pub tombstone: bool,
}

impl StoredDoc {
    fn decode(value: JsValue) -> ClientResult<Self> {
        let row: Array = value.dyn_into().map_err(browser_error)?;
        let frames = Array::from(&row.get(0))
            .iter()
            .map(|bytes| Uint8Array::new(&bytes).to_vec())
            .collect();
        Ok(Self {
            frames,
            writes: Array::from(&row.get(1)),
            deletes: Array::from(&row.get(2)),
            tombstone: row.get(3).as_bool() == Some(true),
        })
    }
}

pub(crate) async fn read_stored_docs(
    io: &WorkspaceIo,
    ids: &[String],
) -> ClientResult<Vec<StoredDoc>> {
    let ids = ids
        .iter()
        .map(|id| JsValue::from_str(id))
        .collect::<Array>();
    let value = JsFuture::from(io.load_docs(&ids).map_err(browser_error)?)
        .await
        .map_err(browser_error)?;
    Array::from(&value).iter().map(StoredDoc::decode).collect()
}

#[derive(Default)]
pub(super) struct LazyDocs {
    // A future lives only in this mount and in the slot for its most recent request.
    reads: BTreeMap<String, JsFuture>,
    refresh: BTreeSet<String>,
    pending: BTreeSet<String>,
    recovered: BTreeSet<String>,
    failed: BTreeSet<String>,
    retry_at: BTreeMap<String, i64>,
    scan_retry_at: i64,
    was_leader: bool,
    absent: BTreeSet<String>,
    scan: Option<(u32, JsFuture)>,
    scanned_revision: Option<u32>,
    scan_failed: bool,
}

pub(super) enum RecoveredDoc {
    Scan(Array),
    Write(String, Array),
    Delete(String, Array),
    Tombstone(String),
}

impl LazyDocs {
    pub(super) fn new(pending: BTreeSet<String>) -> Self {
        Self {
            pending,
            ..Self::default()
        }
    }

    pub(super) fn scan_current(&self, io: &WorkspaceIo) -> bool {
        !self.scan_failed && self.scanned_revision == Some(io.docs_revision())
    }

    pub(super) fn pending_ids(&self) -> impl Iterator<Item = &str> {
        self.pending.iter().map(String::as_str)
    }

    pub(super) fn failed(&self) -> bool {
        self.scan_failed || !self.failed.is_empty() || !self.retry_at.is_empty()
    }

    pub(super) fn pause(&mut self) {
        self.reads.clear();
        self.was_leader = false;
        self.scan = None;
        self.scanned_revision = None;
    }

    pub(super) fn poll(
        &mut self,
        io: &WorkspaceIo,
        session: &mut WorkspaceSession,
        foreground: &BTreeSet<String>,
        writes_allowed: bool,
        now: i64,
        waker: &Waker,
    ) -> Vec<RecoveredDoc> {
        let mut cx = Context::from_waker(waker);
        if writes_allowed && !self.was_leader {
            self.pause();
            self.scan_retry_at = now;
            self.recovered.clear();
            self.failed.clear();
            self.retry_at.clear();
        }
        self.was_leader = writes_allowed;
        self.retry_at.retain(|_, deadline| *deadline > now);
        for id in io.changed_docs().iter().filter_map(|id| id.as_string()) {
            self.reads.remove(&id);
            self.recovered.remove(&id);
            self.failed.remove(&id);
            self.retry_at.remove(&id);
            self.absent.remove(&id);
            if foreground.contains(&id)
                || session.is_doc_loaded(&id)
                || session.web_has_unopened_doc(&id)
                || managed(session, &id)
            {
                self.refresh.insert(id);
            }
        }
        let mut restored = Vec::new();
        if let Some(rows) = self.poll_markers(io, now, &mut cx) {
            restored.push(RecoveredDoc::Scan(rows));
        }
        let recovery_allowed = writes_allowed && self.scan_current(io);

        self.absent.retain(|id| foreground.contains(id));
        self.refresh.retain(|id| {
            !session.is_permanently_deleted(id)
                && (foreground.contains(id)
                    || session.is_doc_loaded(id)
                    || session.web_has_unopened_doc(id)
                    || managed(session, id))
        });
        self.reads.retain(|id, _| {
            crate::should_retain_lazy_read(
                foreground.contains(id),
                managed(session, id),
                recovery_allowed,
                session.web_has_unopened_doc(id),
                self.refresh.contains(id),
                self.pending.contains(id),
            )
        });
        self.failed.retain(|id| {
            !session.is_permanently_deleted(id)
                && (self.pending.contains(id)
                    || foreground.contains(id) && !session.is_doc_loaded(id))
        });

        let recovery_slots = MAX_DIRTY_RESIDENT.saturating_sub(session.unopened_loaded_doc_count());
        let recovery = self
            .pending
            .iter()
            .filter(|id| {
                !self.recovered.contains(*id)
                    && !self.failed.contains(*id)
                    && !self.retry_at.contains_key(*id)
            })
            .take(if recovery_allowed { recovery_slots } else { 0 })
            .cloned()
            .collect::<Vec<_>>();
        for id in foreground
            .iter()
            .filter(|id| {
                !session.is_permanently_deleted(id) && io.has_doc(id) && !session.is_doc_loaded(id)
            })
            .chain(self.refresh.iter().filter(|id| {
                crate::should_refresh_lazy_doc(
                    foreground.contains(*id),
                    managed(session, id),
                    recovery_allowed,
                    session.web_has_unopened_doc(id),
                )
            }))
            .chain(&recovery)
        {
            if self.reads.len() == HYDRATION_BATCH {
                break;
            }
            if self.failed.contains(id)
                || self.retry_at.contains_key(id)
                || self.absent.contains(id)
                || self.reads.contains_key(id)
            {
                continue;
            }
            match io.load_doc(id) {
                Ok(read) => {
                    self.reads.insert(id.clone(), JsFuture::from(read));
                }
                Err(_) => {
                    self.retry_at.insert(id.clone(), now + READ_RETRY_MS);
                }
            }
        }

        let mut ready = Vec::new();
        self.reads.retain(|id, read| {
            if let Poll::Ready(result) = Pin::new(read).poll(&mut cx) {
                if !result.as_ref().is_ok_and(JsValue::is_null) {
                    ready.push((
                        id.clone(),
                        result.map_err(browser_error).and_then(StoredDoc::decode),
                    ));
                }
                false
            } else {
                true
            }
        });
        let had_ready = !ready.is_empty();
        for (id, result) in ready {
            let Ok(doc) = result else {
                self.retry_at.insert(id, now + READ_RETRY_MS);
                continue;
            };
            self.refresh.remove(&id);
            let result = (|| {
                if doc.tombstone || doc.deletes.length() > 0 || session.is_permanently_deleted(&id)
                {
                    if doc.deletes.length() > 0 {
                        restored.push(RecoveredDoc::Delete(id.clone(), doc.deletes));
                    } else if doc.tombstone && !session.is_permanently_deleted(&id) {
                        restored.push(RecoveredDoc::Tombstone(id.clone()));
                    }
                } else if !doc.frames.is_empty() {
                    web_install_replica_doc(
                        session,
                        &id,
                        &doc.frames,
                        foreground.contains(&id) || session.is_doc_loaded(&id),
                    )?;
                    if doc.writes.length() > 0 {
                        restored.push(RecoveredDoc::Write(id.clone(), doc.writes));
                    }
                } else if doc.writes.length() > 0 || self.pending.contains(&id) {
                    return Err(affine_client::ClientError::Store(
                        "The stored changes of a document have no content".into(),
                    ));
                } else {
                    self.absent.insert(id.clone());
                }
                Ok(())
            })();
            if result.is_err() {
                self.failed.insert(id.clone());
            } else if self.pending.contains(&id) {
                self.recovered.insert(id.clone());
            }
        }
        if had_ready {
            waker.wake_by_ref();
        }
        restored
    }

    pub(super) fn waiting_for_doc(
        &self,
        io: &WorkspaceIo,
        session: &WorkspaceSession,
        id: &str,
        foreground: bool,
    ) -> bool {
        let outstanding = !self.scan_current(io)
            || self.pending.contains(id) && !self.recovered.contains(id)
            || self.retry_at.contains_key(id)
            || self.reads.contains_key(id)
            || self.refresh.contains(id);
        crate::read_barrier::blocks(outstanding, foreground, || {
            !session.is_permanently_deleted(id)
                && !managed(session, id)
                && !session.is_doc_loaded(id)
                && !self.failed.contains(id)
                && !self.absent.contains(id)
                && io.has_doc(id)
        })
    }

    fn poll_markers(&mut self, io: &WorkspaceIo, now: i64, cx: &mut Context<'_>) -> Option<Array> {
        let revision = io.docs_revision();
        if self.scan.is_none()
            && self.scanned_revision != Some(revision)
            && now >= self.scan_retry_at
        {
            match io.scan_doc_markers() {
                Ok(promise) => self.scan = Some((revision, JsFuture::from(promise))),
                Err(_) => {
                    self.scan_failed = true;
                    self.scan_retry_at = now + READ_RETRY_MS;
                }
            }
        }
        let (started_at, read) = self.scan.as_mut()?;
        let Poll::Ready(result) = Pin::new(read).poll(cx) else {
            return None;
        };
        let started_at = *started_at;
        self.scan = None;
        if started_at != revision {
            cx.waker().wake_by_ref();
            return None;
        }
        let Ok(value) = result else {
            self.scan_failed = true;
            self.scan_retry_at = now + READ_RETRY_MS;
            return None;
        };
        self.scan_failed = false;
        let rows = Array::from(&value);
        self.pending = rows
            .iter()
            .filter_map(|row| {
                let row = Array::from(&row);
                if Array::from(&row.get(1)).length() > 0 || Array::from(&row.get(2)).length() > 0 {
                    row.get(0).as_string()
                } else {
                    None
                }
            })
            .collect();
        self.recovered.retain(|id| self.pending.contains(id));
        self.scanned_revision = Some(revision);
        Some(rows)
    }

    pub(super) fn invalidate_recovery(&mut self, id: &str) {
        self.recovered.remove(id);
        self.absent.remove(id);
        self.failed.remove(id);
    }

    pub(super) fn marker_cleared(&mut self, id: &str) {
        self.pending.remove(id);
        self.recovered.remove(id);
        self.failed.remove(id);
    }
}

fn managed(session: &WorkspaceSession, id: &str) -> bool {
    id == session.space_id()
        || (id.starts_with("db$") || id.starts_with("userdata$"))
            && session.doc_address(id).is_some()
}
