use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use blocksuite_playground_doc::crdt_v1::new_doc_session;
use sha2::{Digest, Sha256};
use y_octo::{
    Any, DocOptions, DocSession, ReadValue, SessionConfig, SessionReadValue, SessionTxOrigin,
    SessionUndoConfig, SessionValue, TypePath, TypeTarget, YTypeKind,
};

use super::root_doc_readonly::{RootBacking, RootRead, RootValue, encode_session_sv, read_root};
use crate::error::{StoreError, StoreResult};

const NANOID_URL_SAFE: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-";
const DERIVED_PAGE_ID_LEN: usize = 10;

/// Deterministically derive a BlockSuite-compatible 10-character URL-safe NanoID
/// (`[A-Za-z0-9_-]{10}`) from `(space_id, op_id)`.
///
/// Guarantees cross-restart `create_page` idempotency even if local sidecar caches are cleared
/// by legacy clients or lost to a mid-transaction crash, without writing any extra keys into
/// shared Yjs `meta.pages`.
pub fn derive_page_id_for_op(space_id: &str, op_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"affine:create-page:v1:");
    hasher.update(space_id.as_bytes());
    hasher.update(b":");
    hasher.update(op_id.as_bytes());
    let digest = hasher.finalize();

    let mut id = String::with_capacity(DERIVED_PAGE_ID_LEN);
    for &byte in &digest[..DERIVED_PAGE_ID_LEN] {
        id.push(NANOID_URL_SAFE[(byte & 0x3f) as usize] as char);
    }
    id
}

/// Metadata for one page entry in `rootDoc.meta.pages`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageMetaEntry {
    pub id: String,
    pub title: String,
    pub create_date_ms: i64,
    pub updated_date_ms: Option<i64>,
    pub tags: Vec<String>,
    pub trashed: bool,
    pub trash_date_ms: Option<i64>,
}

/// Result of an idempotent `create_page` call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreatePageOutcome {
    pub page_id: String,
    pub created_new: bool,
    /// Encoded v1 root-doc update emitted by this call, or `None` on idempotent retry.
    pub update: Option<Vec<u8>>,
}

/// How a page's canonical ID is determined during [`WorkspaceRootDoc::create_page`].
///
/// Encoding the choice in a sum type prevents callers from passing both an `op_id` and an
/// explicit `page_id` that would otherwise be silently ignored.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageIdSource<'a> {
    /// Deterministically derive a 10-character URL-safe NanoID from `(space_id, op_id)`
    /// via [`derive_page_id_for_op`].
    DerivedFromOp(&'a str),
    /// Use an explicit caller-chosen canonical page ID (for example, inline linked-doc creation
    /// where the reference block and target document must share a known ID).
    Explicit(&'a str),
}

/// Result of applying a remote update to the root document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteRootApply {
    /// Subdocument IDs newly present in `spaces` or announced via `subdocs_added`.
    pub newly_discovered_subdocs: Vec<String>,
}

/// Rotate `doc`'s client ID via OS CSPRNG if applying an update reused its active `client_id`.
pub fn rotate_doc_session_client_if_required<Tag: Clone + Send + Sync + 'static>(
    doc: &mut DocSession<Tag>,
) -> StoreResult<()> {
    if doc.client_required() {
        let next_id = blocksuite_playground_doc::try_random_client_id()
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
        doc.set_client(next_id);
    }
    Ok(())
}

pub(super) const ROOT_SESSION_CONFIG: SessionConfig = SessionConfig {
    undo: SessionUndoConfig::Disabled,
};

/// Authoritative coordinator for the AFFiNE workspace root YDoc (`meta.pages` + `spaces[pageId]`).
pub struct WorkspaceRootDoc {
    pub(super) space_id: String,
    pub(super) root: RootBacking,
    pub(super) baseline_sv: Vec<u8>,
    local_writeback: bool,
    pub(super) revision: u64,
    pub(super) page_index: Mutex<Option<super::root_doc_pages::PageIndex>>,
    pub(super) pages_cache: Mutex<Option<super::root_doc_pages::CachedPages>>,
}

impl WorkspaceRootDoc {
    /// Create a fresh uninitialized workspace root document.
    ///
    /// Call [`Self::initialize_meta`] explicitly when bootstrapping a brand-new local workspace.
    pub fn new(space_id: impl Into<String>, client_id: u64) -> Self {
        let space_id = space_id.into();
        let options = DocOptions::from_identity(client_id, space_id.clone());
        let root = new_doc_session(options, ROOT_SESSION_CONFIG);
        let baseline_sv = root.encode_state_vector_v1().unwrap_or_default();
        let mut doc = Self::with_backing(space_id, RootBacking::Session(root), 0);
        doc.baseline_sv = baseline_sv;
        doc
    }

    pub(super) fn with_backing(space_id: String, root: RootBacking, revision: u64) -> Self {
        Self {
            space_id,
            root,
            baseline_sv: Vec::new(),
            local_writeback: false,
            revision,
            page_index: Mutex::new(None),
            pages_cache: Mutex::new(None),
        }
    }

    /// Load an existing root document from encoded v1 bytes with zero writeback.
    pub fn from_update_v1(
        space_id: impl Into<String>,
        client_id: u64,
        update: &[u8],
    ) -> StoreResult<Self> {
        let mut doc = Self::new(space_id, client_id);
        let root = doc.root.session_mut()?;
        if !update.is_empty() && update != [0, 0] {
            let commits = root
                .apply_update_v1(update)
                .map_err(|err| StoreError::InvalidBinary(err.to_string()))?;
            rotate_doc_session_client_if_required(root)?;
            doc.local_writeback = commits.iter().any(|c| {
                c.origin_kind == y_octo::SessionOriginKind::FormattingCleanup
                    && !c.update.is_empty()
            });
            doc.revision = doc.revision.wrapping_add(1);
        }
        doc.baseline_sv = encode_session_sv(root)?;
        Ok(doc)
    }

    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    /// Monotonically increasing revision bumped on every local commit and remote update,
    /// including delete-only updates that leave the Yjs state vector unchanged.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Return `true` when `meta.pages` is initialized as a `Y.Array`.
    pub fn is_meta_initialized(&self) -> bool {
        read_root!(self, root => {
            root.root_field("meta", "pages").is_some_and(|pages| pages.is_shared_array())
        })
    }

