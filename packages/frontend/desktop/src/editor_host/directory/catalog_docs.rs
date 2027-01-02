//! Document metadata and snapshots for the desktop editor directory.

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

use affine_client::domain::CivilDate;
use affine_store::directory::DocMode;
use blocksuite_editor::directory::{
    DirectoryError, DocPresence, DocQueryPage, DocQueryRequest, EditorDocDisplay, EditorDocId,
    EditorDocMode, EditorDocPreview, EditorDocSummary, JournalDay, RankedDocView,
    WorkspaceDocDirectory, query_ranked_slice,
};
use blocksuite_playground_doc::{read::PageSnapshot, session::PageDocSession};

use crate::{
    doc_store::{DesktopDocMeta, DesktopDocStore},
    views_extra::normalize_timestamp,
};

use super::{Catalog, remember_targets};

struct PackedCatalogDoc {
    id: Range<usize>,
    title: Range<usize>,
    snippet: Range<usize>,
    journal_date: Option<Range<usize>>,
    display: EditorDocDisplay,
    updated_at_ms: i64,
    revision: u64,
    hydrated: bool,
    /// A trashed document keeps its title and display for references, as `0.27.5`
    /// `DocDisplayMetaService` does, and stays out of the `@` menu.
    trashed: bool,
}

#[derive(Default)]
struct PackedTable {
    entries: Vec<PackedCatalogDoc>,
    text: String,
    pending_displays: BTreeMap<String, (EditorDocDisplay, String)>,
}

type DisplayRow<'a> = (&'a str, EditorDocDisplay, &'a str, bool);

impl PackedTable {
    fn clear(&mut self) {
        self.entries.clear();
        self.text.clear();
        self.pending_displays.clear();
    }

    fn push(
        &mut self,
        id: &str,
        meta: &DesktopDocMeta,
        today: Option<CivilDate>,
        hydrated: bool,
        revision: u64,
    ) -> &PackedCatalogDoc {
        let trashed = meta.trashed;
        self.entries.push(PackedCatalogDoc {
            id: append_text(&mut self.text, id),
            title: append_text(&mut self.text, &meta.title),
            snippet: append_text(&mut self.text, &meta.summary),
            journal_date: meta
                .journal_date
                .as_deref()
                .map(|date| append_text(&mut self.text, date)),
            display: doc_display_for_meta(meta, today),
            updated_at_ms: normalize_timestamp(meta.updated_at_ms).unwrap_or(0),
            revision,
            hydrated,
            trashed,
        });
        &self.entries[self.entries.len() - 1]
    }

    fn get(&self, id: &str) -> Option<&PackedCatalogDoc> {
        let index = self
            .entries
            .binary_search_by(|doc| self.text[doc.id.clone()].cmp(id))
            .ok()?;
        self.entries.get(index)
    }

    fn displays(&self) -> impl Iterator<Item = DisplayRow<'_>> {
        let mut rows = self
            .entries
            .iter()
            .map(|doc| {
                (
                    &self.text[doc.id.clone()],
                    doc.display,
                    &self.text[doc.title.clone()],
                    doc.trashed,
                )
            })
            .peekable();
        let mut pending = self
            .pending_displays
            .iter()
            .map(|(id, (display, title))| (id.as_str(), *display, title.as_str(), false))
            .peekable();
        std::iter::from_fn(move || match (rows.peek(), pending.peek()) {
            (Some(a), Some(b)) => match a.0.cmp(b.0) {
                Ordering::Less => rows.next(),
                Ordering::Greater => pending.next(),
                Ordering::Equal => {
                    rows.next();
                    pending.next()
                }
            },
            (Some(_), None) => rows.next(),
            (None, _) => pending.next(),
        })
    }
}

fn append_text(text: &mut String, value: &str) -> Range<usize> {
    let start = text.len();
    text.push_str(value);
    start..text.len()
}

