use std::{collections::HashMap, ops::Range, rc::Rc};

use super::{FlowBlock, FlowLayout, FlowRect};

/// The scrollable code/table/database area of a block, relative to the block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CodeScroll {
    pub area: FlowRect,
    /// Largest horizontal scroll offset: the widest line minus the code area width.
    pub max_x: f32,
    /// Initial horizontal scroll offset before any manual scroll is recorded (`0.0` for LTR,
    /// `max_x` for RTL overflowing database Table/Kanban views so logical first column is visible).
    pub initial_x: f32,
}

/// Per-frame paint state of one block that is not part of its laid-out body.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockPaint {
    /// Disclosure chevron in flight: `0.0` collapsed (pointing right) to `1.0` expanded
    /// (pointing down). `None` paints the chevron of the block's current state.
    pub chevron: Option<f32>,
    /// Horizontal scroll of an unwrapped code block, clamped to its [`CodeScroll`].
    pub code_scroll_x: f32,
    /// UTF-16 range of the link or inline mention under the pointer in the block's text.
    pub hovered_link: Option<Range<u64>>,
    /// Table cell `(row_id, column_id, utf16_range)` of the mention under the pointer.
    pub hovered_table_cell: Option<(String, String, Range<u64>)>,
    /// UTF-16 range of active text selection inside this block (highlights covered mentions).
    pub text_selection: Option<Range<u64>>,
    /// Whether this block is part of a whole-block selection (highlights inline mentions).
    pub block_selected: bool,
    /// Transient playback state of an embedded audio attachment block.
    pub audio: Option<super::AudioPlaybackPaint>,
    pub(super) focused_comment: Option<Rc<str>>,
}

/// Per-frame paint state of the page, by block id.
#[derive(Clone, Debug, Default)]
pub struct PagePaint {
    pub blocks: HashMap<String, BlockPaint>,
    pub focused_comment: Option<Rc<str>>,
}

impl PagePaint {
    /// The code blocks of `layout` this frame scrolls sideways.
    pub fn scrolled_code(&self, layout: &FlowLayout) -> Vec<ScrolledCode> {
        self.blocks
            .iter()
            .filter(|(_, state)| state.code_scroll_x > 0.0)
            .filter_map(|(block_id, state)| {
                ScrolledCode::of_block(layout.block(block_id)?, state.code_scroll_x)
            })
            .collect()
    }
}

/// A sideways-scrolled code block of one frame, in world space. Carets and selections are
/// laid out on its unscrolled lines; this maps them to where the lines show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrolledCode {
    /// The block's box.
    pub block: FlowRect,
    /// The area its lines show in.
    pub area: FlowRect,
    /// How far the lines sit left of where they were laid out.
    pub scroll_x: f32,
}

impl ScrolledCode {
    /// `block` scrolled by `scroll_x`, `None` for a block that does not scroll.
    pub fn of_block(block: &FlowBlock, scroll_x: f32) -> Option<Self> {
        let code = block.body.code_scroll?;
        let scroll_x = scroll_x.clamp(0.0, code.max_x);
        (scroll_x > 0.0).then(|| Self {
            block: block.rect(),
            area: code.area.translated(block.x, block.y),
            scroll_x,
        })
    }

    /// The scrolled block a box laid out on unscrolled lines lies in.
    pub fn containing<'a>(blocks: &'a [Self], rect: &FlowRect) -> Option<&'a Self> {
        let middle = rect.y + rect.h * 0.5;
        blocks
            .iter()
            .find(|code| middle >= code.block.y && middle < code.block.bottom())
    }

    /// A box over text as the scrolled lines show it: moved left and cut to the code
    /// area. `None` when all of it scrolled out.
    pub fn span(&self, mut rect: FlowRect) -> Option<FlowRect> {
        rect.x -= self.scroll_x;
        let (left, right) = (rect.x.max(self.area.x), rect.right().min(self.area.right()));
        (right > left).then(|| FlowRect::new(left, rect.y, right - left, rect.h))
    }

    /// A caret as the scrolled lines show it, `None` when it scrolled out.
    pub fn caret(&self, mut rect: FlowRect) -> Option<FlowRect> {
        rect.x -= self.scroll_x;
        (rect.x + rect.w.max(1.0) > self.area.x && rect.x <= self.area.right()).then_some(rect)
    }
}
