use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

use ui::{
    AnyElement, BoxShadow, Hsla, ShapedLine, SharedString, TextAlign, Window, canvas, div, point,
    prelude::*, px,
};

use crate::theme::{FONT_SANS, Palette};

use super::*;

/// One end of a remote text selection: a UTF-16 range inside a block's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemotePoint {
    pub block_id: String,
    pub index: usize,
    pub length: usize,
}

/// A remote collaborator's text selection (BlockSuite `TextSelection`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSelection {
    pub from: RemotePoint,
    pub to: Option<RemotePoint>,
    pub reverse: bool,
}

/// A remote collaborator from room awareness.
#[derive(Clone, Debug, PartialEq)]
pub struct RemotePresence {
    pub client_id: u64,
    pub name: String,
    pub color: Hsla,
    pub selection: Option<RemoteSelection>,
    pub blocks: Vec<String>,
}

/// World-space geometry of a remote collaborator's selection, caret and name tag.
pub struct PresenceMark {
    pub client_id: u64,
    pub name: SharedString,
    pub color: Hsla,
    /// `(block_id, rect)` for each selection highlight span; code-block spans are
    /// translated by `-scroll_x` before clamping in `page_elements`.
    pub highlights: Vec<(String, FlowRect)>,
    caret: Option<PresenceCaret>,
}

struct PresenceCaret {
    block_id: String,
    rect: FlowRect,
    label: FlowRect,
    label_text: ShapedLine,
}

impl FlowLayout {
    /// The contiguous slice of blocks that can intersect the closed vertical range
    /// `[y_min, y_max]`. Returns all blocks when the layout is short, non-monotonic, or
    /// non-finite, or when either bound is non-finite.
    pub(crate) fn blocks_intersecting_y(layout: &Rc<Self>, y_min: f32, y_max: f32) -> &[FlowBlock] {
        blocks_intersecting_y(layout, y_min, y_max)
    }

    /// Visit every block in layout order whose `code_scroll.initial_x > 0.0`.
    pub(crate) fn for_each_initial_code_scroll_block(
        layout: &Rc<Self>,
        visit: impl FnMut(&FlowBlock, super::CodeScroll),
    ) {
        for_each_initial_code_scroll_block(layout, visit);
    }

    /// Resolve remote selections against this layout. Skip blocks outside the layout.
    pub fn presence_marks(
        &self,
        presences: &[RemotePresence],
        palette: &Palette,
        window: &Window,
    ) -> Vec<PresenceMark> {
        if !presences
            .iter()
            .any(|presence| presence.selection.is_some() || !presence.blocks.is_empty())
        {
            return Vec::new();
        }
        let mut marks = Vec::new();
        for presence in presences {
            let Some(selection) = &presence.selection else {
                let mut highlights = Vec::new();
                for id in &presence.blocks {
                    if let Some(block) = self.block(id)
                        && !matches!(
                            block.body.kind,
                            FlowKind::Code
                                | FlowKind::Database
                                | FlowKind::Image
                                | FlowKind::Attachment
                                | FlowKind::Bookmark
                                | FlowKind::SurfaceRef
                                | FlowKind::EmbedLinkedDoc
                                | FlowKind::EmbedSyncedDoc
                                | FlowKind::ExternalEmbed
                        )
                    {
                        highlights.push((id.clone(), block.rect()));
                    }
                }
                let anchor = presence
                    .blocks
                    .last()
                    .and_then(|id| self.block(id))
                    .map(|block| {
                        let rect = block.rect();
                        let caret = FlowRect::new(
                            rect.right().min(self.width - 2.0).max(0.0),
                            rect.y,
                            2.0,
                            rect.h,
                        );
                        (block.block_id.clone(), caret)
                    });
                if !highlights.is_empty() || anchor.is_some() {
                    marks.push(self.presence_mark(presence, anchor, highlights, palette, window));
                }
                continue;
            };
            // One pass finds the first text block of each end. The `to` end counts only
            // after the `from` end. Otherwise the selection stays in one block.
            let to_id = selection.to.as_ref().map(|to| to.block_id.as_str());
            let mut from = None;
            let mut to_first = None;
            for (index, block) in self.blocks.iter().enumerate() {
                let Some(text) = &block.body.text else {
                    continue;
                };
                if from.is_none() && block.block_id == selection.from.block_id {
                    from = Some((index, block, text));
                }
                if to_first.is_none() && to_id == Some(block.block_id.as_str()) {
                    to_first = Some((index, block, text));
                }
                if from.is_some() && (to_id.is_none() || to_first.is_some()) {
                    break;
                }
            }
            let Some((from_index, from_block, from_text)) = from else {
                continue;
            };
            let to_end = to_first
                .filter(|(to_index, _, _)| *to_index > from_index)
                .zip(selection.to.as_ref());

            let mut highlights = Vec::new();
            let mut cover = |block: &FlowBlock, text: &FlowText, start: usize, end: usize| {
                let scrollable_code = block.body.code_scroll.is_some();
                for (line, x0, x1) in text.layout.selection_spans(start, end) {
                    let left = (block.x + text.x + x0).floor();
                    let raw_right = (block.x + text.x + x1).ceil();
                    let right = if scrollable_code {
                        raw_right
                    } else {
                        raw_right.min(self.width)
                    };
                    highlights.push((
                        block.block_id.clone(),
                        FlowRect::new(
                            left,
                            block.y + text.y + line as f32 * text.layout.line_height(),
                            (right - left).max(0.0),
                            text.layout.line_height(),
                        ),
                    ));
                }
            };
            let from_end = selection.from.index.saturating_add(selection.from.length);
            cover(from_block, from_text, selection.from.index, from_end);
            if let Some(((to_index, to_block, to_text), to)) = to_end {
                for block in self.blocks.iter().take(to_index).skip(from_index + 1) {
                    if let Some(text) = &block.body.text {
                        cover(block, text, 0, usize::MAX);
                    }
                }
                cover(
                    to_block,
                    to_text,
                    to.index,
                    to.index.saturating_add(to.length),
                );
            }

            // The caret sits at the focus end of the selection.
            let (block, text, caret_offset) = match to_end {
                Some(((_, to_block, to_text), to)) if !selection.reverse => {
                    (to_block, to_text, to.index.saturating_add(to.length))
                }
                _ if selection.reverse => (from_block, from_text, selection.from.index),
                _ => (from_block, from_text, from_end),
            };
            let (caret_x, caret_line) = text.layout.caret(caret_offset);
            let line_height = text.layout.line_height();
            let raw_caret_x = (block.x + text.x + caret_x - 1.0).round();
            let caret = FlowRect::new(
                if block.body.code_scroll.is_some() {
                    raw_caret_x
                } else {
                    raw_caret_x.clamp(0.0, (self.width - 2.0).max(0.0))
                },
                block.y + text.y + caret_line as f32 * line_height,
                2.0,
                line_height,
            );

            marks.push(self.presence_mark(
                presence,
                Some((block.block_id.clone(), caret)),
                highlights,
                palette,
                window,
            ));
        }
        marks
    }

