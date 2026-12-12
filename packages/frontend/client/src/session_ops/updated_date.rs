//! Per-page edit times. The existing sync and storage ticks deliver the trailing write.

use affine_store::PushIntent;

use crate::{ClientResult, WorkspaceSession};

pub(crate) struct EditWindow {
    last_ms: i64,
    pending: bool,
}

impl EditWindow {
    fn due(&self, now_ms: i64) -> bool {
        now_ms < self.last_ms || now_ms.saturating_sub(self.last_ms) >= 1_000
    }
}

impl WorkspaceSession {
    /// A local shell can consume the dates it wrote without scanning the directory.
    pub fn track_page_edit_dates(&mut self) {
        self.edited_pages.get_or_insert_with(Default::default);
    }

    /// A host save can precede the next shell save. Read the current values in case a
    /// different window has changed or deleted a page since that save.
    pub fn take_page_edit_dates(&mut self) -> Vec<(String, i64)> {
        let Some(ids) = self.edited_pages.as_mut().filter(|ids| !ids.is_empty()) else {
            return Vec::new();
        };
        let dir = self.directory.lock_directory();
        std::mem::take(ids)
            .into_iter()
            .filter_map(|id| {
                let date = dir.db().root().get_page(&id).ok()??.updated_date_ms?;
                Some((id, date))
            })
            .collect()
    }

