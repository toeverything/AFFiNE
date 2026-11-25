use std::collections::HashMap;
#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
use std::collections::hash_map::RandomState;
#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
use std::hash::BuildHasher;
use std::hash::Hash;
use std::sync::Arc;
#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
use std::sync::OnceLock;

use crate::svg_raster::RgbaImageBuffer;

/// Fixed-size stack key for [`crate::PreviewEngine`]'s pixel cache.
///
/// Computed with a 4-way `u64` XXH64-round 256-bit fingerprint seeded with
/// per-process entropy and domain-separated length-prefixed framing so cache
/// lookups, insertions, and LRU evictions require zero heap allocations and
/// never retain large diagram or document source strings in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PreviewCacheKey([u8; 32]);

impl PreviewCacheKey {
    /// Returns the raw 32-byte digest backing this key.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    #[cfg(any(
        all(feature = "mermaid", feature = "svg-text"),
        all(feature = "typst", feature = "svg-text"),
        feature = "math"
    ))]
    pub(crate) const fn from_digest(digest: [u8; 32]) -> Self {
        Self(digest)
    }
}

#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
const XXH_PRIME64_1: u64 = 0x9E37_79B1_85EB_CA87;
#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
const XXH_PRIME64_2: u64 = 0xC2B2_AE3D_27D4_EB4F;
#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
const XXH_PRIME64_3: u64 = 0x1656_67B1_9E37_79F9;
#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
const XXH_PRIME64_4: u64 = 0x85EB_CA77_C2B2_AE63;
#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
const XXH_PRIME64_5: u64 = 0x27D4_EB2F_1656_67C5;

#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
#[inline(always)]
fn xxh64_round(acc: u64, lane: u64) -> u64 {
    acc.wrapping_add(lane.wrapping_mul(XXH_PRIME64_2))
        .rotate_left(31)
        .wrapping_mul(XXH_PRIME64_1)
}

#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
#[inline(always)]
fn fmix64(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    x ^= x >> 33;
    x = x.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    x ^ (x >> 33)
}

#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
fn process_key_seed() -> [u64; 4] {
    static SEED: OnceLock<[u64; 4]> = OnceLock::new();
    *SEED.get_or_init(|| {
        [
            RandomState::new().hash_one(XXH_PRIME64_1) ^ XXH_PRIME64_1,
            RandomState::new().hash_one(XXH_PRIME64_2) ^ XXH_PRIME64_2,
            RandomState::new().hash_one(XXH_PRIME64_3) ^ XXH_PRIME64_3,
            RandomState::new().hash_one(XXH_PRIME64_4) ^ XXH_PRIME64_4,
        ]
    })
}

#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
pub(crate) struct FastKeyHasher {
    lanes: [u64; 4],
    total_len: u64,
}

#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
impl FastKeyHasher {
    pub(crate) fn new(domain_tag: &[u8]) -> Self {
        let mut hasher = Self {
            lanes: process_key_seed(),
            total_len: 0,
        };
        hasher.update_bytes(domain_tag);
        hasher
    }