    fn presence_mark(
        &self,
        presence: &RemotePresence,
        anchor: Option<(String, FlowRect)>,
        highlights: Vec<(String, FlowRect)>,
        palette: &Palette,
        window: &Window,
    ) -> PresenceMark {
        let caret = anchor.map(|(block_id, rect)| {
            let label_style = InlineStyle::new(FONT_SANS, 12.0, 400.0, palette.on_accent);
            let max_label = (self.width - 8.0).clamp(1.0, 160.0);
            let label_text = truncate_to_width(window, &presence.name, &label_style, max_label);
            let label_width = if presence.name.is_empty() {
                0.0
            } else {
                (f32::from(label_text.width()).ceil() + 8.0).min(self.width)
            };
            let label_x = (rect.x - 4.0).clamp(0.0, (self.width - label_width).max(0.0));
            let label_height = PRESENCE_LABEL_HEIGHT + 2.0;
            let label_y = (rect.y + 4.0 - label_height).max(0.0);
            PresenceCaret {
                block_id,
                rect,
                label: FlowRect::new(label_x, label_y, label_width, label_height),
                label_text,
            }
        });
        PresenceMark {
            client_id: presence.client_id,
            name: SharedString::from(presence.name.clone()),
            color: presence.color,
            highlights,
            caret,
        }
    }
}

/// Mapping of world space onto the screen for one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageViewport {
    /// X of the page column's left edge inside the viewport element.
    pub column_x: f32,
    /// Height of the viewport element.
    pub height: f32,
    /// World y shown at the top of the viewport.
    pub scroll_y: f32,
}

impl PageViewport {
    /// Whether a world-space rectangle lies completely inside the viewport, vertically.
    pub fn fully_visible(&self, rect: &FlowRect) -> bool {
        rect.y >= self.scroll_y && rect.bottom() <= self.scroll_y + self.height
    }

    /// Whether a world-space rectangle shows in the viewport at all, vertically.
    pub fn intersects(&self, rect: &FlowRect) -> bool {
        rect.bottom() > self.scroll_y && rect.y < self.scroll_y + self.height
    }

    /// A world-space rectangle in the coordinates of the viewport element.
    pub fn to_local(&self, rect: &FlowRect) -> FlowRect {
        FlowRect::new(
            self.column_x + rect.x,
            rect.y - self.scroll_y,
            rect.w,
            rect.h,
        )
    }
}

/// Snapshot parent id of every page block element.
pub const PAGE_SURFACE_ID: &str = "page.editor_surface";

/// Build the elements of the blocks and presence marks intersecting `viewport`, positioned
/// absolutely inside the viewport element. `paint` carries the per-frame state of blocks
/// that is not part of their layout (a chevron in flight, a code block's scroll).
///
/// Only blocks lying completely inside the viewport record an element snapshot: a block
/// cut by the fold is clipped on purpose and would read as a clipping fault otherwise.
pub fn page_elements(
    layout: &Rc<FlowLayout>,
    marks: Vec<PresenceMark>,
    viewport: PageViewport,
    paint: &PagePaint,
) -> Vec<AnyElement> {
    let mut elements = Vec::new();
    for block in visible_blocks(layout, &viewport) {
        let rect = block.rect();
        let body = block.body.clone();
        let mut state = paint
            .blocks
            .get(&block.block_id)
            .cloned()
            .unwrap_or_default();
        state.focused_comment.clone_from(&paint.focused_comment);
        let mut element = div()
            .absolute()
            .left(px(viewport.column_x + rect.x))
            .top(px(rect.y - viewport.scroll_y))
            .w(px(rect.w))
            .h(px(rect.h));
        if viewport.fully_visible(&rect) {
            element = element
                .snapshot(
                    format_args!("{}", block.snapshot_id()),
                    Some(PAGE_SURFACE_ID),
                )
                .snapshot_text(block.body.plain.as_str());
        }
        elements.push(
            element
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| body.paint(bounds.origin, &state, window, cx),
                    )
                    .size_full(),
                )
                .into_any_element(),
        );
    }

    if marks.is_empty() {
        return elements;
    }

    // Presence paints after every block so name tags stay above neighbouring text. Marks
    // in a sideways-scrolled code block follow its lines and stay inside its code area;
    // each highlight span uses its own block's horizontal scroll before clamping.
    // The lookup reads only the code blocks that the marks touch. Thus Select All keeps
    // the cost linear in the block count.
    let code_blocks = marked_code_blocks(layout, &marks, paint);
    for mark in marks {
        let mut resolved_highlights = Vec::with_capacity(mark.highlights.len());
        for (block_id, rect) in &mark.highlights {
            let clamped = if let Some(code) = code_blocks.get(block_id.as_str()) {
                code.span(*rect).and_then(|r| {
                    let left = r.x.max(0.0);
                    let right = r.right().min(layout.width);
                    (right > left).then(|| FlowRect::new(left, r.y, right - left, r.h))
                })
            } else {
                let left = rect.x.max(0.0);
                let right = rect.right().min(layout.width);
                (right > left).then(|| FlowRect::new(left, rect.y, right - left, rect.h))
            };
            if let Some(rect) = clamped {
                resolved_highlights.push(rect);
            }
        }
        let screen = |rect: &FlowRect| {
            FlowRect::new(
                viewport.column_x + rect.x,
                rect.y - viewport.scroll_y,
                rect.w,
                rect.h,
            )
        };
        // Same wash and corner radius as BlockSuite's remote selection rects.
        let highlight = mark.color.opacity(0.2);
        for (index, rect) in resolved_highlights.iter().enumerate() {
            if !viewport.intersects(rect) {
                continue;
            }
            let bounds = screen(rect);
            let mut hint = div()
                .absolute()
                .left(px(bounds.x))
                .top(px(bounds.y))
                .w(px(bounds.w))
                .h(px(bounds.h))
                .rounded(px(3.0))
                .bg(highlight);
            if viewport.fully_visible(rect) {
                hint = hint.snapshot(
                    format_args!("page.presence.{}.selection.{index}", mark.client_id),
                    Some(PAGE_SURFACE_ID),
                );
            }
            elements.push(hint.into_any_element());
        }
        let Some(mut anchor) = mark.caret else {
            continue;
        };
        if let Some(code) = code_blocks.get(anchor.block_id.as_str()) {
            let Some(mut caret) = code.caret(anchor.rect) else {
                continue;
            };
            caret.x = caret.x.clamp(0.0, (layout.width - 2.0).max(0.0));
            anchor.rect = caret;
            anchor.label.x = caret.x.clamp(0.0, (layout.width - anchor.label.w).max(0.0));
        }
        if viewport.intersects(&anchor.rect) {
            let rect = screen(&anchor.rect);
            let mut caret = div()
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.w))
                .h(px(rect.h))
                .bg(mark.color);
            if viewport.fully_visible(&anchor.rect) {
                caret = caret.snapshot(
                    format_args!("page.presence.{}.caret", mark.client_id),
                    Some(PAGE_SURFACE_ID),
                );
            }
            elements.push(caret.into_any_element());
        }
        if anchor.label.w > 0.0 && viewport.intersects(&anchor.label) {
            let rect = screen(&anchor.label);
            let text = anchor.label_text;
            let mut label = div()
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.w))
                .h(px(rect.h))
                .rounded(px(4.0))
                .bg(mark.color)
                .border_1()
                .border_color(ui::black().opacity(0.2))
                .shadow(
                    [BoxShadow::new(px(0.0), px(1.0), ui::black().opacity(0.16))
                        .blur_radius(px(6.0))]
                    .into_iter()
                    .collect(),
                );
            if viewport.fully_visible(&anchor.label) {
                label = label
                    .snapshot(
                        format_args!("page.presence.{}.label", mark.client_id),
                        Some(PAGE_SURFACE_ID),
                    )
                    .snapshot_text(mark.name.as_str());
            }
            elements.push(
                label
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, cx| {
                                let origin = point(bounds.origin.x + px(3.0), bounds.origin.y);
                                let _ = text.paint(
                                    origin,
                                    px(PRESENCE_LABEL_HEIGHT),
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                            },
                        )
                        .size_full(),
                    )
                    .into_any_element(),
            );
        }
    }
    elements
}

