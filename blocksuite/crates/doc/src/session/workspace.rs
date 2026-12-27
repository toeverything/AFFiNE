use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use y_octo::{
    Any, DocOptions, DocSession, SessionCommit, SessionConfig, SessionOriginKind, SessionReadValue,
    SessionTxOrigin, SessionUndoConfig, SessionValue, TypePath, TypeTarget, YTypeKind,
};

use crate::{
    DocError, DocResult, crdt_v1::new_doc_session, schema::affine_block_versions,
    validate_client_id,
};

use super::{PageDocSession, PageMeta, RemoteApplyResult};

const DOC_PROPERTIES_PAGE_ID: &str = "db$docProperties";

struct CachedWorkspacePages {
    all: Arc<[PageMeta]>,
    active: Arc<[PageMeta]>,
}

fn workspace_pages_target(root: &DocSession<()>) -> DocResult<Option<TypeTarget>> {
    let Some(meta_id) = root.resolve_path(&TypePath::root("meta")) else {
        return Ok(None);
    };
    if root.type_status(&meta_id).kind != Some(YTypeKind::Map) {
        return Err(DocError::InvalidState(
            "workspace meta is not a Y.Map".into(),
        ));
    }
    match root.get_map_value(&TypeTarget::Identity(meta_id), "pages")? {
        None => Ok(None),
        Some(SessionReadValue::Array(pages_id)) => Ok(Some(TypeTarget::Identity(pages_id))),
        Some(_) => Err(DocError::InvalidState(
            "workspace meta.pages is not a Y.Array".into(),
        )),
    }
}

/// Multi-document workspace session owning the root room `DocSession` (`meta`, `spaces`)
/// and per-page [`PageDocSession`]s.
pub struct WorkspaceSession {
    room: String,
    client_id: u64,
    root: DocSession<()>,
    meta_target: TypeTarget,
    spaces_target: TypeTarget,
    pages: BTreeMap<String, PageDocSession>,
    pages_cache: RefCell<Option<CachedWorkspacePages>>,
    full_width_cache: RefCell<Option<((u64, u64), BTreeSet<String>)>>,
}

impl WorkspaceSession {
    pub fn new(room: impl Into<String>, client_id: u64) -> DocResult<Self> {
        let client_id = validate_client_id(client_id)?;
        let room = room.into();
        let options = DocOptions::from_identity(client_id, room.clone());
        let mut root = new_doc_session(
            options,
            SessionConfig {
                undo: SessionUndoConfig::Disabled,
            },
        );
        let meta_id = root.ensure_root("meta", YTypeKind::Map)?;
        let spaces_id = root.ensure_root("spaces", YTypeKind::Map)?;
        Ok(Self {
            room,
            client_id,
            root,
            meta_target: TypeTarget::from(meta_id),
            spaces_target: TypeTarget::from(spaces_id),
            pages: BTreeMap::new(),
            pages_cache: RefCell::new(None),
            full_width_cache: RefCell::new(None),
        })
    }

    /// Read the IDs of active pages from V1 frames of the workspace root.
    pub fn read_active_page_ids_v1(
        workspace_id: impl Into<String>,
        client_id: u64,
        frames: &[&[u8]],
    ) -> DocResult<Vec<String>> {
        let client_id = validate_client_id(client_id)?;
        let options = DocOptions::from_identity(client_id, workspace_id.into()).auto_gc(false);
        let mut root = new_doc_session::<()>(
            options,
            SessionConfig {
                undo: SessionUndoConfig::Disabled,
            },
        );
        root.ensure_root("meta", YTypeKind::Map)?;
        for frame in frames {
            root.apply_update_v1(frame)?;
        }
        let Some(pages) = workspace_pages_target(&root)? else {
            return Ok(Vec::new());
        };
        let items = root.read_array(&pages)?;
        let mut active = Vec::with_capacity(items.len());
        for item in items {
            let SessionReadValue::Map(map_id) = item else {
                continue;
            };
            let target = TypeTarget::Identity(map_id);
            if let Some(SessionReadValue::Any(Any::String(id))) =
                root.get_map_value(&target, "id")?
                && !id.is_empty()
                && !matches!(
                    root.get_map_value(&target, "trash")?,
                    Some(SessionReadValue::Any(Any::True))
                )
            {
                active.push(id);
            }
        }
        Ok(active)
    }

