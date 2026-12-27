use super::*;

impl SqliteLocalStore {
    pub(crate) fn registry(&self, include_pending: bool) -> Result<Vec<Value>> {
        if include_pending {
            return self.latest(|index| read_registry(index.registry.get(REGISTRY_DOC)));
        }
        read_registry(self.index.borrow().registry.get(REGISTRY_DOC))
    }

    /// Read an allowlisted workspace entry from the committed index.
    pub(crate) fn registered_workspace_entry(&self, workspace: &str) -> Option<Value> {
        if self.is_quarantined(workspace) || !self.allows(workspace) {
            return None;
        }
        self.registry(false)
            .ok()?
            .into_iter()
            .find(|entry| entry["id"] == workspace)
    }

    pub(super) fn load_registry(
        &self,
        index: &LocalIndex,
        stored: &mut StoredWorkspaces,
        include_unregistered: bool,
    ) -> Result<()> {
        let mut registry: StoredDocs = index
            .registry
            .iter()
            .map(|(doc, bytes)| Ok((doc.clone(), vec![STANDARD.decode(bytes)?])))
            .collect::<Result<_>>()
            .context("decode the workspace registry")?;
        let mut entries: Vec<Value> = registry
            .get(REGISTRY_DOC)
            .and_then(|frames| frames.last())
            .and_then(|frame| serde_json::from_slice(frame).ok())
            .unwrap_or_default();
        if !include_unregistered && self.quarantined.borrow().is_empty() && index.deleted.is_empty()
        {
            if !registry.is_empty() {
                stored.insert(LOCAL_REGISTRY_WORKSPACE_ID.to_owned(), registry);
            }
            return Ok(());
        }
        entries.retain(|entry| {
            entry["id"].as_str().is_some_and(|id| {
                !index.deleted.iter().any(|deleted| deleted == id) && !self.is_quarantined(id)
            })
        });
        if include_unregistered {
            for id in &index.workspaces {
                if stored.contains_key(id) && !entries.iter().any(|entry| entry["id"] == *id) {
                    entries.push(registry_entry(id, "Local workspace"));
                }
            }
            if entries.is_empty() && !self.quarantined.borrow().is_empty() {
                for number in 1.. {
                    let id = format!("local-recovery-{number}");
                    if index.workspaces.contains(&id) || index.deleted.contains(&id) {
                        continue;
                    }
                    match workspace_path(&self.data_dir, &id)?.symlink_metadata() {
                        Ok(_) => continue,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            entries.push(registry_entry(&id, "Local workspace"));
                            break;
                        }
                        Err(error) => return Err(error).context("find a path for a new workspace"),
                    }
                }
            }
        }
        if entries.is_empty() && include_unregistered {
            registry.remove(REGISTRY_DOC);
        } else if !entries.is_empty() || registry.contains_key(REGISTRY_DOC) {
            registry.insert(REGISTRY_DOC.to_owned(), vec![serde_json::to_vec(&entries)?]);
        }
        if !registry.is_empty() {
            stored.insert(LOCAL_REGISTRY_WORKSPACE_ID.to_owned(), registry);
        }
        Ok(())
    }

    pub(crate) fn known_workspaces(&self) -> BTreeSet<String> {
        self.latest(|index| {
            index
                .workspaces
                .iter()
                .chain(&index.deleted)
                .cloned()
                .collect()
        })
    }

    pub(crate) fn register_import(&self, id: &str, name: &str) -> Result<()> {
        let mut entries = self.latest(|index| read_registry(index.registry.get(REGISTRY_DOC)))?;
        if !entries.iter().any(|entry| entry["id"] == id) {
            entries.push(registry_entry(id, name));
        }
        let encoded = STANDARD.encode(serde_json::to_vec(&entries)?);
        let pending = self.pending_index.borrow().clone();
        let result = self.edit_index(|index| {
            index.workspaces.push(id.to_owned());
            index.registry.insert(REGISTRY_DOC.to_owned(), encoded);
        });
        if result.is_err() {
            *self.pending_index.borrow_mut() = pending;
        }
        result
    }

    /// Read the newest index: the pending one, else the one on disk.
    pub(super) fn latest<R>(&self, read: impl FnOnce(&LocalIndex) -> R) -> R {
        match &*self.pending_index.borrow() {
            Some(pending) => read(pending),
            None => read(&self.index.borrow()),
        }
    }

    /// Change the newest index and write it to disk. The index on disk changes in memory only
    /// after the write. A failed write keeps the change pending for the next write.
    pub(crate) fn edit_index(&self, edit: impl FnOnce(&mut LocalIndex)) -> Result<()> {
        let mut next = self.latest(LocalIndex::clone);
        edit(&mut next);
        let after = serde_json::to_vec_pretty(&next)?;
        if serde_json::to_vec_pretty(&*self.index.borrow())? == after {
            self.pending_index.take();
            return Ok(());
        }
        let written = (|| {
            fs::create_dir_all(&self.data_dir)?;
            let path = self.data_dir.join(INDEX_FILE);
            let temp = path.with_extension("json.tmp");
            let mut file = fs::File::create(&temp)?;
            let result = (|| {
                file.write_all(&after)?;
                file.sync_all()?;
                drop(file);
                fs::rename(&temp, &path)
            })();
            if result.is_err() {
                let _ = fs::remove_file(&temp);
            }
            result
        })();
        match written {
            Ok(()) => {
                let registry_changed = {
                    let mut index = self.index.borrow_mut();
                    let changed = next.registry != index.registry || next.deleted != index.deleted;
                    *index = next;
                    changed
                };
                self.pending_index.take();
                if registry_changed && let Some(notify) = &self.on_change {
                    notify(None, LOCAL_REGISTRY_WORKSPACE_ID, Change::Registry);
                }
                Ok(())
            }
            Err(error) => {
                *self.pending_index.borrow_mut() = Some(next);
                Err(error.into())
            }
        }
    }

    /// Whether the user deleted `workspace`.
    pub(crate) fn is_deleted(&self, workspace: &str) -> bool {
        self.latest(|index| index.deleted.iter().any(|id| id == workspace))
    }

    pub(crate) fn allows(&self, workspace: &str) -> bool {
        self.latest(|index| index.workspaces.iter().any(|id| id == workspace))
    }

    /// Allowlist `workspace` before its database gets its first document.
    pub(super) fn allow(&self, workspace: &str) -> Result<()> {
        ensure!(
            !self.is_quarantined(workspace),
            "workspace `{workspace}` is isolated"
        );
        self.edit_index(|index| {
            if !index.workspaces.iter().any(|id| id == workspace) {
                index.workspaces.push(workspace.to_owned());
            }
        })
    }
}

