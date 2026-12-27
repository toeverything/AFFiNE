use std::{
    collections::{HashMap, hash_map::RandomState},
    hash::BuildHasher,
    sync::{Arc, OnceLock, Weak},
};

use blocksuite_editor::block_flow::{AudioPlaybackKey, AudioProbeResult, AudioResourceKey};

use super::{EngineInner, MAX_AUDIO_PROBES};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct AudioContentDigest {
    mime_type: String,
    byte_len: usize,
    hash_a: u64,
    hash_b: u64,
}

impl AudioContentDigest {
    pub(super) fn compute(mime_type: &str, bytes: &[u8]) -> Self {
        static HASHERS: OnceLock<[RandomState; 2]> = OnceLock::new();
        let [first, second] = HASHERS.get_or_init(|| [RandomState::new(), RandomState::new()]);
        Self {
            mime_type: mime_type.to_owned(),
            byte_len: bytes.len(),
            hash_a: first.hash_one(bytes),
            hash_b: second.hash_one(bytes),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct ProbeHintKey {
    source_id: String,
    content_hash: u64,
    mime_type: String,
}

impl ProbeHintKey {
    fn new(key: &AudioResourceKey, mime_type: &str) -> Self {
        Self {
            source_id: key.source_id.clone(),
            content_hash: key.content_hash,
            mime_type: mime_type.to_owned(),
        }
    }
}

pub(super) struct SharedProbeEntry {
    access_seq: u64,
    weak_bytes: Weak<Vec<u8>>,
    hint: ProbeHintKey,
    pub(super) result: AudioProbeResult,
}

struct ScopeSettledEntry {
    mime_type: String,
    digest: Option<AudioContentDigest>,
    result: AudioProbeResult,
}

struct ScopeSlot {
    key: Arc<AudioResourceKey>,
    entry: ScopeSettledEntry,
    older: Option<usize>,
    newer: Option<usize>,
}

/// Slot links let hits and inserts update the order without scanning the cache.
#[derive(Default)]
pub(super) struct ScopeProbeCache {
    by_key: HashMap<Arc<AudioResourceKey>, usize>,
    slots: Vec<Option<ScopeSlot>>,
    free: Vec<usize>,
    oldest: Option<usize>,
    newest: Option<usize>,
}

impl ScopeProbeCache {
    fn slot(&mut self, index: usize) -> &mut ScopeSlot {
        self.slots[index].as_mut().expect("live scope probe slot")
    }

    fn unlink(&mut self, index: usize) {
        let slot = self.slot(index);
        let (older, newer) = (slot.older.take(), slot.newer.take());
        if let Some(older) = older {
            self.slot(older).newer = newer;
        } else {
            self.oldest = newer;
        }
        if let Some(newer) = newer {
            self.slot(newer).older = older;
        } else {
            self.newest = older;
        }
    }

    fn make_newest(&mut self, index: usize) {
        if let Some(previous) = self.newest.replace(index) {
            self.slot(previous).newer = Some(index);
            self.slot(index).older = Some(previous);
        } else {
            self.oldest = Some(index);
        }
    }

    fn hit(
        &mut self,
        key: &AudioResourceKey,
        mime_type: Option<&str>,
    ) -> Option<&ScopeSettledEntry> {
        let index = *self.by_key.get(key)?;
        if mime_type.is_some_and(|mime| mime != self.slot(index).entry.mime_type) {
            return None;
        }
        self.unlink(index);
        self.make_newest(index);
        Some(&self.slot(index).entry)
    }

    fn insert(&mut self, key: &AudioResourceKey, entry: ScopeSettledEntry) {
        let index = if let Some(&index) = self.by_key.get(key) {
            self.unlink(index);
            self.slot(index).entry = entry;
            index
        } else {
            if self.by_key.len() == MAX_AUDIO_PROBES {
                let oldest = self.oldest.expect("full scope probe cache");
                self.remove_slot(oldest);
            }
            let key = Arc::new(key.clone());
            let slot = Some(ScopeSlot {
                key: Arc::clone(&key),
                entry,
                older: None,
                newer: None,
            });
            let index = if let Some(index) = self.free.pop() {
                self.slots[index] = slot;
                index
            } else {
                self.slots.push(slot);
                self.slots.len() - 1
            };
            self.by_key.insert(key, index);
            index
        };
        self.make_newest(index);
    }

    fn remove_slot(&mut self, index: usize) -> ScopeSettledEntry {
        self.unlink(index);
        let slot = self.slots[index].take().expect("live scope probe slot");
        self.by_key.remove(slot.key.as_ref());
        self.free.push(index);
        slot.entry
    }

    fn remove(&mut self, key: &AudioResourceKey) -> Option<ScopeSettledEntry> {
        let index = *self.by_key.get(key)?;
        Some(self.remove_slot(index))
    }

    pub(super) fn release_scope(&mut self, scope_id: u64) {
        let indices: Vec<_> = self
            .by_key
            .iter()
            .filter_map(|(key, &index)| (key.scope_id == scope_id).then_some(index))
            .collect();
        for index in indices {
            self.remove_slot(index);
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.by_key.len()
    }
}

impl EngineInner {
    fn touch_shared(&mut self, digest: &AudioContentDigest) {
        if let Some(entry) = self.settled_by_digest.get_mut(digest) {
            self.probe_access_seq = self.probe_access_seq.saturating_add(1);
            entry.access_seq = self.probe_access_seq;
        }
    }

    fn remove_shared(&mut self, digest: &AudioContentDigest) {
        if let Some(entry) = self.settled_by_digest.remove(digest)
            && self.digest_hints.get(&entry.hint) == Some(digest)
        {
            self.digest_hints.remove(&entry.hint);
        }
    }

    pub(super) fn invalidate_settled(&mut self, key: &AudioResourceKey) {
        if let Some(digest) = self
            .scope_settled
            .remove(key)
            .and_then(|entry| entry.digest)
        {
            self.remove_shared(&digest);
        }
        let matching_digests: Vec<_> = self
            .digest_hints
            .iter()
            .filter(|(hint, _)| {
                hint.source_id == key.source_id && hint.content_hash == key.content_hash
            })
            .map(|(_, digest)| digest.clone())
            .collect();
        for digest in matching_digests {
            self.remove_shared(&digest);
        }
    }

    pub(super) fn cached_probe(
        &mut self,
        key: &AudioResourceKey,
        mime_type: &str,
        bytes: &Arc<Vec<u8>>,
    ) -> Option<AudioProbeResult> {
        if let Some(entry) = self.scope_settled.hit(key, Some(mime_type)) {
            let digest = entry.digest.clone();
            let result = entry.result.clone();
            if let Some(digest) = digest {
                self.touch_shared(&digest);
            }
            return Some(result);
        }
        let digest = self
            .digest_hints
            .get(&ProbeHintKey::new(key, mime_type))?
            .clone();
        let entry = self.settled_by_digest.get(&digest)?;
        // Reuse the result only for the same live audio buffer.
        if !entry
            .weak_bytes
            .upgrade()
            .is_some_and(|live| Arc::ptr_eq(&live, bytes))
        {
            return None;
        }
        let result = entry.result.clone();
        self.touch_shared(&digest);
        self.remember_scope_probe(key, mime_type, Some(digest), result.clone());
        Some(result)
    }

    pub(super) fn known_duration(&mut self, key: &AudioPlaybackKey) -> f64 {
        let resource = AudioResourceKey {
            scope_id: key.scope_id,
            source_id: key.source_id.clone(),
            content_hash: key.content_hash,
        };
        let Some(entry) = self.scope_settled.hit(&resource, None) else {
            return 0.0;
        };
        let duration = match &entry.result {
            AudioProbeResult::Ready(meta) => meta.duration_secs,
            _ => 0.0,
        };
        if let Some(digest) = entry.digest.clone() {
            self.touch_shared(&digest);
        }
        duration
    }

    pub(super) fn remember_scope_probe(
        &mut self,
        key: &AudioResourceKey,
        mime_type: &str,
        digest: Option<AudioContentDigest>,
        result: AudioProbeResult,
    ) {
        self.scope_settled.insert(
            key,
            ScopeSettledEntry {
                mime_type: mime_type.to_owned(),
                digest,
                result,
            },
        );
    }

    pub(super) fn remember_shared_probe(
        &mut self,
        key: &AudioResourceKey,
        digest: AudioContentDigest,
        bytes: &Arc<Vec<u8>>,
        result: AudioProbeResult,
    ) {
        debug_assert!(matches!(result, AudioProbeResult::Ready(_)));
        self.remove_shared(&digest);
        self.probe_access_seq = self.probe_access_seq.saturating_add(1);
        let hint = ProbeHintKey::new(key, &digest.mime_type);
        self.digest_hints.insert(hint.clone(), digest.clone());
        self.settled_by_digest.insert(
            digest.clone(),
            SharedProbeEntry {
                access_seq: self.probe_access_seq,
                weak_bytes: Arc::downgrade(bytes),
                hint,
                result,
            },
        );
        if self.settled_by_digest.len() > MAX_AUDIO_PROBES
            && let Some(oldest) = self
                .settled_by_digest
                .iter()
                .filter(|(key, _)| *key != &digest)
                .min_by_key(|(_, entry)| entry.access_seq)
                .map(|(key, _)| key.clone())
        {
            self.remove_shared(&oldest);
        }
    }
}