    pub fn room(&self) -> &str {
        &self.room
    }

    pub fn client_id(&self) -> u64 {
        self.client_id
    }

    pub fn root(&self) -> &DocSession<()> {
        &self.root
    }

    pub fn root_mut(&mut self) -> &mut DocSession<()> {
        self.pages_cache.get_mut().take();
        &mut self.root
    }

    /// Initialize workspace `meta` with `pages: YArray` and `blockVersions` matching `AffineSchemas`.
    pub fn initialize_meta(&mut self) -> DocResult<Option<SessionCommit<()>>> {
        self.pages_cache.get_mut().take();
        let pages_val = self.root.get_map_value(&self.meta_target, "pages")?;
        if let Some(val) = &pages_val
            && !matches!(val, SessionReadValue::Array(_))
        {
            return Err(DocError::InvalidState("meta.pages is not a Y.Array".into()));
        }
        let versions_val = self
            .root
            .get_map_value(&self.meta_target, "blockVersions")?;
        if let Some(val) = &versions_val
            && !matches!(val, SessionReadValue::Map(_))
        {
            return Err(DocError::InvalidState(
                "meta.blockVersions is not a Y.Map".into(),
            ));
        }

        self.root.begin_tx(SessionTxOrigin::Untracked)?;
        let res: DocResult<()> = (|| {
            if pages_val.is_none() {
                self.root.map_set(
                    &self.meta_target,
                    "pages".to_string(),
                    SessionValue::Array(Vec::new()),
                )?;
            }
            if versions_val.is_none() {
                let version_entries = affine_block_versions()
                    .into_iter()
                    .map(|(flavour, ver)| {
                        (flavour.to_string(), SessionValue::Any(Any::Integer(ver)))
                    })
                    .collect();
                self.root.map_set(
                    &self.meta_target,
                    "blockVersions".to_string(),
                    SessionValue::Map(version_entries),
                )?;
            }
            Ok(())
        })();
        let commit = self.root.commit_tx();
        res?;
        Ok(commit?)
    }

    /// Register a new page in root `meta.pages` and `spaces`, and create its local [`PageDocSession`].
    pub fn create_page(
        &mut self,
        page_id: impl Into<String>,
        title: impl Into<String>,
        create_date: i64,
    ) -> DocResult<Option<SessionCommit<()>>> {
        self.pages_cache.get_mut().take();
        let page_id = page_id.into();
        let title = title.into();
        if page_id == DOC_PROPERTIES_PAGE_ID {
            self.full_width_cache.get_mut().take();
        }

        let pages_val = self.root.get_map_value(&self.meta_target, "pages")?;
        if let Some(val) = &pages_val
            && !matches!(val, SessionReadValue::Array(_))
        {
            return Err(DocError::InvalidState("meta.pages is not a Y.Array".into()));
        }

        self.root.begin_tx(SessionTxOrigin::Untracked)?;
        let res: DocResult<()> = (|| {
            if pages_val.is_none() {
                self.root.map_set(
                    &self.meta_target,
                    "pages".to_string(),
                    SessionValue::Array(Vec::new()),
                )?;
            }
            let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
            let page_meta_map = SessionValue::Map(vec![
                (
                    "id".to_string(),
                    SessionValue::Any(Any::String(page_id.clone())),
                ),
                ("title".to_string(), SessionValue::Any(Any::String(title))),
                (
                    "createDate".to_string(),
                    SessionValue::Any(Any::Float64((create_date as f64).into())),
                ),
                ("tags".to_string(), SessionValue::Array(Vec::new())),
            ]);
            self.root.array_push(&pages_target, vec![page_meta_map])?;
            self.root.map_set(
                &self.spaces_target,
                page_id.clone(),
                SessionValue::Doc {
                    guid: page_id.clone(),
                    gc: true,
                },
            )?;
            Ok(())
        })();
        let commit = self.root.commit_tx();
        res?;
        let commit = commit?;

        if !self.pages.contains_key(&page_id) {
            let page_session = PageDocSession::new(page_id.clone(), self.client_id)?;
            self.pages.insert(page_id, page_session);
        }
        Ok(commit)
    }