    pub(crate) fn record_page_edit(
        &mut self,
        doc_id: &str,
        title: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<()> {
        let leading = self.edit_windows.get(doc_id).is_none_or(|w| w.due(now_ms));
        let update =
            self.directory
                .sync_page_meta_if_present(doc_id, title, leading.then_some(now_ms))?;
        if let Some(window) = self.edit_windows.get_mut(doc_id) {
            if leading {
                window.last_ms = now_ms;
            }
            window.pending = !leading;
        } else {
            self.edit_windows.insert(
                doc_id.to_owned(),
                EditWindow {
                    last_ms: now_ms,
                    pending: false,
                },
            );
        }
        if let Some(bytes) = update {
            if leading && let Some(ids) = &mut self.edited_pages {
                ids.insert(doc_id.to_owned());
            }
            let push = self.push_local_doc_update(
                self.space_id.clone(),
                bytes,
                PushIntent::Update,
                now_ms,
            )?;
            self.drain_directory_updates_stamped(push);
        }
        Ok(())
    }

    /// Flush due edit times, or all pending ones before the host releases the session.
    pub fn flush_page_edits(&mut self, now_ms: i64, force: bool) -> ClientResult<()> {
        let mut due = Vec::new();
        self.edit_windows.retain(|id, window| {
            if window.pending && (force || window.due(now_ms)) {
                due.push(id.clone());
            }
            window.pending || !window.due(now_ms)
        });
        for id in due {
            self.edit_windows.remove(&id);
            self.record_page_edit(&id, None, now_ms)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use affine_store::workspace_db::{PageIdSource, PageMetaEntry, WorkspaceDb};
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};

    use super::*;
    use crate::{EditorDocMode, HostKind, SqliteWorkspaceStore};

    const NOW: i64 = 1_799_876_543_210;

    fn legacy() -> WorkspaceSession {
        let mut db = WorkspaceDb::new("space", "user", 1);
        db.initialize_meta().unwrap();
        for id in ["a", "b"] {
            db.create_page(PageIdSource::Explicit(id), "", 10).unwrap();
        }
        db.drain_pending_updates();
        WorkspaceSession::from_local_workspace_db(db, 1, HostKind::Native, NOW).unwrap()
    }

    fn meta(session: &WorkspaceSession, id: &str) -> PageMetaEntry {
        let dir = session.directory().lock_directory();
        let root = dir.db().root();
        let row = root.get_page(id).unwrap().unwrap();
        assert!(root.list_pages_shared().unwrap().contains(&row));
        row
    }

    fn editor(id: &str) -> PageDocSession {
        let mut page = PageDocSession::new(id, 20).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: String::new(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page
    }

    #[test]
    fn new_page_and_journal_have_one_dated_root_write_and_keep_the_date_on_retry() {
        let mut session = legacy();
        for (intent, journal) in [("plain", None), ("daily", Some("1999-01-01"))] {
            let (doc, updates) = session
                .create_document("", EditorDocMode::Page, Some(intent), NOW)
                .unwrap();
            let id = doc.id.as_str();
            assert_eq!(updates.iter().filter(|u| u.doc_id == "space").count(), 1);
            if let Some(date) = journal {
                session.set_doc_journal_date(id, date, NOW + 1).unwrap();
            }
            let (_, retry) = session
                .create_document("", EditorDocMode::Page, Some(intent), NOW + 2)
                .unwrap();
            assert!(retry.iter().all(|u| u.doc_id != "space"));
            assert_eq!(meta(&session, id).updated_date_ms, Some(NOW));
        }
        assert_eq!(meta(&session, "b").updated_date_ms, None);
    }

    #[test]
    fn first_local_code_or_image_edit_reaches_a_second_replica_without_a_reply() {
        for spec in [
            BlockSpec::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into(),
                caption: String::new(),
            },
            BlockSpec::Image {
                source_id: "image".into(),
                width: 12.0,
                height: 10.0,
                caption: String::new(),
                xywh: None,
            },
        ] {
            let mut session = legacy();
            let seed = session
                .directory()
                .lock_directory()
                .db()
                .root()
                .encode_update_v1()
                .unwrap();
            let db = WorkspaceDb::from_root_update_v1("space", "user", 2, &seed, &[]).unwrap();
            let mut peer =
                WorkspaceSession::from_local_workspace_db(db, 2, HostKind::Native, NOW).unwrap();
            let untouched = meta(&session, "b");
            let mut edit = editor("a");
            let mut page = PageDocSession::new("a", 3).unwrap();
            page.apply_remote_update_v1(&edit.encode_update_v1().unwrap())
                .unwrap();
            session.register_loaded_doc("a", page);
            let mut other = PageDocSession::new("a", 4).unwrap();
            other
                .apply_remote_update_v1(&edit.encode_update_v1().unwrap())
                .unwrap();
            peer.register_loaded_doc("a", other);
            assert_eq!(meta(&session, "a").updated_date_ms, None);
            assert!(!session.merge_local_doc_update("a", &[0, 0], NOW).unwrap());
            assert!(!session.rename_document("a", "", NOW).unwrap());
            assert_eq!(session.pending_persist_count(), 0);
            let delta = edit
                .add_block("only", spec, Some("note"), None, 3)
                .unwrap()
                .unwrap()
                .update;
            assert!(session.merge_local_doc_update("a", &delta, NOW).unwrap());
            assert_eq!(meta(&session, "a").updated_date_ms, Some(NOW));
            assert_eq!(meta(&session, "b"), untouched);
            let updates = session.drain_persist_updates();
            assert_eq!(updates.len(), 2);
            for update in updates {
                peer.apply_remote_update_bytes(&update.doc_id, &update.update, NOW + 20)
                    .unwrap();
                if update.doc_id == "a" {
                    assert_eq!(meta(&peer, "a").updated_date_ms, None);
                }
            }
            assert_eq!(meta(&peer, "a"), meta(&session, "a"));
            assert_eq!(meta(&peer, "b"), untouched);
            assert!(
                !peer
                    .merge_local_doc_update("a", &delta, NOW + 5000)
                    .unwrap()
            );
            peer.flush_page_edits(NOW + 6000, true).unwrap();
            assert_eq!(peer.drain_persist_updates().len(), 2);
            assert_eq!(meta(&peer, "a").updated_date_ms, Some(NOW));
        }
    }

    #[test]
    fn staged_edit_is_immediate_and_hydration_and_replay_do_not_refresh_it() {
        let mut s = legacy();
        let mut page = editor("a");
        let edit = page
            .insert_text("root", "prop:title", 0, "title", 3)
            .unwrap()
            .unwrap()
            .update;
        assert!(s.merge_local_doc_update("a", &edit, NOW).unwrap());
        assert_eq!(meta(&s, "a").updated_date_ms, Some(NOW));
        assert!(!s.merge_local_doc_update("a", &edit, NOW + 2000).unwrap());
        s.register_loaded_doc("a", page);
        assert!(!s.merge_local_doc_update("a", &edit, NOW + 3000).unwrap());
        assert_eq!(meta(&s, "a").updated_date_ms, Some(NOW));
        assert_eq!(s.drain_persist_updates().len(), 2);
    }

    #[test]
    fn title_and_date_share_one_write_and_windows_flush_independently() {
        let mut s = legacy();
        s.track_page_edit_dates();
        for (id, offset, title) in [
            ("a", 0, "A"),
            ("a", 5, "AA"),
            ("b", 20, "B"),
            ("b", 50, "BB"),
        ] {
            assert!(s.rename_document(id, title, NOW + offset).unwrap());
            let writes = s.drain_persist_updates();
            assert_eq!(writes.len(), 1);
            assert_eq!(writes[0].doc_id, "space");
        }
        assert_eq!(
            s.take_page_edit_dates(),
            [("a".to_owned(), NOW), ("b".to_owned(), NOW + 20)]
        );
        assert_eq!(meta(&s, "a").title, "AA");
        s.flush_page_edits(NOW + 999, false).unwrap();
        assert_eq!(s.pending_persist_count(), 0);
        s.flush_page_edits(NOW + 1000, false).unwrap();
        s.flush_page_edits(NOW + 1000, false).unwrap();
        assert_eq!(s.take_page_edit_dates(), [("a".to_owned(), NOW + 1000)]);
        assert_eq!(meta(&s, "b").updated_date_ms, Some(NOW + 20));
        s.flush_page_edits(NOW + 1001, true).unwrap();
        s.flush_page_edits(NOW + 2002, false).unwrap();
        assert_eq!(s.take_page_edit_dates(), [("b".to_owned(), NOW + 1001)]);
        assert_eq!(s.drain_persist_updates().len(), 2);
        assert!(s.edit_windows.is_empty());
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn peer_receives_the_same_single_root_update_as_storage_for_each_edit_time() {
        use crate::{session_ops::RowProof, test_peer::MemoryDocumentPeer};
        let mut s = WorkspaceSession::new(
            "space",
            "user",
            1,
            HostKind::Native,
            "server",
            "https://example.com",
            NOW,
        )
        .unwrap();
        let peer = MemoryDocumentPeer::default();
        s.bind_document_peer(Box::new(peer.clone())).unwrap();
        let (doc, _) = s
            .create_document("", EditorDocMode::Page, None, NOW)
            .unwrap();
        let id = doc.id.as_str();
        let root = s.doc_address("space").unwrap();
        assert_eq!(
            peer.take_pushes()
                .iter()
                .filter(|p| p.address == root)
                .count(),
            1
        );
        let mut editor = PageDocSession::new(id, 2).unwrap();
        editor
            .apply_remote_update_v1(&s.doc_update_v1(id).unwrap())
            .unwrap();
        for offset in [1, 2] {
            let delta = editor
                .insert_text("p-1", "prop:text", 0, "x", 1)
                .unwrap()
                .unwrap()
                .update;
            s.merge_local_doc_update(id, &delta, NOW + offset).unwrap();
        }
        for offset in [1, 1001] {
            if offset == 1001 {
                s.flush_page_edits(NOW + offset, false).unwrap();
            }
            let pushes: Vec<_> = peer
                .take_pushes()
                .into_iter()
                .filter(|p| p.address == root)
                .collect();
            let writes: Vec<_> = s
                .drain_stamped_persist_updates()
                .into_iter()
                .filter(|(u, _)| u.doc_id == "space")
                .collect();
            assert_eq!((pushes.len(), writes.len()), (1, 1));
            let (row, stamp) = &writes[0];
            assert_eq!(row.update, pushes[0].update_v1);
            assert_eq!(stamp.event_ms, Some(NOW + offset));
            assert_eq!(stamp.proof, RowProof::Pushed(pushes[0].seq.0));
        }
    }

    #[tokio::test]
    async fn sqlite_failed_flush_keeps_the_same_edit_for_cold_reopen() {
        let dir = std::env::temp_dir().join(format!("affine-page-dates-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || SqliteWorkspaceStore::open(&dir, "workspace", "local", "space");
        let store = open().await.unwrap();
        let mut s = store
            .load_workspace_session("user", 1, HostKind::Native, "", "", NOW)
            .await
            .unwrap();
        let (doc, updates) = s
            .create_document("A", EditorDocMode::Page, None, NOW)
            .unwrap();
        let id = doc.id.as_str();
        s.enqueue_pending_persist_updates(updates);
        store
            .flush_session_mutations(&mut s, None, NOW)
            .await
            .unwrap();
        let path =
            affine_store::sqlite::resolve_workspace_db_path(&dir, "workspace", "local", "space")
                .unwrap();
        let read_only = SqliteWorkspaceStore::open_existing_file(&path)
            .await
            .unwrap();
        let cold = read_only
            .load_workspace_session("user", 2, HostKind::Native, "", "", NOW + 1)
            .await
            .unwrap();
        assert_eq!(meta(&cold, id).updated_date_ms, Some(NOW));
        assert_eq!(cold.pending_persist_count(), 0);
        assert!(s.rename_document(id, "B", NOW + 100).unwrap());
        assert!(s.rename_document(id, "C", NOW + 200).unwrap());
        assert!(
            read_only
                .flush_session_mutations(&mut s, None, NOW + 1100)
                .await
                .is_err()
        );
        assert_eq!(meta(&s, id).updated_date_ms, Some(NOW + 1100));
        assert_eq!(s.pending_persist_count(), 5);
        read_only.close().await;
        store
            .flush_session_mutations(&mut s, None, NOW + 2000)
            .await
            .unwrap();
        store.close().await;
        let reopened = open().await.unwrap();
        let cold = reopened
            .load_workspace_session("user", 3, HostKind::Native, "", "", NOW + 3000)
            .await
            .unwrap();
        assert_eq!(meta(&cold, id).updated_date_ms, Some(NOW + 1100));
        assert_eq!(meta(&cold, id).title, "C");
        assert_eq!(cold.pending_persist_count(), 0);
        reopened.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }
}