fn collect_display_changes(
    previous: &PackedTable,
    current: &PackedTable,
    changed: &mut BTreeSet<String>,
) {
    let mut previous = previous.displays().peekable();
    let mut current = current.displays().peekable();
    loop {
        match (previous.peek(), current.peek()) {
            (Some(a), Some(b)) => match a.0.cmp(b.0) {
                Ordering::Less => {
                    changed.insert(a.0.to_owned());
                    previous.next();
                }
                Ordering::Greater => {
                    changed.insert(b.0.to_owned());
                    current.next();
                }
                Ordering::Equal => {
                    if a != b {
                        changed.insert(a.0.to_owned());
                    }
                    previous.next();
                    current.next();
                }
            },
            (Some(a), None) => {
                changed.insert(a.0.to_owned());
                changed.extend(previous.skip(1).map(|row| row.0.to_owned()));
                break;
            }
            (None, Some(b)) => {
                changed.insert(b.0.to_owned());
                changed.extend(current.skip(1).map(|row| row.0.to_owned()));
                break;
            }
            (None, None) => break,
        }
    }
}

struct PendingDoc {
    doc: EditorDocSummary,
    display: EditorDocDisplay,
    snapshot: Option<Arc<PageSnapshot>>,
}

struct RenamedDoc {
    title: String,
    updated_at_ms: i64,
}

#[derive(Default)]
pub(super) struct CatalogDocs {
    table: PackedTable,
    next: PackedTable,
    pending: BTreeMap<String, PendingDoc>,
    renamed: BTreeMap<String, RenamedDoc>,
    previews: BTreeMap<String, EditorDocPreview>,
    pub(super) snapshots: BTreeMap<String, (u64, u64, Arc<PageSnapshot>)>,
    clock_ms: i64,
}

impl Catalog {
    pub(super) fn read_store(&mut self, store: &DesktopDocStore) -> BTreeSet<String> {
        self.store_readonly = store.is_readonly_sqlite();
        self.readonly = self.store_readonly || self.workspace_readonly;
        let revision = store.derived.meta_rev;
        let today = self.explicit_today.or_else(|| store.today());
        let cursor = store.docs.cursor();
        let rebuild = self.meta_revision != Some(revision)
            || self.last_today != today
            || self.doc_cursor.is_some_and(|(id, ..)| id != cursor.0);
        let mut changed = BTreeSet::new();
        if !rebuild && self.doc_cursor == Some(cursor) {
            return changed;
        }

        let docs = &mut self.docs;
        docs.snapshots.retain(|id, (_, _, snapshot)| {
            let entry = store.get_doc(id).filter(|entry| !entry.meta.trashed);
            if entry.is_some_and(|entry| entry.is_hydrated()) {
                return true;
            }
            changed.insert(id.clone());
            self.projected.forget_source(id);
            remember_targets(&mut self.unreported_targets, id, snapshot);
            if let Some(pending) = docs.pending.get_mut(id) {
                pending.snapshot = None;
            }
            if !rebuild && let Some(entry) = entry {
                docs.previews.insert(id.clone(), preview(&entry.meta, 0));
            }
            false
        });

        if rebuild {
            self.journal_dates.clear();
            docs.pending.clear();
            docs.renamed.clear();
            docs.previews.clear();
            docs.clock_ms = 0;
            docs.next.entries.reserve(store.docs.len());
            // Reserve room for typical IDs and titles. The arena can grow for longer text.
            docs.next.text.reserve(store.docs.len().saturating_mul(64));
            self.scanned
                .retain(|id, _| store.get_doc(id).is_some_and(|entry| entry.is_hydrated()));
        }

        for (id, entry) in &store.docs {
            let trashed = entry.meta.trashed;
            let hydrated = entry.is_hydrated();
            let revision = if hydrated { entry.revision } else { 0 };
            if rebuild {
                let doc = docs.next.push(id, &entry.meta, today, hydrated, revision);
                let updated_at_ms = doc.updated_at_ms;
                let journal_date = doc.journal_date.clone();
                docs.clock_ms = docs.clock_ms.max(updated_at_ms);
                if let Some(date) = journal_date.filter(|_| !trashed) {
                    let date = &docs.next.text[date];
                    if !self.journal_dates.contains_key(date) {
                        self.journal_dates
                            .insert(date.to_owned(), EditorDocId::new(id));
                    }
                }
            }
            if !hydrated || trashed {
                continue;
            }
            let instance_id = entry.session_instance_id();
            if docs
                .snapshots
                .get(id)
                .is_some_and(|(instance, rev, _)| (*instance, *rev) == (instance_id, revision))
            {
                continue;
            }
            changed.insert(id.clone());
            self.projected
                .observe_source(id, store.docs.projection_key(id, entry));
            if !rebuild {
                docs.previews
                    .insert(id.clone(), preview(&entry.meta, revision));
                if let Some(pending) = docs.pending.get_mut(id) {
                    pending.snapshot = None;
                }
            }
            let next = (instance_id, revision, Arc::clone(entry.snapshot()));
            if let Some((_, _, previous)) = docs.snapshots.insert(id.clone(), next) {
                remember_targets(&mut self.unreported_targets, id, &previous);
            }
        }

        if rebuild {
            self.now_ms = self.now_ms.max(docs.clock_ms);
            for request in &self.pending {
                if let Some((date, _)) = &request.journal {
                    self.journal_dates
                        .insert(date.clone(), request.doc.id.clone());
                }
                let display = EditorDocDisplay {
                    mode: request.doc.mode,
                    journal: request.journal.as_ref().map(|(_, day)| *day),
                };
                docs.insert_pending(request.doc.clone(), display);
                docs.next.pending_displays.insert(
                    request.doc.id.as_str().to_owned(),
                    (display, request.doc.title.clone()),
                );
                if let Some(seed) = &request.update_v1 {
                    let _ = docs.seed_pending(&request.doc.id, seed);
                }
            }
            if self.meta_revision.is_some() {
                collect_display_changes(&docs.table, &docs.next, &mut self.unreported_displays);
            }
            std::mem::swap(&mut docs.table, &mut docs.next);
            docs.next.clear();
            self.meta_revision = Some(revision);
            self.last_today = today;
        }
        self.doc_cursor = Some(cursor);
        changed
    }
}