    /// Initialize the shared page, tag, and collection lists for a new workspace.
    ///
    /// Matches `0.27.5` `WorkspaceMeta.initialize()`. Returns `Ok(None)` with zero writeback
    /// when `meta.pages` is already an array.
    pub fn initialize_meta(&mut self) -> StoreResult<Option<Vec<u8>>> {
        self.initialize_meta_with_name(None)
    }

    /// Set the name in the same transaction as the first page list.
    /// An initialized workspace keeps its name and pages.
    pub fn initialize_named_meta(&mut self, name: &str) -> StoreResult<Option<Vec<u8>>> {
        self.initialize_meta_with_name(Some(name))
    }

    /// Read the workspace name from the root document.
    pub fn name(&self) -> Option<String> {
        self.meta_string("name")
    }

    /// Read a string value from the `meta` map of the root document.
    pub fn meta_string(&self, key: &str) -> Option<String> {
        read_root!(self, root => root.root_field("meta", key)?.into_string())
    }

    fn initialize_meta_with_name(&mut self, name: Option<&str>) -> StoreResult<Option<Vec<u8>>> {
        if self.is_meta_initialized() {
            return Ok(None);
        }
        let root = self.ensure_session()?;
        let meta_id = root
            .ensure_root("meta", YTypeKind::Map)
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
        let _ = root
            .ensure_root("spaces", YTypeKind::Map)
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
        let meta_target = TypeTarget::from(meta_id);
        let navigation_lists = self.prepare_navigation_lists()?;

        self.with_tx(|root| {
            if let Some(name) = name {
                root.map_set(
                    &meta_target,
                    "name".into(),
                    SessionValue::Any(Any::String(name.into())),
                )
                .map_err(|err| StoreError::YOcto(err.to_string()))?;
            }
            for init in navigation_lists {
                init.apply(root)?;
            }
            root.map_set(
                &meta_target,
                "pages".to_string(),
                SessionValue::Array(Vec::new()),
            )
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
            Ok(())
        })
    }

    /// Return `true` when local mutations have been written since load.
    pub fn has_local_writeback(&self) -> StoreResult<bool> {
        if self.local_writeback {
            return Ok(true);
        }
        match &self.root {
            RootBacking::Session(root) => Ok(encode_session_sv(root)? != self.baseline_sv),
            RootBacking::Readonly(_) => Ok(false),
        }
    }

    /// Atomically create a page in both `meta.pages` and `spaces[page_id]` in a single transaction.
    ///
    /// Fails with [`StoreError::RootMetaNotInitialized`] if `meta.pages` is missing or not a
    /// `Y.Array` (never overwrites an unsynced remote `meta.pages`).
    ///
    /// Writes only the frozen `0.27.5` `DocMeta` keys (`id`, `title`, `createDate`, `tags`) into
    /// shared Yjs. Idempotency is determined directly from `meta.pages` + `spaces` in the root
    /// YDoc using either [`PageIdSource::DerivedFromOp`] (`derive_page_id_for_op`) or
    /// [`PageIdSource::Explicit`] (caller-chosen canonical ID), with zero sidecar tables.
    pub fn create_page(
        &mut self,
        id_source: PageIdSource<'_>,
        title: &str,
        create_date_ms: i64,
    ) -> StoreResult<CreatePageOutcome> {
        self.create_page_with_dates(id_source, title, create_date_ms, None)
    }

    pub(super) fn create_page_with_dates(
        &mut self,
        id_source: PageIdSource<'_>,
        title: &str,
        create_date_ms: i64,
        updated_date_ms: Option<i64>,
    ) -> StoreResult<CreatePageOutcome> {
        let effective_page_id = match id_source {
            PageIdSource::DerivedFromOp(op_id) => {
                if op_id.is_empty() {
                    return Err(StoreError::InvalidProtocol(
                        "create_page DerivedFromOp requires a non-empty op_id".into(),
                    ));
                }
                derive_page_id_for_op(&self.space_id, op_id)
            }
            PageIdSource::Explicit(page_id) => {
                if page_id.is_empty()
                    || page_id.starts_with("db$")
                    || page_id.starts_with("userdata$")
                {
                    return Err(StoreError::InvalidProtocol(format!(
                        "invalid explicit page_id: {page_id:?}"
                    )));
                }
                page_id.to_string()
            }
        };

        if effective_page_id == self.space_id {
            return Err(StoreError::InvalidProtocol(format!(
                "page_id must not collide with workspace root space_id {:?}",
                self.space_id
            )));
        }

        if !self.is_meta_initialized() {
            return Err(StoreError::RootMetaNotInitialized);
        }

        // Check both active/soft-deleted meta.pages and spaces[page_id] in the authoritative root
        // YDoc so retries neither duplicate entries nor return an incomplete/deleted page.
        let has_page = self.find_page_map_target(&effective_page_id)?.is_some();
        let has_space = matches!(
            self.root.session()?.get_map_value(
                &TypeTarget::Path(TypePath::root("spaces")),
                &effective_page_id
            ),
            Ok(Some(SessionReadValue::Doc { .. }))
        );
        if has_page && has_space {
            return Ok(CreatePageOutcome {
                page_id: effective_page_id,
                created_new: false,
                update: None,
            });
        }
        let prev_rev = self.revision;

        let spaces_target = TypeTarget::from(
            self.ensure_session()?
                .ensure_root("spaces", YTypeKind::Map)
                .map_err(|err| StoreError::YOcto(err.to_string()))?,
        );
        let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
        // Repairing a missing row for an existing subdocument is not a new edit.
        let updated_date_ms = updated_date_ms.filter(|_| !has_space);
        let page_map = (!has_page).then(|| {
            let mut fields = vec![
                (
                    "id".into(),
                    SessionValue::Any(Any::String(effective_page_id.clone())),
                ),
                (
                    "title".into(),
                    SessionValue::Any(Any::String(title.to_string())),
                ),
                (
                    "createDate".into(),
                    SessionValue::Any(Any::Float64((create_date_ms as f64).into())),
                ),
                ("tags".into(), SessionValue::Array(Vec::new())),
            ];
            if let Some(ms) = updated_date_ms {
                fields.push((
                    "updatedDate".into(),
                    SessionValue::Any(Any::Float64((ms as f64).into())),
                ));
            }
            SessionValue::Map(fields)
        });

        let update = self.with_tx(|root| {
            if let Some(map_val) = page_map {
                root.array_push(&pages_target, vec![map_val])
                    .map_err(|err| StoreError::YOcto(err.to_string()))?;
            }
            if !has_space {
                root.map_set(
                    &spaces_target,
                    effective_page_id.clone(),
                    SessionValue::Doc {
                        guid: effective_page_id.clone(),
                        gc: true,
                    },
                )
                .map_err(|err| StoreError::YOcto(err.to_string()))?;
            }
            Ok(())
        })?;
        if has_page {
            self.sync_page_edit(prev_rev, &effective_page_id, |_| {});
        } else {
            let page = PageMetaEntry {
                id: effective_page_id.clone(),
                title: title.to_string(),
                create_date_ms: (create_date_ms as f64) as i64,
                updated_date_ms: updated_date_ms.map(|ms| (ms as f64) as i64),
                tags: Vec::new(),
                trashed: false,
                trash_date_ms: None,
            };
            self.sync_appended_page(prev_rev, page);
        }

        Ok(CreatePageOutcome {
            page_id: effective_page_id,
            created_new: !has_page,
            update,
        })
    }