    #[cfg(any(
        all(feature = "mermaid", feature = "svg-text"),
        all(feature = "typst", feature = "svg-text"),
        feature = "math"
    ))]
    #[inline]
    pub(crate) fn update_u64(&mut self, value: u64) {
        let idx = ((self.total_len >> 3) as usize) & 3;
        self.total_len = self.total_len.wrapping_add(8);
        self.lanes[idx] = xxh64_round(self.lanes[idx], value);
    }

    #[inline]
    pub(crate) fn update_bytes(&mut self, bytes: &[u8]) {
        let len = bytes.len() as u64;
        self.total_len = self.total_len.wrapping_add(len).wrapping_add(8);
        let [mut v0, mut v1, mut v2, mut v3] = self.lanes;
        v0 = xxh64_round(v0, len ^ XXH_PRIME64_5);
        v1 = xxh64_round(v1, self.total_len);

        let (blocks, tail) = bytes.as_chunks::<32>();
        for block in blocks {
            let (words, _) = block.as_chunks::<8>();
            if let [w0, w1, w2, w3] = words {
                v0 = xxh64_round(v0, u64::from_le_bytes(*w0));
                v1 = xxh64_round(v1, u64::from_le_bytes(*w1));
                v2 = xxh64_round(v2, u64::from_le_bytes(*w2));
                v3 = xxh64_round(v3, u64::from_le_bytes(*w3));
            }
        }
        let (tail_words, rem) = tail.as_chunks::<8>();
        for (i, word) in tail_words.iter().enumerate() {
            let lane = u64::from_le_bytes(*word);
            match i {
                0 => v0 = xxh64_round(v0, lane),
                1 => v1 = xxh64_round(v1, lane),
                2 => v2 = xxh64_round(v2, lane),
                _ => v3 = xxh64_round(v3, lane),
            }
        }
        if !rem.is_empty() {
            let mut last = [0u8; 8];
            last[..rem.len()].copy_from_slice(rem);
            let rem_word = u64::from_le_bytes(last);
            v3 = xxh64_round(v3, rem_word ^ ((rem.len() as u64) << 56) ^ XXH_PRIME64_5);
        }
        self.lanes = [v0, v1, v2, v3];
    }

    pub(crate) fn finish(self) -> [u8; 32] {
        let [mut v0, mut v1, mut v2, mut v3] = self.lanes;
        let len = self.total_len;
        v0 = fmix64(v0 ^ v1.rotate_left(17) ^ v2.rotate_left(31) ^ len);
        v1 = fmix64(v1 ^ v2.rotate_left(19) ^ v3.rotate_left(37) ^ v0);
        v2 = fmix64(v2 ^ v3.rotate_left(23) ^ v0.rotate_left(41) ^ v1);
        v3 = fmix64(v3 ^ v0.rotate_left(29) ^ v1.rotate_left(43) ^ v2);

        let o0 = fmix64(v0 ^ v3.rotate_left(13) ^ v2.rotate_left(37));
        let o1 = fmix64(v1 ^ o0.rotate_left(21) ^ v3.rotate_left(47));
        let o2 = fmix64(v2 ^ o1.rotate_left(27) ^ o0.rotate_left(53));
        let o3 = fmix64(v3 ^ o2.rotate_left(33) ^ o1.rotate_left(11));

        let mut out = [0u8; 32];
        out[0..8].copy_from_slice(&o0.to_le_bytes());
        out[8..16].copy_from_slice(&o1.to_le_bytes());
        out[16..24].copy_from_slice(&o2.to_le_bytes());
        out[24..32].copy_from_slice(&o3.to_le_bytes());
        out
    }
}

/// Dual-threshold cache limits for rasterized preview images.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheLimits {
    /// Maximum number of unpinned-evictable entries retained in cache.
    pub max_entries: usize,
    /// Maximum total RGBA pixel bytes (`width * height * 4`) retained in cache.
    pub max_bytes: usize,
}

impl CacheLimits {
    /// Default mobile preview cache budget calibrated from 2x Mermaid and formula measurements.
    ///
    /// Allows up to 64 preview tiles or 32 MiB of RGBA8 pixels before evicting
    /// off-screen (`pin_count == 0`) entries.
    pub const MOBILE_DEFAULT: Self = Self {
        max_entries: 64,
        max_bytes: 32 * 1024 * 1024,
    };
}

impl Default for CacheLimits {
    fn default() -> Self {
        Self::MOBILE_DEFAULT
    }
}

/// Summary of entries evicted during a cache insertion or pin release.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EvictionReport {
    /// Number of entries removed from the cache.
    pub evicted_entries: usize,
    /// Total pixel bytes freed by the eviction pass.
    pub evicted_bytes: usize,
}

struct Slot<K> {
    key: K,
    image: Arc<RgbaImageBuffer>,
    bytes: usize,
    pin_count: usize,
    last_touch: u64,
    heap_pos: Option<usize>,
}

/// Dual-limit (entry count + pixel bytes) LRU cache with on-screen pin protection.
///
/// Entries with `pin_count > 0` are never evicted, preventing visible preview
/// flicker during scrolling when many diagrams share a viewport. When limits
/// are exceeded, the cache evicts the least-recently-used entry with
/// `pin_count == 0`.
pub struct PinnedPixelCache<K> {
    limits: CacheLimits,
    slots: Vec<Option<Slot<K>>>,
    free: Vec<usize>,
    index: HashMap<K, usize>,
    // The root is the unpinned slot with the oldest access.
    unpinned_heap: Vec<usize>,
    total_bytes: usize,
    pinned_entries: usize,
    pinned_bytes: usize,
    clock: u64,
}