fn doc_display_for_meta(meta: &DesktopDocMeta, today: Option<CivilDate>) -> EditorDocDisplay {
    let mode = match meta.default_mode {
        DocMode::Page => EditorDocMode::Page,
        DocMode::Edgeless => EditorDocMode::Edgeless,
    };
    let journal = meta
        .journal_date
        .as_deref()
        .and_then(CivilDate::parse)
        .zip(today)
        .map(|(date, today)| match date.cmp(&today) {
            Ordering::Less => JournalDay::Past,
            Ordering::Equal => JournalDay::Today,
            Ordering::Greater => JournalDay::Future,
        });
    EditorDocDisplay { mode, journal }
}

fn preview(meta: &DesktopDocMeta, revision: u64) -> EditorDocPreview {
    EditorDocPreview {
        title: meta.title.clone(),
        snippet: meta.summary.clone(),
        updated_at_ms: normalize_timestamp(meta.updated_at_ms).unwrap_or(0),
        revision,
    }
}

impl CatalogDocs {
    pub(super) fn release_snapshot(&mut self, id: &str) {
        self.snapshots.remove(id);
        if let Some(pending) = self.pending.get_mut(id) {
            pending.snapshot = None;
        }
    }

    pub(super) fn insert_pending(&mut self, doc: EditorDocSummary, display: EditorDocDisplay) {
        self.clock_ms = self.clock_ms.max(doc.updated_at_ms);
        self.pending.insert(
            doc.id.as_str().to_owned(),
            PendingDoc {
                doc,
                display,
                snapshot: None,
            },
        );
    }

    pub(super) fn remove_pending(&mut self, id: &str) {
        self.pending.remove(id);
        self.table.pending_displays.remove(id);
    }

    pub(super) fn seed_pending(
        &mut self,
        id: &EditorDocId,
        update_v1: &[u8],
    ) -> Result<(), DirectoryError> {
        let pending = self
            .pending
            .get_mut(id.as_str())
            .ok_or_else(|| DirectoryError::NotFound(id.clone()))?;
        let mut page = PageDocSession::new(id.as_str(), 1)
            .map_err(|error| DirectoryError::Other(error.to_string()))?;
        page.apply_remote_update_v1(update_v1)
            .map_err(|error| DirectoryError::Other(error.to_string()))?;
        let snapshot = page
            .read_page_snapshot()
            .map_err(|error| DirectoryError::Other(error.to_string()))?;
        pending.snapshot = Some(Arc::new(snapshot));
        Ok(())
    }

