//! Inline comment anchors written into stored documents.

use blocksuite_playground_doc::comment::{comment_spans, inline_comment_key};
use playground::CommentSelection;
use y_octo::{Any, TextAttributes};

use super::{DesktopDocStore, LiveDocEntry};

impl DesktopDocStore {
    /// Mark the selected text with comment `id` in its stored document without adding an undo
    /// step and queue the update for the connected session. Returns whether the document changed.
    pub(crate) fn attach_comment(&mut self, selection: &CommentSelection, id: &str) -> bool {
        let doc_id = selection.document_id.as_str();
        self.commit_inline_mark(doc_id, |entry| {
            entry
                .try_session_mut()
                .is_some_and(|session| matches!(selection.attach(session, id), Ok(Some(_))))
        })
    }

    /// Update or remove all inline comment marks for `id` in the stored document without adding
    /// an undo step and queue the diff for the connected session. Returns whether the document
    /// changed.
    pub(crate) fn update_comment_mark(
        &mut self,
        doc_id: &str,
        id: &str,
        open: Option<bool>,
    ) -> bool {
        let key = inline_comment_key(id);
        let value = match open {
            Some(true) => Any::True,
            Some(false) => Any::False,
            None => Any::Null,
        };
        self.commit_inline_mark(doc_id, |entry| {
            let spans = entry
                .snapshot()
                .root
                .as_ref()
                .map(|root| comment_spans(root, &key, &value))
                .unwrap_or_default();
            if spans.is_empty() {
                return false;
            }
            let Some(session) = entry.try_session_mut() else {
                return false;
            };
            let commit = session.untracked_edit(|page| {
                for (block, start, length) in &spans {
                    page.format_text_untracked(
                        block,
                        "prop:text",
                        *start,
                        *length,
                        TextAttributes::from([(key.clone(), value.clone())]),
                    )?;
                }
                Ok(())
            });
            matches!(commit, Ok(Some(_)))
        })
    }

    pub(crate) fn commit_inline_mark(
        &mut self,
        doc_id: &str,
        edit: impl FnOnce(&mut LiveDocEntry) -> bool,
    ) -> bool {
        self.try_commit_inline_mark(doc_id, |entry| Ok(edit(entry)))
            .unwrap_or(false)
    }

    pub(crate) fn try_commit_inline_mark(
        &mut self,
        doc_id: &str,
        edit: impl FnOnce(&mut LiveDocEntry) -> anyhow::Result<bool>,
    ) -> anyhow::Result<bool> {
        if self.is_readonly_sqlite()
            || !self
                .docs
                .get(doc_id)
                .is_some_and(|entry| !entry.meta.trashed)
            || !self
                .ensure_doc_hydrated(doc_id)
                .map_err(anyhow::Error::msg)?
        {
            return Ok(false);
        }
        self.ensure_local_session_doc_loaded(doc_id);
        let Some(entry) = self
            .docs
            .get_mut(doc_id)
            .filter(|entry| !entry.meta.trashed)
        else {
            return Ok(false);
        };
        let before = entry.ensure_session()?.encode_state_vector_v1()?;
        if !edit(entry)? {
            return Ok(false);
        }
        let session = entry.ensure_session()?;
        let snapshot = session.read_page_snapshot_arc()?;
        let revision = session.revision();
        let delta = session.encode_diff_v1(&before)?;
        entry.set_snapshot(snapshot);
        entry.revision = revision;
        self.enqueue_doc_update(doc_id, delta);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        comment::inline_comments,
        schema::{BlockSpec, ParagraphType},
    };
    use ui_tokens::ThemeMode;
    use y_octo::{Any, TextAttributes, TextDeltaOp};

    use crate::state::DesktopAppState;

