//! Indexes over the blocks of one [`FlowLayout`], built on first use and dropped with it.

use std::{cell::OnceCell, collections::BTreeSet, ops::Range};

use super::{FlowBlock, FlowLayout, note_ink::NoteInkIndex};

/// Layouts with fewer blocks scan from the first block: an index costs more than it saves.
pub(in crate::block_flow) const LOOKUP_MIN_BLOCKS: usize = 64;

impl FlowLayout {
    pub(crate) fn note_blocks_intersecting_y(
        &self,
        top: f32,
        bottom: f32,
        text_system: &ui::TextSystem,
    ) -> &[FlowBlock] {
        if self.blocks.len() < LOOKUP_MIN_BLOCKS {
            return &self.blocks;
        }
        self.lookup
            .note_ink_index
            .get_or_init(|| NoteInkIndex::from_blocks(&self.blocks, text_system))
            .as_ref()
            .map_or(self.blocks.as_slice(), |index| {
                if top > bottom {
                    &[]
                } else {
                    index.slice(&self.blocks, top, bottom)
                }
            })
    }
}

#[cfg(test)]
thread_local! {
    static IDS_BUILD_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CULL_BUILD_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static AUDIO_BUILD_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The first query builds each block index. The ID index stays valid while the order and IDs
/// stay the same. The cull index needs the same block boxes and code scroll areas.
/// The audio index needs the same audio players.
///
/// Use `patch_after_splice` or `patch_after_rotate` to update cached indexes in place after a
/// layout splice, or `clear_indexes` to drop them.
/// `BlockFlow::relayout_in_place` keeps the order and drops only the affected indexes.
#[derive(Default)]
pub struct FlowLookup {
    /// `(id_hash(block_id), index)` for each block, sorted.
    ids: OnceCell<Vec<(u64, u32)>>,
    cull: OnceCell<CullIndex>,
    note_ink_index: OnceCell<Option<NoteInkIndex>>,
    /// Indices in `blocks` of the embedded audio players.
    audio_block_indices: OnceCell<Box<[usize]>>,
    /// Whether the page pass placed each block with whole-pixel `f32` values that add up
    /// without rounding, so that a later shift by a whole number gives the same `y` as a
    /// new pass. `false` by default.
    exact_int_y: bool,
    /// Whether the page pass placed a callout, which sizes itself around its children.
    has_callout: bool,
    /// IDs of the placed blocks that the pass found folded. An empty set allocates nothing.
    folded_ids: BTreeSet<String>,
}

impl FlowLookup {
    pub fn exact_int_y(&self) -> bool {
        self.exact_int_y
    }

    pub fn set_exact_int_y(&mut self, exact: bool) {
        self.exact_int_y = exact;
    }

    pub fn has_callout(&self) -> bool {
        self.has_callout
    }

    pub fn set_has_callout(&mut self, has_callout: bool) {
        self.has_callout = has_callout;
    }

    /// Whether the page pass found the placed block `id` folded.
    pub fn is_folded(&self, id: &str) -> bool {
        self.folded_ids.contains(id)
    }

    pub fn set_folded_ids(&mut self, ids: BTreeSet<String>) {
        self.folded_ids = ids;
    }

    /// Drop the indexes after a change of `blocks`. Keep [`Self::exact_int_y`],
    /// [`Self::has_callout`] and the folded blocks.
    pub fn clear_indexes(&mut self) {
        self.ids.take();
        self.cull.take();
        self.invalidate_note_ink();
        self.audio_block_indices.take();
    }

    pub fn clone_page_facts(&self, exact_int_y: bool) -> Self {
        Self {
            exact_int_y,
            has_callout: self.has_callout,
            folded_ids: self.folded_ids.clone(),
            ..Self::default()
        }
    }

    /// Drop the cull index after a change of block boxes or code scroll areas. Keep the ID
    /// index, the audio index and the page facts.
    pub(crate) fn invalidate_cull(&mut self) {
        self.cull.take();
    }

    pub(in crate::block_flow) fn invalidate_note_ink(&mut self) {
        self.note_ink_index.take();
    }

    /// Drop the audio index after a block gets or loses its audio player.
    pub(crate) fn invalidate_audio(&mut self) {
        self.audio_block_indices.take();
    }

    /// Update cached indexes in place after a contiguous splice into `blocks`.
    ///
    /// Unbuilt indexes stay `None`. Each index updates on its own: `audio_block_indices` has
    /// no minimum block count, while `ids` and `cull` drop below [`LOOKUP_MIN_BLOCKS`].
    #[allow(clippy::too_many_arguments)]
    pub(in crate::block_flow) fn patch_after_splice(
        &mut self,
        blocks: &[FlowBlock],
        old_len: usize,
        splice_at: usize,
        removed_len: usize,
        inserted_len: usize,
        body_dirty: Range<usize>,
        dy: f32,
        keep_exact_y: bool,
    ) {
        if !keep_exact_y {
            self.exact_int_y = false;
        }
        let valid = splice_at
            .checked_add(removed_len)
            .is_some_and(|end| end <= old_len)
            && splice_at
                .checked_add(inserted_len)
                .is_some_and(|end| end <= blocks.len())
            && old_len
                .checked_sub(removed_len)
                .and_then(|n| n.checked_add(inserted_len))
                == Some(blocks.len())
            && body_dirty.start <= body_dirty.end
            && body_dirty.end <= blocks.len();
        if !valid {
            self.clear_indexes();
            return;
        }

        self.patch_ids_after_splice(blocks, old_len, splice_at, removed_len, inserted_len);
        self.patch_cull_after_change(
            blocks,
            old_len,
            splice_at,
            removed_len,
            inserted_len,
            body_dirty.clone(),
            dy,
        );
        self.patch_audio_after_change(blocks, body_dirty, removed_len == 0 && inserted_len == 0);
    }

    /// Update cached indexes in place after rotating `blocks[lo..=hi]` by one slot.
    pub(in crate::block_flow) fn patch_after_rotate(
        &mut self,
        blocks: &[FlowBlock],
        lo: usize,
        hi: usize,
        moved_down: bool,
        delta_y: f32,
    ) {
        if lo > hi || hi >= blocks.len() {
            self.clear_indexes();
            return;
        }
        if lo == hi {
            return;
        }

        self.patch_ids_after_rotate(blocks, lo, hi, moved_down);
        self.patch_cull_after_change(blocks, blocks.len(), lo, 0, 0, lo..(hi + 1), delta_y);
        self.patch_audio_after_change(blocks, lo..(hi + 1), true);
    }

    fn patch_ids_after_splice(
        &mut self,
        blocks: &[FlowBlock],
        old_len: usize,
        splice_at: usize,
        removed_len: usize,
        inserted_len: usize,
    ) {
        let Some(ids) = self.ids.get_mut() else {
            return;
        };
        if blocks.len() < LOOKUP_MIN_BLOCKS
            || u32::try_from(blocks.len()).is_err()
            || ids.len() != old_len
        {
            self.ids.take();
            return;
        }
        if removed_len == 0 && inserted_len == 0 {
            return;
        }
        let remove_end = splice_at + removed_len;
        ids.retain_mut(|&mut (_, ref mut slot)| {
            let idx = *slot as usize;
            if idx < splice_at {
                true
            } else if idx < remove_end {
                false
            } else {
                *slot = (idx - removed_len + inserted_len) as u32;
                true
            }
        });
        if inserted_len == 0 {
            return;
        }
        if ids.len() + inserted_len > ids.capacity() {
            ids.reserve_exact(inserted_len.max(64));
        }
        if inserted_len <= 4 {
            for (offset, block) in blocks[splice_at..splice_at + inserted_len]
                .iter()
                .enumerate()
            {
                let entry = (id_hash(&block.block_id), (splice_at + offset) as u32);
                let pos = ids.partition_point(|&e| e < entry);
                ids.insert(pos, entry);
            }
            return;
        }
        let mut new_entries: Vec<(u64, u32)> = blocks[splice_at..splice_at + inserted_len]
            .iter()
            .enumerate()
            .map(|(offset, block)| (id_hash(&block.block_id), (splice_at + offset) as u32))
            .collect();
        new_entries.sort_unstable();
        let old_kept = ids.len();
        let total = old_kept + new_entries.len();
        ids.resize(total, (0, 0));
        let mut i = old_kept;
        let mut j = new_entries.len();
        let mut dst = total;
        while j > 0 {
            dst -= 1;
            if i > 0 && ids[i - 1] > new_entries[j - 1] {
                i -= 1;
                ids[dst] = ids[i];
            } else {
                j -= 1;
                ids[dst] = new_entries[j];
            }
        }
    }

    fn patch_ids_after_rotate(
        &mut self,
        blocks: &[FlowBlock],
        lo: usize,
        hi: usize,
        moved_down: bool,
    ) {
        let Some(ids) = self.ids.get_mut() else {
            return;
        };
        if blocks.len() < LOOKUP_MIN_BLOCKS
            || u32::try_from(blocks.len()).is_err()
            || ids.len() != blocks.len()
        {
            self.ids.take();
            return;
        }
        let span = hi - lo + 1;
        if span.saturating_mul(16) < ids.len() {
            let mut hashes: Vec<u64> = blocks[lo..=hi]
                .iter()
                .map(|block| id_hash(&block.block_id))
                .collect();
            hashes.sort_unstable();
            hashes.dedup();
            for hash in hashes {
                let start = ids.partition_point(|&(h, _)| h < hash);
                let mut end = start;
                while end < ids.len() && ids[end].0 == hash {
                    let idx = ids[end].1 as usize;
                    if idx >= lo && idx <= hi {
                        ids[end].1 = remap_rotated(idx, lo, hi, moved_down) as u32;
                    }
                    end += 1;
                }
                if end - start > 1 {
                    ids[start..end].sort_unstable_by_key(|&(_, idx)| idx);
                }
            }
        } else {
            let mut i = 0;
            while i < ids.len() {
                let hash = ids[i].0;
                let start = i;
                let mut touched = false;
                while i < ids.len() && ids[i].0 == hash {
                    let idx = ids[i].1 as usize;
                    if idx >= lo && idx <= hi {
                        ids[i].1 = remap_rotated(idx, lo, hi, moved_down) as u32;
                        touched = true;
                    }
                    i += 1;
                }
                if touched && i - start > 1 {
                    ids[start..i].sort_unstable_by_key(|&(_, idx)| idx);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn patch_cull_after_change(
        &mut self,
        blocks: &[FlowBlock],
        old_len: usize,
        splice_at: usize,
        removed_len: usize,
        inserted_len: usize,
        body_dirty: Range<usize>,
        dy: f32,
    ) {
        self.invalidate_note_ink();
        let Some(cull) = self.cull.get_mut() else {
            return;
        };
        if blocks.len() < LOOKUP_MIN_BLOCKS
            || cull.prefix_bottom.is_empty()
            || cull.len != old_len
            || cull.prefix_bottom.len() != old_len
        {
            self.cull.take();
            return;
        }
        let keep_code_scroll = cull.initial_code_scroll.is_empty()
            && !blocks[body_dirty.clone()]
                .iter()
                .any(|b| b.body.code_scroll.is_some_and(|c| c.initial_x > 0.0));
        if !keep_code_scroll {
            self.cull.take();
            return;
        }
        let ok = if removed_len == 0 && inserted_len == 0 && dy == 0.0 {
            patch_cull_zero_shift(cull, blocks, body_dirty)
        } else {
            let from = if removed_len != 0 || inserted_len != 0 {
                body_dirty.start.min(splice_at)
            } else {
                body_dirty.start
            };
            patch_cull_tail(cull, blocks, from)
        };
        if !ok {
            self.cull.take();
        }
    }

    fn patch_audio_after_change(
        &mut self,
        blocks: &[FlowBlock],
        body_dirty: Range<usize>,
        same_len: bool,
    ) {
        let Some(audio) = self.audio_block_indices.get() else {
            return;
        };
        let dirty_has_audio = blocks[body_dirty.clone()]
            .iter()
            .any(|b| b.body.audio_controls().is_some());
        let keep = !dirty_has_audio
            && (audio.is_empty() || (same_len && !audio.iter().any(|&i| body_dirty.contains(&i))));
        if !keep {
            self.audio_block_indices.take();
        }
    }

    /// The address of the ID index, or `None` before the first query builds it.
    #[cfg(test)]
    pub(in crate::block_flow) fn ids_address(&self) -> Option<*const (u64, u32)> {
        self.ids.get().map(|ids| ids.as_ptr())
    }

    /// Whether both the cull and audio indexes exist.
    #[cfg(test)]
    pub(in crate::block_flow) fn cull_and_audio_cached(&self) -> (bool, bool) {
        (
            self.cull.get().is_some(),
            self.audio_block_indices.get().is_some(),
        )
    }

    /// Build counts for `(ids, cull, audio)` on the current thread.
    #[cfg(test)]
    pub(in crate::block_flow) fn build_counts() -> (usize, usize, usize) {
        (
            IDS_BUILD_COUNT.with(std::cell::Cell::get),
            CULL_BUILD_COUNT.with(std::cell::Cell::get),
            AUDIO_BUILD_COUNT.with(std::cell::Cell::get),
        )
    }
}

fn remap_rotated(idx: usize, lo: usize, hi: usize, moved_down: bool) -> usize {
    if moved_down {
        if idx == lo { hi } else { idx - 1 }
    } else if idx == hi {
        lo
    } else {
        idx + 1
    }
}

fn patch_cull_zero_shift(
    cull: &mut CullIndex,
    blocks: &[FlowBlock],
    body_dirty: Range<usize>,
) -> bool {
    if body_dirty.is_empty() {
        return true;
    }
    let dirty_end = body_dirty.end - 1;
    let old_end_max = cull.prefix_bottom[dirty_end];
    let (mut prev_y, mut max_b) = match body_dirty.start.checked_sub(1) {
        Some(prev_idx) => (blocks[prev_idx].rect().y, cull.prefix_bottom[prev_idx]),
        None => (f32::NEG_INFINITY, f32::NEG_INFINITY),
    };
    for (block, slot) in blocks[body_dirty.start..=dirty_end]
        .iter()
        .zip(&mut cull.prefix_bottom[body_dirty.start..=dirty_end])
    {
        let rect = block.rect();
        let bottom = rect.bottom();
        if !(rect.y.is_finite() && rect.h.is_finite() && bottom.is_finite()) || rect.y < prev_y {
            return false;
        }
        prev_y = rect.y;
        max_b = max_b.max(bottom);
        *slot = max_b;
    }
    if let Some(next_block) = blocks.get(dirty_end + 1) {
        let rect = next_block.rect();
        let bottom = rect.bottom();
        if !(rect.y.is_finite() && rect.h.is_finite() && bottom.is_finite()) || rect.y < prev_y {
            return false;
        }
        if max_b.to_bits() == old_end_max.to_bits() {
            return true;
        }
        for (block, slot) in blocks[(dirty_end + 1)..]
            .iter()
            .zip(&mut cull.prefix_bottom[(dirty_end + 1)..])
        {
            let rect = block.rect();
            let bottom = rect.bottom();
            if !(rect.y.is_finite() && rect.h.is_finite() && bottom.is_finite()) || rect.y < prev_y
            {
                return false;
            }
            let old_slot = *slot;
            prev_y = rect.y;
            max_b = max_b.max(bottom);
            *slot = max_b;
            if max_b.to_bits() == old_slot.to_bits() && bottom >= max_b.max(old_end_max) {
                break;
            }
        }
    }
    true
}

fn patch_cull_tail(cull: &mut CullIndex, blocks: &[FlowBlock], from: usize) -> bool {
    if blocks.len() > cull.prefix_bottom.capacity() {
        cull.prefix_bottom
            .reserve_exact((blocks.len() - cull.prefix_bottom.len()).max(64));
    }
    cull.prefix_bottom.resize(blocks.len(), 0.0);
    let (mut prev_y, mut max_b) = match from.checked_sub(1) {
        Some(prev_idx) => (blocks[prev_idx].rect().y, cull.prefix_bottom[prev_idx]),
        None => (f32::NEG_INFINITY, f32::NEG_INFINITY),
    };
    for (block, slot) in blocks[from..].iter().zip(&mut cull.prefix_bottom[from..]) {
        let rect = block.rect();
        let bottom = rect.bottom();
        if !(rect.y.is_finite() && rect.h.is_finite() && bottom.is_finite()) || rect.y < prev_y {
            return false;
        }
        prev_y = rect.y;
        max_b = max_b.max(bottom);
        *slot = max_b;
    }
    cull.len = blocks.len();
    true
}

/// The running maximum of the block bottoms of one layout, in block order, alongside the
/// indices of blocks with positive `code_scroll.initial_x`. A query over `[y_min, y_max]`
/// starts at the first block whose running maximum is at or below `y_min` and stops at the
/// first block starting strictly below `y_max`.
pub(in crate::block_flow) struct CullIndex {
    len: usize,
    /// Empty when a block box is not finite or a block starts above the block before it.
    /// Then each query falls back to the full slice.
    pub(in crate::block_flow) prefix_bottom: Vec<f32>,
    /// Indices in `blocks` whose `body.code_scroll` has `initial_x > 0.0`.
    initial_code_scroll: Vec<usize>,
}

impl CullIndex {
    fn build(blocks: &[FlowBlock]) -> Self {
        let mut prefix_bottom = Vec::with_capacity(blocks.len());
        let mut initial_code_scroll = Vec::new();
        let mut max_bottom = f32::NEG_INFINITY;
        let mut previous_y = f32::NEG_INFINITY;
        let mut monotonic_finite = true;
        for (idx, block) in blocks.iter().enumerate() {
            if let Some(code) = block.body.code_scroll
                && code.initial_x > 0.0
            {
                initial_code_scroll.push(idx);
            }
            if monotonic_finite {
                let rect = block.rect();
                let bottom = rect.bottom();
                if !(rect.y.is_finite() && rect.h.is_finite() && bottom.is_finite())
                    || rect.y < previous_y
                {
                    monotonic_finite = false;
                    prefix_bottom = Vec::new();
                } else {
                    previous_y = rect.y;
                    max_bottom = max_bottom.max(bottom);
                    prefix_bottom.push(max_bottom);
                }
            }
        }
        Self {
            len: blocks.len(),
            prefix_bottom,
            initial_code_scroll,
        }
    }

    pub(in crate::block_flow) fn slice_for_y<'a>(
        &self,
        blocks: &'a [FlowBlock],
        y_min: f32,
        y_max: f32,
    ) -> &'a [FlowBlock] {
        if self.prefix_bottom.is_empty() {
            return blocks;
        }
        let start = self.prefix_bottom.partition_point(|&b| b < y_min);
        let end = blocks.partition_point(|b| b.y <= y_max);
        blocks.get(start..end).unwrap_or_default()
    }

    pub(in crate::block_flow) fn initial_code_scroll(&self) -> &[usize] {
        &self.initial_code_scroll
    }
}

/// FNV-1a: a short ID hashes in a few instructions, and equal hashes are compared by ID.
fn id_hash(id: &str) -> u64 {
    id.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

impl FlowLayout {
    /// Positions of embedded audio attachment blocks in `self.blocks`.
    pub fn audio_block_indices(&self) -> &[usize] {
        self.lookup.audio_block_indices.get_or_init(|| {
            #[cfg(test)]
            AUDIO_BUILD_COUNT.with(|c| c.set(c.get() + 1));
            self.blocks
                .iter()
                .enumerate()
                .filter_map(|(i, b)| b.body.audio_controls().is_some().then_some(i))
                .collect()
        })
    }
    pub fn block(&self, block_id: &str) -> Option<&FlowBlock> {
        self.blocks.get(self.position(block_id)?)
    }

    /// The index in `blocks` of the first block with `block_id`.
    pub fn position(&self, block_id: &str) -> Option<usize> {
        let linear = || self.blocks.iter().position(|b| b.block_id == block_id);
        if self.blocks.len() < LOOKUP_MIN_BLOCKS || u32::try_from(self.blocks.len()).is_err() {
            return linear();
        }
        let ids = self.lookup.ids.get_or_init(|| {
            #[cfg(test)]
            IDS_BUILD_COUNT.with(|c| c.set(c.get() + 1));
            let mut ids: Vec<(u64, u32)> = self
                .blocks
                .iter()
                .zip(0u32..)
                .map(|(block, idx)| (id_hash(&block.block_id), idx))
                .collect();
            ids.sort_unstable();
            ids
        });
        if ids.len() != self.blocks.len() {
            return linear();
        }
        let hash = id_hash(block_id);
        let start = ids.partition_point(|&(h, _)| h < hash);
        ids[start..]
            .iter()
            .take_while(|&&(h, _)| h == hash)
            .map(|&(_, idx)| idx as usize)
            .find(|&idx| {
                self.blocks
                    .get(idx)
                    .is_some_and(|block| block.block_id == block_id)
            })
    }

    /// The cull index, or `None` when the layout is short or `blocks` changed after the
    /// index was built.
    pub(in crate::block_flow) fn cull_index(&self) -> Option<&CullIndex> {
        if self.blocks.len() < LOOKUP_MIN_BLOCKS {
            return None;
        }
        let index = self.lookup.cull.get_or_init(|| {
            #[cfg(test)]
            CULL_BUILD_COUNT.with(|c| c.set(c.get() + 1));
            CullIndex::build(&self.blocks)
        });
        (index.len == self.blocks.len()).then_some(index)
    }

    /// Assert that every cached index matches a cold build bit-for-bit without building any
    /// uncached index.
    #[cfg(test)]
    pub(crate) fn assert_lookup_matches_cold(&self) {
        if let Some(ids) = self.lookup.ids.get() {
            assert!(
                self.blocks.len() >= LOOKUP_MIN_BLOCKS && u32::try_from(self.blocks.len()).is_ok(),
                "ids index cached below threshold: len={}",
                self.blocks.len()
            );
            let mut cold_ids: Vec<(u64, u32)> = self
                .blocks
                .iter()
                .zip(0u32..)
                .map(|(block, idx)| (id_hash(&block.block_id), idx))
                .collect();
            cold_ids.sort_unstable();
            assert_eq!(ids.as_slice(), cold_ids.as_slice(), "ids index mismatch");
        }
        if let Some(cull) = self.lookup.cull.get() {
            assert!(
                self.blocks.len() >= LOOKUP_MIN_BLOCKS,
                "cull index cached below threshold: len={}",
                self.blocks.len()
            );
            let cold_cull = CullIndex::build(&self.blocks);
            assert_eq!(cull.len, cold_cull.len, "cull.len mismatch");
            assert_eq!(
                cull.initial_code_scroll, cold_cull.initial_code_scroll,
                "cull.initial_code_scroll mismatch"
            );
            assert_eq!(
                cull.prefix_bottom.len(),
                cold_cull.prefix_bottom.len(),
                "cull.prefix_bottom len mismatch"
            );
            for (i, (got, want)) in cull
                .prefix_bottom
                .iter()
                .zip(&cold_cull.prefix_bottom)
                .enumerate()
            {
                assert_eq!(
                    got.to_bits(),
                    want.to_bits(),
                    "cull.prefix_bottom[{i}] mismatch: got={got} want={want}"
                );
            }
        }
        if let Some(audio) = self.lookup.audio_block_indices.get() {
            let cold_audio: Vec<usize> = self
                .blocks
                .iter()
                .enumerate()
                .filter_map(|(i, b)| b.body.audio_controls().is_some().then_some(i))
                .collect();
            assert_eq!(
                audio.as_ref(),
                cold_audio.as_slice(),
                "audio_block_indices mismatch"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::block_flow::{
        AttachmentAudioControls, AttachmentControls, BlockBody, BodyArgs, CodeScroll, FlowKind,
        FlowRect, FlowStats,
    };

    fn make_body(height: f32, initial_x: Option<f32>, audio: bool) -> Rc<BlockBody> {
        let code_scroll = initial_x.map(|initial_x| CodeScroll {
            area: FlowRect {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: height,
            },
            max_x: initial_x.max(10.0),
            initial_x,
        });
        let attachment_controls = audio.then(|| {
            let zero = FlowRect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            };
            Box::new(AttachmentControls::Audio(AttachmentAudioControls {
                card_rect: zero,
                play_btn: zero,
                rate_slot: zero,
                rate_widths: [0.0; 7],
                waveform_rect: zero,
                reload_width: 0.0,
                description_rect: zero,
                left_time_rect: zero,
                right_time_rect: zero,
                direction: ui::Direction::Ltr,
            }))
        });
        Rc::new(BlockBody {
            kind: FlowKind::Divider,
            deleted_embed_card: false,
            width: 100.0,
            height,
            margin_top: 0.0,
            margin_bottom: 0.0,
            plain: ui::SharedString::new_static(""),
            text: None,
            prefix: None,
            code_scroll,
            attachment_controls,
            table_cells: Default::default(),
            caption_slot: None,
            prims: Vec::new(),
        })
    }

    fn make_block(id: &str, y: f32, body: Rc<BlockBody>) -> FlowBlock {
        FlowBlock {
            block_id: id.to_string(),
            is_title_block: false,
            x: 0.0,
            y,
            has_gutter_chevron: false,
            args: BodyArgs::default(),
            body,
        }
    }

    fn warm_all(layout: &FlowLayout) {
        if let Some(first) = layout.blocks.first() {
            let _ = layout.position(&first.block_id);
        }
        let _ = layout.cull_index();
        let _ = layout.audio_block_indices();
    }

    fn layout(ids: &[&str]) -> FlowLayout {
        let body = make_body(24.0, None, false);
        FlowLayout {
            blocks: ids
                .iter()
                .enumerate()
                .map(|(idx, id)| make_block(id, idx as f32 * 24.0, body.clone()))
                .collect(),
            width: 100.0,
            height: ids.len() as f32 * 24.0,
            direction: ui::Direction::Ltr,
            stats: FlowStats::default(),
            lookup: FlowLookup::default(),
        }
    }

    #[test]
    fn position_matches_the_first_linear_match_in_short_long_and_duplicate_layouts() {
        let long: Vec<String> = (0..500).map(|i| format!("b{i}")).collect();
        let mut duplicates: Vec<String> = long.clone();
        duplicates[300] = "b7".to_string();
        duplicates[400] = "b7".to_string();
        duplicates[10] = "b450".to_string();
        let short: Vec<String> = long[..10].to_vec();
        for (name, ids) in [("short", short), ("long", long), ("duplicates", duplicates)] {
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            let layout = layout(&ids);
            for query in [
                "b0", "b7", "b9", "b10", "b299", "b450", "b499", "missing", "",
            ] {
                assert_eq!(
                    layout.position(query),
                    ids.iter().position(|id| *id == query),
                    "{name} {query}"
                );
                assert_eq!(
                    layout.block(query).map(|block| block as *const FlowBlock),
                    layout
                        .blocks
                        .iter()
                        .find(|block| block.block_id == query)
                        .map(|block| block as *const FlowBlock),
                    "{name} {query}"
                );
            }
        }
    }

    #[test]
    fn empty_viewport_band_keeps_rotated_text_previews() {
        use blocksuite_playground_doc::read::{BlockContent, BlockNode, RichText};

        use crate::edgeless::{EdgelessTextGeometry, WorldRect};

        let ids = ["paragraph"; LOOKUP_MIN_BLOCKS];
        let text_system = ui::TextSystem::new(std::sync::Arc::new(ui::NoopTextSystem));
        let plain = layout(&ids);
        assert!(
            plain
                .note_blocks_intersecting_y(1.0, 0.0, &text_system)
                .is_empty()
        );

        let mut note = layout(&ids);
        let node = BlockNode {
            id: "preview".into(),
            flavour: "affine:edgeless-text".into(),
            version: None,
            content: BlockContent::Page {
                title: RichText::default(),
            },
            props: [("prop:rotate".into(), serde_json::json!(45.0))].into(),
            children: vec![],
        };
        let geometry = EdgelessTextGeometry::new(&node, WorldRect::new(0.0, 0.0, 100.0, 24.0));
        Rc::make_mut(&mut note.blocks[0].body)
            .prims
            .push(super::super::Prim::ScaledEdgelessText(Box::new(
                crate::block_flow::ScaledEdgelessTextPrim {
                    clip: FlowRect::new(0.0, 0.0, 100.0, 48.0),
                    world_origin: (0.0, 0.0),
                    viewport_scale: 1.0,
                    geometry,
                    layout: Rc::new(layout(&["text"])),
                },
            )));

        // The viewport starts 10 px below the collapsed inner mask.
        let collapsed = 24.0;
        let viewport_top = collapsed + 10.0;
        let visible = note.note_blocks_intersecting_y(viewport_top, collapsed, &text_system);
        assert!(std::ptr::eq(visible, note.blocks.as_slice()));
    }

    #[test]
    fn note_ink_index_is_rebuilt_after_block_splice_and_rotation() {
        let ids = (0..80).map(|i| i.to_string()).collect::<Vec<_>>();
        let mut layout = layout(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        let text = ui::TextSystem::new(std::sync::Arc::new(ui::NoopTextSystem));
        assert_eq!(
            layout.note_blocks_intersecting_y(0.0, 0.0, &text)[0].block_id,
            "0"
        );

        layout.blocks[0].y = 600.0;
        layout
            .lookup
            .patch_after_splice(&layout.blocks, 80, 0, 0, 0, 0..1, 0.0, false);
        assert!(layout.lookup.note_ink_index.get().is_none());
        assert!(
            layout
                .note_blocks_intersecting_y(0.0, 0.0, &text)
                .is_empty()
        );

        layout.blocks.swap(0, 1);
        layout.blocks[0].y = 0.0;
        layout
            .lookup
            .patch_after_rotate(&layout.blocks, 0, 1, true, 0.0);
        assert!(layout.lookup.note_ink_index.get().is_none());
        assert_eq!(
            layout.note_blocks_intersecting_y(0.0, 0.0, &text)[0].block_id,
            "1"
        );
    }

    #[test]
    fn clear_indexes_drops_ids_cull_and_audio_indexes_and_keeps_exact_int_y() {
        let mut layout = layout(
            &(0..100)
                .map(|i| format!("b{i}"))
                .collect::<Vec<_>>()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        );
        for exact in [false, true] {
            layout.lookup.set_exact_int_y(exact);
            assert_eq!(layout.position("b99"), Some(99));
            assert!(layout.cull_index().is_some());
            assert!(layout.audio_block_indices().is_empty());
            assert!(layout.lookup.ids.get().is_some() && layout.lookup.cull.get().is_some());
            assert!(layout.lookup.audio_block_indices.get().is_some());
            layout.lookup.clear_indexes();
            assert!(layout.lookup.ids.get().is_none(), "ids");
            assert!(layout.lookup.cull.get().is_none(), "cull");
            assert!(layout.lookup.audio_block_indices.get().is_none(), "audio");
            assert_eq!(layout.lookup.exact_int_y(), exact);
        }
    }

    #[test]
    fn patch_after_splice_thresholds_audio_under_64_and_unbuilt_stay_none() {
        let plain = make_body(24.0, None, false);
        let audio = make_body(24.0, None, true);

        // 1. Unbuilt OnceCells stay None after patch_after_splice and patch_after_rotate.
        let ids_80: Vec<String> = (0..80).map(|i| format!("b{i}")).collect();
        let refs_80: Vec<&str> = ids_80.iter().map(String::as_str).collect();
        let mut unbuilt = layout(&refs_80);
        let old_len = unbuilt.blocks.len();
        unbuilt
            .blocks
            .insert(10, make_block("new", 240.0, plain.clone()));
        for b in &mut unbuilt.blocks[11..] {
            b.y += 24.0;
        }
        unbuilt
            .lookup
            .patch_after_splice(&unbuilt.blocks, old_len, 10, 0, 1, 10..11, 24.0, true);
        assert!(unbuilt.lookup.ids.get().is_none());
        assert!(unbuilt.lookup.cull.get().is_none());
        assert!(unbuilt.lookup.audio_block_indices.get().is_none());
        unbuilt.blocks[5..=8].rotate_left(1);
        unbuilt
            .lookup
            .patch_after_rotate(&unbuilt.blocks, 5, 8, true, 0.0);
        assert!(unbuilt.lookup.ids.get().is_none());
        assert!(unbuilt.lookup.cull.get().is_none());
        assert!(unbuilt.lookup.audio_block_indices.get().is_none());

        // 2. Threshold 63 -> 64: ids and cull stay None (not built below 64), audio kept empty.
        let ids_63: Vec<String> = (0..63).map(|i| format!("b{i}")).collect();
        let refs_63: Vec<&str> = ids_63.iter().map(String::as_str).collect();
        let mut l63 = layout(&refs_63);
        warm_all(&l63);
        assert!(l63.lookup.ids.get().is_none());
        assert!(l63.lookup.cull.get().is_none());
        assert!(l63.lookup.audio_block_indices.get().is_some());
        l63.blocks
            .push(make_block("b63", 63.0 * 24.0, plain.clone()));
        l63.lookup
            .patch_after_splice(&l63.blocks, 63, 63, 0, 1, 63..64, 24.0, true);
        assert!(l63.lookup.ids.get().is_none());
        assert!(l63.lookup.cull.get().is_none());
        assert!(l63.lookup.audio_block_indices.get().is_some());
        l63.assert_lookup_matches_cold();

        // 3. Threshold 64 -> 63 and 65 -> 63: ids and cull drop, audio kept if empty.
        for (start_n, remove_n) in [(64usize, 1usize), (65, 2)] {
            let ids_n: Vec<String> = (0..start_n).map(|i| format!("b{i}")).collect();
            let refs_n: Vec<&str> = ids_n.iter().map(String::as_str).collect();
            let mut ln = layout(&refs_n);
            warm_all(&ln);
            assert!(ln.lookup.ids.get().is_some());
            assert!(ln.lookup.cull.get().is_some());
            ln.blocks.drain(10..10 + remove_n);
            for b in &mut ln.blocks[10..] {
                b.y -= 24.0 * remove_n as f32;
            }
            ln.lookup.patch_after_splice(
                &ln.blocks,
                start_n,
                10,
                remove_n,
                0,
                10..10,
                -24.0 * remove_n as f32,
                true,
            );
            assert!(ln.lookup.ids.get().is_none());
            assert!(ln.lookup.cull.get().is_none());
            assert!(ln.lookup.audio_block_indices.get().is_some());
            ln.assert_lookup_matches_cold();
        }

        // 4. len = 10 < 64 with an Audio block: splice and rotate must never keep stale audio idx.
        let ids_10: Vec<String> = (0..10).map(|i| format!("a{i}")).collect();
        let refs_10: Vec<&str> = ids_10.iter().map(String::as_str).collect();
        let mut short_splice = layout(&refs_10);
        short_splice.blocks[5].body = audio.clone();
        assert_eq!(short_splice.audio_block_indices(), &[5]);
        short_splice.blocks.remove(2);
        for b in &mut short_splice.blocks[2..] {
            b.y -= 24.0;
        }
        short_splice.lookup.patch_after_splice(
            &short_splice.blocks,
            10,
            2,
            1,
            0,
            2..2,
            -24.0,
            true,
        );
        assert!(short_splice.lookup.audio_block_indices.get().is_none());
        assert_eq!(short_splice.audio_block_indices(), &[4]);
        short_splice.assert_lookup_matches_cold();

        let mut short_rotate = layout(&refs_10);
        short_rotate.blocks[3].body = audio;
        assert_eq!(short_rotate.audio_block_indices(), &[3]);
        short_rotate.blocks[2..=5].rotate_left(1);
        for (i, b) in short_rotate.blocks.iter_mut().enumerate() {
            b.y = i as f32 * 24.0;
        }
        short_rotate
            .lookup
            .patch_after_rotate(&short_rotate.blocks, 2, 5, true, 0.0);
        assert!(short_rotate.lookup.audio_block_indices.get().is_none());
        assert_eq!(short_rotate.audio_block_indices(), &[2]);
        short_rotate.assert_lookup_matches_cold();
    }

    #[test]
    fn patch_after_splice_duplicates_merge_paths_and_invalid_args() {
        let plain = make_body(24.0, None, false);
        let ids: Vec<String> = (0..80)
            .map(|i| {
                if i % 15 == 0 {
                    "dup".to_string()
                } else {
                    format!("b{i}")
                }
            })
            .collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let mut l = layout(&refs);
        warm_all(&l);

        // Insert <= 4 (partition_point + insert) with duplicate IDs.
        let before_counts = FlowLookup::build_counts();
        let old_len = l.blocks.len();
        l.blocks
            .insert(10, make_block("dup", 10.0 * 24.0, plain.clone()));
        l.blocks
            .insert(11, make_block("ins1", 11.0 * 24.0, plain.clone()));
        for b in &mut l.blocks[12..] {
            b.y += 48.0;
        }
        l.lookup
            .patch_after_splice(&l.blocks, old_len, 10, 0, 2, 10..12, 48.0, true);
        l.assert_lookup_matches_cold();
        assert_eq!(l.position("dup"), Some(0));
        assert_eq!(l.position("ins1"), Some(11));
        assert_eq!(FlowLookup::build_counts(), before_counts);

        // Insert > 4 (sort + backward merge) with duplicate IDs at head.
        let old_len = l.blocks.len();
        let batch: Vec<FlowBlock> = (0..6)
            .map(|i| {
                let id = if i % 2 == 0 {
                    "dup".to_string()
                } else {
                    format!("batch{i}")
                };
                make_block(&id, i as f32 * 24.0, plain.clone())
            })
            .collect();
        l.blocks.splice(0..0, batch);
        for b in &mut l.blocks[6..] {
            b.y += 6.0 * 24.0;
        }
        l.lookup
            .patch_after_splice(&l.blocks, old_len, 0, 0, 6, 0..6, 6.0 * 24.0, true);
        l.assert_lookup_matches_cold();
        assert_eq!(FlowLookup::build_counts(), before_counts);

        // Delete range containing duplicates and tail delete.
        let old_len = l.blocks.len();
        l.blocks.drain(0..3);
        for b in &mut l.blocks {
            b.y -= 72.0;
        }
        l.lookup
            .patch_after_splice(&l.blocks, old_len, 0, 3, 0, 0..0, -72.0, true);
        l.assert_lookup_matches_cold();
        assert_eq!(FlowLookup::build_counts(), before_counts);

        let old_len = l.blocks.len();
        let tail_at = old_len - 4;
        l.blocks.drain(tail_at..old_len);
        l.lookup.patch_after_splice(
            &l.blocks,
            old_len,
            tail_at,
            4,
            0,
            tail_at..tail_at,
            -96.0,
            true,
        );
        l.assert_lookup_matches_cold();
        assert_eq!(FlowLookup::build_counts(), before_counts);

        // Invalid arguments fail closed and drop all three indexes.
        l.lookup
            .patch_after_splice(&l.blocks, l.blocks.len() + 5, 0, 0, 0, 0..0, 0.0, false);
        assert!(l.lookup.ids.get().is_none());
        assert!(l.lookup.cull.get().is_none());
        assert!(l.lookup.audio_block_indices.get().is_none());
        assert!(!l.lookup.exact_int_y());
    }

    #[test]
    fn patch_after_rotate_fast_linear_and_duplicate_hashes_preserve_order() {
        // Construct layout with multiple duplicate IDs (same FNV-1a bucket) inside lo..=hi.
        let ids: Vec<String> = (0..128)
            .map(|i| match i {
                10 | 12 | 14 | 50 | 80 => "dup_bucket".to_string(),
                _ => format!("r{i}"),
            })
            .collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();

        for (label, lo, hi, moved_down) in [
            ("fast_down_dup", 10usize, 14usize, true),
            ("fast_up_dup", 10, 14, false),
            ("linear_down_dup", 8, 90, true),
            ("linear_up_dup", 8, 90, false),
        ] {
            let mut l = layout(&refs);
            warm_all(&l);
            let before_counts = FlowLookup::build_counts();
            if moved_down {
                l.blocks[lo..=hi].rotate_left(1);
            } else {
                l.blocks[lo..=hi].rotate_right(1);
            }
            for (i, b) in l.blocks.iter_mut().enumerate() {
                b.y = i as f32 * 24.0;
            }
            l.lookup
                .patch_after_rotate(&l.blocks, lo, hi, moved_down, 0.0);
            l.assert_lookup_matches_cold();
            assert_eq!(
                FlowLookup::build_counts(),
                before_counts,
                "{label}: zero rebuilds"
            );
            assert_eq!(
                l.position("dup_bucket"),
                l.blocks.iter().position(|b| b.block_id == "dup_bucket"),
                "{label}: first dup match"
            );
        }

        // lo == hi keeps all cached indexes, and invalid lo > hi drops all three.
        let mut l = layout(&refs);
        warm_all(&l);
        l.lookup.patch_after_rotate(&l.blocks, 10, 10, true, 0.0);
        assert!(l.lookup.ids.get().is_some());
        assert!(l.lookup.cull.get().is_some());
        assert!(l.lookup.audio_block_indices.get().is_some());
        l.lookup.patch_after_rotate(&l.blocks, 12, 10, true, 0.0);
        assert!(l.lookup.ids.get().is_none());
        assert!(l.lookup.cull.get().is_none());
        assert!(l.lookup.audio_block_indices.get().is_none());
    }

    #[test]
    fn patch_cull_counterexamples_match_cold_oracle() {
        let ids: Vec<String> = (0..80).map(|i| format!("c{i}")).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();

        // 1. Tall block shrinks 500 -> 100 with dy == 0.0 followed by bottom=140, bottom=160, then bottom=600.
        let mut l = layout(&refs);
        for (i, b) in l.blocks.iter_mut().enumerate() {
            b.y = i as f32 * 10.0;
            b.body = make_body(10.0, None, false);
        }
        l.blocks[10].y = 100.0;
        l.blocks[10].body = make_body(400.0, None, false); // bottom = 500.0
        l.blocks[11].y = 110.0;
        l.blocks[11].body = make_body(30.0, None, false); // bottom = 140.0
        l.blocks[12].y = 120.0;
        l.blocks[12].body = make_body(40.0, None, false); // bottom = 160.0
        l.blocks[13].y = 130.0;
        l.blocks[13].body = make_body(470.0, None, false); // bottom = 600.0
        warm_all(&l);
        assert_eq!(l.cull_index().unwrap().prefix_bottom[11], 500.0);
        assert_eq!(l.cull_index().unwrap().prefix_bottom[12], 500.0);
        // Shrink block 10 so its bottom drops from 500 to 100 (height = 0), dy == 0.0.
        l.blocks[10].body = make_body(0.0, None, false);
        let old_len = l.blocks.len();
        l.lookup
            .patch_after_splice(&l.blocks, old_len, 0, 0, 0, 10..11, 0.0, true);
        assert!(l.lookup.cull.get().is_some());
        l.assert_lookup_matches_cold();
        assert_eq!(l.cull_index().unwrap().prefix_bottom[11], 140.0);
        assert_eq!(l.cull_index().unwrap().prefix_bottom[12], 160.0);
        assert_eq!(l.cull_index().unwrap().prefix_bottom[13], 600.0);

        // 2. Callout / overlapping block with dy == 0.0 where running max grows.
        let mut grow = layout(&refs);
        warm_all(&grow);
        grow.blocks[20].body = make_body(600.0, None, false);
        let old_len = grow.blocks.len();
        grow.lookup
            .patch_after_splice(&grow.blocks, old_len, 0, 0, 0, 20..21, 0.0, true);
        assert!(grow.lookup.cull.get().is_some());
        grow.assert_lookup_matches_cold();

        // 3. Old prefix_bottom empty (pre-existing non-monotonic) drops cull.
        let mut non_mono = layout(&refs);
        non_mono.blocks[5].y = 0.0;
        warm_all(&non_mono);
        assert!(non_mono.cull_index().unwrap().prefix_bottom.is_empty());
        let old_len = non_mono.blocks.len();
        non_mono
            .lookup
            .patch_after_splice(&non_mono.blocks, old_len, 0, 0, 0, 10..11, 0.0, true);
        assert!(non_mono.lookup.cull.get().is_none());

        // 4. NaN or non-monotonic head seam / tail seam drops cull.
        for (name, mutate) in [
            (
                "nan_dirty",
                Box::new(|l: &mut FlowLayout| l.blocks[20].y = f32::NAN)
                    as Box<dyn FnOnce(&mut FlowLayout)>,
            ),
            (
                "head_seam_non_mono",
                Box::new(|l: &mut FlowLayout| l.blocks[20].y = l.blocks[19].y - 1.0),
            ),
            (
                "tail_seam_non_mono",
                Box::new(|l: &mut FlowLayout| l.blocks[20].y = l.blocks[21].y + 1.0),
            ),
        ] {
            let mut l = layout(&refs);
            warm_all(&l);
            mutate(&mut l);
            let old_len = l.blocks.len();
            l.lookup
                .patch_after_splice(&l.blocks, old_len, 0, 0, 0, 20..21, 0.0, true);
            assert!(l.lookup.cull.get().is_none(), "{name}: must drop cull");
        }

        // 5. insert_splice(before=true): shifted anchor at flow_idx + k has code_scroll or audio.
        let plain = make_body(24.0, None, false);
        let code_scroll_body = make_body(24.0, Some(40.0), false);
        let audio_body = make_body(24.0, None, true);
        for (name, anchor_body, expect_cull_none, expect_audio_none) in [
            (
                "before_true_code_scroll_anchor",
                code_scroll_body,
                true,
                false,
            ),
            ("before_true_audio_anchor", audio_body, false, true),
        ] {
            let mut l = layout(&refs);
            warm_all(&l);
            let old_len = l.blocks.len();
            let flow_idx = 20;
            let k = 2;
            l.blocks[flow_idx].body = anchor_body;
            l.blocks[flow_idx].y += k as f32 * 24.0;
            l.blocks.splice(
                flow_idx..flow_idx,
                [
                    make_block("ins_a", flow_idx as f32 * 24.0, plain.clone()),
                    make_block("ins_b", (flow_idx + 1) as f32 * 24.0, plain.clone()),
                ],
            );
            for b in &mut l.blocks[flow_idx + 1 + k..] {
                b.y += k as f32 * 24.0;
            }
            l.lookup.patch_after_splice(
                &l.blocks,
                old_len,
                flow_idx,
                0,
                k,
                flow_idx..(flow_idx + 1 + k),
                k as f32 * 24.0,
                true,
            );
            assert_eq!(
                l.lookup.cull.get().is_none(),
                expect_cull_none,
                "{name}: cull"
            );
            assert_eq!(
                l.lookup.audio_block_indices.get().is_none(),
                expect_audio_none,
                "{name}: audio"
            );
            l.assert_lookup_matches_cold();
        }
    }

    #[test]
    fn patch_after_splice_and_rotate_differential_200_seeds() {
        fn next_u64(state: &mut u64) -> u64 {
            *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = *state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        let heights = [0.0f32, 12.0, 24.0, 48.0, 120.0];
        for seed in 0u64..200 {
            let mut rng = seed.wrapping_mul(0x517c_c1b7_2722_0a95) ^ 0x1234_5678_9abc_def0;
            let init_len = 56 + (next_u64(&mut rng) % 40) as usize;
            let mut next_id = 0usize;
            let mut y = 0.0f32;
            let mut blocks = Vec::with_capacity(init_len);
            for _ in 0..init_len {
                let h = heights[(next_u64(&mut rng) % heights.len() as u64) as usize];
                let audio = next_u64(&mut rng).is_multiple_of(40);
                let code_x = next_u64(&mut rng).is_multiple_of(40).then_some(16.0);
                let id = if next_u64(&mut rng).is_multiple_of(10) {
                    format!("dup{}", next_u64(&mut rng) % 4)
                } else {
                    next_id += 1;
                    format!("n{next_id}")
                };
                blocks.push(make_block(&id, y, make_body(h, code_x, audio)));
                y += h;
            }
            let mut hot = FlowLayout {
                blocks,
                width: 100.0,
                height: y,
                direction: ui::Direction::Ltr,
                stats: FlowStats::default(),
                lookup: FlowLookup::default(),
            };

            for step in 0..20 {
                // Warm a subset or all indexes depending on rng.
                let warm_mask = next_u64(&mut rng) % 8;
                if warm_mask & 1 != 0 && !hot.blocks.is_empty() {
                    let _ = hot.position(&hot.blocks[0].block_id);
                }
                if warm_mask & 2 != 0 {
                    let _ = hot.cull_index();
                }
                if warm_mask & 4 != 0 {
                    let _ = hot.audio_block_indices();
                }
                let had_ids = hot.lookup.ids.get().is_some();
                let had_cull = hot.lookup.cull.get().is_some();
                let had_audio = hot.lookup.audio_block_indices.get().is_some();

                let op = next_u64(&mut rng) % 4;
                let old_len = hot.blocks.len();
                match op {
                    0 if old_len >= 2 => {
                        // Rotate lo..=hi
                        let a = (next_u64(&mut rng) as usize) % old_len;
                        let b = (next_u64(&mut rng) as usize) % old_len;
                        let (lo, hi) = (a.min(b), a.max(b));
                        let moved_down = next_u64(&mut rng).is_multiple_of(2);
                        if moved_down {
                            hot.blocks[lo..=hi].rotate_left(1);
                        } else {
                            hot.blocks[lo..=hi].rotate_right(1);
                        }
                        let mut cur_y = if lo > 0 {
                            hot.blocks[lo - 1].rect().bottom()
                        } else {
                            0.0
                        };
                        for blk in &mut hot.blocks[lo..=hi] {
                            blk.y = cur_y;
                            cur_y += blk.body.height;
                        }
                        hot.lookup
                            .patch_after_rotate(&hot.blocks, lo, hi, moved_down, 0.0);
                    }
                    1 => {
                        // Insert 1..=8 blocks at splice_at
                        let k = 1 + (next_u64(&mut rng) as usize % 8);
                        let splice_at = (next_u64(&mut rng) as usize) % (old_len + 1);
                        let base_y = if splice_at > 0 {
                            hot.blocks[splice_at - 1].rect().bottom()
                        } else {
                            0.0
                        };
                        let mut cur_y = base_y;
                        let mut ins = Vec::with_capacity(k);
                        for _ in 0..k {
                            let h = heights[(next_u64(&mut rng) % heights.len() as u64) as usize];
                            let audio = next_u64(&mut rng).is_multiple_of(50);
                            let code_x = next_u64(&mut rng).is_multiple_of(50).then_some(12.0);
                            let id = if next_u64(&mut rng).is_multiple_of(8) {
                                format!("dup{}", next_u64(&mut rng) % 4)
                            } else {
                                next_id += 1;
                                format!("i{next_id}")
                            };
                            ins.push(make_block(&id, cur_y, make_body(h, code_x, audio)));
                            cur_y += h;
                        }
                        let dy = cur_y - base_y;
                        hot.blocks.splice(splice_at..splice_at, ins);
                        for blk in &mut hot.blocks[splice_at + k..] {
                            blk.y += dy;
                        }
                        hot.lookup.patch_after_splice(
                            &hot.blocks,
                            old_len,
                            splice_at,
                            0,
                            k,
                            splice_at..(splice_at + k),
                            dy,
                            true,
                        );
                    }
                    2 if old_len > 1 => {
                        // Delete 1..=8 blocks
                        let max_rem = (old_len - 1).min(8);
                        let rem = 1 + (next_u64(&mut rng) as usize % max_rem);
                        let splice_at = (next_u64(&mut rng) as usize) % (old_len - rem + 1);
                        let removed_h: f32 = hot.blocks[splice_at..splice_at + rem]
                            .iter()
                            .map(|b| b.body.height)
                            .sum();
                        hot.blocks.drain(splice_at..splice_at + rem);
                        let dy = -removed_h;
                        for blk in &mut hot.blocks[splice_at..] {
                            blk.y += dy;
                        }
                        hot.lookup.patch_after_splice(
                            &hot.blocks,
                            old_len,
                            splice_at,
                            rem,
                            0,
                            splice_at..splice_at,
                            dy,
                            true,
                        );
                    }
                    _ if old_len > 0 => {
                        // In-place height change (removed=0, inserted=0)
                        let idx = (next_u64(&mut rng) as usize) % old_len;
                        let new_h = heights[(next_u64(&mut rng) % heights.len() as u64) as usize];
                        let dy = new_h - hot.blocks[idx].body.height;
                        let audio = next_u64(&mut rng).is_multiple_of(50);
                        let code_x = next_u64(&mut rng).is_multiple_of(50).then_some(8.0);
                        hot.blocks[idx].body = make_body(new_h, code_x, audio);
                        if dy != 0.0 {
                            for blk in &mut hot.blocks[idx + 1..] {
                                blk.y += dy;
                            }
                        }
                        hot.lookup.patch_after_splice(
                            &hot.blocks,
                            old_len,
                            0,
                            0,
                            0,
                            idx..(idx + 1),
                            dy,
                            true,
                        );
                    }
                    _ => {}
                }

                // patch_* must never initialize unbuilt OnceCells.
                if !had_ids {
                    assert!(
                        hot.lookup.ids.get().is_none(),
                        "seed={seed} step={step}: unbuilt ids became Some"
                    );
                }
                if !had_cull {
                    assert!(
                        hot.lookup.cull.get().is_none(),
                        "seed={seed} step={step}: unbuilt cull became Some"
                    );
                }
                if !had_audio {
                    assert!(
                        hot.lookup.audio_block_indices.get().is_none(),
                        "seed={seed} step={step}: unbuilt audio became Some"
                    );
                }

                hot.assert_lookup_matches_cold();

                // Verify live queries match cold twin.
                let cold = FlowLayout {
                    blocks: hot.blocks.clone(),
                    width: hot.width,
                    height: hot.height,
                    direction: hot.direction,
                    stats: FlowStats::default(),
                    lookup: FlowLookup::default(),
                };
                for probe in ["dup0", "dup1", "missing"] {
                    assert_eq!(
                        hot.position(probe),
                        cold.position(probe),
                        "seed={seed} step={step}: position({probe})"
                    );
                }
                if let Some(first) = hot.blocks.first() {
                    assert_eq!(
                        hot.position(&first.block_id),
                        cold.position(&first.block_id)
                    );
                }
                if let Some(last) = hot.blocks.last() {
                    assert_eq!(hot.position(&last.block_id), cold.position(&last.block_id));
                }
                assert_eq!(
                    hot.audio_block_indices(),
                    cold.audio_block_indices(),
                    "seed={seed} step={step}: audio"
                );
                assert_eq!(
                    hot.cull_index().map(|c| &c.prefix_bottom),
                    cold.cull_index().map(|c| &c.prefix_bottom),
                    "seed={seed} step={step}: cull"
                );
            }
        }
    }

    #[test]
    fn patch_after_splice_10k_insert_avoids_vec_doubling() {
        let ids: Vec<String> = (0..10_000).map(|i| format!("b{i}")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let mut fl = layout(&id_refs);
        warm_all(&fl);
        let body = make_body(24.0, None, false);

        // Insert 1 block in the middle.
        let old_len = fl.blocks.len();
        let at = 5_000;
        let y = fl.blocks[at].y;
        fl.blocks.insert(at, make_block("ins_one", y, body.clone()));
        for b in &mut fl.blocks[(at + 1)..] {
            b.y += 24.0;
        }
        fl.lookup
            .patch_after_splice(&fl.blocks, old_len, at, 0, 1, at..(at + 1), 24.0, true);
        assert!(fl.lookup.ids.get().unwrap().capacity() <= 10_100);
        assert!(fl.lookup.cull.get().unwrap().prefix_bottom.capacity() <= 10_100);
        fl.assert_lookup_matches_cold();

        // Insert 50 blocks in the middle.
        let old_len = fl.blocks.len();
        let at = 5_010;
        let base_y = fl.blocks[at].y;
        let batch: Vec<FlowBlock> = (0..50)
            .map(|i| {
                make_block(
                    &format!("ins_batch_{i}"),
                    base_y + (i as f32) * 24.0,
                    body.clone(),
                )
            })
            .collect();
        fl.blocks.splice(at..at, batch);
        for b in &mut fl.blocks[(at + 50)..] {
            b.y += 1_200.0;
        }
        fl.lookup
            .patch_after_splice(&fl.blocks, old_len, at, 0, 50, at..(at + 50), 1_200.0, true);
        assert!(fl.lookup.ids.get().unwrap().capacity() <= 10_100);
        assert!(fl.lookup.cull.get().unwrap().prefix_bottom.capacity() <= 10_100);
        fl.assert_lookup_matches_cold();
    }

    #[test]
    fn patch_audio_same_len_keeps_outside_and_drops_inside_dirty() {
        let ids: Vec<String> = (0..70).map(|i| format!("b{i}")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let mut fl = layout(&id_refs);
        fl.blocks[10].body = make_body(24.0, None, true);
        warm_all(&fl);
        assert_eq!(fl.audio_block_indices(), &[10]);
        let before = FlowLookup::build_counts();

        // Same-length body update outside the audio block keeps the cached audio slice.
        fl.lookup
            .patch_after_splice(&fl.blocks, 70, 0, 0, 0, 20..25, 0.0, true);
        assert!(fl.lookup.audio_block_indices.get().is_some());
        assert_eq!(fl.audio_block_indices(), &[10]);
        assert_eq!(FlowLookup::build_counts(), before);
        fl.assert_lookup_matches_cold();

        // Same-length body update overlapping the audio block drops only the audio slice.
        fl.blocks[10].body = make_body(24.0, None, false);
        fl.lookup
            .patch_after_splice(&fl.blocks, 70, 0, 0, 0, 10..11, 0.0, true);
        assert!(fl.lookup.audio_block_indices.get().is_none());
        let _ = fl.position("b10");
        let _ = fl.cull_index();
        assert_eq!(FlowLookup::build_counts(), before);
        assert!(fl.audio_block_indices().is_empty());
        assert_eq!(
            FlowLookup::build_counts(),
            (before.0, before.1, before.2 + 1)
        );
        fl.assert_lookup_matches_cold();
    }
}
