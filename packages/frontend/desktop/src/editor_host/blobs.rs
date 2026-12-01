use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
    sync::{Arc, Mutex, Weak},
};

#[cfg(not(target_arch = "wasm32"))]
use std::collections::BTreeMap;

use affine_client::WorkspaceSession;
use ui::Context;

use super::DesktopEditorHost;
use crate::{
    doc_store::DesktopDocStore,
    workbench::{DesktopShellView, LocalWorkspaces, StoredBlobs},
};

type BlobEntry = (String, Arc<Vec<u8>>);

#[derive(Default)]
pub(super) struct BlobEntries {
    // Revisions increase even when an entry is removed.
    ordered: Vec<(usize, Option<BlobEntry>)>,
    live: usize,
}

impl BlobEntries {
    fn get(&self, revision: usize) -> Option<&BlobEntry> {
        let index = self
            .ordered
            .binary_search_by_key(&revision, |(key, _)| *key)
            .ok()?;
        self.ordered[index].1.as_ref()
    }

    fn push(&mut self, revision: usize, entry: BlobEntry) {
        self.ordered.push((revision, Some(entry)));
        self.live += 1;
    }

    fn remove(&mut self, revision: usize) {
        let Ok(index) = self
            .ordered
            .binary_search_by_key(&revision, |(key, _)| *key)
        else {
            return;
        };
        self.ordered[index].1 = None;
        self.live -= 1;
        // Keep at most one empty slot per live entry without moving the tail on each removal.
        let live = self.len();
        if self.ordered.len() - live > live {
            self.ordered.retain(|(_, entry)| entry.is_some());
        }
    }

    pub(super) fn len(&self) -> usize {
        self.live
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &BlobEntry> {
        self.ordered.iter().filter_map(|(_, entry)| entry.as_ref())
    }

    fn changes_since(&self, revision: usize) -> impl Iterator<Item = &BlobEntry> {
        let start = self.ordered.partition_point(|(key, _)| *key <= revision);
        self.ordered[start..]
            .iter()
            .filter_map(|(_, entry)| entry.as_ref())
    }
}

#[derive(Default)]
pub(super) struct WorkspaceBlobs {
    pub(super) revision: usize,
    // Keep one buffer per source and index it by its most recent change.
    pub(super) entries: BlobEntries,
    sources: HashMap<String, usize>,
    /// Blobs whose cloud download failed repeatedly and still have no bytes.
    pub(super) failed: BTreeSet<String>,
    /// The fetched blob revision of the cloud session that the cache took last.
    fetched: Option<(Weak<Mutex<WorkspaceSession>>, u64)>,
}

impl WorkspaceBlobs {
    fn get(&self, source: &str) -> Option<&Arc<Vec<u8>>> {
        let revision = self.sources.get(source)?;
        self.entries.get(*revision).map(|(_, bytes)| bytes)
    }