    /// Update the title of `page_id` in `meta.pages`. Returns `Ok(None)` when unchanged.
    pub fn rename_page(&mut self, page_id: &str, new_title: &str) -> StoreResult<Option<Vec<u8>>> {
        self.edit_page_meta(page_id, Some(new_title), None)
    }

    pub(super) fn edit_page_meta(
        &mut self,
        page_id: &str,
        title: Option<&str>,
        updated_date_ms: Option<i64>,
    ) -> StoreResult<Option<Vec<u8>>> {
        let Some(target) = self.find_page_map_target(page_id)? else {
            return Err(StoreError::DocNotFound(page_id.to_string()));
        };
        let root = self.root.session()?;
        let read = |key| {
            root.get_map_value(&target, key)
                .map_err(|err| StoreError::YOcto(err.to_string()))
        };
        let mut title = title;
        if let Some(new_title) = title
            && matches!(
                read("title")?,
                Some(SessionReadValue::Any(Any::String(ref current))) if current == new_title
            )
        {
            title = None;
        }
        let mut date = updated_date_ms.map(|ms| (ms as f64) as i64);
        if date.is_some() && read("updatedDate")?.and_then(|date| date.as_i64()) == date {
            date = None;
        }
        if title.is_none() && date.is_none() {
            return Ok(None);
        }
        let prev_rev = self.revision;
        let update = self.with_tx(|root| {
            if let Some(title) = title {
                root.map_set(
                    &target,
                    "title".into(),
                    SessionValue::Any(Any::String(title.to_string())),
                )
                .map_err(|err| StoreError::YOcto(err.to_string()))?;
            }
            if let Some(ms) = date {
                root.map_set(
                    &target,
                    "updatedDate".into(),
                    SessionValue::Any(Any::Float64((ms as f64).into())),
                )
                .map_err(|err| StoreError::YOcto(err.to_string()))?;
            }
            Ok(())
        })?;
        if update.is_some() {
            self.sync_page_edit(prev_rev, page_id, |page| {
                if let Some(title) = title {
                    title.clone_into(&mut page.title);
                }
                if date.is_some() {
                    page.updated_date_ms = date;
                }
            });
        }
        Ok(update)
    }

    /// Update only `createDate` on `page_id` in `meta.pages` using this root doc's single
    /// authoritative `client_id`, without altering `updatedDate`.
    pub(super) fn set_page_create_date(
        &mut self,
        page_id: &str,
        create_date_ms: i64,
    ) -> StoreResult<Option<Vec<u8>>> {
        let Some(target) = self.find_page_map_target(page_id)? else {
            return Err(StoreError::DocNotFound(page_id.to_string()));
        };
        let desired = (create_date_ms as f64) as i64;
        let current = self
            .root
            .session()?
            .get_map_value(&target, "createDate")
            .map_err(|err| StoreError::YOcto(err.to_string()))?
            .and_then(|v| v.as_i64());
        if current == Some(desired) {
            return Ok(None);
        }
        let prev_rev = self.revision;
        let update = self.with_tx(|root| {
            root.map_set(
                &target,
                "createDate".into(),
                SessionValue::Any(Any::Float64((desired as f64).into())),
            )
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
            Ok(())
        })?;
        if update.is_some() {
            self.sync_page_edit(prev_rev, page_id, |page| {
                page.create_date_ms = desired;
            });
        }
        Ok(update)
    }

    /// Define a tag using the BlockSuite tag option format.
    pub fn define_tag(
        &mut self,
        tag_id: &str,
        name: &str,
        color: &str,
        now_ms: i64,
    ) -> StoreResult<Option<Vec<u8>>> {
        self.edit_workspace_navigation(
            &super::NavigationEdit::CreateTag(super::WorkspaceTag {
                id: tag_id.into(),
                name: name.into(),
                color: color.into(),
            }),
            now_ms,
        )
    }

    /// Define a collection using the AFFiNE collection format.
    pub fn define_collection(
        &mut self,
        collection_id: &str,
        name: &str,
    ) -> StoreResult<Option<Vec<u8>>> {
        self.edit_workspace_navigation(
            &super::NavigationEdit::CreateCollection(super::WorkspaceCollection {
                id: collection_id.into(),
                name: name.into(),
                allow_list: Vec::new(),
                filters: Vec::new(),
            }),
            0,
        )
    }

    /// Soft-delete (move to trash) `page_id` in `meta.pages`.
    pub fn trash_page(
        &mut self,
        page_id: &str,
        trash_date_ms: i64,
    ) -> StoreResult<Option<Vec<u8>>> {
        let Some(target) = self.find_page_map_target(page_id)? else {
            return Err(StoreError::DocNotFound(page_id.to_string()));
        };

        if matches!(
            self.root
                .session()?
                .get_map_value(&target, "trash")
                .map_err(|err| StoreError::YOcto(err.to_string()))?,
            Some(SessionReadValue::Any(Any::True))
        ) {
            return Ok(None);
        }

        let prev_rev = self.revision;
        let update = self.with_tx(|root| {
            root.map_set(&target, "trash".to_string(), SessionValue::Any(Any::True))
                .map_err(|err| StoreError::YOcto(err.to_string()))?;
            root.map_set(
                &target,
                "trashDate".to_string(),
                SessionValue::Any(Any::Float64((trash_date_ms as f64).into())),
            )
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
            Ok(())
        })?;
        self.sync_page_edit(prev_rev, page_id, |page| {
            page.trashed = true;
            page.trash_date_ms = Some((trash_date_ms as f64) as i64);
        });
        Ok(update)
    }