    /// Ensure a local [`PageDocSession`] exists for `page_id` (e.g. discovered via remote root sync).
    pub fn ensure_page(&mut self, page_id: &str) -> DocResult<&mut PageDocSession> {
        if page_id == DOC_PROPERTIES_PAGE_ID {
            self.full_width_cache.get_mut().take();
        }
        if !self.pages.contains_key(page_id) {
            let session = PageDocSession::new(page_id.to_string(), self.client_id)?;
            self.pages.insert(page_id.to_string(), session);
        }
        self.pages
            .get_mut(page_id)
            .ok_or_else(|| DocError::PageNotFound(page_id.to_string()))
    }

    pub fn page(&self, page_id: &str) -> Option<&PageDocSession> {
        self.pages.get(page_id)
    }

    pub fn page_mut(&mut self, page_id: &str) -> Option<&mut PageDocSession> {
        if page_id == DOC_PROPERTIES_PAGE_ID {
            self.full_width_cache.get_mut().take();
        }
        self.pages.get_mut(page_id)
    }

    fn finish_root_commits(
        &mut self,
        commits: Vec<SessionCommit<()>>,
    ) -> DocResult<RemoteApplyResult<()>> {
        let mut subdoc_ids = Vec::new();
        for c in &commits {
            subdoc_ids.extend(c.subdocs_added.iter().cloned());
        }
        for id in subdoc_ids {
            let _ = self.ensure_page(&id)?;
        }
        let outbound_updates = commits
            .iter()
            .filter(|c| {
                c.origin_kind == SessionOriginKind::FormattingCleanup && !c.update.is_empty()
            })
            .map(|c| c.update.clone())
            .collect();
        Ok(RemoteApplyResult {
            commits,
            outbound_updates,
        })
    }

    /// Apply a remote update to the root workspace doc and auto-instantiate any newly added subdocs.
    pub fn apply_root_update_v1(&mut self, bytes: &[u8]) -> DocResult<RemoteApplyResult<()>> {
        self.pages_cache.get_mut().take();
        let commits = self.root.apply_update_v1(bytes)?;
        self.finish_root_commits(commits)
    }

    /// Apply a remote root update under an explicit integration step budget for this call,
    /// restoring the previous budget afterward.
    pub fn apply_root_update_v1_with_budget(
        &mut self,
        bytes: &[u8],
        max_steps: usize,
    ) -> DocResult<RemoteApplyResult<()>> {
        let prev = self.root.max_remote_integration_steps();
        self.root.set_max_remote_integration_steps(max_steps);
        let res = self.apply_root_update_v1(bytes);
        self.root.set_max_remote_integration_steps(prev);
        res
    }

    /// Drain commits retained from a partially committed remote root update that returned `Err`.
    pub fn drain_unclaimed_root_commits(&mut self) -> DocResult<RemoteApplyResult<()>> {
        self.pages_cache.get_mut().take();
        let commits = self.root.drain_unclaimed_commits();
        self.finish_root_commits(commits)
    }

    /// Read all page metadata entries currently in `meta.pages`.
    pub fn set_page_title(
        &mut self,
        page_id: &str,
        title: &str,
    ) -> DocResult<Option<SessionCommit<()>>> {
        for item in self
            .root
            .read_array(&TypeTarget::Path(TypePath::root("meta").key("pages")))?
        {
            if let SessionReadValue::Map(identity) = item {
                let target = TypeTarget::Identity(identity);
                if matches!(self.root.get_map_value(&target,"id")?,Some(SessionReadValue::Any(Any::String(id))) if id==page_id)
                {
                    if matches!(self.root.get_map_value(&target,"title")?,Some(SessionReadValue::Any(Any::String(s))) if s==title)
                    {
                        return Ok(None);
                    }
                    self.pages_cache.get_mut().take();
                    return Ok(self.root.map_set(
                        &target,
                        "title".into(),
                        SessionValue::Any(Any::String(title.into())),
                    )?);
                }
            }
        }
        Ok(None)
    }
    /// List active (non-trashed) pages in `meta.pages`.
    pub fn list_pages(&self) -> DocResult<Vec<PageMeta>> {
        Ok(self.list_pages_shared()?.to_vec())
    }

    /// Share a read-only snapshot of the active pages in `meta.pages`.
    pub fn list_pages_shared(&self) -> DocResult<Arc<[PageMeta]>> {
        self.list_pages_filtered(false)
    }

