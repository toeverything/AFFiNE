//! Live [`WorkspaceDocDirectory`] adapter injected into the mobile shell's embedded
//! `PlaygroundView` for `@` mention search, navigation, and inline linked-doc creation.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use affine_client::{Origin, domain::CivilDate};
use affine_store::workspace_db::derive_page_id_for_op;
use playground::directory::{
    DirectoryError, DocQueryPage, DocQueryRequest, EditorDocDisplay, EditorDocId, EditorDocMode,
    EditorDocPreview, EditorDocSummary, JournalDay, MatchedDocSummary, WorkspaceDocDirectory,
    match_exact_substring_utf16,
};

use crate::state::{DocMode, MobileAppState, MobileDocRecord};

/// Host-level event emitted by the embedded `PlaygroundView` or its `WorkspaceDocDirectory`.
#[derive(Clone, Debug)]
pub(super) enum EditorShellEvent {
    OpenDoc(String),
    CreateDoc {
        id: String,
        title: String,
        mode: EditorDocMode,
        update_v1: Option<Vec<u8>>,
    },
}

#[derive(Default)]
pub(super) struct MobileDirShared {
    docs: Vec<EditorDocSummary>,
    previews: HashMap<String, EditorDocPreview>,
    displays: HashMap<String, EditorDocDisplay>,
    create_intents: HashMap<String, (EditorDocSummary, bool)>,
    /// Workspace of the snapshot, which scopes the IDs of new documents.
    workspace_id: String,
    /// IDs of every document of the workspace, trashed ones included, and of the documents
    /// this directory created. A new document never takes one of them.
    reserved_ids: HashSet<String>,
    pub(super) pending_events: Vec<EditorShellEvent>,
}

/// Live `WorkspaceDocDirectory` adapter injected into `PlaygroundView` for `@` mention search,
/// navigation, and inline linked-doc creation against the active mobile workspace.
#[derive(Clone)]
pub(super) struct MobileShellDocDirectory {
    shared: Rc<RefCell<MobileDirShared>>,
}

impl MobileShellDocDirectory {
    pub(super) fn new(shared: Rc<RefCell<MobileDirShared>>) -> Self {
        Self { shared }
    }
}