    fn ranked(&self, doc: &PackedCatalogDoc) -> RankedDocView<'_> {
        let id = &self.table.text[doc.id.clone()];
        let renamed = self.renamed.get(id);
        RankedDocView {
            id,
            title: renamed.map_or_else(
                || &self.table.text[doc.title.clone()],
                |doc| doc.title.as_str(),
            ),
            updated_at_ms: renamed.map_or(doc.updated_at_ms, |doc| doc.updated_at_ms),
        }
    }

    pub(super) fn get(&self, id: &EditorDocId) -> Option<EditorDocSummary> {
        if let Some(pending) = self.pending.get(id.as_str()) {
            return Some(pending.doc.clone());
        }
        let doc = self.table.get(id.as_str())?;
        Some(summary(self.ranked(doc), doc.display.mode))
    }

    fn explicit_preview(&self, id: &str) -> Option<EditorDocPreview> {
        if let Some(preview) = self.previews.get(id) {
            return Some(preview.clone());
        }
        let doc = self.table.get(id)?;
        Some(EditorDocPreview {
            title: self.table.text[doc.title.clone()].to_owned(),
            snippet: self.table.text[doc.snippet.clone()].to_owned(),
            updated_at_ms: doc.updated_at_ms,
            revision: if doc.hydrated { doc.revision } else { 0 },
        })
    }
}

fn summary(view: RankedDocView<'_>, mode: EditorDocMode) -> EditorDocSummary {
    EditorDocSummary {
        id: EditorDocId::new(view.id),
        title: view.title.to_owned(),
        mode,
        updated_at_ms: view.updated_at_ms,
    }
}

impl WorkspaceDocDirectory for CatalogDocs {
    /// A trashed document is no target of a database row peek, which shows the row instead.
    fn has_doc(&self, id: &EditorDocId) -> bool {
        self.pending.contains_key(id.as_str())
            || self.table.get(id.as_str()).is_some_and(|doc| !doc.trashed)
    }

    fn doc_presence(&self, id: &EditorDocId) -> DocPresence {
        if self.pending.contains_key(id.as_str())
            || self.table.get(id.as_str()).is_some_and(|doc| !doc.trashed)
        {
            DocPresence::Live
        } else if self.table.get(id.as_str()).is_some_and(|doc| doc.trashed)
            || !self.table.entries.is_empty()
            || !self.pending.is_empty()
        {
            DocPresence::Deleted
        } else {
            DocPresence::Unknown
        }
    }

    fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
        if self.pending.is_empty() || req.cancel.is_cancelled() {
            let rows: Vec<_> = if req.cancel.is_cancelled() {
                Vec::new()
            } else {
                self.table
                    .entries
                    .iter()
                    .filter(|doc| !doc.trashed)
                    .map(|doc| (self, doc))
                    .collect()
            };
            return query_ranked_slice(
                &rows,
                req,
                |(catalog, doc)| Some(catalog.ranked(doc)),
                |(catalog, doc)| summary(catalog.ranked(doc), doc.display.mode),
            );
        }
        let mut rows = Vec::with_capacity(self.table.entries.len() + self.pending.len());
        rows.extend(self.table.entries.iter().filter_map(|doc| {
            if doc.trashed {
                return None;
            }
            let view = self.ranked(doc);
            (!self.pending.contains_key(view.id)).then_some((view, doc.display.mode))
        }));
        rows.extend(self.pending.values().map(|pending| {
            let doc = &pending.doc;
            (
                RankedDocView {
                    id: doc.id.as_str(),
                    title: &doc.title,
                    updated_at_ms: doc.updated_at_ms,
                },
                doc.mode,
            )
        }));
        query_ranked_slice(
            &rows,
            req,
            |(view, _)| Some(*view),
            |(view, mode)| summary(*view, *mode),
        )
    }

    fn rename_doc_title(
        &mut self,
        id: &EditorDocId,
        title: &str,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let id = id.as_str();
        let explicit_preview = self.explicit_preview(id);
        let mode = self
            .pending
            .get(id)
            .map(|pending| pending.doc.mode)
            .or_else(|| self.table.get(id).map(|doc| doc.display.mode))
            .ok_or_else(|| DirectoryError::NotFound(EditorDocId::new(id)))?;
        self.clock_ms = self.clock_ms.wrapping_add(1);
        let updated_at_ms = self.clock_ms;
        if let Some(pending) = self.pending.get_mut(id) {
            pending.doc.title = title.to_owned();
            pending.doc.updated_at_ms = updated_at_ms;
        } else {
            self.renamed.insert(
                id.to_owned(),
                RenamedDoc {
                    title: title.to_owned(),
                    updated_at_ms,
                },
            );
        }
        if let Some(mut preview) = explicit_preview {
            preview.title = title.to_owned();
            preview.updated_at_ms = updated_at_ms;
            preview.revision = preview.revision.wrapping_add(1);
            self.previews.insert(id.to_owned(), preview);
        }
        Ok(summary(
            RankedDocView {
                id,
                title,
                updated_at_ms,
            },
            mode,
        ))
    }

    fn create_linked_doc(
        &mut self,
        _title: &str,
        _mode: EditorDocMode,
        _intent_id: Option<&str>,
    ) -> Result<EditorDocSummary, DirectoryError> {
        Err(DirectoryError::Other(
            "Create documents through the workspace.".into(),
        ))
    }

    fn has_create_intent(&self, _intent_id: &str) -> bool {
        false
    }

    fn is_create_intent_linked(&self, _intent_id: &str) -> bool {
        false
    }

    fn mark_create_intent_linked(&mut self, _intent_id: &str) {}
    fn mark_doc_root_registered(&mut self, _id: &EditorDocId) {}

    fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
        self.explicit_preview(id.as_str()).or_else(|| {
            self.pending
                .get(id.as_str())
                .map(|pending| EditorDocPreview {
                    title: pending.doc.title.clone(),
                    snippet: String::new(),
                    updated_at_ms: pending.doc.updated_at_ms,
                    revision: 0,
                })
        })
    }

    fn doc_display(&self, id: &EditorDocId) -> Option<EditorDocDisplay> {
        self.pending
            .get(id.as_str())
            .map(|pending| pending.display)
            .or_else(|| self.table.get(id.as_str()).map(|doc| doc.display))
    }

    fn doc_snapshot(&self, id: &EditorDocId) -> Option<Arc<PageSnapshot>> {
        self.pending
            .get(id.as_str())
            .and_then(|pending| pending.snapshot.clone())
            .or_else(|| {
                self.snapshots
                    .get(id.as_str())
                    .map(|(_, _, snapshot)| Arc::clone(snapshot))
            })
    }

    fn snapshot_doc_ids(&self) -> Vec<EditorDocId> {
        if self.pending.is_empty() {
            return self
                .snapshots
                .keys()
                .filter(|id| self.table.get(id).is_some())
                .map(EditorDocId::new)
                .collect();
        }
        self.snapshots
            .keys()
            .filter(|id| self.pending.contains_key(id.as_str()) || self.table.get(id).is_some())
            .chain(
                self.pending
                    .iter()
                    .filter_map(|(id, doc)| doc.snapshot.as_ref().map(|_| id)),
            )
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(EditorDocId::new)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        doc_store::{DocHydrationState, DocMap, LiveDocEntry},
        editor_host::directory::DesktopDirectory,
    };
    use blocksuite_editor::directory::{DocQueryCancelToken, InMemoryDocDirectory};
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use y_octo::{Any, TextAttributes};

    fn legacy_directory(
        store: &DesktopDocStore,
        today: CivilDate,
        pending: &EditorDocSummary,
        seed: &[u8],
    ) -> InMemoryDocDirectory {
        let mut legacy = InMemoryDocDirectory::new();
        for meta in store.visible_docs() {
            let entry = store.get_doc(&meta.id).unwrap();
            let id = EditorDocId::new(&meta.id);
            let display = doc_display_for_meta(meta, Some(today));
            let revision = if entry.is_hydrated() {
                legacy.upsert_snapshot(id.clone(), Arc::clone(entry.snapshot()));
                entry.revision
            } else {
                0
            };
            let preview = preview(meta, revision);
            legacy.upsert(EditorDocSummary {
                id: id.clone(),
                title: preview.title.clone(),
                mode: display.mode,
                updated_at_ms: preview.updated_at_ms,
            });
            legacy.set_doc_display(id.clone(), display);
            legacy.upsert_preview(id, preview);
        }
        let mut pending = pending.clone();
        pending.title = "Pending renamed".into();
        legacy.set_doc_display(
            pending.id.clone(),
            EditorDocDisplay {
                mode: pending.mode,
                journal: Some(JournalDay::Future),
            },
        );
        legacy.upsert(pending.clone());
        legacy.seed_created_doc(&pending.id, seed.to_vec()).unwrap();
        legacy
    }

    fn compare_docs(
        actual: &DesktopDirectory,
        expected: &InMemoryDocDirectory,
        ids: impl IntoIterator<Item = EditorDocId>,
    ) {
        for id in ids {
            assert_eq!(actual.has_doc(&id), expected.has_doc(&id), "{id}");
            assert_eq!(actual.doc_display(&id), expected.doc_display(&id), "{id}");
            assert_eq!(actual.doc_preview(&id), expected.doc_preview(&id), "{id}");
            assert_eq!(actual.doc_snapshot(&id), expected.doc_snapshot(&id), "{id}");
        }
        assert_eq!(actual.snapshot_doc_ids(), expected.snapshot_doc_ids());
        for (query, limit, cursor) in [
            ("", 0, None),
            ("", 31, Some("159")),
            ("", 29, Some("9998")),
            ("東京", 33, Some("16")),
            ("title", 24, Some("30")),
            ("pending", 25, None),
            ("nothing matches here", 25, None),
            ("", 4, Some("bad")),
        ] {
            let request = DocQueryRequest::new(query, limit).with_cursor(cursor.map(str::to_owned));
            assert_eq!(
                actual.query_linked_docs(&request),
                expected.query_linked_docs(&request)
            );
        }
        let cancel = DocQueryCancelToken::new();
        cancel.cancel();
        let request = DocQueryRequest::new("", 10).with_cancel(cancel);
        assert_eq!(
            actual.query_linked_docs(&request),
            expected.query_linked_docs(&request)
        );
    }

    #[test]
    fn packed_directory_matches_legacy_through_cold_open_edits_and_rebuilds() {
        let today = CivilDate::parse("2026-12-04").unwrap();
        let tomorrow = CivilDate::parse("2026-12-05").unwrap();
        let mut store = DesktopDocStore::seed_showcase("2026-12-04");
        let loaded = store.create_doc("Open document", DocMode::Page, None, 30);
        let entry = store.docs.get_mut(&loaded).unwrap();
        let note = entry.note_id.clone();
        let session = entry.try_session_mut().unwrap();
        session
            .add_block(
                "commented",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Body text".into(),
                },
                Some(&note),
                None,
                31,
            )
            .unwrap();
        session
            .format_text(
                "commented",
                "prop:text",
                0,
                4,
                TextAttributes::from([("comment-thread".into(), Any::True)]),
                32,
            )
            .unwrap();
        let revision = session.revision();
        let snapshot = session.read_page_snapshot_arc().unwrap();
        entry.revision = revision;
        entry.set_snapshot(snapshot);
        entry.meta.summary = "Body text".into();
        let mut rng = 7_u64;
        let mut ids = Vec::new();
        for index in 0..10_000 {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let n = rng >> 32;
            let id = format!("packed-{index:05}");
            let meta = DesktopDocMeta {
                id: id.clone(),
                title: match n % 5 {
                    0 => String::new(),
                    1 => "東京 🗼".into(),
                    2 => "Title".into(),
                    _ => format!("Title {index}"),
                },
                summary: if n.is_multiple_of(3) {
                    "Résumé 🦀".into()
                } else {
                    String::new()
                },
                default_mode: if n.is_multiple_of(2) {
                    DocMode::Page
                } else {
                    DocMode::Edgeless
                },
                page_width: None,
                tags: Vec::new(),
                is_favorite: false,
                trashed: false,
                journal_date: (index < 2).then(|| "2026-12-05".into()),
                updated_date_ms: None,
                updated_at_ms: [0, 42, 1_764_400_000, 1_764_400_000_000][(n % 4) as usize],
                outgoing_refs: Vec::new(),
            };
            ids.push(EditorDocId::new(&id));
            store.docs.insert(id, LiveDocEntry::unloaded(meta, 1));
        }
        ids.push(EditorDocId::new(&loaded));
        ids.push(EditorDocId::new("doc-journal-today"));
        ids.push(EditorDocId::new("missing"));
        store.derived.meta_rev += 1;
        let mut directory = DesktopDirectory::new(store.active_workspace().id.clone());
        directory.sync_today(Some(today));
        let before = store.derived_work().view_builds;
        assert!(directory.refresh_changes(&store).1.is_empty());
        assert_eq!(store.derived_work().view_builds, before);
        let pending = directory
            .create_linked_doc_inner(
                "Pending",
                EditorDocMode::Page,
                Some("packed-test"),
                Some(("2026-12-06".into(), JournalDay::Future)),
            )
            .unwrap();
        ids.push(pending.id.clone());
        let mut page = PageDocSession::new(pending.id.as_str(), 17).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Seeded".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        let seed = page.encode_update_v1().unwrap();
        directory
            .seed_created_doc(&pending.id, seed.clone())
            .unwrap();
        let mut expected = legacy_directory(&store, today, &pending, &seed);
        expected.upsert(pending.clone());
        assert_eq!(
            directory.rename_doc_title(&pending.id, "Pending renamed"),
            expected.rename_doc_title(&pending.id, "Pending renamed")
        );
        let cold = &ids[0];
        let title = store.get_doc(cold.as_str()).unwrap().meta.title.clone();
        for name in ["First title", " ", title.as_str()] {
            assert_eq!(
                directory.rename_doc_title(cold, name),
                expected.rename_doc_title(cold, name)
            );
            assert_eq!(directory.doc_preview(cold), expected.doc_preview(cold));
        }
        compare_docs(&directory, &expected, ids.iter().cloned());
        assert_eq!(
            directory.refresh_changes(&store),
            (BTreeSet::new(), BTreeSet::new())
        );

        // A comment changes the snapshot and preview revision. It keeps the local title.
        let meta_rev = store.derived.meta_rev;
        assert!(store.update_comment_mark(&loaded, "thread", Some(false)));
        assert_eq!(store.derived.meta_rev, meta_rev);
        assert_eq!(
            directory.refresh_changes(&store),
            (BTreeSet::from([loaded.clone()]), BTreeSet::new())
        );
        let loaded_id = EditorDocId::new(&loaded);
        let entry = store.get_doc(&loaded).unwrap();
        assert!(Arc::ptr_eq(
            &directory.doc_snapshot(&loaded_id).unwrap(),
            entry.snapshot()
        ));
        assert_eq!(
            directory.doc_preview(&loaded_id),
            Some(preview(&entry.meta, entry.revision))
        );
        assert_eq!(directory.doc_preview(cold), expected.doc_preview(cold));

        // Unloading clears the snippet. Loading the document again publishes its snapshot.
        let entry = store.docs.get_mut(&loaded).unwrap();
        entry.hydration = DocHydrationState::Unchecked;
        entry.meta.summary.clear();
        directory.refresh_before_mount(&store);
        let (content, display) = directory.refresh_changes(&store);
        assert_eq!(content, BTreeSet::from([loaded.clone()]));
        assert!(display.is_empty());
        assert!(directory.doc_snapshot(&loaded_id).is_none());
        let cold_preview = directory.doc_preview(&loaded_id).unwrap();
        assert!(cold_preview.snippet.is_empty());
        assert_eq!(cold_preview.revision, 0);
        assert_eq!(directory.doc_preview(cold), expected.doc_preview(cold));
        let entry = store.docs.get_mut(&loaded).unwrap();
        entry.hydration = DocHydrationState::Hydrated;
        entry.revision += 1;
        assert_eq!(
            directory.refresh_changes(&store).0,
            BTreeSet::from([loaded.clone()])
        );

        // A new day, a mode change, and a trash toggle share one display notification so
        // embedded synced-doc cards invalidate their layout caches when a target enters trash.
        let trashed_id = ids[2].as_str();
        store.docs.get_mut(trashed_id).unwrap().meta.trashed = true;
        let mode_id = ids[3].as_str();
        let mode = &mut store.docs.get_mut(mode_id).unwrap().meta.default_mode;
        *mode = match mode {
            DocMode::Page => DocMode::Edgeless,
            DocMode::Edgeless => DocMode::Page,
        };
        store.derived.meta_rev += 1;
        directory.sync_today(Some(tomorrow));
        directory.refresh_before_mount(&store);
        assert_eq!(
            directory.refresh_changes(&store).1,
            BTreeSet::from([
                "doc-journal-today".to_owned(),
                cold.as_str().to_owned(),
                ids[1].as_str().to_owned(),
                trashed_id.to_owned(),
                mode_id.to_owned(),
                pending.id.as_str().to_owned(),
            ])
        );
        let expected = legacy_directory(&store, tomorrow, &pending, &seed);
        compare_docs(
            &directory,
            &expected,
            ids.iter().filter(|id| id.as_str() != trashed_id).cloned(),
        );
        let trashed = EditorDocId::new(trashed_id);
        let trashed_meta = &store.get_doc(trashed_id).unwrap().meta;
        assert!(!directory.has_doc(&trashed));
        assert_eq!(directory.doc_presence(&trashed), DocPresence::Deleted);
        assert_eq!(
            directory.doc_presence(&EditorDocId::new("doc:never-existed")),
            DocPresence::Deleted
        );
        assert_eq!(
            directory.doc_presence(&EditorDocId::new(mode_id)),
            DocPresence::Live
        );
        assert_eq!(
            CatalogDocs::default().doc_presence(&EditorDocId::new("doc:unpopulated")),
            DocPresence::Unknown
        );
        assert_eq!(
            directory.doc_preview(&trashed).map(|preview| preview.title),
            Some(trashed_meta.title.clone())
        );
        assert_eq!(
            directory.doc_display(&trashed),
            Some(doc_display_for_meta(trashed_meta, Some(tomorrow)))
        );
        assert!(directory.doc_snapshot(&trashed).is_none());
        assert_eq!(
            directory
                .ensure_journal_doc("2026-12-05", JournalDay::Today)
                .unwrap()
                .id,
            *cold
        );
        assert_eq!(
            directory
                .ensure_journal_doc("2026-12-06", JournalDay::Future)
                .unwrap()
                .id,
            pending.id
        );

        store.docs.get_mut(trashed_id).unwrap().meta.trashed = false;
        store.touch_meta();
        assert_eq!(
            directory.refresh_changes(&store).1,
            BTreeSet::from([trashed_id.to_owned()])
        );
        assert_eq!(directory.doc_presence(&trashed), DocPresence::Live);
        let mut swapped = DocMap::new();
        for (id, mut entry) in std::mem::take(&mut store.docs) {
            if id == mode_id {
                entry.meta.title = "Replaced document".into();
            }
            swapped.insert(id, entry);
        }
        store.docs = swapped;
        assert_eq!(
            directory.refresh_changes(&store).1,
            BTreeSet::from([mode_id.to_owned()])
        );
        compare_docs(
            &directory,
            &legacy_directory(&store, tomorrow, &pending, &seed),
            ids,
        );
        assert!(directory.commit_creates(&mut store));
        directory.refresh_changes(&store);
        assert!(directory.has_doc(&pending.id));
        assert!(directory.doc_snapshot(&pending.id).is_some());
    }
}