    /// List all pages in `meta.pages`, including trashed (`trash: true`) entries.
    pub fn list_all_pages(&self) -> DocResult<Vec<PageMeta>> {
        Ok(self.list_pages_filtered(true)?.to_vec())
    }

    fn list_pages_filtered(&self, include_trash: bool) -> DocResult<Arc<[PageMeta]>> {
        let cacheable = self.root.tx_depth() == 0;
        if cacheable && let Some(cached) = self.pages_cache.borrow().as_ref() {
            return Ok(if include_trash {
                Arc::clone(&cached.all)
            } else {
                Arc::clone(&cached.active)
            });
        }
        let decoded = self.decode_workspace_pages()?;
        if !cacheable {
            return Ok(if include_trash {
                decoded.all
            } else {
                decoded.active
            });
        }
        let out = if include_trash {
            Arc::clone(&decoded.all)
        } else {
            Arc::clone(&decoded.active)
        };
        *self.pages_cache.borrow_mut() = Some(decoded);
        Ok(out)
    }

    fn decode_workspace_pages(&self) -> DocResult<CachedWorkspacePages> {
        let Some(pages) = workspace_pages_target(&self.root)? else {
            return Ok(CachedWorkspacePages {
                all: Arc::default(),
                active: Arc::default(),
            });
        };
        let items = self.root.read_array(&pages)?;
        let mut all = Vec::with_capacity(items.len());
        let mut active = Vec::with_capacity(items.len());
        for item in items {
            if let SessionReadValue::Map(map_id) = item {
                let entries = self.root.read_map(&TypeTarget::Identity(map_id))?;
                let mut id = String::new();
                let mut title = String::new();
                let mut create_date = 0i64;
                let mut updated_date = None;
                let mut tags = Vec::new();
                let mut trash = false;
                for (k, v) in entries {
                    match k.as_str() {
                        "id" => {
                            if let SessionReadValue::Any(Any::String(s)) = v {
                                id = s;
                            }
                        }
                        "title" => {
                            if let SessionReadValue::Any(Any::String(s)) = v {
                                title = s;
                            }
                        }
                        "createDate" => match v {
                            SessionReadValue::Any(Any::Integer(n)) => create_date = i64::from(n),
                            SessionReadValue::Any(Any::Float64(f)) => create_date = f.0 as i64,
                            _ => {}
                        },
                        "updatedDate" => match v {
                            SessionReadValue::Any(Any::Integer(n)) if n > 0 => {
                                updated_date = Some(i64::from(n));
                            }
                            SessionReadValue::Any(Any::Float64(f)) if f.0 > 0.0 => {
                                updated_date = Some(f.0 as i64);
                            }
                            _ => {}
                        },
                        "tags" => {
                            if let SessionReadValue::Array(arr_id) = v {
                                for tag in self.root.read_array(&TypeTarget::Identity(arr_id))? {
                                    if let SessionReadValue::Any(Any::String(s)) = tag {
                                        tags.push(s);
                                    }
                                }
                            }
                        }
                        "trash" => {
                            if matches!(v, SessionReadValue::Any(Any::True)) {
                                trash = true;
                            }
                        }
                        _ => {}
                    }
                }
                if !id.is_empty() {
                    let meta = PageMeta {
                        id,
                        title,
                        create_date,
                        updated_date,
                        tags,
                    };
                    if !trash {
                        active.push(meta.clone());
                    }
                    all.push(meta);
                }
            }
        }
        Ok(CachedWorkspacePages {
            all: all.into(),
            active: active.into(),
        })
    }