impl<K: Eq + Hash + Clone> PinnedPixelCache<K> {
    /// Creates an empty cache with the given entry and byte limits.
    pub fn new(limits: CacheLimits) -> Self {
        Self {
            limits,
            slots: Vec::new(),
            free: Vec::new(),
            index: HashMap::new(),
            unpinned_heap: Vec::new(),
            total_bytes: 0,
            pinned_entries: 0,
            pinned_bytes: 0,
            clock: 0,
        }
    }

    /// Returns the configured cache limits.
    pub fn limits(&self) -> CacheLimits {
        self.limits
    }

    /// Returns the number of cached entries (pinned and unpinned).
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// Returns true when the cache contains no entries.
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// Returns true when `key` is stored in the cache without updating LRU order.
    pub fn contains_key(&self, key: &K) -> bool {
        self.index.contains_key(key)
    }

    /// Returns the total pixel bytes stored across all entries.
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Returns the number of currently pinned entries.
    pub fn pinned_count(&self) -> usize {
        self.pinned_entries
    }

    /// Returns the total pixel bytes held by currently pinned entries.
    pub fn pinned_bytes(&self) -> usize {
        self.pinned_bytes
    }

    /// Returns the current pin count for `key`.
    pub fn pin_count(&self, key: &K) -> usize {
        self.index
            .get(key)
            .and_then(|&idx| self.slots[idx].as_ref())
            .map_or(0, |entry| entry.pin_count)
    }

    /// Returns true when `key` exists in cache and has `pin_count > 0`.
    pub fn is_pinned(&self, key: &K) -> bool {
        self.pin_count(key) > 0
    }

    /// Looks up `key` and marks it most-recently-used.
    pub fn get(&mut self, key: &K) -> Option<Arc<RgbaImageBuffer>> {
        let tick = self.next_tick();
        let &idx = self.index.get(key)?;
        let entry = self.slots[idx].as_mut()?;
        let image = Arc::clone(&entry.image);
        entry.last_touch = tick;
        if let Some(pos) = entry.heap_pos {
            self.sift_down(pos);
        }
        Some(image)
    }

    /// Inserts or replaces `key` and evicts unpinned LRU entries if limits are exceeded.
    ///
    /// Replacing an existing entry preserves its existing `pin_count`.
    pub fn insert(&mut self, key: K, image: Arc<RgbaImageBuffer>) -> EvictionReport {
        self.insert_internal(key, image, false)
    }

    /// Inserts or replaces `key` and increments its pin count atomically before eviction.
    pub fn insert_pinned(&mut self, key: K, image: Arc<RgbaImageBuffer>) -> EvictionReport {
        self.insert_internal(key, image, true)
    }

    /// Increments the on-screen pin count for `key` and marks it recently used.
    ///
    /// Returns false if `key` is not in the cache.
    pub fn acquire_pin(&mut self, key: &K) -> bool {
        let tick = self.next_tick();
        let idx = self.index.get(key).copied();
        let Some(entry) = idx.and_then(|idx| self.slots[idx].as_mut()) else {
            return false;
        };
        let pos = entry.heap_pos;
        if entry.pin_count == 0 {
            self.pinned_entries += 1;
            self.pinned_bytes += entry.bytes;
        }
        entry.pin_count += 1;
        entry.last_touch = tick;
        if let Some(pos) = pos {
            self.heap_remove(pos);
        }
        true
    }

    /// Decrements the on-screen pin count for `key` and evicts excess unpinned entries.
    ///
    /// Returns false if `key` is not in the cache or was not pinned.
    pub fn release_pin(&mut self, key: &K) -> bool {
        let Some(&idx) = self.index.get(key) else {
            return false;
        };
        let slot = self.slots[idx].as_mut();
        let Some(entry) = slot.filter(|entry| entry.pin_count > 0) else {
            return false;
        };
        entry.pin_count -= 1;
        if entry.pin_count == 0 {
            self.pinned_entries = self.pinned_entries.saturating_sub(1);
            self.pinned_bytes = self.pinned_bytes.saturating_sub(entry.bytes);
            self.heap_push(idx);
            self.evict_if_needed();
        }
        true
    }