    #[test]
    fn stored_comment_mark_updates_stay_untracked_and_preserve_redo() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
        let doc_id = state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("active doc")
            .to_string();
        let entry = state.store.docs.get_mut(&doc_id).expect("doc entry");
        let note_id = entry.note_id.clone();
        let session = entry.try_session_mut().expect("session");
        session
            .add_block(
                "c-para",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "hello world".into(),
                },
                Some(&note_id),
                None,
                10,
            )
            .expect("add paragraph");
        session
            .format_text(
                "c-para",
                "prop:text",
                0,
                5,
                TextAttributes::from([
                    ("comment-t1".into(), Any::True),
                    ("bold".into(), Any::True),
                ]),
                11,
            )
            .expect("seed comment mark");
        session.stop_capturing().expect("isolate setup");
        session
            .insert_text("c-para", "prop:text", 11, "!", 20)
            .expect("tracked typing");
        assert!(session.undo().expect("undo typing").is_some());
        assert!(session.can_redo());
        let snapshot = session.read_page_snapshot_arc().expect("snapshot");
        entry.set_snapshot(snapshot);

        for (open, expected) in [(Some(false), vec![("t1", false)]), (None, vec![])] {
            assert!(state.store.update_comment_mark(&doc_id, "t1", open));
            let entry = state.store.docs.get_mut(&doc_id).expect("doc entry");
            let session = entry.try_session().expect("session");
            assert!(session.can_redo());
            let (rich, _) = session.read_editable_text("c-para").expect("read text");
            let comments: Vec<_> = rich
                .delta
                .iter()
                .filter_map(|op| match op {
                    TextDeltaOp::Insert {
                        format: Some(attrs),
                        ..
                    } => Some(inline_comments(attrs).collect::<Vec<_>>()),
                    _ => None,
                })
                .flatten()
                .collect();
            assert_eq!(comments, expected);
        }

        let entry = state.store.docs.get_mut(&doc_id).expect("doc entry");
        let session = entry.try_session_mut().expect("session");
        assert!(session.redo().expect("redo typing").is_some());
        let (rich, _) = session.read_editable_text("c-para").expect("redone");
        assert_eq!(rich.plain, "hello world!");
    }

    #[test]
    fn comment_edits_hydrate_unhydrated_and_deferred_docs_and_persist() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, WorkspaceSession};
        use affine_store::workspace_db::{LOCAL_USER_ID, PageIdSource, WorkspaceDb};
        use blocksuite_playground_doc::{client_id_from_seed, session::PageDocSession};

        use crate::{
            StoredDocs,
            doc_store::{
                DesktopDocStore, PendingUpdates, SessionWriter, load_workspace,
                merge_pending_updates,
            },
        };

        const SPACE: &str = "ws-comment-lazy";
        const DOC: &str = "doc-comment";
        const NOW_MS: i64 = 1_764_810_000_000;

        let build_commented_page = |seed: u64| {
            let mut page = PageDocSession::new(DOC, client_id_from_seed(seed)).expect("page");
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Commented".into(),
                },
                None,
                None,
                1,
            )
            .expect("root");
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .expect("note");
            page.add_block(
                "c-para",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "hello world".into(),
                },
                Some("note"),
                None,
                3,
            )
            .expect("para");
            page.format_text(
                "c-para",
                "prop:text",
                0,
                5,
                TextAttributes::from([("comment-t1".into(), Any::True)]),
                4,
            )
            .expect("mark");
            page
        };

        let assert_resolved = |updates: &[Vec<u8>]| {
            let mut replayed = PageDocSession::new(DOC, client_id_from_seed(999)).expect("replay");
            for upd in updates {
                replayed.apply_remote_update_v1(upd).expect("apply");
            }
            let (rich, _) = replayed
                .read_editable_text("c-para")
                .expect("read replayed");
            assert_eq!(rich.plain, "hello world");
            let comments: Vec<_> = rich
                .delta
                .iter()
                .filter_map(|op| match op {
                    TextDeltaOp::Insert {
                        format: Some(attrs),
                        ..
                    } => Some(inline_comments(attrs).collect::<Vec<_>>()),
                    _ => None,
                })
                .flatten()
                .collect();
            assert_eq!(comments, vec![("t1", false)]);
        };

        // 1. Unhydrated doc in a connected workspace hydrates from session and persists.
        let mut db = WorkspaceDb::new(SPACE, LOCAL_USER_ID, client_id_from_seed(920));
        db.initialize_meta().expect("init");
        db.create_page(PageIdSource::Explicit(DOC), "Commented", NOW_MS)
            .expect("page");
        let root_bytes = db.root().encode_update_v1().expect("root");
        let session_db = WorkspaceDb::from_root_update_v1(
            SPACE,
            LOCAL_USER_ID,
            client_id_from_seed(921),
            &root_bytes,
            &[],
        )
        .expect("session db");
        let mut session = WorkspaceSession::from_local_workspace_db(
            session_db,
            client_id_from_seed(921),
            HostKind::Web,
            NOW_MS,
        )
        .expect("session");
        let base_page = build_commented_page(922);
        let base_bytes = base_page.encode_update_v1().expect("base");
        session.register_loaded_doc(DOC.to_owned(), base_page);
        let shared = Arc::new(Mutex::new(session));
        let pending = PendingUpdates::default();

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        store.workspaces[0].id = SPACE.to_owned();
        let loaded = load_workspace(db, client_id_from_seed(923)).expect("load");
        store.directory = loaded.directory;
        store.docs = loaded.docs;
        store.reindex_all();
        store.bind_writer(SessionWriter::new(
            SPACE,
            shared.clone(),
            pending.clone(),
            NOW_MS,
        ));
        assert!(!store.get_doc(DOC).unwrap().is_hydrated());
        assert!(store.update_comment_mark(DOC, "t1", Some(false)));
        assert!(store.get_doc(DOC).unwrap().is_hydrated());

        let persisted: Vec<Vec<u8>> = {
            let mut guard = shared.lock().unwrap();
            merge_pending_updates(&pending, &mut guard, NOW_MS + 10).expect("merge");
            guard
                .drain_persist_updates()
                .into_iter()
                .filter(|u| u.doc_id == DOC)
                .map(|u| u.update)
                .collect()
        };
        assert!(!persisted.is_empty());
        let mut replay_frames = vec![base_bytes];
        replay_frames.extend(persisted);
        assert_resolved(&replay_frames);

        // 2. Deferred local session doc (open_local_session) loads into session before edit.
        let base_bytes = build_commented_page(924).encode_update_v1().expect("base");
        let stored = StoredDocs::from([
            (SPACE.to_owned(), vec![root_bytes]),
            (DOC.to_owned(), vec![base_bytes.clone()]),
        ]);
        let mut deferred_store = DesktopDocStore::seed_showcase("2026-12-09");
        deferred_store.workspaces[0].id = SPACE.to_owned();
        let deferred_session = deferred_store
            .open_local_session(Some(&stored), NOW_MS, |frames| Ok(frames[0].clone()))
            .expect("open local");
        assert_eq!(deferred_session.loaded_doc_count(), 0);
        let shared = Arc::new(Mutex::new(deferred_session));
        let pending = PendingUpdates::default();
        deferred_store.bind_writer(SessionWriter::new(
            SPACE,
            shared.clone(),
            pending.clone(),
            NOW_MS,
        ));

        assert!(deferred_store.update_comment_mark(DOC, "t1", Some(false)));
        assert!(shared.lock().unwrap().is_doc_loaded(DOC));
        let mut replay_frames = vec![base_bytes];
        {
            let mut guard = shared.lock().unwrap();
            merge_pending_updates(&pending, &mut guard, NOW_MS + 10).expect("merge");
            replay_frames.extend(
                guard
                    .drain_persist_updates()
                    .into_iter()
                    .filter(|u| u.doc_id == DOC)
                    .map(|u| u.update),
            );
        }
        assert_resolved(&replay_frames);
    }
}