impl WorkspaceDocDirectory for MobileShellDocDirectory {
    fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
        if req.cancel.is_cancelled() {
            return Ok(DocQueryPage {
                items: Vec::new(),
                next_cursor: None,
                cancelled: true,
            });
        }
        let shared = self.shared.borrow();
        let mut matches: Vec<MatchedDocSummary> = shared
            .docs
            .iter()
            .filter_map(|doc| {
                let (score, highlights) = match_exact_substring_utf16(&doc.title, &req.query)?;
                Some(MatchedDocSummary {
                    doc: doc.clone(),
                    score,
                    title_highlights: highlights,
                })
            })
            .collect();
        matches.sort_by(|a, b| {
            a.score
                .total_cmp(&b.score)
                .then_with(|| b.doc.updated_at_ms.cmp(&a.doc.updated_at_ms))
        });
        let limit = req.limit.max(1);
        matches.truncate(limit);
        Ok(DocQueryPage {
            items: matches,
            next_cursor: None,
            cancelled: false,
        })
    }

    fn rename_doc_title(
        &mut self,
        id: &EditorDocId,
        title: &str,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let mut shared = self.shared.borrow_mut();
        let Some(doc) = shared.docs.iter_mut().find(|d| d.id == *id) else {
            return Err(DirectoryError::NotFound(id.clone()));
        };
        doc.title = title.to_string();
        Ok(doc.clone())
    }

    fn create_linked_doc(
        &mut self,
        title: &str,
        mode: EditorDocMode,
        intent_id: Option<&str>,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let mut shared = self.shared.borrow_mut();
        if let Some(intent) = intent_id
            && let Some((existing, _)) = shared.create_intents.get(intent)
        {
            return Ok(existing.clone());
        }
        // Like the desktop directory, the ID derives from the intent, or from a random one, in
        // the scope of the workspace, so that offline replicas do not collide.
        let mut intent = intent_id
            .filter(|intent| !intent.is_empty())
            .map(str::to_owned);
        let id = loop {
            let op = match intent.take() {
                Some(intent) => intent,
                None => blocksuite_playground_doc::try_random_client_id()
                    .map(|n| format!("linked-{n}"))
                    .map_err(|err| DirectoryError::Other(err.to_string()))?,
            };
            let candidate = derive_page_id_for_op(&shared.workspace_id, &op);
            if shared.reserved_ids.insert(candidate.clone()) {
                break candidate;
            }
        };
        let summary = EditorDocSummary {
            id: EditorDocId::new(id.clone()),
            title: title.to_string(),
            mode,
            updated_at_ms: 1_764_002_000,
        };
        shared.docs.push(summary.clone());
        shared.displays.insert(
            id.clone(),
            EditorDocDisplay {
                mode,
                journal: None,
            },
        );
        if let Some(intent) = intent_id {
            shared
                .create_intents
                .insert(intent.to_string(), (summary.clone(), false));
        }
        shared.pending_events.push(EditorShellEvent::CreateDoc {
            id,
            title: title.to_string(),
            mode,
            update_v1: None,
        });
        Ok(summary)
    }

    fn seed_created_doc(
        &mut self,
        id: &EditorDocId,
        update_v1: Vec<u8>,
    ) -> Result<(), DirectoryError> {
        let mut shared = self.shared.borrow_mut();
        let seed = shared
            .pending_events
            .iter_mut()
            .find_map(|event| match event {
                EditorShellEvent::CreateDoc {
                    id: created,
                    update_v1,
                    ..
                } if created == id.as_str() => Some(update_v1),
                _ => None,
            });
        let Some(seed) = seed else {
            return Err(DirectoryError::NotFound(id.clone()));
        };
        *seed = Some(update_v1);
        Ok(())
    }

    fn has_create_intent(&self, intent_id: &str) -> bool {
        self.shared.borrow().create_intents.contains_key(intent_id)
    }

    fn is_create_intent_linked(&self, intent_id: &str) -> bool {
        self.shared
            .borrow()
            .create_intents
            .get(intent_id)
            .is_some_and(|(_, linked)| *linked)
    }

    fn mark_create_intent_linked(&mut self, intent_id: &str) {
        if let Some((_, linked)) = self.shared.borrow_mut().create_intents.get_mut(intent_id) {
            *linked = true;
        }
    }

    fn mark_doc_root_registered(&mut self, _id: &EditorDocId) {}

    fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
        self.shared.borrow().previews.get(id.as_str()).cloned()
    }

    fn doc_display(&self, id: &EditorDocId) -> Option<EditorDocDisplay> {
        self.shared.borrow().displays.get(id.as_str()).copied()
    }
}

fn directory_entry(
    doc: &MobileDocRecord,
    locale: crate::Locale,
    today: Option<CivilDate>,
) -> (EditorDocSummary, EditorDocPreview, EditorDocDisplay) {
    let title = doc.display_title(locale);
    let mode = match doc.primary_mode {
        DocMode::Page => EditorDocMode::Page,
        DocMode::Edgeless => EditorDocMode::Edgeless,
    };
    let journal = doc
        .journal_date
        .as_deref()
        .and_then(CivilDate::parse)
        .zip(today)
        .map(|(date, today)| match date.cmp(&today) {
            std::cmp::Ordering::Less => JournalDay::Past,
            std::cmp::Ordering::Equal => JournalDay::Today,
            std::cmp::Ordering::Greater => JournalDay::Future,
        });
    (
        EditorDocSummary {
            id: EditorDocId::new(doc.id.clone()),
            title: title.clone(),
            mode,
            updated_at_ms: doc.updated_at_ms,
        },
        EditorDocPreview {
            title,
            snippet: doc.body_preview.clone(),
            updated_at_ms: doc.updated_at_ms,
            revision: doc.clock,
        },
        EditorDocDisplay { mode, journal },
    )
}

