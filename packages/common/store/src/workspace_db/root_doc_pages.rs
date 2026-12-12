use std::collections::{HashMap, HashSet};
use std::sync::{Arc, MutexGuard, PoisonError};

use y_octo::{Any, SessionReadValue, TypeIdentity, TypePath, TypeTarget};

use super::{PageMetaEntry, WorkspaceRootDoc};
use crate::error::{StoreError, StoreResult};

/// First `meta.pages` entry of each page `id`, valid at `revision`.
#[derive(Clone, Debug)]
pub(super) struct PageIndex {
    revision: u64,
    array_len: u64,
    first_target_by_id: HashMap<String, TypeIdentity>,
}

/// Result of [`WorkspaceRootDoc::list_pages_shared`], valid at `revision`.
///
/// A local edit that writes only known page fields updates `entries` and moves `revision` to the
/// new revision. All other commits and remote updates leave `revision` behind, so the next read
/// scans `meta.pages` again.
#[derive(Debug)]
pub(super) struct CachedPages {
    revision: u64,
    entries: Arc<Vec<PageMetaEntry>>,
}

impl WorkspaceRootDoc {
    /// List all page metadata entries in `meta.pages` without mutating the document.
    ///
    /// Replicas that add the same page or the same tag at the same time merge to two entries of
    /// it. A page is a set of tags, and `meta.pages` is a set of pages by `id`: the first entry of
    /// each page and of each tag counts, the others are skipped, as [`Self::set_page_tags`] and
    /// the other edits of a page use the first entry of its `id`.
    pub fn list_pages(&self) -> StoreResult<Vec<PageMetaEntry>> {
        Ok(self.list_pages_shared()?.to_vec())
    }

    /// Return the same entries as [`Self::list_pages`] without a copy.
    ///
    /// The result stays valid after later edits. Reads at the same revision share one list.
    pub fn list_pages_shared(&self) -> StoreResult<Arc<Vec<PageMetaEntry>>> {
        if let Some(cached) = self
            .lock_pages_cache()
            .as_ref()
            .filter(|cached| cached.revision == self.revision)
        {
            return Ok(Arc::clone(&cached.entries));
        }
        let entries = Arc::new(self.scan_pages()?);
        *self.lock_pages_cache() = Some(CachedPages {
            revision: self.revision,
            entries: Arc::clone(&entries),
        });
        Ok(entries)
    }

    /// Visit the entries of [`Self::list_pages`] in order without a copy.
    pub fn for_each_page(&self, visit: impl FnMut(&PageMetaEntry)) -> StoreResult<()> {
        self.list_pages_shared()?.iter().for_each(visit);
        Ok(())
    }

    /// Read a single page metadata entry by `page_id`.
    pub fn get_page(&self, page_id: &str) -> StoreResult<Option<PageMetaEntry>> {
        if page_id.is_empty() {
            return Ok(None);
        }
        let Some(target) = self.find_page_map_target(page_id)? else {
            return Ok(None);
        };
        Ok(Some(self.read_page_map(&target)?))
    }

    fn lock_pages_cache(&self) -> MutexGuard<'_, Option<CachedPages>> {
        self.pages_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn scan_pages(&self) -> StoreResult<Vec<PageMetaEntry>> {
        let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
        let Ok(items) = self.root.read_array(&pages_target) else {
            return Ok(Vec::new());
        };

        let mut result = Vec::with_capacity(items.len());
        let mut listed = HashSet::with_capacity(items.len());
        for item in items {
            let SessionReadValue::Map(map_id) = item else {
                continue;
            };
            let entry = self.read_page_map(&TypeTarget::Identity(map_id))?;
            if !entry.id.is_empty() && listed.insert(entry.id.clone()) {
                result.push(entry);
            }
        }
        Ok(result)
    }

