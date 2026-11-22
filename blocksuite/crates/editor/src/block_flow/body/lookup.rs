//! Indexes over the blocks of one [`FlowLayout`], built on first use and dropped with it.

use std::{cell::OnceCell, collections::BTreeSet};

use super::{FlowBlock, FlowLayout};

/// Layouts with fewer blocks scan from the first block: an index costs more than it saves.
pub(in crate::block_flow) const LOOKUP_MIN_BLOCKS: usize = 64;

/// The first query builds each block index. The ID index stays valid while the order and IDs
/// stay the same. The cull index needs the same block boxes and code scroll areas.
/// The audio index needs the same audio players.
///
/// Use `clear_indexes` after changes to the block order or IDs.
/// `BlockFlow::relayout_in_place` keeps the order and drops only the affected indexes.
#[derive(Default)]
pub struct FlowLookup {
    /// `(id_hash(block_id), index)` for each block, sorted.
    ids: OnceCell<Box<[(u64, u32)]>>,
    cull: OnceCell<CullIndex>,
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
        self.audio_block_indices.take();
    }

    pub fn clear_indexes_and_exact_y(&mut self) {
        self.clear_indexes();
        self.exact_int_y = false;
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

    /// Drop the audio index after a block gets or loses its audio player.
    pub(crate) fn invalidate_audio(&mut self) {
        self.audio_block_indices.take();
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
            let mut ids: Vec<(u64, u32)> = self
                .blocks
                .iter()
                .zip(0u32..)
                .map(|(block, idx)| (id_hash(&block.block_id), idx))
                .collect();
            ids.sort_unstable();
            ids.into_boxed_slice()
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
        let index = self
            .lookup
            .cull
            .get_or_init(|| CullIndex::build(&self.blocks));
        (index.len == self.blocks.len()).then_some(index)
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::block_flow::{BlockBody, BodyArgs, FlowKind, FlowStats};

    fn layout(ids: &[&str]) -> FlowLayout {
        let body = Rc::new(BlockBody {
            kind: FlowKind::Divider,
            width: 100.0,
            height: 24.0,
            margin_top: 0.0,
            margin_bottom: 0.0,
            plain: String::new(),
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
            prims: Vec::new(),
        });
        FlowLayout {
            blocks: ids
                .iter()
                .enumerate()
                .map(|(idx, id)| FlowBlock {
                    block_id: (*id).to_string(),
                    is_title_block: false,
                    x: 0.0,
                    y: idx as f32 * 24.0,
                    has_gutter_chevron: false,
                    args: BodyArgs::default(),
                    body: body.clone(),
                })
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
}