/// Refresh the shared directory snapshot from the active workspace's non-trashed docs. With
/// `since` as `(docs revision, bulk revision)` of the same workspace, only the documents changed
/// after it are refreshed in place, unless one of them joined or left the directory; otherwise
/// the snapshot is rebuilt. Return whether any reference title or icon changed.
pub(super) fn sync_directory_snapshot(
    state: &MobileAppState,
    shared: &Rc<RefCell<MobileDirShared>>,
    since: Option<(u64, u64)>,
) -> bool {
    let locale = state.locale();
    let today = CivilDate::parse(&state.today_date);
    let ws = state.active_workspace();
    let mut directory = shared.borrow_mut();
    if directory.workspace_id != ws.summary.id {
        directory.workspace_id = ws.summary.id.clone();
        directory.reserved_ids.clear();
    }
    if let Some(changed) = since.and_then(|(docs, bulk)| ws.doc_changes_since(docs, bulk)) {
        let changed: Vec<&str> = changed.collect();
        let in_place = changed.iter().all(|id| {
            let listed = directory.previews.contains_key(*id);
            ws.doc(id).is_some_and(|d| !d.trashed) == listed
        });
        if in_place {
            let ids = changed.iter().map(|id| (*id).to_owned());
            directory.reserved_ids.extend(ids);
            let active = changed
                .into_iter()
                .filter_map(|id| ws.doc(id))
                .filter(|d| !d.trashed);
            let mut display_changed = false;
            for doc in active {
                let (summary, preview, display) = directory_entry(doc, locale, today);
                if let Some(slot) = directory.docs.iter_mut().find(|d| d.id == summary.id) {
                    *slot = summary;
                }
                display_changed |= directory.displays.insert(doc.id.clone(), display)
                    != Some(display)
                    || directory
                        .previews
                        .get(&doc.id)
                        .is_none_or(|old| old.title != preview.title);
                directory.previews.insert(doc.id.clone(), preview);
            }
            return display_changed;
        }
    }
    directory.docs.clear();
    let old_previews = std::mem::take(&mut directory.previews);
    let old_displays = std::mem::take(&mut directory.displays);
    let ids = ws.docs().iter().map(|doc| doc.id.clone());
    directory.reserved_ids.extend(ids);
    let mut title_changed = false;
    for doc in ws.docs().iter().filter(|d| !d.trashed) {
        let (summary, preview, display) = directory_entry(doc, locale, today);
        title_changed |= old_previews
            .get(&doc.id)
            .is_none_or(|old| old.title != preview.title);
        directory.docs.push(summary);
        directory.previews.insert(doc.id.clone(), preview);
        directory.displays.insert(doc.id.clone(), display);
    }
    title_changed || old_displays != directory.displays
}