    fn read_page_map(&self, target: &TypeTarget) -> StoreResult<PageMetaEntry> {
        let entries = self
            .root
            .read_map(target)
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
        let mut page = PageMetaEntry {
            id: String::new(),
            title: String::new(),
            create_date_ms: 0,
            updated_date_ms: None,
            tags: Vec::new(),
            trashed: false,
            trash_date_ms: None,
        };
        for (key, value) in entries {
            match key.as_str() {
                "id" => {
                    if let SessionReadValue::Any(Any::String(s)) = value {
                        page.id = s;
                    }
                }
                "title" => {
                    if let SessionReadValue::Any(Any::String(s)) = value {
                        page.title = s;
                    }
                }
                "createDate" => {
                    if let Some(n) = any_to_i64(&value) {
                        page.create_date_ms = n;
                    }
                }
                "updatedDate" => page.updated_date_ms = any_to_i64(&value),
                "trash" => page.trashed = matches!(value, SessionReadValue::Any(Any::True)),
                "trashDate" => page.trash_date_ms = any_to_i64(&value),
                "tags" => page.tags = self.read_page_tags(value)?,
                _ => {}
            }
        }
        Ok(page)
    }

    pub(super) fn find_page_map_target(&self, page_id: &str) -> StoreResult<Option<TypeTarget>> {
        if page_id.is_empty() {
            return Ok(None);
        }
        let mut guard = self
            .page_index
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard
            .as_ref()
            .is_none_or(|idx| idx.revision != self.revision)
        {
            *guard = Some(self.build_page_index()?);
        }
        Ok(guard
            .as_ref()
            .and_then(|idx| idx.first_target_by_id.get(page_id))
            .cloned()
            .map(TypeTarget::Identity))
    }

    fn build_page_index(&self) -> StoreResult<PageIndex> {
        let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
        let items = self.root.read_array(&pages_target).unwrap_or_default();
        let array_len = items.len() as u64;
        let mut first_target_by_id = HashMap::with_capacity(items.len());
        for item in items {
            if let SessionReadValue::Map(map_id) = item
                && let Some(SessionReadValue::Any(Any::String(id))) = self
                    .root
                    .get_map_value(&TypeTarget::Identity(map_id.clone()), "id")
                    .map_err(|err| StoreError::YOcto(err.to_string()))?
                && !id.is_empty()
            {
                first_target_by_id.entry(id).or_insert(map_id);
            }
        }
        Ok(PageIndex {
            revision: self.revision,
            array_len,
            first_target_by_id,
        })
    }