/// Layouts with fewer blocks scan from the first block: an index costs more than it saves.
const CULL_INDEX_MIN_BLOCKS: usize = 64;
/// Layouts that keep an index at one time: split panes, synced documents and probes.
const CULL_INDEX_SLOTS: usize = 4;

/// The running maximum of the block bottoms of one layout, in block order, alongside the
/// indices of blocks with positive `code_scroll.initial_x`. A query over `[y_min, y_max]`
/// starts at the first block whose running maximum is at or below `y_min` and stops at the
/// first block starting strictly below `y_max`.
struct CullIndex {
    /// Keeping a weak reference pins the allocation so a new `Rc<FlowLayout>` never takes
    /// its address before this slot drops or is evicted.
    owner: Weak<FlowLayout>,
    len: usize,
    used: u64,
    /// Empty when a block box is not finite or a block starts above the block before it.
    /// Then each query falls back to the full slice.
    prefix_bottom: Vec<f32>,
    /// Indices in `layout.blocks` whose `body.code_scroll` has `initial_x > 0.0`.
    initial_code_scroll: Vec<usize>,
}

impl CullIndex {
    fn build(layout: &Rc<FlowLayout>, used: u64) -> Self {
        let mut prefix_bottom = Vec::with_capacity(layout.blocks.len());
        let mut initial_code_scroll = Vec::new();
        let mut max_bottom = f32::NEG_INFINITY;
        let mut previous_y = f32::NEG_INFINITY;
        let mut monotonic_finite = true;
        for (idx, block) in layout.blocks.iter().enumerate() {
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
            owner: Rc::downgrade(layout),
            len: layout.blocks.len(),
            used,
            prefix_bottom,
            initial_code_scroll,
        }
    }

    fn owns(&self, layout: &Rc<FlowLayout>) -> bool {
        self.owner.strong_count() > 0
            && std::ptr::eq(self.owner.as_ptr(), Rc::as_ptr(layout))
            && self.len == layout.blocks.len()
    }

    fn slice_for_y<'a>(&self, layout: &'a FlowLayout, y_min: f32, y_max: f32) -> &'a [FlowBlock] {
        if self.prefix_bottom.is_empty() {
            return &layout.blocks;
        }
        let start = self.prefix_bottom.partition_point(|&b| b < y_min);
        let end = layout.blocks.partition_point(|b| b.y <= y_max);
        if start >= end {
            &layout.blocks[0..0]
        } else {
            &layout.blocks[start..end]
        }
    }
}

thread_local! {
    static CULL_INDEXES: RefCell<(u64, Vec<CullIndex>)> = const { RefCell::new((0, Vec::new())) };
}

fn with_cull_index<R>(layout: &Rc<FlowLayout>, f: impl FnOnce(&CullIndex) -> R) -> R {
    CULL_INDEXES.with_borrow_mut(|(clock, indexes)| {
        *clock += 1;
        if let Some(index) = indexes.iter_mut().find(|index| index.owns(layout)) {
            index.used = *clock;
            return f(index);
        }
        let built = CullIndex::build(layout, *clock);
        let out = f(&built);
        if let Some(slot) = indexes
            .iter_mut()
            .find(|index| std::ptr::eq(index.owner.as_ptr(), Rc::as_ptr(layout)))
        {
            *slot = built;
        } else if indexes.len() < CULL_INDEX_SLOTS {
            indexes.push(built);
        } else if let Some(slot) = indexes
            .iter_mut()
            .min_by_key(|index| (index.owner.strong_count() > 0, index.used))
        {
            // A slot of a dropped layout goes first, then the least recently used one.
            *slot = built;
        }
        out
    })
}

/// The contiguous slice of `layout.blocks` that can intersect the closed vertical range
/// `[y_min, y_max]`. Returns `&layout.blocks` when the layout is short, non-monotonic, or
/// non-finite, or when either bound is non-finite.
pub(crate) fn blocks_intersecting_y(
    layout: &Rc<FlowLayout>,
    y_min: f32,
    y_max: f32,
) -> &[FlowBlock] {
    if layout.blocks.len() < CULL_INDEX_MIN_BLOCKS || !y_min.is_finite() || !y_max.is_finite() {
        return &layout.blocks;
    }
    with_cull_index(layout, |index| index.slice_for_y(layout, y_min, y_max))
}