    fn put(&mut self, source: String, bytes: Arc<Vec<u8>>) {
        self.failed.remove(&source);
        self.revision += 1;
        if let Some(previous) = self.sources.insert(source.clone(), self.revision) {
            self.entries.remove(previous);
        }
        self.entries.push(self.revision, (source, bytes));
    }
}

impl DesktopEditorHost {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn workspace_blobs_snapshot(&self, workspace_id: &str) -> BTreeMap<String, Vec<u8>> {
        self.workspace_blobs
            .get(workspace_id)
            .map(|blobs| {
                blobs
                    .entries
                    .values()
                    .map(|(source, bytes)| (source.clone(), bytes.as_ref().clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A number that changes whenever the editor blobs of `workspace_id` change.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn workspace_blob_revision(&self, workspace_id: &str) -> usize {
        self.workspace_blobs
            .get(workspace_id)
            .map_or(0, |blobs| blobs.revision)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn workspace_blob_stats(&self, workspace_id: &str) -> (usize, usize) {
        self.workspace_blobs
            .get(workspace_id)
            .map_or((0, 0), |blobs| {
                (
                    blobs.entries.len(),
                    blobs.entries.values().map(|(_, bytes)| bytes.len()).sum(),
                )
            })
    }

    /// The source and size of each blob that the editors of `workspace_id` hold.
    pub fn workspace_blob_sizes(&self, workspace_id: &str) -> Vec<(String, usize)> {
        self.workspace_blobs
            .get(workspace_id)
            .map(|blobs| {
                blobs
                    .entries
                    .values()
                    .map(|(source, bytes)| (source.clone(), bytes.len()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn remove_workspace_blob(&mut self, workspace_id: &str, source: &str) {
        if let Some(blobs) = self.workspace_blobs.get_mut(workspace_id)
            && let Some(revision) = blobs.sources.remove(source)
        {
            blobs.entries.remove(revision);
            blobs.revision += 1;
        }
    }

    pub(crate) fn clear_workspace_blobs(&mut self, workspace_id: &str) {
        self.workspace_blobs.remove(workspace_id);
    }

    pub(crate) fn seed_workspace_blobs(&mut self, workspace_id: &str, blobs: &StoredBlobs) {
        if blobs.is_empty() {
            return;
        }
        let cache = self
            .workspace_blobs
            .entry(workspace_id.to_owned())
            .or_default();
        for (source, bytes) in blobs {
            cache.put(source.clone(), bytes.clone());
        }
    }

    pub(crate) fn bind_local_media(
        &mut self,
        workspaces: &Rc<LocalWorkspaces>,
        cx: &mut Context<DesktopShellView>,
    ) {
        self.local_workspaces = Rc::downgrade(workspaces);
        self.broadcast_blobs(cx);
    }

    pub(crate) fn sync_blobs(
        &mut self,
        store: &DesktopDocStore,
        collect_editor_changes: bool,
        cx: &mut Context<DesktopShellView>,
    ) -> bool {
        if !self.workspace_blobs.is_empty() {
            self.workspace_blobs
                .retain(|id, _| store.workspaces.iter().any(|workspace| &workspace.id == id));
        }

        let mut changes = Vec::new();
        for mounted in self
            .pane_editors
            .values_mut()
            .chain(self.peek_editor.iter_mut())
        {
            if !store
                .workspaces
                .iter()
                .any(|workspace| workspace.id == mounted.workspace_id)
            {
                mounted.blob_cursor = 0;
                mounted.seen_blob_seq = 0;
                mounted.resync_all_blobs = true;
                continue;
            }
            let host_manages = store.synced_session(&mounted.workspace_id).is_some()
                || store.has_readonly_sqlite_backing();
            if mounted.host_manages_blobs != host_manages {
                mounted.host_manages_blobs = host_manages;
                let failed = self
                    .workspace_blobs
                    .get(&mounted.workspace_id)
                    .map(|b| &b.failed);
                mounted.entity.update(cx, |view, cx| {
                    view.set_host_manages_blobs(host_manages, cx);
                    if host_manages && !store.has_readonly_sqlite_backing() {
                        let empty = BTreeSet::new();
                        view.reconcile_host_failed_image_blobs(failed.unwrap_or(&empty), cx);
                    }
                });
            }
            if !collect_editor_changes && !mounted.resync_all_blobs {
                continue;
            }
            let workspace_id = mounted.workspace_id.as_str();
            let blobs = &mounted.entity.read(cx).document().blobs;
            if !mounted.resync_all_blobs && blobs.last_seq() == mounted.seen_blob_seq {
                continue;
            }
            if mounted.resync_all_blobs {
                changes.extend(
                    blobs
                        .iter()
                        .map(|(source, bytes)| (0, workspace_id, source.clone(), bytes.clone())),
                );
                mounted.resync_all_blobs = false;
            } else {
                changes.extend(blobs.changes_since(mounted.seen_blob_seq).map(
                    |(seq, source, bytes)| (seq, workspace_id, source.to_owned(), bytes.clone()),
                ));
            }
            mounted.seen_blob_seq = blobs.last_seq();
        }
        if changes.is_empty() {
            self.take_fetched_blobs(store);
            return self.broadcast_blobs(cx);
        }

        changes.sort_by_key(|(seq, ..)| *seq);
        let local = self.local_workspaces.upgrade();
        for (_, workspace, source, bytes) in changes {
            let blobs = self
                .workspace_blobs
                .entry(workspace.to_owned())
                .or_default();
            if blobs
                .get(&source)
                .is_some_and(|current| Arc::ptr_eq(current, &bytes))
            {
                continue;
            }
            // A cloud workspace uploads the blob through its session; a local one stores it.
            if let Some((session, now_ms)) = store.synced_session(workspace) {
                let mime = affine_client::space_sync::sniff_blob_mime(&bytes);
                let queued = session.lock().is_ok_and(|mut session| {
                    session.queue_editor_blob(&source, bytes.clone(), mime, now_ms) == Ok(true)
                });
                if queued && let Some(wake) = &store.replica_wake {
                    wake.wake();
                }
            } else if let Some(local) = &local {
                local.record_blob(workspace, source.clone(), bytes.clone());
            }
            blobs.put(source, bytes);
        }
        self.take_fetched_blobs(store);
        self.broadcast_blobs(cx)
    }

    /// Show fetched blobs in the open editors when the document content has not changed.
    pub(crate) fn sync_fetched_blobs(
        &mut self,
        store: &DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> bool {
        self.take_fetched_blobs(store) && self.broadcast_blobs(cx)
    }

    /// Put the fetched blobs of the active workspace in its cache with their shared bytes.
    fn take_fetched_blobs(&mut self, store: &DesktopDocStore) -> bool {
        let workspace = &store.active_workspace().id;
        let Some((bound, _)) = store.synced_session(workspace) else {
            return false;
        };
        let Ok(session) = bound.lock() else {
            return false;
        };
        let revision = session.fetched_blob_revision();
        if revision == 0 && !self.workspace_blobs.contains_key(workspace) {
            return false;
        }
        let cache = self.workspace_blobs.entry(workspace.clone()).or_default();
        if cache.fetched.as_ref().is_some_and(|(session, seen)| {
            session.as_ptr() == Arc::as_ptr(&bound) && *seen == revision
        }) {
            return false;
        }
        cache.fetched = Some((Arc::downgrade(&bound), revision));
        let before = cache.revision;
        for (source, bytes) in session.fetched_blobs() {
            if !cache
                .get(source)
                .is_some_and(|current| Arc::ptr_eq(current, bytes))
            {
                cache.put(source.to_owned(), bytes.clone());
            }
        }
        let next_failed: BTreeSet<String> = session
            .failed_blobs()
            .iter()
            .filter(|source| !cache.sources.contains_key(source.as_str()))
            .cloned()
            .collect();
        if cache.failed != next_failed {
            cache.failed = next_failed;
            cache.revision += 1;
        }
        cache.revision != before
    }

    fn broadcast_blobs(&mut self, cx: &mut Context<DesktopShellView>) -> bool {
        let mut changed = false;
        for mounted in self
            .pane_editors
            .values_mut()
            .chain(self.peek_editor.iter_mut())
        {
            let Some(blobs) = self.workspace_blobs.get(&mounted.workspace_id) else {
                continue;
            };
            if mounted.blob_cursor == blobs.revision {
                continue;
            }
            let updates: Vec<_> = {
                let doc = mounted.entity.read(cx).document();
                blobs
                    .entries
                    .changes_since(mounted.blob_cursor)
                    .filter(|(source, bytes)| {
                        doc.blobs
                            .get(source)
                            .is_none_or(|current| !Arc::ptr_eq(current, bytes))
                    })
                    .cloned()
                    .collect()
            };
            let delivered = mounted.entity.update(cx, |view, cx| {
                let mut updated = false;
                if !updates.is_empty() {
                    view.edit_document(cx, |doc| doc.blobs.extend_synced(updates));
                    updated = true;
                }
                if view.reconcile_host_failed_image_blobs(&blobs.failed, cx) {
                    updated = true;
                }
                updated
            });
            changed |= delivered;
            mounted.blob_cursor = blobs.revision;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_changes_keep_revision_order_across_replacements_and_compaction() {
        let mut blobs = WorkspaceBlobs::default();
        for (source, byte) in [("a", 1), ("b", 2), ("c", 3), ("a", 4), ("b", 5)] {
            blobs.put(source.into(), Arc::new(vec![byte]));
        }
        let revision = blobs.sources.remove("c").unwrap();
        blobs.entries.remove(revision);
        blobs.revision += 1;

        assert_eq!(blobs.entries.ordered.len(), 2);
        assert_eq!(blobs.entries.len(), 2);
        assert!(blobs.get("c").is_none());
        assert_eq!(blobs.get("a").unwrap().as_slice(), &[4]);
        assert_eq!(blobs.get("b").unwrap().as_slice(), &[5]);
        for (cursor, expected) in [(0, &["a", "b"][..]), (4, &["b"][..]), (5, &[][..])] {
            let sources: Vec<_> = blobs
                .entries
                .changes_since(cursor)
                .map(|(source, _)| source.as_str())
                .collect();
            assert_eq!(sources, expected);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn editor_blobs_queue_for_upload_and_each_reopened_session_shares_its_fetches_once() {
        use affine_client::{HostKind, blob_ingest::BlobUploadState};
        use affine_store::blob::compute_blob_key;
        use ui_tokens::ThemeMode;

        use crate::{
            DesktopAppState, doc_store::SessionWriter, editor_host::tests::open_test_shell,
        };
        use playground::PlaygroundMode;
        mod memory_peer {
            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../client/tests/support/document_peer.rs"
            ));
        }

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let (_, app, wh, _) = open_test_shell(state, 1280, 680);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let store = &mut shell.state_mut().store;
                let workspace_id = store.active_workspace().id.clone();
                let open_session = |client| {
                    let mut session = WorkspaceSession::new(
                        &workspace_id,
                        "alice",
                        client,
                        HostKind::Native,
                        "affine-cloud",
                        "https://app.affine.pro",
                        0,
                    )
                    .unwrap();
                    session
                        .bind_document_peer(Box::new(memory_peer::MemoryDocumentPeer::default()))
                        .unwrap();
                    Arc::new(Mutex::new(session))
                };
                let session = open_session(7);
                store.bind_writer(SessionWriter::new(
                    &workspace_id,
                    session.clone(),
                    Arc::default(),
                    5,
                ));
                let mut host = DesktopEditorHost::new();
                let editor = host
                    .mount_editor(
                        None,
                        "doc-arch",
                        PlaygroundMode::Page,
                        ThemeMode::Light,
                        false,
                        640.0,
                        680.0,
                        store,
                        cx,
                    )
                    .unwrap();
                let view = editor.entity.clone();
                host.pane_editors.insert(0, editor);
                let add = |bytes: &[u8], cx: &mut Context<DesktopShellView>| {
                    let (key, bytes) = (compute_blob_key(bytes), Arc::new(bytes.to_vec()));
                    view.update(cx, |view, cx| {
                        view.edit_document(cx, |doc| {
                            doc.blobs.insert(key.clone(), bytes.clone());
                        });
                    });
                    key
                };

                // A blob that an editor adds goes to the upload queue of the session.
                let mine = add(b"\x89PNG\r\n\x1a\n mine", cx);
                host.sync_all(store, cx);
                let record = session.lock().unwrap().blob_record(&mine).cloned().unwrap();
                assert_eq!(
                    (record.upload_state, record.mime_type.as_str()),
                    (BlobUploadState::Queued, "image/png")
                );

                // A fetched blob reaches the editors with its bytes shared, and only once.
                let theirs = b"from another device".to_vec();
                let key = compute_blob_key(&theirs);
                assert!(
                    session
                        .lock()
                        .unwrap()
                        .store_fetched_blob(&key, theirs, true)
                );
                assert!(host.sync_fetched_blobs(store, cx));
                let shared = session.lock().unwrap().displayable_blob(&key).unwrap();
                assert!(Arc::ptr_eq(&view.read(cx).document().blobs[&key], &shared));
                assert!(!host.sync_fetched_blobs(store, cx));
                // A fetched blob never goes up from this device.
                assert!(session.lock().unwrap().blob_record(&key).is_none());

                // A new session can fetch different bytes at the same revision.
                let reopened = open_session(8);
                let bytes = b"from the reopened session".to_vec();
                let new_key = compute_blob_key(&bytes);
                {
                    let mut reopened = reopened.lock().unwrap();
                    assert!(reopened.store_fetched_blob(&new_key, bytes, true));
                    assert_eq!(
                        reopened.fetched_blob_revision(),
                        session.lock().unwrap().fetched_blob_revision()
                    );
                }
                store.bind_writer(SessionWriter::new(
                    &workspace_id,
                    reopened.clone(),
                    Arc::default(),
                    6,
                ));
                assert!(host.sync_fetched_blobs(store, cx));
                let shared = reopened.lock().unwrap().displayable_blob(&new_key).unwrap();
                assert!(Arc::ptr_eq(
                    &view.read(cx).document().blobs[&new_key],
                    &shared
                ));
                assert!(!host.sync_fetched_blobs(store, cx));

                // A workspace without a synced session keeps its blobs local.
                store.unbind_writer();
                let local = add(b"local only", cx);
                host.sync_all(store, cx);
                assert!(session.lock().unwrap().blob_record(&local).is_none());
                assert!(host.workspace_blobs[&workspace_id].get(&local).is_some());
            })
            .unwrap();
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn failed_blobs_project_across_new_panes_page_roundtrips_undo_writer_swap_and_recover() {
        use affine_client::HostKind;
        use affine_store::blob::compute_blob_key;
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
        use ui_tokens::ThemeMode;

        use crate::{
            DesktopAppState, doc_store::SessionWriter, editor_host::tests::open_test_shell,
            split_view::DocViewMode,
        };
        mod memory_peer {
            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../client/tests/support/document_peer.rs"
            ));
        }

        let png = {
            let img = image::RgbaImage::from_pixel(16, 12, image::Rgba([50, 140, 220, 255]));
            let mut out = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
                .unwrap();
            out
        };
        let key = compute_blob_key(&png);

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let img_doc_id = state.store.create_doc(
            "Image Page",
            affine_store::directory::DocMode::Page,
            None,
            10,
        );
        let plain_doc_id = state.store.create_doc(
            "Plain Page",
            affine_store::directory::DocMode::Page,
            None,
            12,
        );
        let img_note_id = {
            let entry = state.store.docs.get_mut(&img_doc_id).unwrap();
            let sess = entry.ensure_session().unwrap();
            let note_id = sess
                .read_page_snapshot()
                .unwrap()
                .root
                .and_then(|r| {
                    r.children
                        .iter()
                        .find(|c| c.flavour == "affine:note")
                        .map(|c| c.id.clone())
                })
                .unwrap();
            sess.add_block(
                "blk-img",
                BlockSpec::Image {
                    source_id: key.clone(),
                    caption: "Recovered".into(),
                    width: 240.0,
                    height: 160.0,
                    xywh: None,
                },
                Some(&note_id),
                None,
                11,
            )
            .unwrap();
            entry.revision += 1;

            let plain = state.store.docs.get_mut(&plain_doc_id).unwrap();
            let plain_sess = plain.ensure_session().unwrap();
            let plain_note = plain_sess
                .read_page_snapshot()
                .unwrap()
                .root
                .and_then(|r| {
                    r.children
                        .iter()
                        .find(|c| c.flavour == "affine:note")
                        .map(|c| c.id.clone())
                })
                .unwrap();
            plain_sess
                .add_block(
                    "blk-p",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "No images".into(),
                    },
                    Some(&plain_note),
                    None,
                    13,
                )
                .unwrap();
            plain.revision += 1;
            note_id
        };
        state.open_doc_in_active_pane_with_mode(&img_doc_id, Some(DocViewMode::Page));

        let (platform, app, wh, hw) = open_test_shell(state, 1280, 680);
        let pane_block_text = |pane_idx: usize| {
            platform.run_until_parked();
            hw.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                wh.update(cx, |_, w, _| {
                    let snap = w.frame_snapshot();
                    snap.elements
                        .get(&format!("pane.{pane_idx}/page.block.blk-img"))
                        .or_else(|| {
                            (pane_idx == 0)
                                .then(|| snap.elements.get("page.block.blk-img"))
                                .flatten()
                        })
                        .and_then(|e| e.text.clone())
                        .unwrap_or_default()
                })
                .unwrap()
            })
        };
        let open_session = |workspace_id: &str, client: u64| {
            let mut session = WorkspaceSession::new(
                workspace_id,
                "alice",
                client,
                HostKind::Native,
                "affine-cloud",
                "https://app.affine.pro",
                0,
            )
            .unwrap();
            session
                .bind_document_peer(Box::new(memory_peer::MemoryDocumentPeer::default()))
                .unwrap();
            Arc::new(Mutex::new(session))
        };

        let workspace_id = app.update(|cx| {
            wh.update(cx, |shell, _, _| {
                shell.state.store.active_workspace().id.clone()
            })
            .unwrap()
        });
        let session = open_session(&workspace_id, 11);
        assert!(session.lock().unwrap().mark_blob_fetch_failed(&key));

        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state.store.bind_writer(SessionWriter::new(
                    &workspace_id,
                    session.clone(),
                    Arc::default(),
                    5,
                ));
                shell.editor_host.sync_blobs(&shell.state.store, false, cx);
                cx.notify();
            })
            .unwrap();
        });
        assert_eq!(pane_block_text(0), "Image loading failed.");

        // 1. Opening a 2nd pane with NO new blob revision still shows failure.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state.open_split_edgeless_for_active_doc();
                shell.state.split.focus_pane(1);
                shell
                    .state
                    .open_doc_in_active_pane_with_mode(&img_doc_id, Some(DocViewMode::Page));
                cx.notify();
            })
            .unwrap();
        });
        assert_eq!(pane_block_text(0), "Image loading failed.");
        assert_eq!(pane_block_text(1), "Image loading failed.");