    /// Removes all entries (including pinned entries) and resets byte accounting.
    pub fn clear(&mut self) {
        self.slots.clear();
        self.free.clear();
        self.index.clear();
        self.unpinned_heap.clear();
        self.clock = 0;
        self.total_bytes = 0;
        self.pinned_entries = 0;
        self.pinned_bytes = 0;
    }

    /// Removes all unpinned entries while keeping pinned entries intact.
    pub fn clear_unpinned(&mut self) -> EvictionReport {
        let mut report = EvictionReport::default();
        while let Some(idx) = self.unpinned_heap.pop() {
            self.remove_unpinned_slot(idx, &mut report);
        }
        report
    }

    fn insert_internal(
        &mut self,
        key: K,
        image: Arc<RgbaImageBuffer>,
        pin: bool,
    ) -> EvictionReport {
        let bytes = image.byte_len();
        let existing_idx = self.index.get(&key).copied();
        let existing_is_pinned = existing_idx
            .and_then(|idx| self.slots[idx].as_ref())
            .is_some_and(|entry| entry.pin_count > 0);
        // Keep existing entries when the new unpinned image cannot fit.
        if !pin
            && !existing_is_pinned
            && (self.limits.max_entries == 0
                || self.pinned_entries >= self.limits.max_entries
                || self.pinned_bytes.saturating_add(bytes) > self.limits.max_bytes)
        {
            return EvictionReport::default();
        }
        let tick = self.next_tick();
        if let Some(idx) = existing_idx
            && let Some(existing) = self.slots[idx].as_mut()
        {
            self.total_bytes = self.total_bytes.saturating_sub(existing.bytes) + bytes;
            if existing.pin_count > 0 {
                self.pinned_bytes = self.pinned_bytes.saturating_sub(existing.bytes) + bytes;
            } else if pin {
                self.pinned_entries += 1;
                self.pinned_bytes += bytes;
            }
            existing.pin_count += usize::from(pin);
            existing.image = image;
            existing.bytes = bytes;
            existing.last_touch = tick;
            if let Some(pos) = existing.heap_pos {
                if pin {
                    self.heap_remove(pos);
                } else {
                    self.sift_down(pos);
                }
            }
        } else {
            if pin {
                self.pinned_entries += 1;
                self.pinned_bytes += bytes;
            }
            self.total_bytes += bytes;
            let idx = self.free.pop().unwrap_or(self.slots.len());
            self.index.insert(key.clone(), idx);
            let slot = Some(Slot {
                key,
                image,
                bytes,
                pin_count: usize::from(pin),
                last_touch: tick,
                heap_pos: None,
            });
            if idx == self.slots.len() {
                // Leave space for one insertion before eviction and for all recycled slots.
                if self.slots.len() + 1 >= self.slots.capacity() {
                    self.slots.reserve(2);
                    let capacity = self.slots.capacity();
                    self.index.reserve(capacity - self.index.len());
                    self.free.reserve(capacity - self.free.len());
                    self.unpinned_heap
                        .reserve(capacity - self.unpinned_heap.len());
                }
                self.slots.push(slot);
            } else {
                self.slots[idx] = slot;
            }
            if !pin {
                self.heap_push(idx);
            }
        }
        self.evict_if_needed()
    }

    fn evict_if_needed(&mut self) -> EvictionReport {
        let mut report = EvictionReport::default();
        while self.index.len() > self.limits.max_entries || self.total_bytes > self.limits.max_bytes
        {
            let Some(&idx) = self.unpinned_heap.first() else {
                break;
            };
            self.heap_remove(0);
            self.remove_unpinned_slot(idx, &mut report);
        }
        report
    }

    fn remove_unpinned_slot(&mut self, idx: usize, report: &mut EvictionReport) {
        if let Some(slot) = self.slots[idx].take() {
            self.index.remove(&slot.key);
            self.free.push(idx);
            self.total_bytes = self.total_bytes.saturating_sub(slot.bytes);
            report.evicted_entries += 1;
            report.evicted_bytes += slot.bytes;
        }
    }

