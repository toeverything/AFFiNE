//! The `LocalDocStore` of the shell over the SQLite workspace databases.

use std::collections::BTreeSet;

use affine_desktop::{DesktopDocStore, StoredBlobReader};

use super::*;

impl SqliteLocalStore {
    pub(crate) fn merge_window_registry(
        &self,
        doc_id: &str,
        incoming: Vec<Value>,
        previous: &[Value],
    ) {
        if let Ok(mut current) = self.registry(true) {
            let mut changed = false;
            for entry in incoming {
                let Some(id) = entry["id"].as_str() else {
                    continue;
                };
                if self.is_deleted(id) || self.is_quarantined(id) || previous.contains(&entry) {
                    continue;
                }
                if let Some(existing) = current.iter_mut().find(|item| item["id"] == id) {
                    if *existing != entry {
                        *existing = entry;
                        changed = true;
                    }
                } else {
                    current.push(entry);
                    changed = true;
                }
            }
            if changed && let Ok(update) = serde_json::to_vec(&current) {
                self.push_update(LOCAL_REGISTRY_WORKSPACE_ID, doc_id, update);
            }
        }
    }
}

impl LocalDocStore for SqliteLocalStore {
    fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
        if workspace_id == LOCAL_REGISTRY_WORKSPACE_ID {
            let result = self.edit_index(|index| {
                let bytes = if doc_id == REGISTRY_DOC && !self.quarantined.borrow().is_empty() {
                    preserve_quarantined_registry(index, &update, &self.quarantined.borrow())
                } else {
                    None
                };
                index.registry.insert(
                    doc_id.to_owned(),
                    STANDARD.encode(bytes.as_deref().unwrap_or(&update)),
                );
            });
            self.report(result);
            return;
        }
        self.write_doc(None, workspace_id, doc_id, Some(update));
    }

    fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
        self.write_doc(None, workspace_id, doc_id, None);
    }

    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
        let route = Some((workspace_id.to_owned(), doc_id.map(str::to_owned)));
        let result = self.edit_index(|index| index.route = route);
        self.report(result);
    }

    fn load_blobs(&self, workspace_id: &str) -> StoredBlobs {
        if !self.allows(workspace_id)
            || self.is_quarantined(workspace_id)
            || self.is_deleted(workspace_id)
        {
            return StoredBlobs::new();
        }
        let result = self.store(workspace_id).and_then(|store| {
            self.runtime.block_on(async {
                let mut blobs = StoredBlobs::new();
                for listed in store.storage().list_blobs().await? {
                    if let Some(blob) = store.storage().get_blob(&listed.key).await? {
                        blobs.insert(blob.key, Arc::new(blob.data));
                    }
                }
                anyhow::Ok(blobs)
            })
        });
        result.unwrap_or_else(|error| {
            self.report(Err(error));
            Default::default()
        })
    }

    fn blob_reader(&self, workspace_id: &str) -> Option<StoredBlobReader> {
        if !self.allows(workspace_id)
            || self.is_quarantined(workspace_id)
            || self.is_deleted(workspace_id)
        {
            return None;
        }
        // The media that still waits for its write is newer than the stored one.
        let mut pending = BTreeMap::new();
        self.for_pending_blobs(workspace_id, |id, bytes| {
            pending.insert(id.to_owned(), bytes.to_vec());
        });
        let store = self.store(workspace_id);
        let runtime = self.runtime_handle();
        Some(Box::new(move |give| {
            let store = store?;
            for listed in runtime.block_on(store.storage().list_blobs())? {
                if !pending.contains_key(&listed.key)
                    && let Some(blob) = runtime.block_on(store.storage().get_blob(&listed.key))?
                {
                    give(blob.key, blob.data)?;
                }
            }
            (pending.into_iter()).try_for_each(|(id, bytes)| give(id, bytes))
        }))
    }

    fn put_blob(&self, workspace_id: &str, blob_id: &str, bytes: &[u8]) -> Result<()> {
        if self.is_write_paused(workspace_id) {
            return self.enqueue_blob(workspace_id, blob_id, bytes);
        }
        self.put_blob_direct(workspace_id, blob_id, bytes)
    }

    fn list_blob_metadata(&self, workspace_id: &str) -> Result<Vec<(String, u64)>> {
        if !self.allows(workspace_id)
            || self.is_quarantined(workspace_id)
            || self.is_deleted(workspace_id)
        {
            return Ok(Vec::new());
        }
        let store = self.store(workspace_id)?;
        let listed = self.runtime.block_on(store.storage().list_blobs())?;
        Ok(listed
            .into_iter()
            .map(|blob| (blob.key, u64::try_from(blob.size).unwrap_or_default()))
            .collect())
    }

    fn delete_blob(&self, workspace_id: &str, blob_id: &str) -> Result<()> {
        ensure!(
            !self.is_quarantined(workspace_id),
            "workspace `{workspace_id}` is isolated"
        );
        ensure!(
            !self.is_deleted(workspace_id),
            "workspace `{workspace_id}` is deleted"
        );
        ensure!(
            !self.is_write_paused(workspace_id),
            "workspace `{workspace_id}` is being archived"
        );
        ensure!(self.allows(workspace_id), "the workspace is unknown");
        self.drain();
        ensure!(
            !self
                .queue
                .borrow()
                .iter()
                .any(|(_, write)| write.workspace() == workspace_id),
            "workspace `{workspace_id}` has pending document writes"
        );
        let store = self.store(workspace_id)?;
        let candidates = BTreeSet::from([blob_id.to_owned()]);
        self.runtime.block_on(async {
            let mut found = BTreeSet::new();
            for doc_id in store.storage().list_doc_ids().await? {
                if let Some(record) = store.storage().get_doc_readonly(&doc_id).await? {
                    DesktopDocStore::collect_doc_blob_keys(
                        &doc_id,
                        &record.bin,
                        &candidates,
                        &mut found,
                    )?;
                    ensure!(
                        !found.contains(blob_id),
                        "blob `{blob_id}` is referenced by document `{doc_id}`"
                    );
                }
            }
            store.storage().delete_blob(blob_id, true, 0).await?;
            Ok(())
        })
    }

    fn set_tabs(&self, workspace_id: &str, tabs: &str) {
        let result = self.edit_index(|index| {
            match tabs {
                "" => index.tabs.remove(workspace_id),
                _ => index.tabs.insert(workspace_id.to_owned(), tabs.to_owned()),
            };
        });
        self.report(result);
    }

    fn tabs(&self, workspace_id: &str) -> Option<String> {
        self.latest(|index| index.tabs.get(workspace_id).cloned())
    }

    fn set_explorer_prefs(&self, workspace_id: &str, prefs: &str) {
        let result = self.edit_index(|index| {
            match prefs {
                "" => index.explorer_prefs.remove(workspace_id),
                _ => index
                    .explorer_prefs
                    .insert(workspace_id.to_owned(), prefs.to_owned()),
            };
        });
        self.report(result);
    }

    fn explorer_prefs(&self, workspace_id: &str) -> Option<String> {
        self.latest(|index| index.explorer_prefs.get(workspace_id).cloned())
    }

    /// Forget a deleted workspace and keep a tombstone of it. Its database stays on disk, and
    /// no later start opens or imports it.
    fn clear_workspace_blobs(&self, workspace_id: &str) {
        if self.is_quarantined(workspace_id) {
            return;
        }
        self.queue
            .borrow_mut()
            .retain(|(_, write)| write.workspace() != workspace_id);
        if let Some(store) = self.stores.borrow_mut().remove(workspace_id) {
            let closed = self.runtime.block_on(async {
                let result = checkpoint(&store).await;
                store.close().await;
                result
            });
            self.report(closed);
        }
        let result = self.edit_index(|index| {
            index.workspaces.retain(|id| id != workspace_id);
            if let Some(encoded) = index.registry.get(REGISTRY_DOC)
                && let Ok(mut entries) = read_registry(Some(encoded))
            {
                entries.retain(|entry| entry["id"] != workspace_id);
                if let Ok(bytes) = serde_json::to_vec(&entries) {
                    index
                        .registry
                        .insert(REGISTRY_DOC.to_owned(), STANDARD.encode(bytes));
                }
            }
            if !index.deleted.iter().any(|id| id == workspace_id) {
                index.deleted.push(workspace_id.to_owned());
            }
            index.tabs.remove(workspace_id);
            index.explorer_prefs.remove(workspace_id);
            if index
                .route
                .as_ref()
                .is_some_and(|(id, _)| id == workspace_id)
            {
                index.route = None;
            }
        });
        self.report(result);
    }
}