        // 2. Switching pane 0 A -> plain -> A with NO new revision still shows failure.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state.split.focus_pane(0);
                shell
                    .state
                    .open_doc_in_active_pane_with_mode(&plain_doc_id, Some(DocViewMode::Page));
                let pane0_id = shell.state.split.panes[0].id;
                let store = &mut shell.state.store;
                shell
                    .editor_host
                    .ensure_pane_editor(
                        pane0_id,
                        &plain_doc_id,
                        DocViewMode::Page,
                        ThemeMode::Light,
                        false,
                        0.0,
                        0.0,
                        600.0,
                        600.0,
                        store,
                        cx,
                    )
                    .unwrap();
                shell
                    .state
                    .open_doc_in_active_pane_with_mode(&img_doc_id, Some(DocViewMode::Page));
                let store = &mut shell.state.store;
                shell
                    .editor_host
                    .ensure_pane_editor(
                        pane0_id,
                        &img_doc_id,
                        DocViewMode::Page,
                        ThemeMode::Light,
                        false,
                        0.0,
                        0.0,
                        600.0,
                        600.0,
                        store,
                        cx,
                    )
                    .unwrap();
                cx.notify();
            })
            .unwrap();
        });
        assert_eq!(pane_block_text(0), "Image loading failed.");
        assert_eq!(pane_block_text(1), "Image loading failed.");

        // 3. Local delete of blk-img in pane 0 -> sync -> local Undo in pane 0 (no new blob rev)
        //    still reconciles BOTH panes back to "Image loading failed.".
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let pane0_id = shell.state.split.panes[0].id;
                let pane0 = shell.editor_host.pane_entity(pane0_id).unwrap();
                pane0.update(cx, |view, cx| {
                    view.edit_page(cx, |page| {
                        page.delete_block_subtree(&img_note_id, "blk-img", 100)
                    })
                    .unwrap();
                });
                shell.editor_host.sync_all(&mut shell.state.store, cx);
                cx.notify();
            })
            .unwrap();
        });
        assert_eq!(pane_block_text(0), "");
        assert_eq!(pane_block_text(1), "");
        app.update(|cx| {
            wh.update(cx, |shell, w, cx| {
                let pane0_id = shell.state.split.panes[0].id;
                let pane0 = shell.editor_host.pane_entity(pane0_id).unwrap();
                pane0.update(cx, |view, cx| {
                    view.history(false, w, cx).unwrap();
                });
                shell.editor_host.sync_all(&mut shell.state.store, cx);
                cx.notify();
            })
            .unwrap();
        });
        assert_eq!(pane_block_text(0), "Image loading failed.");
        assert_eq!(pane_block_text(1), "Image loading failed.");

        // 4. Writer swap: failed={key} -> {} revokes old failure back to Loading, then
        //    failed={other} keeps key in Loading, then bytes recover both panes to Ready.
        let empty_session = open_session(&workspace_id, 12);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state.store.bind_writer(SessionWriter::new(
                    &workspace_id,
                    empty_session.clone(),
                    Arc::default(),
                    6,
                ));
                assert!(shell.editor_host.sync_fetched_blobs(&shell.state.store, cx));
                cx.notify();
            })
            .unwrap();
        });
        assert_eq!(pane_block_text(0), "Loading image");
        assert_eq!(pane_block_text(1), "Loading image");

        let other_session = open_session(&workspace_id, 13);
        assert!(
            other_session
                .lock()
                .unwrap()
                .mark_blob_fetch_failed("other-key")
        );
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state.store.bind_writer(SessionWriter::new(
                    &workspace_id,
                    other_session.clone(),
                    Arc::default(),
                    7,
                ));
                // Unreferenced `other-key` must not disturb `key` or trigger a spurious redraw.
                assert!(!shell.editor_host.sync_fetched_blobs(&shell.state.store, cx));
                cx.notify();
            })
            .unwrap();
        });
        assert_eq!(pane_block_text(0), "Loading image");
        assert_eq!(pane_block_text(1), "Loading image");

        assert!(
            other_session
                .lock()
                .unwrap()
                .store_fetched_blob(&key, png.clone(), true)
        );
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                assert!(shell.editor_host.sync_fetched_blobs(&shell.state.store, cx));
                cx.notify();
            })
            .unwrap();
        });
        for _ in 0..8 {
            platform.run_until_parked();
            if pane_block_text(0) == "Recovered" && pane_block_text(1) == "Recovered" {
                break;
            }
        }
        assert_eq!(pane_block_text(0), "Recovered");
        assert_eq!(pane_block_text(1), "Recovered");

        // 5. Unbinding writer updates host_manages_blobs even when collect_editor_changes == false.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let p0 = shell
                    .editor_host
                    .pane_entity(shell.state.split.panes[0].id)
                    .unwrap();
                let p1 = shell
                    .editor_host
                    .pane_entity(shell.state.split.panes[1].id)
                    .unwrap();
                shell.state.store.unbind_writer();
                shell.editor_host.sync_blobs(&shell.state.store, false, cx);
                assert!(!p0.read(cx).host_manages_blobs());
                assert!(!p1.read(cx).host_manages_blobs());
            })
            .unwrap();
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn sqlite_readonly_media_loads_pdf_and_mixed_images_and_drops_stale_page_results() {
        use affine_store::sqlite::{SetBlob, SqliteDocStorage};
        use blocksuite_playground_doc::schema::BlockSpec;
        use ui_tokens::ThemeMode;

        use crate::{
            DesktopAppState, editor_host::tests::open_test_shell, split_view::DocViewMode,
            sqlite_loader::SqliteLazyBacking,
        };

        let png = {
            let img = image::RgbaImage::from_pixel(12, 12, image::Rgba([200, 80, 60, 255]));
            let mut out = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
                .unwrap();
            out
        };
        let pdf_bytes = {
            let mut out = b"%PDF-1.4\n".to_vec();
            let mut offsets = vec![0usize];
            let objs: [&[u8]; 4] = [
                b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
                b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
                b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>\nendobj\n",
                b"4 0 obj\n<< /Length 0 >>\nstream\n\nendstream\nendobj\n",
            ];
            for obj in objs {
                offsets.push(out.len());
                out.extend_from_slice(obj);
            }
            let xref = out.len();
            out.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
            out.extend_from_slice(b"0000000000 65535 f \n");
            for off in offsets.iter().skip(1) {
                out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
            }
            out.extend_from_slice(
                format!(
                    "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                    offsets.len()
                )
                .as_bytes(),
            );
            out
        };

        let dir = std::env::temp_dir().join(format!(
            "affine-sqlite-media-p12-{}-{}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("backup.affine");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let storage = SqliteDocStorage::new(db_path.to_string_lossy().into_owned());
            storage.connect().await.unwrap();
            storage.set_space_id("ws-sqlite-p12").await.unwrap();
            storage
                .set_blob(SetBlob {
                    key: "pdf-blob".into(),
                    data: pdf_bytes.clone(),
                    mime: "application/pdf".into(),
                })
                .await
                .unwrap();
            storage
                .set_blob(SetBlob {
                    key: "present-img".into(),
                    data: png.clone(),
                    mime: "image/png".into(),
                })
                .await
                .unwrap();
            storage
                .set_blob(SetBlob {
                    key: "att-blob".into(),
                    data: b"attachment-bytes".to_vec(),
                    mime: "text/plain".into(),
                })
                .await
                .unwrap();
            storage.checkpoint().await.unwrap();
            storage.close().await;
        });

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let doc_pdf =
            state
                .store
                .create_doc("PDF Only", affine_store::directory::DocMode::Page, None, 20);
        let doc_mixed = state.store.create_doc(
            "Mixed Media",
            affine_store::directory::DocMode::Page,
            None,
            21,
        );
        let doc_other = state.store.create_doc(
            "Other Page",
            affine_store::directory::DocMode::Page,
            None,
            22,
        );
        state.store.sqlite_backing = Some(SqliteLazyBacking::new(&db_path, "ws-sqlite-p12", 3));
        {
            let entry = state.store.docs.get_mut(&doc_pdf).unwrap();
            let sess = entry.ensure_session().unwrap();
            let note = sess
                .read_page_snapshot()
                .unwrap()
                .root
                .and_then(|r| {
                    r.children
                        .iter()
                        .find(|c| c.flavour == "affine:note")
                        .map(|c| c.id.clone())
                })
                .unwrap();
            sess.add_block(
                "blk-pdf",
                BlockSpec::Attachment {
                    name: "spec.pdf".into(),
                    source_id: "pdf-blob".into(),
                    mime_type: "application/pdf".into(),
                    size: pdf_bytes.len() as i64,
                    caption: String::new(),
                    embed: true,
                },
                Some(&note),
                None,
                21,
            )
            .unwrap();
            entry.revision += 1;
        }
        {
            let entry = state.store.docs.get_mut(&doc_mixed).unwrap();
            let sess = entry.ensure_session().unwrap();
            let note = sess
                .read_page_snapshot()
                .unwrap()
                .root
                .and_then(|r| {
                    r.children
                        .iter()
                        .find(|c| c.flavour == "affine:note")
                        .map(|c| c.id.clone())
                })
                .unwrap();
            sess.add_block(
                "blk-ok-img",
                BlockSpec::Image {
                    source_id: "present-img".into(),
                    caption: "Loaded".into(),
                    width: 120.0,
                    height: 120.0,
                    xywh: None,
                },
                Some(&note),
                None,
                22,
            )
            .unwrap();
            sess.add_block(
                "blk-miss-img",
                BlockSpec::Image {
                    source_id: "missing-img".into(),
                    caption: String::new(),
                    width: 120.0,
                    height: 120.0,
                    xywh: None,
                },
                Some(&note),
                None,
                23,
            )
            .unwrap();
            sess.add_block(
                "blk-att",
                BlockSpec::Attachment {
                    name: "note.txt".into(),
                    source_id: "att-blob".into(),
                    mime_type: "text/plain".into(),
                    size: 16,
                    caption: String::new(),
                    embed: false,
                },
                Some(&note),
                None,
                24,
            )
            .unwrap();
            entry.revision += 1;
        }
        state.open_doc_in_active_pane_with_mode(&doc_pdf, Some(DocViewMode::Page));

        blocksuite_editor::block_flow::ensure_native_preview_providers_installed();
        let (platform, app, wh, hw) = open_test_shell(state, 1280, 680);
        // 1. PDF-only SQLite backup loads pdf-blob via replace_synced and renders page 0 without edits.
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();
        blocksuite_editor::block_flow::flush_native_pdf_previews();
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();
        blocksuite_editor::block_flow::flush_native_pdf_previews();
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let pane_id = shell.state.split.panes[0].id;
                let view = shell.editor_host.pane_entity(pane_id).unwrap();
                assert_eq!(
                    view.read(cx)
                        .document()
                        .blobs
                        .get("pdf-blob")
                        .map(|b| b.as_slice()),
                    Some(pdf_bytes.as_slice()),
                    "PDF-only SQLite backup must load pdf-blob via replace_synced"
                );
                assert_eq!(
                    view.read(cx).attachment_pdf_page_index("blk-pdf"),
                    Some(0),
                    "PDF-only SQLite backup must render first page without extra edits"
                );
            })
            .unwrap();
        });

        // 2. Mixed present image + missing image + attachment.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell
                    .state
                    .open_doc_in_active_pane_with_mode(&doc_mixed, Some(DocViewMode::Page));
                cx.notify();
            })
            .unwrap();
        });
        for _ in 0..10 {
            platform.run_until_parked();
            hw.request_frame();
        }
        app.update(|cx| {
            wh.update(cx, |shell, w, cx| {
                let pane_id = shell.state.split.panes[0].id;
                let view = shell.editor_host.pane_entity(pane_id).unwrap();
                let pv = view.read(cx);
                assert!(pv.document().blobs.get("present-img").is_some());
                assert!(pv.document().blobs.get("att-blob").is_some());
                assert!(pv.document().blobs.get("missing-img").is_none());
                let snap = w.frame_snapshot();
                assert_eq!(
                    snap.elements
                        .get("pane.0/page.block.blk-miss-img")
                        .or_else(|| snap.elements.get("page.block.blk-miss-img"))
                        .and_then(|e| e.text.as_deref()),
                    Some("Image loading failed.")
                );
            })
            .unwrap();
        });

        // 3. Switching pages before async SQLite read completes drops stale results.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let pane_id = shell.state.split.panes[0].id;
                let store = &mut shell.state.store;
                shell
                    .editor_host
                    .ensure_pane_editor(
                        pane_id,
                        &doc_pdf,
                        DocViewMode::Page,
                        ThemeMode::Light,
                        true,
                        0.0,
                        0.0,
                        800.0,
                        600.0,
                        store,
                        cx,
                    )
                    .unwrap();
                // Immediately switch to doc_other before background executor runs.
                shell
                    .editor_host
                    .ensure_pane_editor(
                        pane_id,
                        &doc_other,
                        DocViewMode::Page,
                        ThemeMode::Light,
                        true,
                        0.0,
                        0.0,
                        800.0,
                        600.0,
                        store,
                        cx,
                    )
                    .unwrap();
            })
            .unwrap();
        });
        for _ in 0..8 {
            platform.run_until_parked();
        }
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let pane_id = shell.state.split.panes[0].id;
                let view = shell.editor_host.pane_entity(pane_id).unwrap();
                assert!(
                    view.read(cx).document().blobs.get("pdf-blob").is_none(),
                    "stale SQLite media results must be dropped after page switch"
                );
            })
            .unwrap();
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