pub(crate) fn workspace_registry(id: &str, name: &str) -> Result<StoredWorkspaces> {
    let bytes = serde_json::to_vec(&[registry_entry(id, name)])?;
    Ok(BTreeMap::from([(
        LOCAL_REGISTRY_WORKSPACE_ID.to_owned(),
        BTreeMap::from([(REGISTRY_DOC.to_owned(), vec![bytes])]),
    )]))
}

pub(super) fn registry_entry(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "cloud": false })
}

pub(super) fn read_registry(encoded: Option<&String>) -> Result<Vec<Value>> {
    encoded.map_or_else(
        || Ok(Vec::new()),
        |encoded| Ok(serde_json::from_slice(&STANDARD.decode(encoded)?)?),
    )
}

pub(super) fn preserve_quarantined_registry(
    index: &LocalIndex,
    update: &[u8],
    quarantined: &BTreeMap<String, String>,
) -> Option<Vec<u8>> {
    let mut entries: Vec<Value> = serde_json::from_slice(update).ok()?;
    let saved = read_registry(index.registry.get(REGISTRY_DOC)).ok()?;
    for (position, entry) in saved.into_iter().enumerate() {
        if entry["id"]
            .as_str()
            .is_some_and(|id| quarantined.contains_key(id))
            && !entries.iter().any(|incoming| incoming["id"] == entry["id"])
        {
            entries.insert(position.min(entries.len()), entry);
        }
    }
    serde_json::to_vec(&entries).ok()
}