/// Visit every block in `layout.blocks` whose `code_scroll.initial_x > 0.0`, reusing the
/// cached `CullIndex` for large layouts.
pub(crate) fn for_each_initial_code_scroll_block(
    layout: &Rc<FlowLayout>,
    mut visit: impl FnMut(&FlowBlock, super::CodeScroll),
) {
    if layout.blocks.len() < CULL_INDEX_MIN_BLOCKS {
        for block in &layout.blocks {
            if let Some(code) = block.body.code_scroll
                && code.initial_x > 0.0
            {
                visit(block, code);
            }
        }
        return;
    }
    with_cull_index(layout, |index| {
        for &idx in &index.initial_code_scroll {
            if let Some(block) = layout.blocks.get(idx)
                && let Some(code) = block.body.code_scroll
                && code.initial_x > 0.0
            {
                visit(block, code);
            }
        }
    });
}

/// The blocks that intersect `viewport`, in layout order. The result is equal to a scan
/// from the first block that stops at the first block below the viewport.
fn visible_blocks<'a>(
    layout: &'a Rc<FlowLayout>,
    viewport: &PageViewport,
) -> impl Iterator<Item = &'a FlowBlock> {
    let scroll_y = viewport.scroll_y;
    let viewport_bottom = scroll_y + viewport.height;
    let candidates = if layout.blocks.len() < CULL_INDEX_MIN_BLOCKS
        || !scroll_y.is_finite()
        || !viewport_bottom.is_finite()
    {
        &layout.blocks[..]
    } else {
        with_cull_index(layout, |index| {
            index.slice_for_y(layout, scroll_y, viewport_bottom)
        })
    };
    candidates
        .iter()
        .take_while(move |block| {
            let below = block.y >= viewport_bottom;
            !below
        })
        .filter(move |block| {
            let above = block.rect().bottom() <= scroll_y;
            !above
        })
}

/// The code blocks that `marks` touch, with their horizontal scroll in `paint`.
fn marked_code_blocks<'a>(
    layout: &'a FlowLayout,
    marks: &[PresenceMark],
    paint: &PagePaint,
) -> HashMap<&'a str, ScrolledCode> {
    let scrolled = |block: &'a FlowBlock| {
        let code = block.body.code_scroll?;
        let scroll_x = paint
            .blocks
            .get(&block.block_id)
            .map_or(0.0, |state| state.code_scroll_x)
            .clamp(0.0, code.max_x);
        Some((
            block.block_id.as_str(),
            ScrolledCode {
                block: block.rect(),
                area: code.area.translated(block.x, block.y),
                scroll_x,
            },
        ))
    };
    let mut ids = marks.iter().flat_map(|mark| {
        mark.highlights
            .iter()
            .map(|(block_id, _)| block_id.as_str())
            .chain(mark.caret.iter().map(|caret| caret.block_id.as_str()))
    });
    let Some(first) = ids.next() else {
        return HashMap::new();
    };
    if ids.clone().all(|block_id| block_id == first) {
        // With equal block IDs, the last code block wins, as in a map of all code blocks.
        return layout
            .blocks
            .iter()
            .rev()
            .find(|block| block.body.code_scroll.is_some() && block.block_id == first)
            .and_then(scrolled)
            .into_iter()
            .collect();
    }
    let wanted: HashSet<&str> = ids.chain([first]).collect();
    layout
        .blocks
        .iter()
        .filter(|block| {
            block.body.code_scroll.is_some() && wanted.contains(block.block_id.as_str())
        })
        .filter_map(scrolled)
        .collect()
}

#[cfg(test)]
mod tests {
    use ui::{Application, HeadlessPlatform, WindowOptions};

    use crate::theme::{PlaygroundTheme, register_bundled_fonts};

    use blocksuite_playground_doc::read::{BlockContent, BlockNode};

    use super::layout::tests::{large_page, layout_page};
    use super::*;

    type CollectElements = Box<dyn Fn(&Window) -> Vec<AnyElement>>;

    #[derive(Default)]
    struct ViewportProbe(Option<CollectElements>);

    impl ui::Render for ViewportProbe {
        fn render(&mut self, window: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            let elements = self
                .0
                .as_ref()
                .map_or_else(Vec::new, |collect| collect(window));
            div().relative().size_full().children(elements)
        }
    }