/// Drain pending open/create events emitted by the embedded `PlaygroundView` into `MobileAppState`.
pub(super) fn drain_editor_events(
    state: &mut MobileAppState,
    shared: &Rc<RefCell<MobileDirShared>>,
    now_ms: f64,
) {
    let events: Vec<EditorShellEvent> = {
        let mut directory = shared.borrow_mut();
        std::mem::take(&mut directory.pending_events)
    };
    for ev in events {
        match ev {
            EditorShellEvent::CreateDoc {
                id,
                title,
                mode,
                update_v1,
            } => {
                if state.active_workspace_read_only() {
                    continue;
                }
                let updated_at_ms = state.scheduler_doc_time_ms(now_ms);
                let ws = state.active_workspace_mut();
                if ws.doc(&id).is_none() {
                    ws.docs_mut().push(MobileDocRecord {
                        id: id.clone(),
                        title,
                        body_preview: String::new(),
                        tags: Vec::new(),
                        updated_date_ms: Some(updated_at_ms),
                        updated_at_ms,
                        is_favorite: false,
                        trashed: false,
                        journal_date: None,
                        primary_mode: match mode {
                            EditorDocMode::Page => crate::state::DocMode::Page,
                            EditorDocMode::Edgeless => crate::state::DocMode::Edgeless,
                        },
                        clock: 1,
                        outgoing_edges: Vec::new(),
                        blocks: Vec::new(),
                    });
                    ws.summary.doc_count = ws.active_doc_count();
                    if let Some(update_v1) = update_v1 {
                        ws.set_doc_crdt_update(&id, update_v1);
                    }
                }
            }
            EditorShellEvent::OpenDoc(target_id) => {
                if state.doc_by_id(&target_id).is_some() {
                    let parent_seq = state
                        .active_workspace()
                        .history
                        .current()
                        .map(|e| e.seq)
                        .unwrap_or(0);
                    state.open_doc(
                        &target_id,
                        Origin::DocLink {
                            parent_seq,
                            block_id: None,
                        },
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui_tokens::ThemeMode;

    use super::{MobileDirShared, sync_directory_snapshot};
    use crate::{Locale, seed_showcase_state};

    #[test]
    fn directory_sync_rebuilds_when_since_comes_from_another_workspace() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
        state.workspace_store[1]
            .doc_mut("doc-personal-2")
            .expect("doc")
            .title += " v2";
        let shared = Rc::new(RefCell::new(MobileDirShared::default()));
        state.select_workspace(1, 1.0);
        let personal = state.active_workspace();
        let since = (personal.docs_revision(), personal.doc_bulk_revision());
        assert!(since.0 > state.workspace_store[0].docs_revision());
        sync_directory_snapshot(&state, &shared, None);
        state.select_workspace(0, 2.0);
        sync_directory_snapshot(&state, &shared, Some(since));
        let directory = shared.borrow();
        assert!(!directory.previews.contains_key("doc-personal-1"));
        assert!(directory.previews.contains_key("doc-arch"));
        let listed = directory.docs.iter().map(|d| d.id.as_str());
        assert!(
            listed.eq(state
                .active_workspace()
                .docs()
                .iter()
                .filter(|d| !d.trashed)
                .map(|d| d.id.as_str()))
        );
    }

    #[test]
    fn seeded_linked_doc_lands_in_the_crdt_cache_with_its_mode() {
        use playground::directory::{
            DirectoryError, EditorDocId, EditorDocMode, WorkspaceDocDirectory,
        };

        use super::{MobileShellDocDirectory, drain_editor_events};

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-04");
        let shared = Rc::new(RefCell::new(MobileDirShared::default()));
        let mut directory = MobileShellDocDirectory::new(shared.clone());
        let created = directory
            .create_linked_doc("Board", EditorDocMode::Edgeless, None)
            .expect("create");
        let missing = EditorDocId::new("absent");
        assert_eq!(
            directory.seed_created_doc(&missing, vec![1]),
            Err(DirectoryError::NotFound(missing))
        );
        directory
            .seed_created_doc(&created.id, vec![7, 7])
            .expect("seed");
        drain_editor_events(&mut state, &shared, 2.0);
        let ws = state.active_workspace();
        let doc = ws.doc(created.id.as_str()).expect("doc");
        assert_eq!(doc.primary_mode, crate::state::DocMode::Edgeless);
        assert_eq!(
            ws.doc_crdt_updates().get(created.id.as_str()),
            Some(&vec![7, 7])
        );
    }

    #[test]
    fn rebuilt_directory_never_reuses_the_id_of_a_trashed_linked_doc() {
        use playground::directory::{EditorDocMode, WorkspaceDocDirectory};

        use super::{MobileShellDocDirectory, drain_editor_events};

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-04");
        let mut ids = Vec::new();
        for (title, seed) in [("First", vec![1]), ("Second", vec![2])] {
            let shared = Rc::new(RefCell::new(MobileDirShared::default()));
            sync_directory_snapshot(&state, &shared, None);
            let mut directory = MobileShellDocDirectory::new(shared.clone());
            let created = directory
                .create_linked_doc(title, EditorDocMode::Page, None)
                .expect("create");
            directory.seed_created_doc(&created.id, seed).expect("seed");
            drain_editor_events(&mut state, &shared, 3.0);
            let id = created.id.as_str().to_owned();
            if let Some(doc) = state.active_workspace_mut().doc_mut(&id) {
                doc.trashed = true;
            }
            ids.push(id);
        }
        assert_ne!(ids[0], ids[1]);
        let ws = state.active_workspace();
        for (id, title, seed) in [(&ids[0], "First", vec![1]), (&ids[1], "Second", vec![2])] {
            assert_eq!(ws.doc(id).map(|doc| doc.title.as_str()), Some(title));
            assert_eq!(ws.doc_crdt_updates().get(id.as_str()), Some(&seed));
        }
    }
}
