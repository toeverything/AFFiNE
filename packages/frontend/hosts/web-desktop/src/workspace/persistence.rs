use std::collections::{BTreeMap, BTreeSet};

use affine_client::{
    WorkspaceSession,
    doc_sync::{CatalogDocWrite, CatalogInvalidation},
};
use affine_desktop::cloud::web::{web_acknowledged_deletes, web_acknowledged_docs};
use js_sys::{Array, Object, Reflect, Uint8Array};
use wasm_bindgen::JsValue;

use crate::socket::WorkspaceIo;

use super::lazy_load::{LazyDocs, RecoveredDoc};

#[derive(Default)]
pub(super) struct DocWrites {
    sequence: u32,
    uncommitted: BTreeMap<u32, DocWrite>,
    unpushed: BTreeMap<String, u64>,
    deletes: BTreeSet<String>,
    write_versions: BTreeMap<String, Versions>,
    delete_versions: BTreeMap<String, Versions>,
    catalog: BTreeMap<u32, CatalogDocWrite>,
    invalidation: Option<(u32, CatalogInvalidation)>,
}

struct DocWrite {
    id: String,
    local: Option<u64>,
    delete: bool,
}

type Versions = BTreeMap<String, f64>;

impl DocWrites {
    pub(super) fn pending_ids(&self) -> impl Iterator<Item = &str> {
        self.unpushed
            .keys()
            .chain(&self.deletes)
            .map(String::as_str)
            .chain(self.uncommitted.values().map(|write| write.id.as_str()))
    }

    pub(super) fn dirty_ids(&self) -> impl Iterator<Item = &str> {
        self.unpushed.keys().map(String::as_str)
    }

    pub(super) fn delete_ids(&self) -> impl Iterator<Item = &String> {
        self.deletes.iter()
    }

    pub(super) fn recover(
        &mut self,
        session: &mut WorkspaceSession,
        lazy: &mut LazyDocs,
        doc: RecoveredDoc,
    ) {
        match doc {
            RecoveredDoc::Scan(rows) => self.reconcile(session, lazy, rows),
            RecoveredDoc::Write(id, rows) => {
                if !add_versions(self.write_versions.entry(id.clone()).or_default(), rows) {
                    return;
                }
                let next_push = session
                    .doc_sync()
                    .entry(&id)
                    .and_then(|entry| entry.last_push_seq)
                    .unwrap_or_default()
                    .saturating_add(1);
                session.restore_web_replica_mutations([id.clone()], []);
                self.unpushed.insert(id, next_push);
            }
            RecoveredDoc::Delete(id, rows) => {
                if !add_versions(self.delete_versions.entry(id.clone()).or_default(), rows) {
                    return;
                }
                self.unpushed.remove(&id);
                self.write_versions.remove(&id);
                self.deletes.insert(id.clone());
                session.restore_web_replica_mutations([], [id]);
            }
            RecoveredDoc::Tombstone(id) => {
                self.discard(session, &id, true);
                lazy.marker_cleared(&id);
            }
        }
    }

    fn reconcile(&mut self, session: &mut WorkspaceSession, lazy: &mut LazyDocs, rows: Array) {
        let mut absent: BTreeSet<_> = self.unpushed.keys().chain(&self.deletes).cloned().collect();
        for row in rows {
            let row = Array::from(&row);
            let Some(id) = row.get(0).as_string() else {
                continue;
            };
            let tombstone = row.get(3).as_bool() == Some(true);
            if !absent.remove(&id) && !(tombstone && !session.is_permanently_deleted(&id)) {
                continue;
            }
            if !tombstone && self.uncommitted.values().any(|write| write.id == id) {
                continue;
            }
            let delete_rows = row.get(2);
            if crate::reconcile_row_unchanged(
                tombstone,
                same_versions(self.write_versions.get(&id), row.get(1)),
                Array::from(&delete_rows).length() > 0,
                same_versions(self.delete_versions.get(&id), delete_rows),
            ) {
                continue;
            }
            self.discard(session, &id, tombstone);
            lazy.invalidate_recovery(&id);
        }
        for id in absent {
            if !self.uncommitted.values().any(|write| write.id == id) {
                self.discard(session, &id, false);
                lazy.invalidate_recovery(&id);
            }
        }
    }