    /// Return the set of page ids configured with `pageWidth = "fullWidth"` in `db$docProperties`
    /// when that subdoc is present in this workspace session (`None` when the subdoc is absent).
    pub fn full_width_pages(&self) -> Option<BTreeSet<String>> {
        let props_doc = self.pages.get(DOC_PROPERTIES_PAGE_ID)?;
        let key = (props_doc.instance_id, props_doc.revision());
        let cacheable = props_doc.tx_depth() == 0;
        if cacheable
            && let Some((cached_key, cached)) = self.full_width_cache.borrow().as_ref()
            && *cached_key == key
        {
            return Some(cached.clone());
        }
        let mut out = BTreeSet::new();
        let session = props_doc.session();
        if let Some(table_id) = session.resolve_path(&TypePath::root("docProperties"))
            && let Ok(rows) = session.read_map(&TypeTarget::Identity(table_id))
        {
            for (row_id, val) in rows {
                let SessionReadValue::Map(row_map_id) = val else {
                    continue;
                };
                let Ok(fields) = session.read_map(&TypeTarget::Identity(row_map_id)) else {
                    continue;
                };
                let mut deleted = false;
                let mut is_full_width = false;
                for (k, v) in fields {
                    if k == "$$DELETED" && matches!(v, SessionReadValue::Any(Any::True)) {
                        deleted = true;
                    } else if k == "pageWidth"
                        && matches!(v, SessionReadValue::Any(Any::String(s)) if s == "fullWidth")
                    {
                        is_full_width = true;
                    }
                }
                if !deleted && is_full_width {
                    out.insert(row_id);
                }
            }
        }
        if cacheable {
            *self.full_width_cache.borrow_mut() = Some((key, out.clone()));
        }
        Some(out)
    }

    /// Encode state vector for either the root workspace doc (`doc_id == room`) or a page subdoc.
    pub fn encode_state_vector_v1(&self, doc_id: &str) -> DocResult<Vec<u8>> {
        if doc_id == self.room {
            Ok(self.root.encode_state_vector_v1()?)
        } else {
            self.page(doc_id)
                .ok_or_else(|| DocError::PageNotFound(doc_id.to_string()))?
                .encode_state_vector_v1()
        }
    }

