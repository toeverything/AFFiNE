use std::{
    collections::{BTreeMap, HashMap, hash_map},
    ops::{
        Bound::{Excluded, Unbounded},
        Deref,
    },
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

static NEXT_BLOB_WRITE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Blob bytes and the latest local write for each source.
#[derive(Clone, Debug, Default)]
pub struct BlobMap {
    entries: HashMap<String, Arc<Vec<u8>>>,
    writes: BTreeMap<u64, String>,
    key_seq: HashMap<String, u64>,
    last_seq: u64,
}

impl BlobMap {
    pub fn insert(&mut self, key: String, bytes: Arc<Vec<u8>>) -> Option<Arc<Vec<u8>>> {
        let seq = NEXT_BLOB_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        if let Some(previous) = self.key_seq.insert(key.clone(), seq) {
            self.writes.remove(&previous);
        }
        self.writes.insert(seq, key.clone());
        self.last_seq = seq;
        self.entries.insert(key, bytes)
    }

    pub fn extend(&mut self, entries: impl IntoIterator<Item = (String, Arc<Vec<u8>>)>) {
        for (key, bytes) in entries {
            self.insert(key, bytes);
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<Arc<Vec<u8>>> {
        if let Some(seq) = self.key_seq.remove(key) {
            self.writes.remove(&seq);
        }
        self.entries.remove(key)
    }

    /// Load the workspace cache into a new editor.
    pub fn replace_synced(&mut self, entries: HashMap<String, Arc<Vec<u8>>>) {
        *self = Self {
            entries,
            ..Self::default()
        };
    }

    /// Apply workspace updates without recording local writes.
    pub fn extend_synced(&mut self, entries: impl IntoIterator<Item = (String, Arc<Vec<u8>>)>) {
        for (key, bytes) in entries {
            if let Some(seq) = self.key_seq.remove(&key) {
                self.writes.remove(&seq);
            }
            self.entries.insert(key, bytes);
        }
    }

    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    pub fn changes_since(
        &self,
        after_seq: u64,
    ) -> impl Iterator<Item = (u64, &str, &Arc<Vec<u8>>)> {
        self.writes
            .range((Excluded(after_seq), Unbounded))
            .map(|(&seq, key)| (seq, key.as_str(), &self.entries[key]))
    }
}

impl Deref for BlobMap {
    type Target = HashMap<String, Arc<Vec<u8>>>;

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl<'a> IntoIterator for &'a BlobMap {
    type Item = (&'a String, &'a Arc<Vec<u8>>);
    type IntoIter = hash_map::Iter<'a, String, Arc<Vec<u8>>>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

impl IntoIterator for BlobMap {
    type Item = (String, Arc<Vec<u8>>);
    type IntoIter = hash_map::IntoIter<String, Arc<Vec<u8>>>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_writes_get_new_sequences_and_synced_values_clear_stale_writes() {
        let bytes = Arc::new(vec![1]);
        let key = "source".to_owned();
        let mut first = BlobMap::default();
        let mut peer = BlobMap::default();
        first.insert(key.clone(), bytes.clone());
        let initial_seq = first.last_seq();
        peer.insert(key.clone(), Arc::new(vec![2]));
        first.insert(key.clone(), bytes.clone());

        assert!(initial_seq < peer.last_seq());
        assert!(peer.last_seq() < first.last_seq());
        assert_eq!(
            first.changes_since(0).collect::<Vec<_>>(),
            [(first.last_seq(), key.as_str(), &bytes)]
        );

        let peer_seq = peer.last_seq();
        peer.extend_synced(first);
        assert_eq!(peer.last_seq(), peer_seq);
        assert_eq!(peer.changes_since(0).count(), 0);
        assert!(Arc::ptr_eq(&peer[&key], &bytes));
    }
}
