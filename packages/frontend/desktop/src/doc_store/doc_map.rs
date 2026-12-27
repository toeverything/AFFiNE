//! Versioned map wrapper for [`LiveDocEntry`] that advances mutation counters on write.

use std::{
    borrow::Borrow,
    collections::{
        BTreeMap,
        btree_map::{IntoIter, Iter, IterMut, ValuesMut},
    },
    ops::Deref,
    sync::atomic::{AtomicU64, Ordering},
};

use super::LiveDocEntry;

static NEXT_DOC_MAP_ID: AtomicU64 = AtomicU64::new(1);

/// Ordered document map whose write methods advance a monotonic mutation cursor.
pub struct DocMap {
    inner: BTreeMap<String, LiveDocEntry>,
    projection_revisions: BTreeMap<String, ((u64, u64), u64)>,
    map_id: u64,
    seq: u64,
    unloads: u64,
}

impl DocMap {
    /// Create an empty map with a process-unique identity.
    pub fn new() -> Self {
        Self {
            inner: BTreeMap::new(),
            projection_revisions: BTreeMap::new(),
            map_id: NEXT_DOC_MAP_ID.fetch_add(1, Ordering::Relaxed),
            seq: 0,
            unloads: 0,
        }
    }

    /// The map identity, its write counter, and its body unload counter.
    pub(crate) fn cursor(&self) -> (u64, u64, u64) {
        (self.map_id, self.seq, self.unloads)
    }

    /// Release the page body of `id` and keep its metadata. No content changed, so only the
    /// unload counter advances: a reader drops the snapshots that it holds of this page.
    pub(crate) fn unload(&mut self, id: &str) {
        if let Some(entry) = self.inner.get_mut(id).filter(|entry| entry.is_loaded()) {
            entry.unload();
            self.projection_revisions.remove(id);
            self.unloads += 1;
        }
    }

    /// Key for projections that depend on the structure, headings, or references.
    pub(crate) fn projection_key(&self, id: &str, entry: &LiveDocEntry) -> (u64, u64) {
        let key = (entry.session_instance_id(), entry.revision);
        self.projection_revisions
            .get(id)
            .filter(|(current, _)| *current == key)
            .map_or(key, |(_, projected)| (key.0, *projected))
    }

    pub(super) fn preserve_projection(
        &mut self,
        id: &str,
        instance: u64,
        rev: u64,
        projected: u64,
    ) {
        let value = ((instance, rev), projected);
        if let Some(key) = self.projection_revisions.get_mut(id) {
            *key = value;
        } else {
            self.projection_revisions.insert(id.to_owned(), value);
        }
    }

    /// Return a mutable entry and advance `seq` before handing out the reference.
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut LiveDocEntry>
    where
        String: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        let entry = self.inner.get_mut(key)?;
        self.seq += 1;
        Some(entry)
    }

    /// Insert an entry and advance `seq`.
    pub fn insert(&mut self, id: String, entry: LiveDocEntry) -> Option<LiveDocEntry> {
        self.seq += 1;
        self.projection_revisions.remove(&id);
        self.inner.insert(id, entry)
    }

    /// Remove an entry by key, advancing `seq` when present.
    pub fn remove<Q>(&mut self, key: &Q) -> Option<LiveDocEntry>
    where
        String: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        let removed = self.inner.remove(key)?;
        self.projection_revisions.remove(key);
        self.seq += 1;
        Some(removed)
    }

    /// Remove all entries, advancing `seq` when non-empty.
    pub fn clear(&mut self) {
        if !self.inner.is_empty() {
            self.seq += 1;
            self.inner.clear();
            self.projection_revisions.clear();
        }
    }

    /// Iterate mutably over values after advancing `seq`.
    pub fn values_mut(&mut self) -> ValuesMut<'_, String, LiveDocEntry> {
        self.seq += 1;
        self.inner.values_mut()
    }

    /// Iterate mutably over key-value pairs after advancing `seq`.
    pub fn iter_mut(&mut self) -> IterMut<'_, String, LiveDocEntry> {
        self.seq += 1;
        self.inner.iter_mut()
    }
}

impl Default for DocMap {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for DocMap {
    type Target = BTreeMap<String, LiveDocEntry>;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<'a> IntoIterator for &'a DocMap {
    type Item = (&'a String, &'a LiveDocEntry);
    type IntoIter = Iter<'a, String, LiveDocEntry>;

    fn into_iter(self) -> Self::IntoIter {
        self.inner.iter()
    }
}

impl IntoIterator for DocMap {
    type Item = (String, LiveDocEntry);
    type IntoIter = IntoIter<String, LiveDocEntry>;

    fn into_iter(self) -> Self::IntoIter {
        self.inner.into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::DocMap;
    use crate::doc_store::{DesktopDocMeta, unhydrated_doc_entry};
    use affine_store::directory::DocMode;

    fn entry(id: &str) -> super::LiveDocEntry {
        let meta = DesktopDocMeta {
            id: id.to_owned(),
            title: id.to_owned(),
            summary: String::new(),
            default_mode: DocMode::Page,
            page_width: None,
            tags: Vec::new(),
            is_favorite: false,
            trashed: false,
            journal_date: None,
            updated_date_ms: None,
            updated_at_ms: 0,
            outgoing_refs: Vec::new(),
        };
        unhydrated_doc_entry(meta, 1).expect("unhydrated entry")
    }

    #[test]
    fn cursor_advances_only_on_actual_or_potential_mutations() {
        let mut map = DocMap::new();
        let other = DocMap::new();
        assert_ne!(map.cursor().0, other.cursor().0);

        let base_cursor = map.cursor();
        assert!(map.get_mut("missing").is_none());
        assert_eq!(map.cursor(), base_cursor);
        assert!(map.remove("missing").is_none());
        assert_eq!(map.cursor(), base_cursor);
        map.clear();
        assert_eq!(map.cursor(), base_cursor);

        assert!(map.insert("doc-a".into(), entry("doc-a")).is_none());
        let after_insert = map.cursor();
        assert!(after_insert.1 > base_cursor.1);

        assert!(map.get_mut("doc-a").is_some());
        assert!(map.cursor().1 > after_insert.1);

        let before_iter = map.cursor();
        let _ = map.values_mut().count();
        assert!(map.cursor().1 > before_iter.1);

        let before_iter_mut = map.cursor();
        let _ = map.iter_mut().count();
        assert!(map.cursor().1 > before_iter_mut.1);

        assert!(map.remove("doc-a").is_some());
        map.insert("doc-b".into(), entry("doc-b"));
        let before_clear = map.cursor();
        map.clear();
        assert!(map.cursor().1 > before_clear.1);
    }
}