    /// Drop both page caches before a change that can fail after it edits the document.
    pub(super) fn clear_page_caches(&mut self) {
        *self
            .page_index
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = None;
        *self
            .pages_cache
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Keep both page caches after a local commit since `prev_rev` that changed only fields of
    /// the first `meta.pages` entry of `page_id`, and apply `edit` to its cached entry.
    pub(super) fn sync_page_edit(
        &mut self,
        prev_rev: u64,
        page_id: &str,
        edit: impl FnOnce(&mut PageMetaEntry),
    ) {
        let revision = self.revision;
        if revision == prev_rev {
            return;
        }
        if let Some(idx) = self
            .page_index
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
            .filter(|idx| idx.revision == prev_rev)
        {
            idx.revision = revision;
        }
        let slot = self
            .pages_cache
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = slot
            .take()
            .filter(|cached| cached.revision == prev_rev)
            .and_then(|mut cached| {
                let page = Arc::make_mut(&mut cached.entries)
                    .iter_mut()
                    .find(|page| page.id == page_id)?;
                edit(page);
                cached.revision = revision;
                Some(cached)
            });
    }

    /// Keep both page caches after a local commit since `prev_rev` that appended only the new
    /// `meta.pages` entry `page`.
    pub(super) fn sync_appended_page(&mut self, prev_rev: u64, page: PageMetaEntry) {
        let revision = self.revision;
        if revision == prev_rev {
            return;
        }
        let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
        let slot = self
            .page_index
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = slot
            .take()
            .filter(|idx| idx.revision == prev_rev)
            .and_then(|mut idx| {
                let n = idx.array_len;
                let (Ok(Some(SessionReadValue::Map(m))), Ok(None)) = (
                    self.root.read_array_at(&pages_target, n),
                    self.root.read_array_at(&pages_target, n + 1),
                ) else {
                    return None;
                };
                let appended = matches!(
                    self.root.get_map_value(&TypeTarget::Identity(m.clone()), "id"),
                    Ok(Some(SessionReadValue::Any(Any::String(ref id)))) if id == &page.id
                );
                appended.then(|| {
                    idx.first_target_by_id.entry(page.id.clone()).or_insert(m);
                    idx.array_len = n + 1;
                    idx.revision = revision;
                    idx
                })
            });
        let slot = self
            .pages_cache
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = slot
            .take()
            .filter(|cached| cached.revision == prev_rev)
            .map(|mut cached| {
                Arc::make_mut(&mut cached.entries).push(page);
                cached.revision = revision;
                cached
            });
    }
}

pub(super) fn any_to_i64(value: &SessionReadValue) -> Option<i64> {
    match value {
        SessionReadValue::Any(Any::Integer(n)) => Some(i64::from(*n)),
        SessionReadValue::Any(Any::BigInt64(n)) => Some(*n),
        SessionReadValue::Any(Any::Float64(f)) => Some(f.0 as i64),
        SessionReadValue::Any(Any::Float32(f)) => Some(f.0 as i64),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use y_octo::SessionValue;

    use super::*;
    use crate::workspace_db::{NavigationEdit, PageIdSource};

    type Step = fn(&mut WorkspaceRootDoc, &[u8]);

    const BIG_MS: i64 = (1 << 53) + 1;

    fn tags(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    fn cache_is_current(root: &WorkspaceRootDoc) -> bool {
        root.lock_pages_cache()
            .as_ref()
            .is_some_and(|cached| cached.revision == root.revision)
    }

    fn push_page_without_space(root: &mut WorkspaceRootDoc, _: &[u8]) {
        let pages = TypeTarget::Path(TypePath::root("meta").key("pages"));
        let id = SessionValue::Any(Any::String("doc-c".into()));
        root.with_tx(|doc| {
            doc.array_push(&pages, vec![SessionValue::Map(vec![("id".into(), id)])])
                .map(drop)
                .map_err(|err| StoreError::YOcto(err.to_string()))
        })
        .unwrap();
    }

    #[test]
    fn pages_cache_matches_a_cold_scan_after_each_edit() {
        let mut peer = WorkspaceRootDoc::new("ws-cache", 2);
        peer.initialize_meta().unwrap();
        let seed = peer.encode_update_v1().unwrap();
        let sv = peer.encode_state_vector_v1().unwrap();
        for (id, ms) in [("doc-a", 7), ("doc-peer", 8)] {
            peer.create_page(PageIdSource::Explicit(id), "Peer", ms)
                .unwrap();
        }
        let remote = peer.encode_diff_v1(&sv).unwrap();

        // Each step, and `true` when the step keeps the cache current without a scan.
        let steps: [(&str, Step, bool); 17] = [
            (
                "create",
                |r, _| {
                    r.create_page(PageIdSource::Explicit("doc-a"), "A", BIG_MS)
                        .unwrap();
                },
                true,
            ),
            (
                "create again",
                |r, _| {
                    r.create_page(PageIdSource::Explicit("doc-a"), "B", 1)
                        .unwrap();
                },
                true,
            ),
            (
                "create other",
                |r, _| {
                    r.create_page(PageIdSource::Explicit("doc-b"), "B", 2)
                        .unwrap();
                },
                true,
            ),
            ("page without space", push_page_without_space, false),
            (
                "add missing space",
                |r, _| {
                    r.create_page(PageIdSource::Explicit("doc-c"), "C", 3)
                        .unwrap();
                },
                true,
            ),
            (
                "rename",
                |r, _| drop(r.rename_page("doc-a", "A2").unwrap()),
                true,
            ),
            (
                "rename same",
                |r, _| drop(r.rename_page("doc-a", "A2").unwrap()),
                true,
            ),
            (
                "trash",
                |r, _| drop(r.trash_page("doc-b", BIG_MS).unwrap()),
                true,
            ),
            (
                "restore",
                |r, _| drop(r.restore_page("doc-b").unwrap()),
                true,
            ),
            (
                "tags",
                |r, _| {
                    r.set_page_tags("doc-a", &tags(&["t2", "t1", "t2"]))
                        .unwrap();
                },
                true,
            ),
            (
                "tags reorder",
                |r, _| {
                    r.set_page_tags("doc-a", &tags(&["t3", "t1"])).unwrap();
                },
                true,
            ),
            (
                "tags other",
                |r, _| drop(r.set_page_tags("doc-b", &tags(&["t1"])).unwrap()),
                true,
            ),
            (
                "define tag",
                |r, _| drop(r.define_tag("t2", "T2", "red", 0).unwrap()),
                false,
            ),
            (
                "delete tag",
                |r, _| {
                    r.edit_workspace_navigation(&NavigationEdit::DeleteTag("t1".into()), 0)
                        .unwrap();
                },
                false,
            ),
            (
                "remote",
                |r, update| drop(r.apply_remote_update(update).unwrap()),
                false,
            ),
            (
                "share",
                |r, _| {
                    r.apply_share_destinations("doc-b", &tags(&["t2"]), None, false)
                        .unwrap();
                },
                false,
            ),
            (
                "delete",
                |r, _| drop(r.delete_page("doc-a").unwrap()),
                false,
            ),
        ];

        let mut root = WorkspaceRootDoc::from_update_v1("ws-cache", 1, &seed).unwrap();
        root.define_tag("t1", "T1", "red", 0).unwrap();
        for (name, step, kept) in steps {
            let warm = root.list_pages_shared().unwrap();
            let before = root.revision;
            step(&mut root, &remote);
            assert_eq!(cache_is_current(&root), kept, "{name}");
            assert!(kept || root.revision != before, "{name}");
            let cold_doc =
                WorkspaceRootDoc::from_update_v1("ws-cache", 3, &root.encode_update_v1().unwrap())
                    .unwrap();
            let cold = cold_doc.list_pages().unwrap();
            let listed = root.list_pages_shared().unwrap();
            assert_eq!(*listed, cold, "{name}");
            assert!(
                Arc::ptr_eq(&listed, &root.list_pages_shared().unwrap()),
                "{name}"
            );
            assert_eq!(
                Arc::ptr_eq(&warm, &listed),
                root.revision == before,
                "{name}"
            );
            let mut visited = Vec::new();
            root.for_each_page(|page| visited.push(page.clone()))
                .unwrap();
            assert_eq!(visited, cold, "{name}");
        }
        let pages = root.list_pages().unwrap();
        let mut ids: Vec<_> = pages.iter().map(|page| page.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["doc-b", "doc-c", "doc-peer"]);
        assert_eq!(root.get_page("doc-b").unwrap().unwrap().tags, ["t2"]);
    }

    #[test]
    fn page_cache_keeps_float64_dates_and_caches_no_list_before_meta() {
        let mut root = WorkspaceRootDoc::new("ws-empty", 1);
        assert_eq!(root.list_pages().unwrap(), Vec::new());
        root.initialize_meta().unwrap();
        assert!(!cache_is_current(&root));
        assert_eq!(root.list_pages().unwrap(), Vec::new());
        root.create_page(PageIdSource::Explicit("doc"), "Doc", BIG_MS)
            .unwrap();
        root.trash_page("doc", BIG_MS + 2).unwrap();
        assert!(cache_is_current(&root));
        let page = root.get_page("doc").unwrap().unwrap();
        assert_eq!(
            (page.create_date_ms, page.trash_date_ms),
            (1 << 53, Some((1 << 53) + 4))
        );
        assert_eq!(root.list_pages().unwrap(), [page]);
    }
}
