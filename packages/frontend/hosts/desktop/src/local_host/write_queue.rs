use super::*;

impl SqliteLocalStore {
    fn run(&self, write: &Write) -> Result<()> {
        let now_ms = (self.clock)();
        match write {
            Write::Update {
                workspace,
                doc,
                update,
            } => {
                self.allow(workspace)?;
                let store = self.store(workspace)?;
                self.runtime
                    .block_on(store.storage().push_update(doc, update, now_ms))?;
            }
            Write::Delete { workspace, doc } => {
                let store = self.store(workspace)?;
                self.runtime.block_on(store.storage().delete_doc(doc))?;
            }
            Write::Blob {
                workspace,
                blob,
                data,
            } => self.put_blob_direct(workspace, blob, data)?,
        }
        Ok(())
    }

    pub(crate) fn with_deferred_io<R>(&self, act: impl FnOnce() -> R) -> R {
        struct Reset<'a>(&'a Cell<bool>, bool);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }
        let _reset = Reset(&self.defer_io, self.defer_io.replace(true));
        act()
    }

    pub(crate) fn write_blob(&self, ws: &str, blob: &str, bytes: &[u8]) -> Result<()> {
        if !self.defer_io.get() && !self.is_write_paused(ws) {
            self.drain();
            return self.put_blob_direct(ws, blob, bytes);
        }
        self.enqueue_blob(ws, blob, bytes)
    }

    pub(super) fn for_pending_blobs(&self, ws: &str, mut f: impl FnMut(&str, &[u8])) {
        if self.allows(ws) && !self.is_quarantined(ws) && !self.is_deleted(ws) {
            for (_, w) in &*self.queue.borrow() {
                if let Write::Blob {
                    workspace,
                    blob,
                    data,
                } = w
                    && workspace == ws
                {
                    f(blob, data);
                }
            }
        }
    }

    pub(crate) fn blobs(&self, ws: &str) -> StoredBlobs {
        if !self.defer_io.get() {
            self.drain();
        }
        let mut blobs = self.load_blobs(ws);
        self.for_pending_blobs(ws, |k, d| {
            blobs.insert(k.to_owned(), Arc::new(d.to_vec()));
        });
        blobs
    }

    pub(crate) fn blobs_meta(&self, ws: &str) -> Result<Vec<(String, u64)>> {
        if !self.defer_io.get() {
            self.drain();
        }
        let mut map: BTreeMap<_, _> = self.list_blob_metadata(ws)?.into_iter().collect();
        self.for_pending_blobs(ws, |k, d| {
            map.insert(k.to_owned(), d.len() as u64);
        });
        Ok(map.into_iter().collect())
    }

    pub(crate) fn drain(&self) {
        if self.defer_io.get() {
            return;
        }
        loop {
            let idx = {
                let queue = self.queue.borrow();
                let Some(idx) = queue
                    .iter()
                    .position(|(_, write)| !self.is_write_paused(write.workspace()))
                else {
                    return;
                };
                if let Err(error) = self.run(&queue[idx].1) {
                    self.report(Err(error));
                    return;
                }
                idx
            };
            let committed = self.queue.borrow_mut().remove(idx);
            if let Some((source, write)) = committed
                && let Some(notify) = &self.on_change
            {
                match write {
                    Write::Update { workspace, doc, .. } => {
                        notify(source, &workspace, Change::Doc(doc))
                    }
                    Write::Delete { workspace, doc } => {
                        self.queue
                            .borrow_mut()
                            .retain(|(_, pending)| match pending {
                                Write::Update {
                                    workspace: pending_ws,
                                    doc: pending_doc,
                                    ..
                                } => *pending_ws != workspace || *pending_doc != doc,
                                _ => true,
                            });
                        notify(source, &workspace, Change::DeletedDoc(doc));
                    }
                    Write::Blob { .. } => {}
                }
            }
        }
    }

    pub(crate) fn write_doc(
        &self,
        source: Option<u64>,
        workspace: &str,
        doc: &str,
        update: Option<Vec<u8>>,
    ) {
        if self.is_quarantined(workspace) || self.is_deleted(workspace) {
            return;
        }
        let write = match update {
            Some(update) => Write::Update {
                workspace: workspace.to_owned(),
                doc: doc.to_owned(),
                update,
            },
            None if self.allows(workspace) => Write::Delete {
                workspace: workspace.to_owned(),
                doc: doc.to_owned(),
            },
            None => return,
        };
        self.queue.borrow_mut().push_back((source, write));
        self.drain();
    }
}