    #[test]
    fn remote_block_selection_paints_present_blocks_before_the_anchor_arrives() {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        let handle = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|_| ViewportProbe::default())
                })
            })
            .unwrap();
        let headless = platform.windows().pop().unwrap();
        let palette = PlaygroundTheme::Light.palette();
        for (blocks, have_p1, highlights, caret) in [
            (["p0", "p1"], false, 1, false),
            (["p1", "p0"], false, 1, true),
            (["p0", "p1"], true, 2, true),
            (["p1", "p0"], true, 2, true),
        ] {
            app.update(|cx| {
                handle
                    .update(cx, |view, window, cx| {
                        let mut page = large_page();
                        page.root.as_mut().unwrap().children[0]
                            .children
                            .truncate(if have_p1 { 2 } else { 1 });
                        let layout =
                            Rc::new(layout_page(&mut BlockFlow::new(), &page, window, None));
                        assert_eq!(layout.block("p1").is_some(), have_p1);
                        let presence = RemotePresence {
                            client_id: 99,
                            name: "Lin".into(),
                            color: palette.text_primary,
                            selection: None,
                            blocks: blocks.map(String::from).to_vec(),
                        };
                        view.0 = Some(Box::new(move |window| {
                            let marks = layout.presence_marks(
                                std::slice::from_ref(&presence),
                                &palette,
                                window,
                            );
                            let viewport = PageViewport {
                                column_x: 0.0,
                                height: 600.0,
                                scroll_y: 0.0,
                            };
                            page_elements(&layout, marks, viewport, &PagePaint::default())
                        }));
                        cx.notify();
                    })
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let elements = &window.frame_snapshot().elements;
                        assert_eq!(
                            elements
                                .keys()
                                .filter(|id| id.starts_with("page.presence.99.selection."))
                                .count(),
                            highlights
                        );
                        assert_eq!(elements.contains_key("page.presence.99.caret"), caret);
                        assert_eq!(elements.contains_key("page.presence.99.label"), caret);
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn large_page_viewport_matches_full_scan_with_folds_callouts_and_presence() {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        let handle = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|_| ViewportProbe::default())
                })
            })
            .unwrap();
        let headless = platform.windows().pop().unwrap();
        let layout = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let mut flow = BlockFlow::new();
                    flow.local_collapsed.insert("folded".into());
                    Rc::new(layout_page(&mut flow, &large_page(), window, None))
                })
                .unwrap()
        });
        assert!(layout.block("hidden").is_none());
        let callout = layout.block("callout").unwrap().rect();
        let tail = layout.block("callout-tail").unwrap().rect();
        let code = layout.block("code").unwrap().rect();
        let collect_frame = |collect: CollectElements| {
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        view.0 = Some(collect);
                        cx.notify();
                    })
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.frame_snapshot().elements.clone())
                    .unwrap()
            })
        };

        for (scroll_y, height) in [
            (0.0, callout.y),
            (callout.y, tail.y - callout.y),
            (tail.y, code.bottom() - tail.y),
            (layout.blocks[250].y + 2.0, 100.0),
            (layout.blocks.last().unwrap().rect().bottom(), 100.0),
        ] {
            let viewport = PageViewport {
                column_x: 12.0,
                scroll_y,
                height,
            };
            let expected: Vec<_> = layout
                .blocks
                .iter()
                .filter(|block| viewport.intersects(&block.rect()))
                .collect();
            let paint = PagePaint::default();
            let elements = page_elements(&layout, vec![], viewport, &paint);
            assert_eq!(elements.len(), expected.len(), "{viewport:?}");
            let rendered_layout = layout.clone();
            let actual = collect_frame(Box::new(move |_| {
                page_elements(&rendered_layout, vec![], viewport, &paint)
            }));
            let fully_visible: Vec<_> = expected
                .iter()
                .filter(|block| viewport.fully_visible(&block.rect()))
                .collect();
            assert_eq!(actual.len(), fully_visible.len(), "{viewport:?}");
            for block in fully_visible {
                let snapshot = &actual[&block.snapshot_id().to_string()];
                let rect = viewport.to_local(&block.rect());
                assert_eq!(
                    snapshot.bounds,
                    ui::SnapshotRect::new(rect.x, rect.y, rect.w, rect.h)
                );
                assert_eq!(snapshot.text.as_deref(), Some(block.body.plain.as_str()));
            }
        }

        let viewport = PageViewport {
            column_x: 12.0,
            scroll_y: code.y - PRESENCE_LABEL_HEIGHT,
            height: code.h + 2.0 * PRESENCE_LABEL_HEIGHT,
        };
        let make_marks = |layout: &FlowLayout, window: &Window| {
            let palette = PlaygroundTheme::Light.palette();
            layout.presence_marks(
                &[RemotePresence {
                    client_id: 1,
                    name: "Alex".into(),
                    color: palette.text_primary,
                    blocks: Vec::new(),
                    selection: Some(RemoteSelection {
                        from: RemotePoint {
                            block_id: "code".into(),
                            index: 0,
                            length: 2,
                        },
                        to: None,
                        reverse: false,
                    }),
                }],
                &palette,
                window,
            )
        };
        let marks = || {
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| make_marks(&layout, window))
                    .unwrap()
            })
        };
        let plain_paint = PagePaint::default();
        let empty = page_elements(&layout, vec![], viewport, &plain_paint).len();
        let marked = page_elements(&layout, marks(), viewport, &plain_paint);
        assert_eq!(marked.len(), empty + 3);
        let rendered_layout = layout.clone();
        let marked_frame = collect_frame(Box::new(move |window| {
            let marks = make_marks(&rendered_layout, window);
            page_elements(&rendered_layout, marks, viewport, &plain_paint)
        }));
        assert!(marked_frame.contains_key("page.presence.1.caret"));
        assert_eq!(
            marked_frame["page.presence.1.label"].text.as_deref(),
            Some("Alex")
        );
        let mut scrolled_paint = PagePaint::default();
        scrolled_paint.blocks.insert(
            "code".into(),
            BlockPaint {
                code_scroll_x: f32::MAX,
                ..Default::default()
            },
        );
        assert_eq!(
            page_elements(&layout, marks(), viewport, &scrolled_paint).len(),
            empty,
        );
    }

    /// The scan that `visible_blocks` replaces: from the first block, up to the first
    /// block below the viewport.
    fn linear_scan(layout: &FlowLayout, viewport: &PageViewport) -> Vec<String> {
        let viewport_bottom = viewport.scroll_y + viewport.height;
        let mut ids = Vec::new();
        for block in &layout.blocks {
            let rect = block.rect();
            if rect.y >= viewport_bottom {
                break;
            }
            if rect.bottom() <= viewport.scroll_y {
                continue;
            }
            ids.push(block.block_id.clone());
        }
        ids
    }

    fn boxes_layout(boxes: &[(f32, f32)]) -> Rc<FlowLayout> {
        let blocks = boxes
            .iter()
            .enumerate()
            .map(|(index, &(y, h))| FlowBlock {
                block_id: format!("b{index}"),
                is_title_block: false,
                x: 0.0,
                y,
                has_gutter_chevron: false,
                body: Rc::new(BlockBody {
                    kind: FlowKind::Divider,
                    width: 100.0,
                    height: h,
                    margin_top: 0.0,
                    margin_bottom: 0.0,
                    plain: String::new(),
                    text: None,
                    prefix: None,
                    code_scroll: None,
                    pdf_controls: None,
                    table_cells: Vec::new(),
                    caption_slot: None,
                    prims: Vec::new(),
                }),
            })
            .collect();
        Rc::new(FlowLayout {
            blocks,
            width: 100.0,
            height: 0.0,
            direction: ui::Direction::Ltr,
            stats: FlowStats::default(),
        })
    }

    fn rows(count: usize, row: f32) -> Vec<(f32, f32)> {
        (0..count).map(|index| (index as f32 * row, row)).collect()
    }

    fn assert_matches_linear_scan(name: &str, layout: &Rc<FlowLayout>) {
        let end = layout
            .blocks
            .last()
            .map_or(0.0, |block| block.rect().bottom());
        let middle = layout
            .blocks
            .get(layout.blocks.len() / 2)
            .map_or(0.0, |block| block.y);
        let tops = [
            f32::NEG_INFINITY,
            -1.0e4,
            -5000.0,
            -0.5,
            0.0,
            1.0,
            23.9,
            24.0,
            12_600.0,
            13_199.0,
            middle,
            middle + 0.5,
            end - 100.0,
            end,
            end + 1.0,
            f32::INFINITY,
            f32::NAN,
        ];
        let heights = [0.0, 1.0, 100.0, 800.0, -50.0, f32::INFINITY, f32::NAN];
        for scroll_y in tops {
            for height in heights {
                let viewport = PageViewport {
                    column_x: 0.0,
                    height,
                    scroll_y,
                };
                let culled: Vec<_> = visible_blocks(layout, &viewport)
                    .map(|block| block.block_id.clone())
                    .collect();
                assert_eq!(
                    culled,
                    linear_scan(layout, &viewport),
                    "{name} {viewport:?}"
                );
            }
        }
    }

    #[test]
    fn visible_blocks_match_linear_scan_for_odd_boxes_and_index_eviction() {
        let wrapped = {
            // A tall parent box over the short boxes of its children.
            let mut boxes = rows(1000, 24.0);
            boxes[500].1 = 24.0 * 50.0;
            boxes
        };
        let folded = rows(1000, 24.0)
            .into_iter()
            .enumerate()
            .map(|(index, (y, h))| (y, if index % 3 == 0 { 0.0 } else { h }))
            .collect::<Vec<_>>();
        let negative = rows(1000, 24.0)
            .into_iter()
            .enumerate()
            .map(|(index, (y, h))| (y - 5000.0, if index % 7 == 0 { -10.0 } else { h }))
            .collect::<Vec<_>>();
        let unordered = {
            let mut boxes = rows(1000, 24.0);
            boxes.swap(600, 601);
            boxes
        };
        let not_finite = {
            let mut boxes = rows(1000, 24.0);
            boxes[700].0 = f32::NAN;
            boxes[10].1 = f32::INFINITY;
            boxes
        };
        let cases: [(&str, Vec<(f32, f32)>, bool); 8] = [
            ("short", rows(10, 24.0), false),
            (
                "below_threshold",
                rows(CULL_INDEX_MIN_BLOCKS - 1, 24.0),
                false,
            ),
            ("rows", rows(10_000, 24.0), true),
            ("wrapped", wrapped, true),
            ("folded", folded, true),
            ("negative", negative, true),
            ("unordered", unordered, false),
            ("not_finite", not_finite, false),
        ];
        for (name, boxes, indexed) in cases {
            let layout = boxes_layout(&boxes);
            assert_matches_linear_scan(name, &layout);
            let built = CULL_INDEXES.with_borrow(|(_, indexes)| {
                indexes
                    .iter()
                    .find(|index| index.owns(&layout))
                    .map(|index| !index.prefix_bottom.is_empty())
            });
            let expected = (layout.blocks.len() >= CULL_INDEX_MIN_BLOCKS).then_some(indexed);
            assert_eq!(built, expected, "{name}");
        }

        // Five live layouts share four slots. A dropped layout gives its slot first. A
        // new layout at a reused address gets its own index.
        let mut layouts: Vec<_> = (0..5)
            .map(|shift| {
                let boxes: Vec<_> = rows(2000, 24.0)
                    .into_iter()
                    .map(|(y, h)| (y + shift as f32 * 7.0, h + shift as f32))
                    .collect();
                boxes_layout(&boxes)
            })
            .collect();
        for round in 0..3 {
            for (slot, layout) in layouts.iter().enumerate() {
                assert_matches_linear_scan(&format!("round {round} layout {slot}"), layout);
            }
        }
        for slot in 0..layouts.len() {
            layouts[slot] = boxes_layout(&rows(2000, 48.0 + slot as f32));
            assert_matches_linear_scan(&format!("rebuilt {slot}"), &layouts[slot]);
        }
        for size in [2000, 2000, 1999] {
            drop(layouts.pop());
            let layout = boxes_layout(&rows(size, 30.0));
            assert_matches_linear_scan(&format!("reused {size}"), &layout);
            layouts.push(layout);
        }
        CULL_INDEXES.with_borrow(|(_, indexes)| {
            assert!(indexes.len() <= CULL_INDEX_SLOTS);
            assert!(
                indexes
                    .iter()
                    .all(|index| index.prefix_bottom.len() <= index.len)
            );
        });
    }

    type MarkGeometry = (Vec<(String, FlowRect)>, String, FlowRect);

    /// The resolution that `presence_marks` replaces: through a list of the text blocks.
    fn text_block_scan(layout: &FlowLayout, presences: &[RemotePresence]) -> Vec<MarkGeometry> {
        let text_blocks: Vec<(&FlowBlock, &FlowText)> = layout
            .blocks
            .iter()
            .filter_map(|block| block.body.text.as_ref().map(|text| (block, text)))
            .collect();
        let find = |block_id: &str| {
            text_blocks
                .iter()
                .position(|(block, _)| block.block_id == block_id)
        };
        let mut marks = Vec::new();
        for presence in presences {
            let Some(selection) = &presence.selection else {
                continue;
            };
            let Some(from_index) = find(&selection.from.block_id) else {
                continue;
            };
            let to_index = selection
                .to
                .as_ref()
                .and_then(|to| find(&to.block_id))
                .filter(|to_index| *to_index > from_index);
            let mut highlights = Vec::new();
            let mut cover = |position: usize, start: usize, end: usize| {
                let (block, text) = text_blocks[position];
                for (line, x0, x1) in text.layout.selection_spans(start, end) {
                    let left = (block.x + text.x + x0).floor();
                    let raw_right = (block.x + text.x + x1).ceil();
                    let right = if block.body.code_scroll.is_some() {
                        raw_right
                    } else {
                        raw_right.min(layout.width)
                    };
                    highlights.push((
                        block.block_id.clone(),
                        FlowRect::new(
                            left,
                            block.y + text.y + line as f32 * text.layout.line_height(),
                            (right - left).max(0.0),
                            text.layout.line_height(),
                        ),
                    ));
                }
            };
            let from_end = selection.from.index.saturating_add(selection.from.length);
            cover(from_index, selection.from.index, from_end);
            if let (Some(to_index), Some(to)) = (to_index, &selection.to) {
                for between in from_index + 1..to_index {
                    cover(between, 0, usize::MAX);
                }
                cover(to_index, to.index, to.index.saturating_add(to.length));
            }
            let (caret_position, caret_offset) = if selection.reverse {
                (from_index, selection.from.index)
            } else {
                match (to_index, &selection.to) {
                    (Some(to_index), Some(to)) => (to_index, to.index.saturating_add(to.length)),
                    _ => (from_index, from_end),
                }
            };
            let (block, text) = text_blocks[caret_position];
            let (caret_x, caret_line) = text.layout.caret(caret_offset);
            let raw_caret_x = (block.x + text.x + caret_x - 1.0).round();
            let caret = FlowRect::new(
                if block.body.code_scroll.is_some() {
                    raw_caret_x
                } else {
                    raw_caret_x.clamp(0.0, (layout.width - 2.0).max(0.0))
                },
                block.y + text.y + caret_line as f32 * text.layout.line_height(),
                2.0,
                text.layout.line_height(),
            );
            marks.push((highlights, block.block_id.clone(), caret));
        }
        marks
    }

    fn presence(client_id: u64, from: &str, to: Option<&str>, reverse: bool) -> RemotePresence {
        let point = |block_id: &str, index: usize| RemotePoint {
            block_id: block_id.into(),
            index,
            length: 1,
        };
        RemotePresence {
            client_id,
            name: format!("Peer {client_id}"),
            color: PlaygroundTheme::Light.palette().text_primary,
            blocks: Vec::new(),
            selection: Some(RemoteSelection {
                from: point(from, 0),
                to: to.map(|to| point(to, 0)),
                reverse,
            }),
        }
    }

    #[test]
    fn presence_marks_and_marked_code_blocks_match_text_block_scan() {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .unwrap();
            handle
                .update(cx, |_, window, _| {
                    let mut page = large_page();
                    let note = &mut page.root.as_mut().unwrap().children[0];
                    note.children.insert(
                        12,
                        BlockNode {
                            id: "divider".into(),
                            flavour: "affine:divider".into(),
                            version: Some(1),
                            content: BlockContent::Divider,
                            props: Default::default(),
                            children: vec![],
                        },
                    );
                    let mut flow = BlockFlow::new();
                    let layout = layout_page(&mut flow, &page, window, None);
                    assert!(layout.block("divider").unwrap().body.text.is_none());
                    assert!(layout.block("code").unwrap().body.code_scroll.is_some());
                    let palette = PlaygroundTheme::Light.palette();
                    let geometry = |marks: &[PresenceMark]| -> Vec<MarkGeometry> {
                        marks
                            .iter()
                            .map(|mark| {
                                let caret = mark.caret.as_ref().unwrap();
                                (mark.highlights.clone(), caret.block_id.clone(), caret.rect)
                            })
                            .collect()
                    };

                    let mut idle = presence(9, "p10", None, false);
                    idle.selection = None;
                    for presences in [vec![], vec![idle.clone(), idle]] {
                        assert!(
                            layout
                                .presence_marks(&presences, &palette, window)
                                .is_empty()
                        );
                    }

                    let ends: [(&str, Option<&str>); 11] = [
                        ("p10", None),
                        ("p10", Some("p20")),
                        ("p20", Some("p10")),
                        ("p10", Some("p10")),
                        ("p10", Some("missing")),
                        ("missing", Some("p10")),
                        ("divider", Some("p20")),
                        ("p10", Some("divider")),
                        ("p3", Some("callout-tail")),
                        ("p0", Some("code")),
                        ("code", None),
                    ];
                    let mut all = Vec::new();
                    for (index, (from, to)) in ends.into_iter().enumerate() {
                        for reverse in [false, true] {
                            let one = [presence(index as u64, from, to, reverse)];
                            let marks = layout.presence_marks(&one, &palette, window);
                            let expected = text_block_scan(&layout, &one);
                            assert_eq!(geometry(&marks), expected, "{from} {to:?} {reverse}");
                            all.extend(one);
                        }
                    }
                    let marks = layout.presence_marks(&all, &palette, window);
                    assert_eq!(geometry(&marks), text_block_scan(&layout, &all));

                    // The code blocks the marks touch, as a map of all code blocks has them.
                    let mut paint = PagePaint::default();
                    paint.blocks.insert(
                        "code".into(),
                        BlockPaint {
                            code_scroll_x: 30.0,
                            ..Default::default()
                        },
                    );
                    let all_code: HashMap<&str, ScrolledCode> = layout
                        .blocks
                        .iter()
                        .filter_map(|block| {
                            let scroll_x = paint
                                .blocks
                                .get(&block.block_id)
                                .map_or(0.0, |state| state.code_scroll_x);
                            let code = block.body.code_scroll?;
                            Some((
                                block.block_id.as_str(),
                                ScrolledCode {
                                    block: block.rect(),
                                    area: code.area.translated(block.x, block.y),
                                    scroll_x: scroll_x.clamp(0.0, code.max_x),
                                },
                            ))
                        })
                        .collect();
                    for (name, presences) in [
                        ("none", vec![]),
                        ("code only", vec![presence(1, "code", None, false)]),
                        ("text only", vec![presence(1, "p10", None, false)]),
                        ("across code", vec![presence(1, "p0", Some("code"), false)]),
                        ("all marks", all.clone()),
                    ] {
                        let marks = layout.presence_marks(&presences, &palette, window);
                        let touched: HashSet<&str> = marks
                            .iter()
                            .flat_map(|mark| {
                                mark.highlights
                                    .iter()
                                    .map(|(block_id, _)| block_id.as_str())
                                    .chain(mark.caret.iter().map(|caret| caret.block_id.as_str()))
                            })
                            .collect();
                        let expected: HashMap<_, _> = all_code
                            .iter()
                            .filter(|(block_id, _)| touched.contains(*block_id))
                            .map(|(block_id, code)| (*block_id, *code))
                            .collect();
                        assert_eq!(
                            marked_code_blocks(&layout, &marks, &paint),
                            expected,
                            "{name}"
                        );
                    }
                })
                .unwrap();
        });
    }

    fn linear_intersecting_y(layout: &FlowLayout, y_min: f32, y_max: f32) -> Vec<&str> {
        layout
            .blocks
            .iter()
            .filter(|b| b.rect().bottom() >= y_min && b.y <= y_max)
            .map(|b| b.block_id.as_str())
            .collect()
    }

    #[test]
    fn blocks_intersecting_y_matches_full_scan_bounds_and_shifted_layouts() {
        // Pre-Rc in-place coordinate shift (matching PageSlotHeights::make_room before Rc::new).
        let mut shifted = Rc::try_unwrap(boxes_layout(&rows(2000, 24.0)))
            .ok()
            .unwrap();
        let shift_from = 1200;
        let delta = 480.0;
        for block in &mut shifted.blocks[shift_from..] {
            block.y += delta;
        }
        let shifted = Rc::new(shifted);
        for (label, y_min, y_max) in [
            ("old gap below shift", 28_800.0, 29_279.0),
            ("first shifted block top boundary", 29_280.0, 29_280.0),
            ("shifted tail", 48_000.0, 48_500.0),
        ] {
            let got: Vec<_> = FlowLayout::blocks_intersecting_y(&shifted, y_min, y_max)
                .iter()
                .filter(|b| b.rect().bottom() >= y_min && b.y <= y_max)
                .map(|b| b.block_id.as_str())
                .collect();
            assert_eq!(
                got,
                linear_intersecting_y(&shifted, y_min, y_max),
                "{label}"
            );
        }

        // Closed-interval endpoints, tall nested containers, and non-monotonic layouts.
        let mut nested_boxes = rows(200, 24.0);
        nested_boxes[80].1 = 600.0;
        let mut non_mono_boxes = rows(200, 24.0);
        non_mono_boxes.swap(110, 111);
        for (name, layout) in [
            ("nested_parent", boxes_layout(&nested_boxes)),
            ("non_monotonic", boxes_layout(&non_mono_boxes)),
        ] {
            for (y_min, y_max) in [
                (0.0, 0.0),
                (24.0, 24.0),
                (1920.0, 1920.0),
                (2100.0, 2200.0),
                (2630.0, 2670.0),
                (-10.0, 5000.0),
            ] {
                let got: Vec<_> = FlowLayout::blocks_intersecting_y(&layout, y_min, y_max)
                    .iter()
                    .filter(|b| b.rect().bottom() >= y_min && b.y <= y_max)
                    .map(|b| b.block_id.as_str())
                    .collect();
                assert_eq!(
                    got,
                    linear_intersecting_y(&layout, y_min, y_max),
                    "{name} [{y_min}, {y_max}]"
                );
            }
        }

        // Initial horizontal code-scroll cache across 0-hit, multi-hit, and non-monotonic layouts.
        let mut _kept_layouts = Vec::new();
        for (name, len, hits, swap_pair) in [
            ("short_empty", 10, vec![], false),
            ("short_hits", 10, vec![2, 7], false),
            ("large_empty", 200, vec![], false),
            ("large_hits", 200, vec![5, 100, 199], false),
            ("large_non_monotonic", 200, vec![3, 150], true),
        ] {
            let mut layout = boxes_layout(&rows(len, 24.0));
            let blocks = &mut Rc::get_mut(&mut layout).unwrap().blocks;
            for &idx in &hits {
                Rc::make_mut(&mut blocks[idx].body).code_scroll = Some(super::CodeScroll {
                    area: FlowRect::new(0.0, 0.0, 100.0, 20.0),
                    max_x: 200.0,
                    initial_x: 150.0,
                });
            }
            if swap_pair {
                blocks.swap(40, 41);
            }
            let expected: Vec<_> = hits.iter().map(|i| format!("b{i}")).collect();
            let mut visited = Vec::new();
            FlowLayout::for_each_initial_code_scroll_block(&layout, |b, code| {
                assert_eq!(code.initial_x, 150.0);
                visited.push(b.block_id.clone());
            });
            assert_eq!(visited, expected, "{name}");
            _kept_layouts.push(layout);
        }
    }

    #[test]
    fn cull_index_ignores_dropped_slot_even_with_same_len_and_unchanged_bounds() {
        for (case, mutated_idx, new_initial_x, new_inner_height) in [
            (
                "same_bounds_code_initial_x_change",
                90usize,
                150.0_f32,
                24.0_f32,
            ),
            ("same_outer_bounds_inner_height_compensation", 40, 0.0, 96.0),
            ("both_code_scroll_and_inner_height", 120, 180.0, 72.0),
        ] {
            let base = boxes_layout(&rows(200, 24.0));
            // Warm CULL_INDEXES via both initial-code-scroll scan and y-range lookup.
            let mut initial_before = Vec::new();
            FlowLayout::for_each_initial_code_scroll_block(&base, |b, _| {
                initial_before.push(b.block_id.clone());
            });
            assert!(initial_before.is_empty(), "{case}");
            assert_eq!(
                FlowLayout::blocks_intersecting_y(&base, 24.0 * 90.0 + 1.0, 24.0 * 90.0 + 10.0)
                    .iter()
                    .map(|b| b.block_id.as_str())
                    .collect::<Vec<_>>(),
                vec!["b90"]
            );
            drop(base);

            // Allocate a fresh Rc<FlowLayout> of the same length whose first.y, mid.y, and
            // last.bottom() match the dropped layout, while inner block state changes.
            let mut next_rows = rows(200, 24.0);
            next_rows[mutated_idx].1 = new_inner_height;
            next_rows[mutated_idx + 1].1 = 48.0 - new_inner_height.min(24.0);
            let mut fresh = boxes_layout(&next_rows);
            {
                let inner = Rc::get_mut(&mut fresh).unwrap();
                if new_initial_x > 0.0 {
                    Rc::make_mut(&mut inner.blocks[mutated_idx].body).code_scroll =
                        Some(super::CodeScroll {
                            area: FlowRect::new(0.0, 0.0, 100.0, 20.0),
                            max_x: 200.0,
                            initial_x: new_initial_x,
                        });
                }
            }

            let mut visited = Vec::new();
            FlowLayout::for_each_initial_code_scroll_block(&fresh, |b, code| {
                visited.push((b.block_id.clone(), code.initial_x));
            });
            let expected_initial = if new_initial_x > 0.0 {
                vec![(format!("b{mutated_idx}"), new_initial_x)]
            } else {
                Vec::new()
            };
            assert_eq!(visited, expected_initial, "{case} initial_code_scroll");

            let q_y = next_rows[mutated_idx].0 + new_inner_height - 2.0;
            let got: Vec<_> = FlowLayout::blocks_intersecting_y(&fresh, q_y, q_y)
                .iter()
                .filter(|b| b.rect().bottom() >= q_y && b.y <= q_y)
                .map(|b| b.block_id.as_str())
                .collect();
            assert_eq!(
                got,
                linear_intersecting_y(&fresh, q_y, q_y),
                "{case} y_slice"
            );
        }
    }

    #[test]
    fn cull_index_evicts_dropped_owner_before_older_live_slots() {
        for dropped_pos in 0..CULL_INDEX_SLOTS {
            CULL_INDEXES.with_borrow_mut(|(clock, indexes)| {
                *clock = 0;
                indexes.clear();
            });
            let mut slots: Vec<Option<Rc<FlowLayout>>> = (0..CULL_INDEX_SLOTS)
                .map(|i| Some(boxes_layout(&rows(120 + i, 24.0))))
                .collect();
            // Warm live slots first, then touch `dropped_pos` last so it is the newest MRU slot.
            for (i, layout) in slots.iter().enumerate() {
                if i != dropped_pos {
                    let _ = FlowLayout::blocks_intersecting_y(layout.as_ref().unwrap(), 0.0, 48.0);
                }
            }
            let _ =
                FlowLayout::blocks_intersecting_y(slots[dropped_pos].as_ref().unwrap(), 0.0, 48.0);

            // Drop the newest slot (`strong_count() == 0`), then insert a 5th live layout.
            slots[dropped_pos] = None;
            let fifth = boxes_layout(&rows(160, 24.0));
            let _ = FlowLayout::blocks_intersecting_y(&fifth, 0.0, 48.0);

            CULL_INDEXES.with_borrow(|(_, indexes)| {
                assert_eq!(indexes.len(), CULL_INDEX_SLOTS, "dropped_pos={dropped_pos}");
                for (i, layout) in slots.iter().enumerate() {
                    if let Some(live) = layout {
                        assert!(
                            indexes.iter().any(|idx| idx.owns(live)),
                            "dropped_pos={dropped_pos}: older live slot {i} must not be evicted"
                        );
                    }
                }
                assert!(
                    indexes.iter().any(|idx| idx.owns(&fifth)),
                    "dropped_pos={dropped_pos}: fifth live layout must occupy dropped slot"
                );
            });
        }
    }
}