pub(crate) struct WorkspaceWritePauseGuard {
    paused: Rc<RefCell<BTreeMap<String, usize>>>,
    workspace_id: String,
}

impl Drop for WorkspaceWritePauseGuard {
    fn drop(&mut self) {
        let mut paused = self.paused.borrow_mut();
        if let Some(count) = paused.get_mut(&self.workspace_id) {
            if *count <= 1 {
                paused.remove(&self.workspace_id);
            } else {
                *count -= 1;
            }
        }
    }
}

impl SqliteLocalStore {
    pub(crate) fn pause_writes_for_archive(&self, ws: &str) -> WorkspaceWritePauseGuard {
        let mut paused = self.archive_paused_workspaces.borrow_mut();
        *paused.entry(ws.to_owned()).or_insert(0) += 1;
        WorkspaceWritePauseGuard {
            paused: Rc::clone(&self.archive_paused_workspaces),
            workspace_id: ws.to_owned(),
        }
    }

    pub(crate) fn is_write_paused(&self, ws: &str) -> bool {
        self.archive_paused_workspaces.borrow().contains_key(ws)
    }

    pub(super) fn put_blob_direct(
        &self,
        workspace_id: &str,
        blob_id: &str,
        bytes: &[u8],
    ) -> Result<()> {
        ensure!(
            !self.is_deleted(workspace_id),
            "workspace `{workspace_id}` is deleted"
        );
        self.allow(workspace_id)?;
        let store = self.store(workspace_id)?;
        self.runtime.block_on(store.storage().set_blob(SetBlob {
            key: blob_id.to_owned(),
            data: bytes.to_vec(),
            mime: BLOB_MIME.to_owned(),
        }))?;
        Ok(())
    }