    /// Restore a soft-deleted page in `meta.pages`.
    pub fn restore_page(&mut self, page_id: &str) -> StoreResult<Option<Vec<u8>>> {
        let Some(target) = self.find_page_map_target(page_id)? else {
            return Err(StoreError::DocNotFound(page_id.to_string()));
        };

        let is_trashed = matches!(
            self.root
                .session()?
                .get_map_value(&target, "trash")
                .map_err(|err| StoreError::YOcto(err.to_string()))?,
            Some(SessionReadValue::Any(Any::True))
        );
        if !is_trashed {
            return Ok(None);
        }

        let prev_rev = self.revision;
        let update = self.with_tx(|root| {
            root.map_set(&target, "trash".to_string(), SessionValue::Any(Any::False))
                .map_err(|err| StoreError::YOcto(err.to_string()))?;
            root.map_remove(&target, "trashDate")
                .map_err(|err| StoreError::YOcto(err.to_string()))?;
            Ok(())
        })?;
        self.sync_page_edit(prev_rev, page_id, |page| {
            page.trashed = false;
            page.trash_date_ms = None;
        });
        Ok(update)
    }

    /// Permanently remove `page_id` from `meta.pages` and `spaces`.
    pub fn delete_page(&mut self, page_id: &str) -> StoreResult<Option<Vec<u8>>> {
        let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
        let spaces_target = TypeTarget::Path(TypePath::root("spaces"));
        let mut indices = Vec::new();
        let root = self.ensure_session()?;
        if let Ok(items) = root.read_array(&pages_target) {
            for (idx, item) in items.into_iter().enumerate() {
                if let SessionReadValue::Map(map_id) = item {
                    let target = TypeTarget::Identity(map_id);
                    if matches!(
                        root.get_map_value(&target, "id")
                            .map_err(|err| StoreError::YOcto(err.to_string()))?,
                        Some(SessionReadValue::Any(Any::String(ref id))) if id == page_id
                    ) {
                        indices.push(idx as u64);
                    }
                }
            }
        }
        let has_space = matches!(root.get_map_value(&spaces_target, page_id), Ok(Some(_)));
        if indices.is_empty() && !has_space {
            return Err(StoreError::DocNotFound(page_id.to_string()));
        }
        self.with_tx(|root| {
            for idx in indices.into_iter().rev() {
                root.array_remove(&pages_target, idx, 1)
                    .map_err(|err| StoreError::YOcto(err.to_string()))?;
            }
            if has_space {
                root.map_remove(&spaces_target, page_id)
                    .map_err(|err| StoreError::YOcto(err.to_string()))?;
            }
            Ok(())
        })
    }

    /// Apply a remote update to the root document and report newly discovered subdoc GUIDs.
    pub fn apply_remote_update(&mut self, bytes: &[u8]) -> StoreResult<RemoteRootApply> {
        self.clear_page_caches();
        let before: BTreeSet<String> = self.subdoc_guids()?.into_values().collect();
        let root = self.ensure_session()?;
        let commits = root
            .apply_update_v1(bytes)
            .map_err(|err| StoreError::InvalidBinary(err.to_string()))?;
        rotate_doc_session_client_if_required(root)?;
        if !bytes.is_empty() && bytes != [0, 0] {
            self.revision = self.revision.wrapping_add(1);
        }

        let mut discovered = BTreeSet::new();
        for commit in &commits {
            for guid in &commit.subdocs_added {
                if !before.contains(guid) {
                    discovered.insert(guid.clone());
                }
            }
        }
        for guid in self.subdoc_guids()?.into_values() {
            if !before.contains(&guid) {
                discovered.insert(guid);
            }
        }

        Ok(RemoteRootApply {
            newly_discovered_subdocs: discovered.into_iter().collect(),
        })
    }

    /// Apply an untrusted remote root update under an explicit integration step budget,
    /// restoring the previous budget before returning.
    pub fn apply_remote_update_with_budget(
        &mut self,
        bytes: &[u8],
        max_steps: usize,
    ) -> StoreResult<RemoteRootApply> {
        let root = self.ensure_session()?;
        let prev = root.max_remote_integration_steps();
        root.set_max_remote_integration_steps(max_steps);
        let res = self.apply_remote_update(bytes);
        self.ensure_session()?
            .set_max_remote_integration_steps(prev);
        res
    }

    /// Drain commits retained from a partially committed remote root update that returned `Err`.
    pub fn drain_unclaimed_commits(&mut self) -> StoreResult<Vec<y_octo::SessionCommit<()>>> {
        let RootBacking::Session(root) = &mut self.root else {
            return Ok(Vec::new());
        };
        let commits = root.drain_unclaimed_commits();
        if !commits.is_empty() {
            self.clear_page_caches();
            rotate_doc_session_client_if_required(self.ensure_session()?)?;
            self.revision = self.revision.wrapping_add(1);
        }
        Ok(commits)
    }