    fn heap_push(&mut self, idx: usize) {
        let pos = self.unpinned_heap.len();
        self.unpinned_heap.push(idx);
        self.set_heap_pos(idx, Some(pos));
        self.sift_up(pos);
    }
    fn heap_remove(&mut self, pos: usize) {
        let idx = self.unpinned_heap.swap_remove(pos);
        self.set_heap_pos(idx, None);
        if let Some(&last) = self.unpinned_heap.get(pos) {
            self.set_heap_pos(last, Some(pos));
            self.sift_up(pos);
            self.sift_down(pos);
        }
    }
    fn set_heap_pos(&mut self, idx: usize, pos: Option<usize>) {
        if let Some(slot) = &mut self.slots[idx] {
            slot.heap_pos = pos;
        }
    }
    fn heap_tick(&self, pos: usize) -> u64 {
        let slot = &self.slots[self.unpinned_heap[pos]];
        slot.as_ref().map_or(0, |slot| slot.last_touch)
    }
    fn heap_swap(&mut self, first: usize, second: usize) {
        self.unpinned_heap.swap(first, second);
        self.set_heap_pos(self.unpinned_heap[first], Some(first));
        self.set_heap_pos(self.unpinned_heap[second], Some(second));
    }

    fn sift_up(&mut self, mut pos: usize) {
        while pos > 0 {
            let parent = (pos - 1) / 2;
            if self.heap_tick(parent) <= self.heap_tick(pos) {
                break;
            }
            self.heap_swap(pos, parent);
            pos = parent;
        }
    }
    fn sift_down(&mut self, mut pos: usize) {
        let len = self.unpinned_heap.len();
        while pos < len / 2 {
            let mut child = 2 * pos + 1;
            if child + 1 < len && self.heap_tick(child + 1) < self.heap_tick(child) {
                child += 1;
            }
            if self.heap_tick(pos) <= self.heap_tick(child) {
                break;
            }
            self.heap_swap(pos, child);
            pos = child;
        }
    }
    fn next_tick(&mut self) -> u64 {
        if let Some(next) = self.clock.checked_add(1) {
            self.clock = next;
            return next;
        }
        self.rebase_clock()
    }
    #[cold]
    fn rebase_clock(&mut self) -> u64 {
        let mut live: Vec<_> = self
            .slots
            .iter_mut()
            .enumerate()
            .filter_map(|(idx, slot)| Some((idx, slot.as_mut()?)))
            .collect();
        live.sort_unstable_by_key(|(_, slot)| slot.last_touch);
        self.unpinned_heap.clear();
        self.clock = live.len() as u64 + 1;
        for (rank, (idx, slot)) in live.into_iter().enumerate() {
            slot.last_touch = rank as u64 + 1;
            if slot.pin_count == 0 {
                slot.heap_pos = Some(self.unpinned_heap.len());
                self.unpinned_heap.push(idx);
            }
        }
        self.clock
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_buffer(width: u32, height: u32) -> Arc<RgbaImageBuffer> {
        Arc::new(RgbaImageBuffer {
            width_px: width,
            height_px: height,
            logical_width: width as f32,
            logical_height: height as f32,
            pixels: vec![0u8; (width * height * 4) as usize],
        })
    }

    #[test]
    fn release_preserves_last_touch_and_evicts_an_oversize_entry() {
        let mut cache = PinnedPixelCache::new(CacheLimits {
            max_entries: 2,
            max_bytes: 8,
        });
        let image = dummy_buffer(1, 1);
        cache.insert_pinned('a', Arc::clone(&image));
        cache.insert('b', Arc::clone(&image));
        assert!(cache.release_pin(&'a'));
        cache.insert('c', image);
        assert!(!cache.contains_key(&'a'));
        assert!(cache.contains_key(&'b'));
        cache.insert_pinned('d', dummy_buffer(3, 1));
        assert!(cache.release_pin(&'d'));
        assert!(cache.is_empty());
        assert_eq!(cache.total_bytes(), 0);
    }

    #[test]
    fn replacement_updates_lru_and_pin_accounting_before_clear() {
        for (was_pinned, pin) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut cache = PinnedPixelCache::new(CacheLimits {
                max_entries: 2,
                max_bytes: 16,
            });
            let image = dummy_buffer(1, 1);
            cache.insert_internal('a', Arc::clone(&image), was_pinned);
            cache.insert('b', Arc::clone(&image));
            cache.insert_internal('a', dummy_buffer(2, 1), pin);
            let pins = usize::from(was_pinned) + usize::from(pin);
            assert_eq!(cache.pin_count(&'a'), pins);
            assert_eq!(cache.pinned_bytes(), if pins > 0 { 8 } else { 0 });
            assert_eq!(
                cache.insert('c', Arc::clone(&image)),
                EvictionReport {
                    evicted_entries: 1,
                    evicted_bytes: 4
                }
            );
            assert!(!cache.contains_key(&'b'));
            assert!(cache.contains_key(&'a'));
            assert_eq!(
                cache.clear_unpinned(),
                if pins > 0 {
                    EvictionReport {
                        evicted_entries: 1,
                        evicted_bytes: 4,
                    }
                } else {
                    EvictionReport {
                        evicted_entries: 2,
                        evicted_bytes: 12,
                    }
                },
            );
            assert_eq!(cache.len(), usize::from(pins > 0));
            assert_eq!(cache.total_bytes(), cache.pinned_bytes());
            cache.clear();
            assert!(cache.is_empty());
            assert!(cache.slots.is_empty());
            assert!(cache.free.is_empty());
            assert!(cache.unpinned_heap.is_empty());
            assert_eq!(
                (
                    cache.total_bytes(),
                    cache.pinned_bytes(),
                    cache.pinned_count()
                ),
                (0, 0, 0)
            );
            cache.insert('b', image);
            assert!(cache.contains_key(&'b'));
        }
    }