    pub(super) fn enqueue_blob(&self, ws: &str, blob: &str, bytes: &[u8]) -> Result<()> {
        ensure!(!self.is_deleted(ws), "workspace `{ws}` is deleted");
        self.allow(ws)?;
        self.queue.borrow_mut().push_back((
            None,
            Write::Blob {
                workspace: ws.to_owned(),
                blob: blob.to_owned(),
                data: bytes.to_vec(),
            },
        ));
        Ok(())
    }

    pub(crate) fn snapshot_workspace_for_archive(&self, ws: &str) -> Result<WorkspaceFlush> {
        if self.is_quarantined(ws) || self.is_deleted(ws) {
            return Ok((None, Vec::new()));
        }
        let pending: Vec<PendingWrite> = self
            .queue
            .borrow()
            .iter()
            .filter(|(_, w)| w.workspace() == ws)
            .map(|(_, w)| match w {
                Write::Update { doc, update, .. } => PendingWrite::Update {
                    doc: doc.clone(),
                    update: update.clone(),
                },
                Write::Delete { doc, .. } => PendingWrite::Delete { doc: doc.clone() },
                Write::Blob { blob, data, .. } => PendingWrite::Blob {
                    key: blob.clone(),
                    data: data.clone(),
                },
            })
            .collect();
        if !self.allows(ws)
            && pending
                .iter()
                .any(|w| !matches!(w, PendingWrite::Delete { .. }))
        {
            self.allow(ws)?;
        }
        let allowed = self.allows(ws);
        let src = allowed
            .then(|| workspace_path(&self.data_dir, ws).ok())
            .flatten()
            .filter(|p| p.is_file());
        Ok((src, pending))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW_MS: i64 = 1_764_400_000_000;

    fn fresh(name: &str) -> (PathBuf, SqliteLocalStore) {
        let dir = std::env::temp_dir().join(format!(
            "affine-desktop-docstore-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let store = SqliteLocalStore::open(&dir, Rc::new(|| NOW_MS)).unwrap();
        (dir, store)
    }

    fn page_with_image(doc_id: &str, blob_id: &str) -> Vec<u8> {
        use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};

        let mut page = PageDocSession::new(doc_id, 19).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: doc_id.to_owned(),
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
        page.add_block(
            "img",
            BlockSpec::Image {
                source_id: blob_id.to_owned(),
                caption: String::new(),
                width: 100.0,
                height: 100.0,
                xywh: None,
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        page.encode_update_v1().unwrap()
    }

    #[test]
    fn a_blob_reader_gives_stored_and_waiting_blobs_on_another_thread() {
        let (dir, store) = fresh("blob-reader");
        store.put_blob("files", "stored", b"stored").unwrap();
        store.put_blob("files", "changed", b"old").unwrap();
        store.enqueue_blob("files", "changed", b"new").unwrap();
        store.enqueue_blob("files", "waiting", b"waiting").unwrap();
        let read = store.blob_reader("files").unwrap();
        let blobs = std::thread::spawn(move || {
            let mut blobs = Vec::new();
            read(&mut |id, bytes| {
                blobs.push((id, bytes));
                Ok(())
            })
            .unwrap();
            blobs.sort();
            blobs
        });
        assert_eq!(
            blobs.join().unwrap(),
            [
                ("changed".to_owned(), b"new".to_vec()),
                ("stored".to_owned(), b"stored".to_vec()),
                ("waiting".to_owned(), b"waiting".to_vec()),
            ]
        );
        store.close().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn quarantined_and_deleted_workspaces_block_blob_reads_and_deletes() {
        let (dir, store) = fresh("quarantine-fence");
        store.put_blob("isolated", "kept", b"kept").unwrap();
        store.put_blob("gone", "old", b"old").unwrap();
        store.close().unwrap();
        drop(store);

        let path = workspace_path(&dir, "isolated").unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"damaged").unwrap();

        let store = SqliteLocalStore::open(&dir, Rc::new(|| NOW_MS)).unwrap();
        assert!(!store.load().unwrap().contains_key("isolated"));
        assert!(store.is_quarantined("isolated"));
        assert!(store.allows("isolated"));

        assert!(store.list_blob_metadata("isolated").unwrap().is_empty());
        assert!(store.load_blobs("isolated").is_empty());
        assert!(store.blob_reader("isolated").is_none());
        assert!(store.delete_blob("isolated", "kept").is_err());
        assert!(store.put_blob("isolated", "new", b"new").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"damaged");

        store.clear_workspace_blobs("gone");
        assert!(store.is_deleted("gone"));
        assert!(store.list_blob_metadata("gone").unwrap().is_empty());
        assert!(store.load_blobs("gone").is_empty());
        assert!(store.blob_reader("gone").is_none());
        assert!(store.delete_blob("gone", "old").is_err());
        assert!(store.put_blob("gone", "new", b"new").is_err());
        assert!(!store.allows("gone"));

        store.close().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn delete_blob_enforces_pending_write_and_stored_reference_fences() {
        let (dir, store) = fresh("purge-fence");
        store.put_blob("shared", "used-in-doc", b"img-a").unwrap();
        store.put_blob("shared", "used-later", b"img-b").unwrap();
        store.put_blob("shared", "orphan", b"orphan").unwrap();
        store.put_blob("shared", "orphan-2", b"orphan-2").unwrap();
        store.push_update("shared", "doc-1", page_with_image("doc-1", "used-in-doc"));
        store.flush().unwrap();

        assert!(store.delete_blob("shared", "used-in-doc").is_err());
        store.delete_blob("shared", "orphan").unwrap();
        let blobs = store.load_blobs("shared");
        assert!(blobs.contains_key("used-in-doc"));
        assert!(!blobs.contains_key("orphan"));

        // Queue a pending doc write for `shared` behind a blocked index write.
        let blocked = dir.join("local-workspaces.json.tmp");
        fs::create_dir(&blocked).unwrap();
        store.push_update("blocker", "p", page_with_image("p", "none"));
        store.push_update("shared", "doc-2", page_with_image("doc-2", "used-later"));
        assert!(store.delete_blob("shared", "orphan-2").is_err());
        assert!(store.delete_blob("shared", "used-later").is_err());

        // Unblocking lets delete_blob drain `doc-2`, then reject `used-later` and allow `orphan-2`.
        fs::remove_dir(&blocked).unwrap();
        assert!(store.delete_blob("shared", "used-later").is_err());
        store.delete_blob("shared", "orphan-2").unwrap();
        let remaining = store.load_blobs("shared");
        assert!(remaining.contains_key("used-in-doc"));
        assert!(remaining.contains_key("used-later"));
        assert!(!remaining.contains_key("orphan-2"));

        store.close().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}