    fn discard(&mut self, session: &mut WorkspaceSession, id: &str, tombstone: bool) {
        self.unpushed.remove(id);
        self.deletes.remove(id);
        self.write_versions.remove(id);
        self.delete_versions.remove(id);
        session.discard_web_replica_writes(id, tombstone);
    }

    pub(super) fn queue_updates(&mut self, session: &mut WorkspaceSession, ops: &Array) {
        for (update, receipt) in session.drain_web_replica_updates() {
            self.queue(
                session,
                ops,
                update.doc_id,
                "bin",
                Uint8Array::from(update.update.as_slice()).into(),
                receipt,
            );
        }
        for id in session.drain_pending_deleted_docs() {
            self.queue(session, ops, id, "delete", true.into(), None);
        }
    }

    fn queue(
        &mut self,
        session: &mut WorkspaceSession,
        ops: &Array,
        id: String,
        field: &str,
        value: JsValue,
        local: Option<u64>,
    ) {
        let delete = field == "delete";
        if delete {
            self.deletes.insert(id.clone());
            self.unpushed.remove(&id);
            self.write_versions.remove(&id);
        } else if let Some(receipt) = local {
            let required = self.unpushed.entry(id.clone()).or_default();
            *required = (*required).max(receipt);
        }

        self.sequence = self
            .sequence
            .checked_add(1)
            .expect("Document write sequence overflow");
        let seq = self.sequence;
        let op = Object::new();
        set(&op, "docId", id.as_str().into());
        set(&op, "writeSeq", seq.into());
        set(&op, field, value);
        if local.is_some() {
            set(&op, "local", true.into());
        }
        session.note_doc_write_queued(&id, u64::from(seq));
        self.uncommitted.insert(seq, DocWrite { id, local, delete });
        ops.push(&op);
    }

    pub(super) fn confirm(&mut self, io: &WorkspaceIo, session: &mut WorkspaceSession, now: i64) {
        for record in io.take_storage_events() {
            let record = Array::from(&record);
            let Some(seq) = number(&record.get(1)) else {
                continue;
            };
            let Some(write) = self.uncommitted.get(&seq) else {
                continue;
            };
            if record.get(4).as_string().as_deref() == Some("superseded") {
                let write = self.uncommitted.remove(&seq).expect("Known document write");
                session.finish_superseded_doc_write(&write.id, u64::from(seq));
                self.discard(session, &write.id, record.get(5).as_bool() == Some(true));
                continue;
            }
            if record.get(3).as_bool() != Some(true) {
                session.abort_doc_write_persisted(&write.id, u64::from(seq));
                continue;
            }
            let write = self.uncommitted.remove(&seq).expect("Known document write");
            session.confirm_doc_write_persisted(&write.id, u64::from(seq));
            if !write.delete {
                session.seed_disk_baseline_docs([write.id.clone()]);
            }
            if write.delete || write.local.is_some() {
                let versions = if write.delete {
                    &mut self.delete_versions
                } else {
                    &mut self.write_versions
                };
                add_versions(
                    versions.entry(write.id).or_default(),
                    Array::of1(&record.get(2)),
                );
            }
        }
        for result in io.take_catalog_results() {
            let result = Array::from(&result);
            let Some(ticket) = number(&result.get(0)) else {
                continue;
            };
            let success = result.get(1).as_bool() == Some(true);
            if let Some(write) = self.catalog.remove(&ticket) {
                if success {
                    session.confirm_cold_doc_persisted(&write);
                } else {
                    session.abort_cold_doc_persisted(&write, now);
                }
            } else if self
                .invalidation
                .as_ref()
                .is_some_and(|(id, _)| *id == ticket)
                && let Some((_, invalidation)) = self.invalidation.take()
                && success
            {
                session.confirm_catalog_invalidation(&invalidation);
            }
        }
    }