    #[test]
    fn clock_rebase_preserves_pinned_and_unpinned_order() {
        let mut cache = PinnedPixelCache::new(CacheLimits {
            max_entries: 3,
            max_bytes: 16,
        });
        let image = dummy_buffer(1, 1);
        cache.insert('a', Arc::clone(&image));
        cache.clock = u64::MAX - 1;
        cache.insert_pinned('b', Arc::clone(&image));
        cache.insert('c', Arc::clone(&image));
        assert!(cache.release_pin(&'b'));
        for (new, evicted) in [('d', 'a'), ('e', 'b'), ('f', 'c')] {
            assert_eq!(cache.insert(new, Arc::clone(&image)).evicted_entries, 1);
            assert!(!cache.contains_key(&evicted));
            assert!(cache.contains_key(&new));
        }
    }

    #[test]
    fn randomized_cache_operations_match_ordered_reference() {
        struct Entry {
            key: u32,
            image: Arc<RgbaImageBuffer>,
            pins: usize,
        }

        let limits = CacheLimits {
            max_entries: 5,
            max_bytes: 44,
        };
        let mut cache = PinnedPixelCache::new(limits);
        let mut reference: Vec<Entry> = Vec::new();
        let mut seed = 0xa1c3_92e5_u32;
        for step in 0..200 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let key = (seed >> 8) % 9;
            let operation = seed % 30;
            let pos = reference.iter().position(|entry| entry.key == key);
            let mut eviction = None;
            match operation {
                0..=13 => {
                    let pin = operation >= 10;
                    let image = dummy_buffer(1, 1 + (seed >> 16) % 15);
                    let pins = pos.map_or(0, |idx| reference[idx].pins);
                    let pinned = reference.iter().filter(|entry| entry.pins > 0);
                    let pinned_bytes: usize =
                        pinned.clone().map(|entry| entry.image.byte_len()).sum();
                    if pin
                        || pins > 0
                        || (pinned.count() < limits.max_entries
                            && pinned_bytes + image.byte_len() <= limits.max_bytes)
                    {
                        if let Some(idx) = pos {
                            reference.remove(idx);
                        }
                        reference.push(Entry {
                            key,
                            image: Arc::clone(&image),
                            pins: pins + usize::from(pin),
                        });
                    }
                    eviction = Some(cache.insert_internal(key, image, pin));
                }
                14..=20 => {
                    let image = cache.get(&key);
                    assert_eq!(image.is_some(), pos.is_some(), "step {step}");
                    if let Some(idx) = pos {
                        let entry = reference.remove(idx);
                        assert!(Arc::ptr_eq(&entry.image, &image.unwrap()), "step {step}");
                        reference.push(entry);
                    }
                }
                21..=23 => {
                    assert_eq!(cache.acquire_pin(&key), pos.is_some(), "step {step}");
                    if let Some(idx) = pos {
                        let mut entry = reference.remove(idx);
                        entry.pins += 1;
                        reference.push(entry);
                    }
                }
                24..=27 => {
                    let released = pos.is_some_and(|idx| reference[idx].pins > 0);
                    assert_eq!(cache.release_pin(&key), released, "step {step}");
                    if let Some(idx) = pos {
                        reference[idx].pins = reference[idx].pins.saturating_sub(1);
                    }
                }
                28 => {
                    let mut expected = EvictionReport::default();
                    reference.retain(|entry| {
                        if entry.pins > 0 {
                            return true;
                        }
                        expected.evicted_entries += 1;
                        expected.evicted_bytes += entry.image.byte_len();
                        false
                    });
                    assert_eq!(cache.clear_unpinned(), expected, "step {step}");
                }
                _ => {
                    reference.clear();
                    cache.clear();
                }
            }

            let mut expected = EvictionReport::default();
            while reference.len() > limits.max_entries
                || reference
                    .iter()
                    .map(|entry| entry.image.byte_len())
                    .sum::<usize>()
                    > limits.max_bytes
            {
                let Some(idx) = reference.iter().position(|entry| entry.pins == 0) else {
                    break;
                };
                expected.evicted_entries += 1;
                expected.evicted_bytes += reference.remove(idx).image.byte_len();
            }
            if let Some(report) = eviction {
                assert_eq!(report, expected, "step {step}");
            }

            assert_eq!(cache.len(), reference.len(), "step {step}");
            assert_eq!(cache.is_empty(), reference.is_empty(), "step {step}");
            assert_eq!(
                cache.total_bytes(),
                reference
                    .iter()
                    .map(|entry| entry.image.byte_len())
                    .sum::<usize>(),
                "step {step}"
            );
            let pinned = reference.iter().filter(|entry| entry.pins > 0);
            assert_eq!(cache.pinned_count(), pinned.clone().count(), "step {step}");
            assert_eq!(
                cache.pinned_bytes(),
                pinned.map(|entry| entry.image.byte_len()).sum::<usize>(),
                "step {step}"
            );
            for key in 0..9 {
                let entry = reference.iter().find(|entry| entry.key == key);
                assert_eq!(
                    cache.contains_key(&key),
                    entry.is_some(),
                    "step {step}, key {key}"
                );
                assert_eq!(
                    cache.pin_count(&key),
                    entry.map_or(0, |entry| entry.pins),
                    "step {step}, key {key}"
                );
            }
            let mut unpinned = reference.iter().filter(|entry| entry.pins == 0);
            assert_eq!(
                cache.unpinned_heap.len(),
                unpinned.clone().count(),
                "step {step}"
            );
            for (pos, &idx) in cache.unpinned_heap.iter().enumerate() {
                let slot = cache.slots[idx].as_ref().unwrap();
                assert_eq!(slot.heap_pos, Some(pos), "step {step}");
                assert_eq!(slot.pin_count, 0, "step {step}");
                if pos > 0 {
                    assert!(
                        cache.heap_tick((pos - 1) / 2) < slot.last_touch,
                        "step {step}"
                    );
                }
            }
            assert_eq!(
                cache
                    .unpinned_heap
                    .first()
                    .map(|&idx| cache.slots[idx].as_ref().unwrap().key),
                unpinned.next().map(|entry| entry.key),
                "step {step}",
            );
            assert_eq!(
                cache.slots.len(),
                cache.free.len() + cache.len(),
                "step {step}"
            );
            assert!(
                cache.free.iter().all(|&idx| cache.slots[idx].is_none()),
                "step {step}"
            );
        }
    }

    #[test]
    fn enforces_entry_and_byte_limits_with_lru_order() {
        let mut cache = PinnedPixelCache::new(CacheLimits {
            max_entries: 2,
            max_bytes: 1024,
        });
        cache.insert("a", dummy_buffer(4, 4)); // 64 bytes
        cache.insert("b", dummy_buffer(4, 4)); // 64 bytes
        // Touch "a" so "b" becomes least recently used; `contains_key` must not alter LRU order.
        assert!(cache.get(&"a").is_some());
        assert!(cache.contains_key(&"b"));
        assert!(!cache.contains_key(&"c"));
        let report = cache.insert("c", dummy_buffer(4, 4));
        assert_eq!(report.evicted_entries, 1);
        assert_eq!(report.evicted_bytes, 64);
        assert!(!cache.contains_key(&"b"));
        assert!(cache.contains_key(&"a"));
        assert!(cache.contains_key(&"c"));
        assert!(cache.get(&"b").is_none());
        assert!(cache.get(&"a").is_some());
        assert!(cache.get(&"c").is_some());

        // Now trigger byte limit eviction (max_bytes = 128).
        let mut byte_cache = PinnedPixelCache::new(CacheLimits {
            max_entries: 10,
            max_bytes: 128,
        });
        byte_cache.insert("x", dummy_buffer(4, 4)); // 64
        byte_cache.insert("y", dummy_buffer(4, 4)); // 64 -> total 128
        let report = byte_cache.insert("z", dummy_buffer(4, 8)); // 128 -> evicts x and y
        assert_eq!(report.evicted_entries, 2);
        assert_eq!(byte_cache.len(), 1);
        assert_eq!(byte_cache.total_bytes(), 128);
        assert!(byte_cache.get(&"z").is_some());
    }

    #[test]
    fn pinned_entries_are_never_evicted_until_released() {
        let mut cache = PinnedPixelCache::new(CacheLimits {
            max_entries: 2,
            max_bytes: 128,
        });
        cache.insert_pinned("pinned-1", dummy_buffer(4, 4)); // 64
        assert!(cache.acquire_pin(&"pinned-1")); // pin_count = 2
        cache.insert_pinned("pinned-2", dummy_buffer(4, 4)); // 64
        cache.insert("unpinned", dummy_buffer(4, 4)); // exceeds both limits

        // Unpinned entry is evicted immediately, both pinned entries stay.
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.pinned_count(), 2);
        assert!(cache.is_pinned(&"pinned-1"));
        assert!(cache.is_pinned(&"pinned-2"));

        // Inserting a third pinned entry exceeds limits without evicting any pinned item.
        cache.insert_pinned("pinned-3", dummy_buffer(4, 4));
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.total_bytes(), 192);

        // First release on pinned-1 keeps it pinned (refcount 2 -> 1).
        assert!(cache.release_pin(&"pinned-1"));
        assert_eq!(cache.pin_count(&"pinned-1"), 1);
        assert_eq!(cache.len(), 3);

        // Second release drops refcount to 0 and triggers immediate eviction.
        assert!(cache.release_pin(&"pinned-1"));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 128);
        assert!(cache.get(&"pinned-1").is_none());
    }

    #[test]
    fn oversized_unpinned_entry_does_not_wipe_existing_cache() {
        let mut cache = PinnedPixelCache::new(CacheLimits {
            max_entries: 4,
            max_bytes: 128,
        });
        cache.insert("keep-1", dummy_buffer(4, 4)); // 64 bytes
        cache.insert("keep-2", dummy_buffer(4, 4)); // 64 bytes

        // Unpinned 256-byte image exceeds max_bytes (128); must skip without evicting live entries.
        let report = cache.insert("too-big", dummy_buffer(8, 8));
        assert_eq!(report, EvictionReport::default());
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 128);
        assert!(cache.get(&"keep-1").is_some());
        assert!(cache.get(&"keep-2").is_some());
        assert!(cache.get(&"too-big").is_none());
    }

    #[test]
    fn remaining_budget_after_pinned_entries_protects_live_unpinned_entries() {
        let mut cache = PinnedPixelCache::new(CacheLimits {
            max_entries: 4,
            max_bytes: 1000,
        });
        cache.insert_pinned("pinned", dummy_buffer(20, 10)); // 800 bytes pinned
        cache.insert("A", dummy_buffer(10, 5)); // 200 bytes unpinned -> total 1000 bytes

        // Remaining unpinned budget is 200 B; inserting a 300 B unpinned entry must skip
        // rather than evicting live entry A and then immediately evicting itself.
        let report = cache.insert("new", dummy_buffer(15, 5)); // 300 bytes
        assert_eq!(report, EvictionReport::default());
        assert!(cache.get(&"new").is_none());
        assert!(cache.get(&"A").is_some());
        assert!(cache.is_pinned(&"pinned"));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 1000);

        // Updating an already-pinned key via `insert` must still update its buffer.
        let updated_pinned = dummy_buffer(20, 10);
        let _ = cache.insert("pinned", Arc::clone(&updated_pinned));
        assert!(Arc::ptr_eq(&cache.get(&"pinned").unwrap(), &updated_pinned));
        assert!(cache.is_pinned(&"pinned"));
    }
}