    /// Return `page_id -> subdoc_guid` from `spaces` without mutating the document.
    pub fn subdoc_guids(&self) -> StoreResult<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        match &self.root {
            RootBacking::Session(root) => {
                let spaces = TypeTarget::Path(TypePath::root("spaces"));
                for (page_id, value) in root.read_map(&spaces).unwrap_or_default() {
                    if let SessionReadValue::Doc { guid, .. } = value {
                        out.insert(page_id, guid);
                    }
                }
            }
            RootBacking::Readonly(root) => {
                let spaces = root.doc().map("spaces");
                for (page_id, value) in spaces.into_iter().flat_map(|spaces| spaces.iter()) {
                    if let ReadValue::Doc { guid, .. } = value {
                        out.insert(page_id.to_owned(), guid.to_owned());
                    }
                }
            }
        }
        Ok(out)
    }

    /// Execute `f` inside a `y-octo` transaction frame, guaranteeing `commit_tx()` always runs
    /// even when `f` returns an error so subsequent `apply_update_v1` calls are never locked out.
    ///
    /// Callers must finish all read-only validation before entering `with_tx`.
    pub(super) fn with_tx<F>(&mut self, f: F) -> StoreResult<Option<Vec<u8>>>
    where
        F: FnOnce(&mut DocSession<()>) -> StoreResult<()>,
    {
        let root = self.ensure_session()?;
        root.begin_tx(SessionTxOrigin::Untracked)
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
        let body_result = f(root);
        let commit_result = root
            .commit_tx()
            .map_err(|err| StoreError::YOcto(err.to_string()));
        if let Ok(Some(_)) = commit_result {
            self.local_writeback = true;
            self.revision = self.revision.wrapping_add(1);
        }
        body_result?;
        let commit = commit_result?;
        Ok(commit.map(|c| c.update))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_meta_round_trips_without_replacing_existing_metadata() {
        let mut root = WorkspaceRootDoc::new("ws", 1);
        let update = root.initialize_named_meta("First").unwrap().unwrap();
        let mut reopened = WorkspaceRootDoc::from_update_v1("ws", 2, &update).unwrap();
        assert!(reopened.is_meta_initialized());
        assert_eq!(reopened.initialize_named_meta("Other").unwrap(), None);
        assert_eq!(reopened.name().as_deref(), Some("First"));
        assert!(!reopened.has_local_writeback().unwrap());
    }

    #[test]
    fn initialize_meta_persists_empty_shared_navigation_lists() {
        let mut seed = WorkspaceRootDoc::new("ws", 1);
        let initial = seed.initialize_meta().unwrap().unwrap();
        let mut reopened = WorkspaceRootDoc::from_update_v1("ws", 2, &initial).unwrap();
        assert!(reopened.is_meta_initialized());
        assert_eq!(reopened.navigation_tags().unwrap(), Some(vec![]));
        assert_eq!(reopened.navigation_collections().unwrap(), Some(vec![]));
        for path in [
            TypePath::root("meta")
                .key("properties")
                .key("tags")
                .key("options"),
            TypePath::root("setting").key("collections"),
        ] {
            assert_eq!(
                reopened
                    .root
                    .session()
                    .unwrap()
                    .read_array(&TypeTarget::Path(path))
                    .unwrap(),
                []
            );
        }
        assert!(reopened.initialize_meta().unwrap().is_none());
        assert!(!reopened.has_local_writeback().unwrap());
    }

    #[test]
    fn create_page_rejects_uninitialized_meta_and_reserved_ids_without_writeback() {
        let mut root = WorkspaceRootDoc::new("ws-uninit", 1);
        assert!(!root.is_meta_initialized());
        let sv_before = root.encode_state_vector_v1().unwrap();
        let err = root
            .create_page(PageIdSource::DerivedFromOp("op-1"), "Should Fail", 1_000)
            .unwrap_err();
        assert!(matches!(err, StoreError::RootMetaNotInitialized));
        assert!(matches!(
            root.create_page(PageIdSource::DerivedFromOp(""), "Empty Op", 1_000),
            Err(StoreError::InvalidProtocol(_))
        ));
        assert!(matches!(
            root.create_page(PageIdSource::Explicit("db$folders"), "Bad Explicit", 1_000),
            Err(StoreError::InvalidProtocol(_))
        ));
        assert!(matches!(
            root.create_page(
                PageIdSource::Explicit("ws-uninit"),
                "Root Space Collision",
                1_000
            ),
            Err(StoreError::InvalidProtocol(_))
        ));
        assert_eq!(root.encode_state_vector_v1().unwrap(), sv_before);
        assert!(!root.has_local_writeback().unwrap());

        assert!(root.initialize_meta().unwrap().is_some());
        assert!(root.is_meta_initialized());
        assert!(root.initialize_meta().unwrap().is_none());
        let sv_init = root.encode_state_vector_v1().unwrap();
        assert!(matches!(
            root.create_page(
                PageIdSource::Explicit("ws-uninit"),
                "Root Space Collision",
                1_000
            ),
            Err(StoreError::InvalidProtocol(_))
        ));
        assert_eq!(root.encode_state_vector_v1().unwrap(), sv_init);
    }

    #[test]
    fn create_rename_trash_restore_and_schema_purity_without_create_op_id() {
        let mut root = WorkspaceRootDoc::new("ws-1", 1);
        root.initialize_meta().unwrap();

        let expected_id = derive_page_id_for_op("ws-1", "op-1");
        assert_eq!(expected_id.len(), 10);
        assert!(
            expected_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        );

        let first = root
            .create_page(PageIdSource::DerivedFromOp("op-1"), "Alpha", 1_000)
            .unwrap();
        assert!(first.created_new);
        assert_eq!(first.page_id, expected_id);
        assert!(first.update.is_some());
        assert_eq!(
            root.subdoc_guids()
                .unwrap()
                .get(&expected_id)
                .map(String::as_str),
            Some(expected_id.as_str())
        );

        // Explicit caller-chosen ID (e.g. inline linked doc) preserves exact ID and is idempotent.
        let explicit = root
            .create_page(PageIdSource::Explicit("LinkedDoc01"), "Linked", 1_100)
            .unwrap();
        assert!(explicit.created_new);
        assert_eq!(explicit.page_id, "LinkedDoc01");
        let explicit_retry = root
            .create_page(PageIdSource::Explicit("LinkedDoc01"), "Linked", 1_200)
            .unwrap();
        assert!(!explicit_retry.created_new);
        assert_eq!(explicit_retry.page_id, "LinkedDoc01");
        assert!(explicit_retry.update.is_none());

        // Verify shared Yjs meta.pages entry contains ONLY 0.27.5 keys (never createOpId).
        let page_target = root.find_page_map_target(&expected_id).unwrap().unwrap();
        let raw_entries = root.root.session().unwrap().read_map(&page_target).unwrap();
        let keys: BTreeSet<String> = raw_entries.into_iter().map(|(k, _)| k).collect();
        assert!(!keys.contains("createOpId"));
        assert_eq!(
            keys,
            BTreeSet::from([
                "id".to_string(),
                "title".to_string(),
                "createDate".to_string(),
                "tags".to_string(),
            ])
        );

        // Reload from root Yjs bytes alone: deterministic derivation hits with zero writeback!
        let encoded = root.encode_update_v1().unwrap();
        let mut reloaded = WorkspaceRootDoc::from_update_v1("ws-1", 2, &encoded).unwrap();
        assert!(!reloaded.has_local_writeback().unwrap());
        let sv_before_retry = reloaded.encode_state_vector_v1().unwrap();

        let retry = reloaded
            .create_page(PageIdSource::DerivedFromOp("op-1"), "Alpha", 2_000)
            .unwrap();
        assert!(!retry.created_new);
        assert_eq!(retry.page_id, expected_id);
        assert!(retry.update.is_none());
        assert_eq!(reloaded.encode_state_vector_v1().unwrap(), sv_before_retry);
        assert!(!reloaded.has_local_writeback().unwrap());
        assert_eq!(reloaded.list_pages().unwrap().len(), 2);

        // Unchanged rename produces zero writeback; changed rename updates title.
        assert!(root.rename_page(&expected_id, "Alpha").unwrap().is_none());
        assert!(root.rename_page(&expected_id, "Beta").unwrap().is_some());
        assert_eq!(root.get_page(&expected_id).unwrap().unwrap().title, "Beta");

        // Trash and restore.
        assert!(root.trash_page(&expected_id, 2_000).unwrap().is_some());
        let trashed = root.get_page(&expected_id).unwrap().unwrap();
        assert!(trashed.trashed);
        assert_eq!(trashed.trash_date_ms, Some(2_000));

        assert!(root.restore_page(&expected_id).unwrap().is_some());
        let restored = root.get_page(&expected_id).unwrap().unwrap();
        assert!(!restored.trashed);
        assert_eq!(restored.trash_date_ms, None);

        // Remote subdoc discovery.
        let encoded_after = root.encode_update_v1().unwrap();
        let mut peer = WorkspaceRootDoc::from_update_v1("ws-1", 3, &encoded_after).unwrap();
        let new_page = root
            .create_page(PageIdSource::DerivedFromOp("op-2"), "Gamma", 3_000)
            .unwrap();
        let applied = peer
            .apply_remote_update(new_page.update.as_deref().unwrap())
            .unwrap();
        assert_eq!(applied.newly_discovered_subdocs, vec![new_page.page_id]);
    }

    #[test]
    fn set_page_tags_edits_the_tag_set_skips_unchanged_writes_and_survives_reload() {
        let mut root = WorkspaceRootDoc::new("ws-tags", 1);
        root.initialize_meta().unwrap();
        root.create_page(PageIdSource::Explicit("doc-a"), "A", 1_000)
            .unwrap();
        let tags = |list: &[&str]| list.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        for (next, stored, writes) in [
            (
                tags(&["rust", "architecture"]),
                tags(&["rust", "architecture"]),
                true,
            ),
            (
                tags(&["architecture", "rust"]),
                tags(&["rust", "architecture"]),
                false,
            ),
            (tags(&["design", "rust"]), tags(&["rust", "design"]), true),
            (tags(&["a", "a"]), tags(&["a"]), true),
            (tags(&[]), tags(&[]), true),
            (tags(&["rust"]), tags(&["rust"]), true),
        ] {
            let update = root.set_page_tags("doc-a", &next).unwrap();
            assert_eq!(update.is_some(), writes, "{next:?}");
            assert_eq!(root.get_page("doc-a").unwrap().unwrap().tags, stored);
        }
        let reloaded =
            WorkspaceRootDoc::from_update_v1("ws-tags", 2, &root.encode_update_v1().unwrap())
                .unwrap();
        assert_eq!(
            reloaded.get_page("doc-a").unwrap().unwrap().tags,
            tags(&["rust"])
        );
        assert!(matches!(
            root.set_page_tags("missing", &tags(&["rust"])),
            Err(StoreError::DocNotFound(_))
        ));
    }

    #[test]
    fn set_page_tags_on_two_replicas_merges_concurrent_tag_edits() {
        let tags = |list: &[&str]| list.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        let mut base = WorkspaceRootDoc::new("ws-merge", 1);
        base.initialize_meta().unwrap();
        base.create_page(PageIdSource::Explicit("doc-a"), "A", 1_000)
            .unwrap();
        base.set_page_tags("doc-a", &tags(&["shared", "old"]))
            .unwrap();
        let seed = base.encode_update_v1().unwrap();
        for (left, right, merged) in [
            (
                tags(&["shared", "old", "a"]),
                tags(&["shared", "old", "b"]),
                tags(&["a", "b", "old", "shared"]),
            ),
            (
                tags(&["shared", "a"]),
                tags(&["old", "b"]),
                tags(&["a", "b"]),
            ),
            (
                tags(&["shared", "old", "a"]),
                tags(&["shared"]),
                tags(&["a", "shared"]),
            ),
        ] {
            let mut replica_a = WorkspaceRootDoc::from_update_v1("ws-merge", 2, &seed).unwrap();
            let mut replica_b = WorkspaceRootDoc::from_update_v1("ws-merge", 3, &seed).unwrap();
            let update_a = replica_a.set_page_tags("doc-a", &left).unwrap().unwrap();
            let update_b = replica_b.set_page_tags("doc-a", &right).unwrap().unwrap();
            replica_a.apply_remote_update(&update_b).unwrap();
            replica_b.apply_remote_update(&update_a).unwrap();
            for replica in [&replica_a, &replica_b] {
                let mut stored = replica.get_page("doc-a").unwrap().unwrap().tags;
                stored.sort();
                assert_eq!(stored, merged, "{left:?} + {right:?}");
            }
        }
    }

    #[test]
    fn list_pages_reads_pages_and_tags_that_replicas_add_at_the_same_time_once() {
        let tags = |list: &[&str]| list.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        let mut base = WorkspaceRootDoc::new("ws-sets", 1);
        base.initialize_meta().unwrap();
        base.create_page(PageIdSource::Explicit("doc-a"), "A", 1_000)
            .unwrap();
        let seed = base.encode_update_v1().unwrap();
        let mut updates = Vec::new();
        for client_id in [2, 3] {
            let mut replica =
                WorkspaceRootDoc::from_update_v1("ws-sets", client_id, &seed).unwrap();
            replica
                .set_page_tags("doc-a", &tags(&["rust", "architecture"]))
                .unwrap();
            replica
                .create_page(PageIdSource::Explicit("doc-b"), "B", 2_000)
                .unwrap();
            replica.set_page_tags("doc-b", &tags(&["design"])).unwrap();
            updates.push(replica.encode_update_v1().unwrap());
        }
        let mut merged = WorkspaceRootDoc::from_update_v1("ws-sets", 9, &seed).unwrap();
        for update in &updates {
            merged.apply_remote_update(update).unwrap();
        }
        let pages = merged.list_pages().unwrap();
        let listed: Vec<_> = pages
            .iter()
            .map(|page| (page.id.as_str(), page.tags.clone()))
            .collect();
        assert_eq!(
            listed.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            ["doc-a", "doc-b"]
        );
        for (id, expected) in [
            ("doc-a", tags(&["rust", "architecture"])),
            ("doc-b", tags(&["design"])),
        ] {
            let (_, stored) = listed.iter().find(|(page, _)| *page == id).unwrap();
            assert_eq!(stored, &expected, "{id}");
            assert_eq!(merged.get_page(id).unwrap().unwrap().tags, expected, "{id}");
        }
        assert!(
            merged
                .set_page_tags("doc-a", &tags(&["rust"]))
                .unwrap()
                .is_some()
        );
        assert_eq!(
            merged.get_page("doc-a").unwrap().unwrap().tags,
            tags(&["rust"])
        );
    }

    #[test]
    fn failed_transaction_closes_tx_frame_so_remote_updates_still_apply() {
        let mut root = WorkspaceRootDoc::new("ws-tx", 1);
        root.initialize_meta().unwrap();

        let err = root
            .with_tx(|_| Err(StoreError::InvalidProtocol("injected fault".into())))
            .unwrap_err();
        assert!(matches!(err, StoreError::InvalidProtocol(_)));

        let mut peer =
            WorkspaceRootDoc::from_update_v1("ws-tx", 2, &root.encode_update_v1().unwrap())
                .unwrap();
        let created = peer
            .create_page(PageIdSource::DerivedFromOp("op-peer"), "Peer", 500)
            .unwrap();
        let applied = root
            .apply_remote_update(created.update.as_deref().unwrap())
            .unwrap();
        assert_eq!(applied.newly_discovered_subdocs, vec![created.page_id]);
    }

    #[test]
    fn get_page_matches_list_pages_for_empty_id_duplicates_sparse_fields_and_non_maps() {
        let mut root = WorkspaceRootDoc::new("ws-edge", 1);
        root.initialize_meta().unwrap();
        let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));

        root.with_tx(|doc| {
            doc.array_push(
                &pages_target,
                vec![
                    // Non-map array item must be skipped.
                    SessionValue::Any(Any::String("not-a-map".to_string())),
                    // Dirty empty-id map must be ignored by both list_pages and get_page("").
                    SessionValue::Map(vec![
                        (
                            "id".to_string(),
                            SessionValue::Any(Any::String(String::new())),
                        ),
                        (
                            "title".to_string(),
                            SessionValue::Any(Any::String("Dirty Empty".to_string())),
                        ),
                    ]),
                    // First entry of duplicate id wins.
                    SessionValue::Map(vec![
                        (
                            "id".to_string(),
                            SessionValue::Any(Any::String("dup-id".to_string())),
                        ),
                        (
                            "title".to_string(),
                            SessionValue::Any(Any::String("First Dup".to_string())),
                        ),
                        (
                            "createDate".to_string(),
                            SessionValue::Any(Any::BigInt64(42)),
                        ),
                        ("trash".to_string(), SessionValue::Any(Any::True)),
                        (
                            "trashDate".to_string(),
                            SessionValue::Any(Any::Float64(99.0.into())),
                        ),
                        (
                            "tags".to_string(),
                            SessionValue::Array(vec![
                                SessionValue::Any(Any::String("b".to_string())),
                                SessionValue::Any(Any::String("a".to_string())),
                                SessionValue::Any(Any::String("b".to_string())),
                            ]),
                        ),
                    ]),
                    // Second entry of duplicate id must be ignored.
                    SessionValue::Map(vec![
                        (
                            "id".to_string(),
                            SessionValue::Any(Any::String("dup-id".to_string())),
                        ),
                        (
                            "title".to_string(),
                            SessionValue::Any(Any::String("Second Dup".to_string())),
                        ),
                    ]),
                    // Sparse entry with missing optional fields.
                    SessionValue::Map(vec![(
                        "id".to_string(),
                        SessionValue::Any(Any::String("sparse-id".to_string())),
                    )]),
                ],
            )
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
            Ok(())
        })
        .unwrap();

        assert_eq!(root.get_page("").unwrap(), None);
        assert!(root.find_page_map_target("").unwrap().is_none());

        let listed = root.list_pages().unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, "dup-id");
        assert_eq!(listed[0].title, "First Dup");
        assert_eq!(listed[0].tags, vec!["b".to_string(), "a".to_string()]);
        assert_eq!(listed[1].id, "sparse-id");
        assert_eq!(listed[1].title, "");
        assert_eq!(listed[1].create_date_ms, 0);
        assert_eq!(listed[1].updated_date_ms, None);
        assert!(!listed[1].trashed);
        assert_eq!(listed[1].trash_date_ms, None);

        for entry in &listed {
            assert_eq!(root.get_page(&entry.id).unwrap().as_ref(), Some(entry));
        }
        assert_eq!(root.get_page("missing").unwrap(), None);
    }

    #[test]
    fn get_page_matches_list_pages_across_1000_pages() {
        let mut root = WorkspaceRootDoc::new("ws-1000", 1);
        root.initialize_meta().unwrap();
        let tags = vec!["rust".to_string(), "store".to_string()];
        for i in 0..1000 {
            let id = format!("doc-{i:04}");
            let title = format!("Page {i}");
            root.create_page(PageIdSource::Explicit(&id), &title, 10_000 + i as i64)
                .unwrap();
            if i % 5 == 0 {
                root.set_page_tags(&id, &tags).unwrap();
            }
            if i % 7 == 0 {
                root.trash_page(&id, 20_000 + i as i64).unwrap();
            }
        }

        let listed = root.list_pages().unwrap();
        assert_eq!(listed.len(), 1000);
        for (i, entry) in listed.iter().enumerate() {
            assert_eq!(entry.id, format!("doc-{i:04}"));
            assert_eq!(root.get_page(&entry.id).unwrap().as_ref(), Some(entry));
        }
        assert_eq!(root.get_page("doc-1000").unwrap(), None);
        assert_eq!(root.get_page("").unwrap(), None);
    }

    #[test]
    fn page_index_matches_unindexed_semantics_with_duplicate_ids_and_dirty_items() {
        let mut root = WorkspaceRootDoc::new("ws-dup-idx", 1);
        root.initialize_meta().unwrap();
        root.create_page(PageIdSource::Explicit("seed-1"), "Seed 1", 1_000)
            .unwrap();
        let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
        root.with_tx(|doc| {
            doc.array_push(
                &pages_target,
                vec![
                    SessionValue::Any(Any::String("not-a-map".to_string())),
                    SessionValue::Map(vec![(
                        "id".to_string(),
                        SessionValue::Any(Any::String(String::new())),
                    )]),
                    SessionValue::Map(vec![
                        (
                            "id".to_string(),
                            SessionValue::Any(Any::String("dup-id".to_string())),
                        ),
                        (
                            "title".to_string(),
                            SessionValue::Any(Any::String("First Dup".to_string())),
                        ),
                    ]),
                    SessionValue::Map(vec![
                        (
                            "id".to_string(),
                            SessionValue::Any(Any::String("dup-id".to_string())),
                        ),
                        (
                            "title".to_string(),
                            SessionValue::Any(Any::String("Second Dup".to_string())),
                        ),
                    ]),
                ],
            )
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
            Ok(())
        })
        .unwrap();

        // Warm PageIndex: array_len is 5 while first_target_by_id.len() is 2.
        assert_eq!(root.get_page("dup-id").unwrap().unwrap().title, "First Dup");
        let created = root
            .create_page(PageIdSource::Explicit("new-page"), "New Page", 5_000)
            .unwrap();
        assert!(created.created_new);
        assert_eq!(
            root.get_page("new-page").unwrap().unwrap().title,
            "New Page"
        );

        assert!(
            root.rename_page("dup-id", "Renamed First")
                .unwrap()
                .is_some()
        );
        assert!(
            root.rename_page("new-page", "Renamed New")
                .unwrap()
                .is_some()
        );

        let cold =
            WorkspaceRootDoc::from_update_v1("ws-dup-idx", 2, &root.encode_update_v1().unwrap())
                .unwrap();
        let listed = root.list_pages().unwrap();
        assert_eq!(listed, cold.list_pages().unwrap());
        for entry in &listed {
            assert_eq!(root.get_page(&entry.id).unwrap().as_ref(), Some(entry));
            assert_eq!(cold.get_page(&entry.id).unwrap().as_ref(), Some(entry));
        }
    }

    #[test]
    fn create_page_repairing_missing_space_advances_revision_without_shifting_array_len() {
        let mut root = WorkspaceRootDoc::new("ws-repair", 1);
        root.initialize_meta().unwrap();
        root.create_page(PageIdSource::Explicit("doc-1"), "Doc 1", 1_000)
            .unwrap();
        let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
        root.with_tx(|doc| {
            doc.array_push(
                &pages_target,
                vec![SessionValue::Map(vec![
                    (
                        "id".to_string(),
                        SessionValue::Any(Any::String("orphan-page".to_string())),
                    ),
                    (
                        "title".to_string(),
                        SessionValue::Any(Any::String("Orphan".to_string())),
                    ),
                ])],
            )
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
            Ok(())
        })
        .unwrap();

        assert_eq!(
            root.get_page("orphan-page").unwrap().unwrap().title,
            "Orphan"
        );
        let repaired = root
            .create_page(PageIdSource::Explicit("orphan-page"), "Ignored", 2_000)
            .unwrap();
        assert!(!repaired.created_new);
        assert!(repaired.update.is_some());
        assert!(root.subdoc_guids().unwrap().contains_key("orphan-page"));

        let next = root
            .create_page(PageIdSource::Explicit("doc-2"), "Doc 2", 3_000)
            .unwrap();
        assert!(next.created_new);
        assert_eq!(root.get_page("doc-2").unwrap().unwrap().title, "Doc 2");
        let cold =
            WorkspaceRootDoc::from_update_v1("ws-repair", 2, &root.encode_update_v1().unwrap())
                .unwrap();
        assert_eq!(root.list_pages().unwrap(), cold.list_pages().unwrap());
    }

    #[test]
    fn apply_remote_update_invalidates_page_index_on_remote_add_and_delete() {
        let mut root = WorkspaceRootDoc::new("ws-remote", 1);
        root.initialize_meta().unwrap();
        root.create_page(PageIdSource::Explicit("doc-a"), "A", 1_000)
            .unwrap();
        root.create_page(PageIdSource::Explicit("doc-b"), "B", 2_000)
            .unwrap();
        let mut peer =
            WorkspaceRootDoc::from_update_v1("ws-remote", 2, &root.encode_update_v1().unwrap())
                .unwrap();

        // Warm local PageIndex before applying remote changes.
        assert_eq!(root.get_page("doc-a").unwrap().unwrap().title, "A");

        let added = peer
            .create_page(PageIdSource::Explicit("doc-c"), "C", 3_000)
            .unwrap();
        let deleted = peer.delete_page("doc-a").unwrap().unwrap();
        root.apply_remote_update(added.update.as_deref().unwrap())
            .unwrap();
        root.apply_remote_update(&deleted).unwrap();

        assert_eq!(root.get_page("doc-a").unwrap(), None);
        assert_eq!(root.get_page("doc-b").unwrap().unwrap().title, "B");
        assert_eq!(root.get_page("doc-c").unwrap().unwrap().title, "C");
        assert_eq!(root.list_pages().unwrap().len(), 2);
    }

    #[test]
    fn steady_state_delete_rename_trash_restore_keep_page_index_consistent() {
        let mut root = WorkspaceRootDoc::new("ws-steady", 1);
        root.initialize_meta().unwrap();
        for i in 1..=5 {
            let id = format!("doc-{i}");
            root.create_page(PageIdSource::Explicit(&id), &format!("Title {i}"), i)
                .unwrap();
        }
        assert!(root.get_page("doc-1").unwrap().is_some());

        assert!(root.rename_page("doc-1", "Renamed 1").unwrap().is_some());
        assert_eq!(root.get_page("doc-1").unwrap().unwrap().title, "Renamed 1");

        assert!(root.trash_page("doc-2", 9_000).unwrap().is_some());
        assert!(root.get_page("doc-2").unwrap().unwrap().trashed);
        assert!(root.restore_page("doc-2").unwrap().is_some());
        assert!(!root.get_page("doc-2").unwrap().unwrap().trashed);

        assert!(root.delete_page("doc-3").unwrap().is_some());
        assert_eq!(root.get_page("doc-3").unwrap(), None);
        assert!(matches!(
            root.delete_page("doc-3"),
            Err(StoreError::DocNotFound(_))
        ));

        root.create_page(PageIdSource::Explicit("doc-6"), "Title 6", 6)
            .unwrap();
        let listed = root.list_pages().unwrap();
        assert_eq!(listed.len(), 5);
        for entry in &listed {
            assert_eq!(root.get_page(&entry.id).unwrap().as_ref(), Some(entry));
        }
    }
}