    pub(super) fn queue_catalog(
        &mut self,
        io: &WorkspaceIo,
        session: &WorkspaceSession,
        ops: &Array,
    ) {
        let invalidation = session.catalog_invalidation();
        if invalidation.all || !invalidation.documents.is_empty() {
            for (ticket, write) in &self.catalog {
                if invalidation.all || invalidation.documents.contains(&write.doc_id) {
                    io.cancel_catalog(*ticket);
                }
            }
            if self.invalidation.is_none() {
                self.sequence = self
                    .sequence
                    .checked_add(1)
                    .expect("Catalog ticket overflow");
                let op = Object::new();
                let ids = invalidation
                    .documents
                    .iter()
                    .map(|id| JsValue::from_str(id))
                    .collect::<Array>();
                set(&op, "invalidateCatalog", ids.into());
                set(&op, "invalidateAll", invalidation.all.into());
                set(&op, "catalogTicket", self.sequence.into());
                self.invalidation = Some((self.sequence, invalidation.clone()));
                ops.push(&op);
            }
            return;
        }
        for write in session.pending_catalog_writes() {
            if self
                .catalog
                .values()
                .any(|queued| queued.doc_id == write.doc_id)
            {
                continue;
            }
            self.sequence = self
                .sequence
                .checked_add(1)
                .expect("Catalog ticket overflow");
            let op = Object::new();
            set(&op, "docId", write.doc_id.as_str().into());
            set(&op, "catalogAt", (write.timestamp_ms as f64).into());
            set(&op, "catalogTicket", self.sequence.into());
            if !write.update_v1.is_empty() {
                set(
                    &op,
                    "bin",
                    Uint8Array::from(write.update_v1.as_ref()).into(),
                );
            }
            self.catalog.insert(self.sequence, write);
            ops.push(&op);
        }
    }

    pub(super) fn acknowledgements(
        &self,
        session: &WorkspaceSession,
    ) -> (Vec<String>, Array, Vec<String>, Array) {
        let written: Vec<_> = web_acknowledged_docs(session, &self.unpushed)
            .into_iter()
            .filter(|id| self.write_versions.contains_key(id))
            .collect();
        let deleted: Vec<_> = web_acknowledged_deletes(session, &self.deletes)
            .into_iter()
            .filter(|id| self.delete_versions.contains_key(id))
            .collect();
        let acknowledgements = receipt_rows(&written, &self.write_versions);
        let delete_acknowledgements = receipt_rows(&deleted, &self.delete_versions);
        (written, acknowledgements, deleted, delete_acknowledgements)
    }

    pub(super) fn queued_acknowledgements(
        &mut self,
        lazy: &mut LazyDocs,
        written: Vec<String>,
        deleted: Vec<String>,
    ) {
        for id in written {
            self.unpushed.remove(&id);
            self.write_versions.remove(&id);
            lazy.marker_cleared(&id);
        }
        for id in deleted {
            self.deletes.remove(&id);
            self.delete_versions.remove(&id);
            lazy.marker_cleared(&id);
        }
    }
}

fn same_versions(known: Option<&Versions>, rows: JsValue) -> bool {
    let Some(known) = known else { return false };
    let rows = Array::from(&rows);
    rows.length() as usize == known.len()
        && rows.iter().all(|row| {
            let row = Array::from(&row);
            let (Some(writer), Some(version)) = (row.get(0).as_string(), row.get(1).as_f64())
            else {
                return false;
            };
            known.get(&writer) == Some(&version)
        })
}

fn receipt_rows(ids: &[String], versions: &BTreeMap<String, Versions>) -> Array {
    ids.iter()
        .map(|id| {
            let markers = versions[id]
                .iter()
                .map(|(writer, version)| {
                    Array::of2(&writer.as_str().into(), &JsValue::from_f64(*version))
                })
                .collect::<Array>();
            Array::of2(&id.as_str().into(), &markers)
        })
        .collect()
}

fn add_versions(target: &mut Versions, rows: Array) -> bool {
    let mut changed = false;
    for row in rows {
        if !Array::is_array(&row) {
            continue;
        }
        let row = Array::from(&row);
        if let (Some(writer), Some(version)) = (row.get(0).as_string(), row.get(1).as_f64()) {
            let current = target.entry(writer).or_default();
            if *current < version {
                *current = version;
                changed = true;
            }
        }
    }
    changed
}

pub(super) fn number(value: &JsValue) -> Option<u32> {
    value.as_f64().map(|value| value as u32)
}

fn set(op: &Object, key: &str, value: JsValue) {
    let _ = Reflect::set(op, &key.into(), &value);
}