    /// Encode diff for either the root workspace doc or a page subdoc.
    pub fn encode_diff_v1(&self, doc_id: &str, remote_sv: &[u8]) -> DocResult<Vec<u8>> {
        if doc_id == self.room {
            Ok(self.root.encode_diff_v1(remote_sv)?)
        } else {
            self.page(doc_id)
                .ok_or_else(|| DocError::PageNotFound(doc_id.to_string()))?
                .encode_diff_v1(remote_sv)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_shared_pages(ws: &WorkspaceSession) -> Arc<[PageMeta]> {
        let shared = ws.list_pages_shared().expect("shared pages");
        assert_eq!(shared.as_ref(), ws.list_pages().unwrap().as_slice());
        shared
    }

    #[test]
    fn list_pages_distinguishes_uninitialized_from_corrupted_meta() {
        let mut ws = WorkspaceSession::new("ws-list-pages", 101).expect("ws");
        assert!(assert_shared_pages(&ws).is_empty());

        ws.initialize_meta().expect("init meta");
        assert!(ws.pages_cache.borrow().is_none());
        assert!(assert_shared_pages(&ws).is_empty());

        let meta = TypeTarget::Path(TypePath::root("meta"));
        ws.root_mut()
            .map_set(
                &meta,
                "pages".to_string(),
                SessionValue::Any(Any::Integer(42)),
            )
            .expect("corrupt meta.pages");
        assert!(
            ws.list_pages().is_err(),
            "corrupted meta.pages = 42 must return Err, not Ok(vec![])"
        );
        assert!(ws.list_pages_shared().is_err());
    }

    #[test]
    fn shared_pages_keep_order_and_duplicates_across_trash_changes() {
        let mut ws = WorkspaceSession::new("ws-page-order", 105).unwrap();
        let empty = assert_shared_pages(&ws);
        for (id, title) in [("z", "First"), ("a", "Second"), ("z", "Third")] {
            ws.create_page(id, title, 0).unwrap();
        }
        let all = assert_shared_pages(&ws);
        assert!(!Arc::ptr_eq(&empty, &all));
        assert_eq!(
            all.iter()
                .map(|page| (page.id.as_str(), page.title.as_str()))
                .collect::<Vec<_>>(),
            [("z", "First"), ("a", "Second"), ("z", "Third")]
        );
        assert!(Arc::ptr_eq(&all, &ws.list_pages_shared().unwrap()));

        let pages = TypeTarget::Path(TypePath::root("meta").key("pages"));
        let SessionReadValue::Map(map_id) = ws.root().read_array(&pages).unwrap().remove(1) else {
            panic!("expected page metadata");
        };
        let target = TypeTarget::Identity(map_id);
        let mut previous = Arc::clone(&all);
        for (trash, expected) in [
            (Any::True, vec![all[0].clone(), all[2].clone()]),
            (Any::False, all.to_vec()),
        ] {
            ws.root_mut()
                .map_set(&target, "trash".into(), SessionValue::Any(trash))
                .unwrap();
            let active = assert_shared_pages(&ws);
            assert!(!Arc::ptr_eq(&previous, &active));
            assert_eq!(active.as_ref(), expected.as_slice());
            assert_eq!(ws.list_all_pages().unwrap().as_slice(), all.as_ref());
            previous = active;
        }
    }

    #[test]
    fn list_pages_filters_trashed_and_reads_full_width_doc_properties() {
        let mut ws = WorkspaceSession::new("ws-trash-and-width", 102).expect("ws");
        ws.initialize_meta().expect("init meta");
        ws.create_page("doc:active", "Active Doc", 1000)
            .expect("active");
        ws.create_page("doc:trashed", "Trashed Doc", 2000)
            .expect("trashed");

        // Mark `doc:trashed` with `trash: true` in `meta.pages`.
        let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
        for item in ws.root().read_array(&pages_target).expect("read pages") {
            if let SessionReadValue::Map(map_id) = item {
                let target = TypeTarget::Identity(map_id);
                if matches!(
                    ws.root().get_map_value(&target, "id").expect("id"),
                    Some(SessionReadValue::Any(Any::String(s))) if s == "doc:trashed"
                ) {
                    ws.root_mut()
                        .map_set(&target, "trash".into(), SessionValue::Any(Any::True))
                        .expect("set trash");
                }
            }
        }
        let active = ws.list_pages().expect("list active");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "doc:active");
        let all = ws.list_all_pages().expect("list all");
        assert_eq!(all.len(), 2);

        assert!(ws.full_width_pages().is_none());
        // Load a synthetic `db$docProperties` subdoc with `pageWidth = "fullWidth"`.
        let props_doc = ws.ensure_page("db$docProperties").expect("docProps");
        let table_id = props_doc
            .session
            .ensure_root("docProperties", YTypeKind::Map)
            .expect("table");
        props_doc
            .session
            .map_set(
                &TypeTarget::Identity(table_id.clone()),
                "doc:active".into(),
                SessionValue::Map(vec![(
                    "pageWidth".into(),
                    SessionValue::Any(Any::String("fullWidth".into())),
                )]),
            )
            .expect("set fullWidth");
        let full_width = ws.full_width_pages().expect("present");
        assert!(full_width.contains("doc:active"));
        assert!(!full_width.contains("doc:trashed"));

        // Switching back to standard must yield Some(empty set) rather than None.
        ws.ensure_page("db$docProperties")
            .unwrap()
            .session
            .map_set(
                &TypeTarget::Identity(table_id),
                "doc:active".into(),
                SessionValue::Map(vec![(
                    "pageWidth".into(),
                    SessionValue::Any(Any::String("standard".into())),
                )]),
            )
            .expect("set standard");
        assert!(ws.full_width_pages().expect("present").is_empty());
    }

    #[test]
    fn cached_pages_and_full_width_invalidate_on_mutations_and_bypass_open_tx() {
        let mut ws = WorkspaceSession::new("ws-cache", 103).expect("ws");
        ws.initialize_meta().expect("init");
        ws.create_page("p1", "Title 1", 1000).expect("p1");
        let original = assert_shared_pages(&ws);
        assert_eq!(original[0].title, "Title 1");

        // set_page_title invalidates cache.
        ws.set_page_title("p1", "Title 2").expect("rename");
        assert!(ws.pages_cache.borrow().is_none());
        let renamed = assert_shared_pages(&ws);
        assert!(!Arc::ptr_eq(&original, &renamed));
        assert_eq!(renamed[0].title, "Title 2");
        assert_eq!(original[0].title, "Title 1");
        assert!(ws.set_page_title("p1", "Title 2").unwrap().is_none());
        assert!(Arc::ptr_eq(&renamed, &ws.list_pages_shared().unwrap()));

        // apply_root_update_v1 invalidates cache.
        let mut remote = WorkspaceSession::new("ws-cache", 104).expect("remote");
        remote
            .apply_root_update_v1(&ws.root().encode_update_v1().unwrap())
            .expect("sync");
        let sv = remote.root().encode_state_vector_v1().unwrap();
        remote.create_page("p2", "Remote Page", 2000).expect("p2");
        let diff = remote.root().encode_diff_v1(&sv).unwrap();
        ws.apply_root_update_v1(&diff).expect("apply remote root");
        let synced = assert_shared_pages(&ws);
        assert!(!Arc::ptr_eq(&renamed, &synced));
        assert_eq!(synced.len(), 2);
        assert_eq!(synced[1].id, "p2");
        assert_eq!(synced[1].title, "Remote Page");
        assert_eq!(ws.list_all_pages().unwrap().as_slice(), synced.as_ref());

        // Open root transaction bypasses cache without storing uncommitted state.
        ws.root_mut()
            .begin_tx(SessionTxOrigin::Untracked)
            .expect("begin");
        let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
        ws.root_mut()
            .array_push(
                &pages_target,
                vec![SessionValue::Map(vec![
                    ("id".into(), SessionValue::Any(Any::String("p3".into()))),
                    (
                        "title".into(),
                        SessionValue::Any(Any::String("In Tx".into())),
                    ),
                ])],
            )
            .expect("push in tx");
        let in_transaction = assert_shared_pages(&ws);
        assert!(!Arc::ptr_eq(&synced, &in_transaction));
        assert_eq!(in_transaction.len(), 3);
        assert_eq!(in_transaction[2].id, "p3");
        let next_read = ws.list_pages_shared().unwrap();
        assert!(!Arc::ptr_eq(&in_transaction, &next_read));
        assert!(ws.pages_cache.borrow().is_none());
        ws.root_mut().commit_tx().expect("commit");
        let committed = assert_shared_pages(&ws);
        assert!(!Arc::ptr_eq(&in_transaction, &committed));
        assert_eq!(in_transaction, committed);
        assert!(Arc::ptr_eq(&committed, &ws.list_pages_shared().unwrap()));

        // page_mut on db$docProperties clears full_width_cache even when revision stays 0.
        let props_doc = ws.ensure_page(DOC_PROPERTIES_PAGE_ID).expect("docProps");
        let table_id = props_doc
            .session
            .ensure_root("docProperties", YTypeKind::Map)
            .expect("table");
        props_doc
            .session
            .map_set(
                &TypeTarget::Identity(table_id.clone()),
                "p1".into(),
                SessionValue::Map(vec![(
                    "pageWidth".into(),
                    SessionValue::Any(Any::String("fullWidth".into())),
                )]),
            )
            .expect("set fullWidth");
        assert!(ws.full_width_pages().unwrap().contains("p1"));
        assert!(ws.full_width_cache.borrow().is_some());

        ws.page_mut(DOC_PROPERTIES_PAGE_ID)
            .unwrap()
            .session
            .map_set(
                &TypeTarget::Identity(table_id.clone()),
                "p1".into(),
                SessionValue::Map(vec![(
                    "pageWidth".into(),
                    SessionValue::Any(Any::String("standard".into())),
                )]),
            )
            .expect("set standard via page_mut");
        assert!(ws.full_width_pages().unwrap().is_empty());

        // Open transaction on db$docProperties bypasses full_width_cache.
        ws.page_mut(DOC_PROPERTIES_PAGE_ID)
            .unwrap()
            .session
            .begin_tx(SessionTxOrigin::Untracked)
            .expect("props tx");
        ws.page_mut(DOC_PROPERTIES_PAGE_ID)
            .unwrap()
            .session
            .map_set(
                &TypeTarget::Identity(table_id),
                "p2".into(),
                SessionValue::Map(vec![(
                    "pageWidth".into(),
                    SessionValue::Any(Any::String("fullWidth".into())),
                )]),
            )
            .expect("in-tx fullWidth");
        assert!(ws.full_width_pages().unwrap().contains("p2"));
        assert!(ws.full_width_cache.borrow().is_none());
        ws.page_mut(DOC_PROPERTIES_PAGE_ID)
            .unwrap()
            .session
            .commit_tx()
            .expect("commit props tx");
        assert!(ws.full_width_pages().unwrap().contains("p2"));
        assert!(ws.full_width_cache.borrow().is_some());
    }
}
