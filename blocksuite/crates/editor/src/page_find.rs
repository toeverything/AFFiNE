use std::{collections::HashMap, ops::Range, rc::Rc};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot, TableData},
    session::{PageDocSession, SelectionSnapshot, TextReplacementSpans},
    text_search::TextSearch,
};
use ui::{AnyElement, div, prelude::*, px};
use unicode_segmentation::UnicodeSegmentation;
use y_octo::RelativePosition;

use crate::{
    block_flow::{
        FlowBlock, FlowKind, FlowLayout, FlowRect, FlowTextLayout, PagePaint, PageViewport,
        ScrolledCode,
    },
    theme::{Palette, hsla},
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Hit {
    block: usize,
    cell: Option<usize>,
    range: Range<usize>,
}

enum FindAnchor {
    Text {
        selection: SelectionSnapshot,
        live_range: Range<usize>,
    },
    CellEnd(RelativePosition),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FindUpdate {
    Unchanged,
    Query,
    Layout,
    Replacement,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct FindOptions {
    pub match_case: bool,
    pub whole_word: bool,
}

pub(crate) struct FindText {
    search: TextSearch,
    whole_word: bool,
    boundaries: Vec<bool>,
}

impl FindText {
    pub(crate) fn new(query: &str, options: FindOptions) -> Self {
        Self {
            search: TextSearch::new(query, options.match_case),
            whole_word: options.whole_word,
            boundaries: Vec::new(),
        }
    }

    pub(crate) fn matches(&mut self, text: &str, mut hit: impl FnMut(Range<usize>)) {
        if !self.whole_word {
            self.search.matches(text, hit);
            return;
        }
        let boundaries = &mut self.boundaries;
        let mut ready = false;
        self.search.matches_where(text, |range| {
            if !ready {
                boundaries.clear();
                boundaries.resize(text.len() + 1, false);
                let ascii = text.is_ascii();
                let mut offset = 0;
                for word in text.split_word_bounds() {
                    boundaries[offset] = true;
                    offset += if ascii {
                        word.len()
                    } else {
                        word.encode_utf16().count()
                    };
                }
                boundaries[offset] = true;
                ready = true;
            }
            let accepted = boundaries[range.start] && boundaries[range.end];
            if accepted {
                hit(range);
            }
            accepted
        });
    }
}

#[derive(Default)]
pub struct PageFind {
    page: Option<(String, u64)>,
    layout: Option<Rc<FlowLayout>>,
    query: String,
    options: FindOptions,
    title_visible: bool,
    search: Option<FindText>,
    hits: Vec<Hit>,
    block_starts: Vec<usize>,
    previous_hits: Vec<Hit>,
    previous_starts: Vec<usize>,
    active: usize,
    anchor: Option<FindAnchor>,
    replacement_end: Option<usize>,
}

impl PageFind {
    /// Refresh offsets when the query, page revision, or visible block order changes.
    pub fn sync(
        &mut self,
        snapshot: &PageSnapshot,
        revision: u64,
        layout: &Rc<FlowLayout>,
        query: &str,
        match_case: bool,
    ) -> FindUpdate {
        self.sync_with_document(
            snapshot,
            revision,
            layout,
            query,
            FindOptions {
                match_case,
                whole_word: false,
            },
            None,
        )
    }

    pub fn sync_with_document(
        &mut self,
        snapshot: &PageSnapshot,
        revision: u64,
        layout: &Rc<FlowLayout>,
        query: &str,
        options: FindOptions,
        document: Option<&PageDocSession>,
    ) -> FindUpdate {
        let doc_id = &snapshot.doc_id;
        let same_page = self.page.as_ref().is_some_and(|(id, _)| id == doc_id);
        let same_query = self.query == query && self.options == options;
        let same_layout = self
            .layout
            .as_ref()
            .is_some_and(|old| Rc::ptr_eq(old, layout));
        let replacement_end = self.replacement_end.take();
        if same_page
            && same_query
            && same_layout
            && self.page.as_ref().is_some_and(|(_, rev)| *rev == revision)
        {
            if let Some(end) = replacement_end
                && let Some(hit) = self.hits.get(self.active)
            {
                self.active = self.forward_from(hit.block, hit.cell, end);
                self.track_active(document);
                return FindUpdate::Replacement;
            }
            return FindUpdate::Unchanged;
        }

        let query_changed = self.page.is_none() || !same_query;
        if let Some((id, rev)) = &mut self.page {
            if !same_page {
                id.clone_from(doc_id);
            }
            *rev = revision;
        } else {
            self.page = Some((doc_id.clone(), revision));
        }
        if query_changed {
            self.query.replace_range(.., query);
            self.options = options;
            self.search = (!query.is_empty()).then(|| FindText::new(query, options));
        }

        let old_layout = self.layout.replace(Rc::clone(layout));
        let old_layout = old_layout.as_deref().filter(|_| same_page && same_query);
        let title_visible = !snapshot.title().is_empty();
        let same_title_visibility = self.title_visible == title_visible;
        self.title_visible = title_visible;
        let previous = old_layout.and_then(|_| self.hits.get(self.active).cloned());
        let changed = old_layout
            .filter(|_| same_title_visibility)
            .and_then(|old| single_changed_block(old, layout));
        if let Some(changed) = changed {
            if let Some(index) = changed
                && let Some(search) = &mut self.search
            {
                let mut tables = TableSearch::default();
                let mut scratch = std::mem::take(&mut self.previous_hits);
                scratch.clear();
                add_block_hits(
                    &layout.blocks[index],
                    index,
                    snapshot,
                    self.title_visible,
                    search,
                    &mut tables,
                    &mut scratch,
                );
                let old = self.block_starts[index]..self.block_starts[index + 1];
                let old_count = old.len();
                let new_count = scratch.len();
                self.hits.splice(old, scratch.drain(..));
                self.previous_hits = scratch;
                if old_count != new_count {
                    for start in &mut self.block_starts[index + 1..] {
                        *start = *start - old_count + new_count;
                    }
                }
            }
        } else {
            self.scan_layout(snapshot, layout, old_layout, same_title_visibility);
        }

        self.active = old_layout.zip(previous.as_ref()).map_or(0, |(old, hit)| {
            self.restore_active(old, hit, layout, document, replacement_end)
        });
        self.track_active(document);
        if replacement_end.is_some() && old_layout.is_some() {
            return FindUpdate::Replacement;
        }
        if query_changed {
            FindUpdate::Query
        } else {
            FindUpdate::Layout
        }
    }

    fn scan_layout(
        &mut self,
        snapshot: &PageSnapshot,
        layout: &FlowLayout,
        old_layout: Option<&FlowLayout>,
        same_title_visibility: bool,
    ) {
        std::mem::swap(&mut self.hits, &mut self.previous_hits);
        std::mem::swap(&mut self.block_starts, &mut self.previous_starts);
        self.hits.clear();
        self.block_starts.clear();
        if let Some(search) = &mut self.search {
            self.block_starts.reserve(layout.blocks.len() + 1);
            let mut old_indices = None;
            let mut tables = TableSearch::default();
            for (index, block) in layout.blocks.iter().enumerate() {
                self.block_starts.push(self.hits.len());
                let old_index = old_layout.and_then(|old| {
                    if old
                        .blocks
                        .get(index)
                        .is_some_and(|old| old.block_id == block.block_id)
                    {
                        return Some(index);
                    }
                    let indices = old_indices.get_or_insert_with(|| {
                        old.blocks
                            .iter()
                            .enumerate()
                            .map(|(index, block)| (block.block_id.as_str(), index))
                            .collect::<HashMap<_, _>>()
                    });
                    indices.get(block.block_id.as_str()).copied()
                });
                if let Some(old_index) = old_index
                    && let Some(old) = old_layout.and_then(|old| old.blocks.get(old_index))
                    && Rc::ptr_eq(&old.body, &block.body)
                    && (!block.is_title_block || same_title_visibility)
                    && let Some((&start, &end)) = self
                        .previous_starts
                        .get(old_index)
                        .zip(self.previous_starts.get(old_index + 1))
                {
                    self.hits
                        .extend(self.previous_hits[start..end].iter().map(|hit| Hit {
                            block: index,
                            cell: hit.cell,
                            range: hit.range.clone(),
                        }));
                    continue;
                }
                add_block_hits(
                    block,
                    index,
                    snapshot,
                    self.title_visible,
                    search,
                    &mut tables,
                    &mut self.hits,
                );
            }
            self.block_starts.push(self.hits.len());
        }
    }

    fn restore_active(
        &self,
        old_layout: &FlowLayout,
        hit: &Hit,
        layout: &FlowLayout,
        document: Option<&PageDocSession>,
        replacement_end: Option<usize>,
    ) -> usize {
        let old = &old_layout.blocks[hit.block];
        let Some((block, current)) = layout
            .blocks
            .get(hit.block)
            .filter(|next| next.block_id == old.block_id)
            .map(|next| (hit.block, next))
            .or_else(|| {
                layout
                    .blocks
                    .iter()
                    .enumerate()
                    .find(|(_, next)| next.block_id == old.block_id)
            })
        else {
            return self
                .hit_at_or_after(hit.block, Some(0), 0)
                .min(self.hits.len().saturating_sub(1));
        };
        if let Some(end) = replacement_end {
            return self.forward_from(block, None, end);
        }
        let cell = hit.cell.and_then(|index| {
            let old = old.body.table_cells.get(index)?;
            current
                .body
                .table_cells
                .iter()
                .position(|cell| cell.row_id == old.row_id && cell.column_id == old.column_id)
        });
        if hit.cell.is_some() && cell.is_none() {
            return self
                .hit_at_or_after(block, hit.cell, 0)
                .min(self.hits.len().saturating_sub(1));
        }
        let range = document
            .zip(self.anchor.as_ref())
            .and_then(|(page, anchor)| match anchor {
                FindAnchor::Text { selection, .. } => {
                    let resolved = page.resolve_selection_snapshot(selection).ok()??;
                    let delta = page.editable_text_delta(&current.block_id).ok()?;
                    TextReplacementSpans::new(&delta, &current.body.plain)?
                        .visible_range(resolved.anchor.1 as usize..resolved.focus.1 as usize)
                }
                FindAnchor::CellEnd(anchor) => {
                    let cell = current.body.table_cells.get(cell?)?;
                    let end = page
                        .resolve_table_cell_relative_position(
                            &current.block_id,
                            &cell.row_id,
                            &cell.column_id,
                            anchor,
                        )
                        .ok()?? as usize;
                    Some(end.saturating_sub(hit.range.len())..end)
                }
            })
            .unwrap_or_else(|| {
                if cell.is_some() {
                    hit.range.clone()
                } else {
                    shifted_range(&old.body.plain, &current.body.plain, &hit.range)
                }
            });
        let index = self.hit_at_or_after(block, cell, range.start);
        if self
            .hits
            .get(index)
            .is_some_and(|next| next.block == block && next.cell == cell && next.range == range)
        {
            return index;
        }
        if index > 0
            && let Some(previous) = self.hits.get(index - 1)
            && previous.block == block
            && previous.cell == cell
            && previous.range.end > range.start
        {
            return index - 1;
        }
        index.min(self.hits.len().saturating_sub(1))
    }

    fn hit_at_or_after(&self, block: usize, cell: Option<usize>, offset: usize) -> usize {
        self.hits.partition_point(|hit| {
            (hit.block, cell_order(hit.cell), hit.range.start) < (block, cell_order(cell), offset)
        })
    }

    fn forward_from(&self, block: usize, cell: Option<usize>, offset: usize) -> usize {
        let next = self.hit_at_or_after(block, cell, offset);
        if next < self.hits.len() { next } else { 0 }
    }

    pub fn track_active(&mut self, document: Option<&PageDocSession>) {
        self.anchor = document.and_then(|page| {
            let hit = self.hits.get(self.active)?;
            let block = self.layout.as_ref()?.blocks.get(hit.block)?;
            if let Some(cell) = hit.cell.and_then(|index| block.body.table_cells.get(index)) {
                // The cell API anchors to the preceding character. Use the end of the match.
                page.encode_table_cell_relative_position(
                    &block.block_id,
                    &cell.row_id,
                    &cell.column_id,
                    hit.range.end as u64,
                )
                .ok()?
                .map(FindAnchor::CellEnd)
            } else if block.editable() {
                let delta = page.editable_text_delta(&block.block_id).ok()?;
                let live_range = TextReplacementSpans::new(&delta, &block.body.plain)?
                    .live_range(hit.range.clone())?;
                let selection = page
                    .capture_selection_snapshot(
                        &block.block_id,
                        live_range.start as u64,
                        &block.block_id,
                        live_range.end as u64,
                    )
                    .ok()?;
                Some(FindAnchor::Text {
                    selection,
                    live_range,
                })
            } else {
                None
            }
        });
    }

    pub fn advance_after_replace(&mut self, replacement_len: usize) {
        self.replacement_end = self
            .hits
            .get(self.active)
            .map(|hit| hit.range.start + replacement_len);
    }

    pub fn count(&self) -> (usize, usize) {
        let total = self.hits.len();
        (if total == 0 { 0 } else { self.active + 1 }, total)
    }

    pub fn step(&mut self, backward: bool) {
        let total = self.hits.len();
        if total > 0 {
            self.anchor = None;
            self.active = if backward {
                self.active.checked_sub(1).unwrap_or(total - 1)
            } else {
                (self.active + 1) % total
            };
        }
    }

    pub fn replacement_hits<'find, 'layout>(
        &'find self,
        layout: &'layout FlowLayout,
        all: bool,
    ) -> impl Iterator<Item = (&'layout FlowBlock, Range<usize>, bool)> + use<'find, 'layout> {
        let hits = if all {
            &self.hits[..]
        } else {
            self.hits.get(self.active..=self.active).unwrap_or_default()
        };
        hits.iter().rev().filter_map(move |hit| {
            let block = layout.blocks.get(hit.block)?;
            Some((block, hit.range.clone(), hit.cell.is_some()))
        })
    }

    fn active_live_range(&self) -> Option<&Range<usize>> {
        match self.anchor.as_ref()? {
            FindAnchor::Text { live_range, .. } => Some(live_range),
            FindAnchor::CellEnd(_) => None,
        }
    }

    pub fn active_rect<'a>(
        &self,
        layout: &'a FlowLayout,
    ) -> Option<(&'a FlowBlock, FlowRect, Option<FlowRect>)> {
        let hit = self.hits.get(self.active)?;
        let block = layout.blocks.get(hit.block)?;
        let rect = text_rects(block, hit, self.active_live_range()).next()?;
        let cell = hit.cell.and_then(|index| block.body.table_cells.get(index));
        Some((block, rect, cell.map(|cell| cell.rect)))
    }

    pub fn highlights(
        &self,
        layout: &FlowLayout,
        viewport: PageViewport,
        paint: &PagePaint,
        palette: &Palette,
    ) -> Vec<AnyElement> {
        let visible = self.visible_hits(layout, viewport);
        let tokens = palette.theme.tokens();
        let yellow = tokens
            .color("--affine-palette-line-yellow")
            .map_or(palette.brand, hsla);
        let orange = tokens
            .color("--affine-palette-line-orange")
            .map_or(palette.brand, hsla);
        let mut result = Vec::new();
        for index in visible {
            let hit = &self.hits[index];
            let Some(block) = layout.blocks.get(hit.block) else {
                continue;
            };
            let scroll = block.body.code_scroll.map(|code| ScrolledCode {
                block: block.rect(),
                area: code.area.translated(block.x, block.y),
                scroll_x: paint
                    .blocks
                    .get(&block.block_id)
                    .map_or(code.initial_x, |state| state.code_scroll_x)
                    .clamp(0.0, code.max_x),
            });
            let active = index == self.active;
            let color = if active {
                orange.opacity(0.55)
            } else {
                yellow.opacity(0.26)
            };
            let live_range = active.then(|| self.active_live_range()).flatten();
            for (line, rect) in text_rects(block, hit, live_range).enumerate() {
                let rect = match scroll {
                    Some(scrolled) => scrolled.span(rect),
                    None => Some(rect),
                };
                if let Some(rect) = rect.filter(|rect| viewport.intersects(rect)) {
                    let local = viewport.to_local(&rect);
                    let mut highlight = div()
                        .absolute()
                        .left(px(local.x))
                        .top(px(local.y + 1.0))
                        .w(px(local.w))
                        .h(px((local.h - 2.0).max(1.0)))
                        .rounded(px(2.0))
                        .bg(color);
                    if viewport.fully_visible(&rect)
                        && rect.x >= 0.0
                        && rect.right() <= layout.width
                    {
                        let kind = if active { "current" } else { "match" };
                        highlight = highlight.snapshot(
                            ui::snap_id!("page.find.{kind}.{index}.{line}"),
                            Some(ui::snap_id!("{}", crate::block_flow::PAGE_SURFACE_ID)),
                        );
                    }
                    result.push(highlight.into_any_element());
                }
            }
        }
        result
    }

    fn visible_hits(&self, layout: &FlowLayout, viewport: PageViewport) -> Range<usize> {
        let top = viewport.scroll_y;
        let bottom = top + viewport.height;
        let first = layout
            .blocks
            .partition_point(|block| block.rect().bottom() <= top);
        let end = layout.blocks.partition_point(|block| block.y < bottom);
        let start_at = |block| {
            self.block_starts
                .get(block)
                .copied()
                .unwrap_or(self.hits.len())
        };
        let mut start = start_at(first);
        let mut stop = start_at(end);
        if start >= stop {
            return start..start;
        }

        // Cells in a row share the same top and bottom. Each row starts at the end of the last.
        let first_block = &layout.blocks[first];
        let cells = &first_block.body.table_cells;
        // At large coordinates, rounding can make a text span extend below its cell.
        if !cells.is_empty()
            && first_block.y < top
            && first_block.rect().bottom() <= (1 << f32::MANTISSA_DIGITS) as f32
        {
            start += self.hits[start..start_at(first + 1)].partition_point(|hit| {
                hit.cell
                    .and_then(|index| cells.get(index))
                    .is_some_and(|cell| first_block.y + cell.rect.bottom() <= top)
            });
        }

        let last_block = &layout.blocks[end - 1];
        let cells = &last_block.body.table_cells;
        if !cells.is_empty() && last_block.rect().bottom() > bottom {
            let last_start = start_at(end - 1);
            stop = last_start
                + self.hits[last_start..stop].partition_point(|hit| {
                    hit.cell
                        .and_then(|index| cells.get(index))
                        .is_some_and(|cell| last_block.y + cell.rect.y < bottom)
                });
        }
        start..stop
    }
}

// A layout pass reuses the body of every block that is unchanged.
fn single_changed_block(old: &FlowLayout, new: &FlowLayout) -> Option<Option<usize>> {
    if old.blocks.len() != new.blocks.len() {
        return None;
    }
    let mut changed = None;
    for (index, (old, new)) in old.blocks.iter().zip(&new.blocks).enumerate() {
        if old.block_id != new.block_id {
            return None;
        }
        if !Rc::ptr_eq(&old.body, &new.body) && changed.replace(index).is_some() {
            return None;
        }
    }
    Some(changed)
}

#[derive(Default)]
struct TableSearch<'a> {
    tables: Option<HashMap<&'a str, &'a TableData>>,
    key: (String, String),
}

fn add_block_hits<'a>(
    block: &FlowBlock,
    index: usize,
    snapshot: &'a PageSnapshot,
    title_visible: bool,
    search: &mut FindText,
    tables: &mut TableSearch<'a>,
    hits: &mut Vec<Hit>,
) {
    if !block.body.table_cells.is_empty() {
        let table_map = tables.tables.get_or_insert_with(|| {
            snapshot
                .root
                .iter()
                .flat_map(BlockNode::walk)
                .filter_map(|node| {
                    let BlockContent::Table(table) = &node.content else {
                        return None;
                    };
                    Some((node.id.as_str(), table))
                })
                .collect()
        });
        if let Some(table) = table_map.get(block.block_id.as_str()) {
            for (cell_index, geometry) in block.body.table_cells.iter().enumerate() {
                tables.key.0.replace_range(.., &geometry.row_id);
                tables.key.1.replace_range(.., &geometry.column_id);
                if let Some(cell) = table.cells.get(&tables.key) {
                    search.matches(&cell.text.plain, |range| {
                        hits.push(Hit {
                            block: index,
                            cell: Some(cell_index),
                            range,
                        });
                    });
                }
            }
        }
    }
    let Some(text) = block.body.text.as_ref() else {
        return;
    };
    if block.is_title_block && !title_visible {
        return;
    }
    let visible_end = match (&block.body.kind, &text.layout) {
        (FlowKind::Code, FlowTextLayout::Plain(code)) => code.laid_out_utf16_end(),
        _ => text.plain_utf16_len,
    };
    search.matches(&block.body.plain, |range| {
        if range.end <= visible_end {
            hits.push(Hit {
                block: index,
                cell: None,
                range,
            });
        }
    });
}

fn cell_order(cell: Option<usize>) -> usize {
    cell.unwrap_or(usize::MAX)
}

fn shifted_range(old: &str, new: &str, range: &Range<usize>) -> Range<usize> {
    if old == new {
        return range.clone();
    }
    let prefix_bytes: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(old, new)| old == new)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    let (old_tail, new_tail) = (&old[prefix_bytes..], &new[prefix_bytes..]);
    let prefix = old[..prefix_bytes].encode_utf16().count();
    if range.end <= prefix {
        return range.clone();
    }
    let old_len = old_tail.encode_utf16().count();
    let new_len = new_tail.encode_utf16().count();
    let suffix: usize = old_tail
        .chars()
        .rev()
        .zip(new_tail.chars().rev())
        .take_while(|(old, new)| old == new)
        .map(|(ch, _)| ch.len_utf16())
        .sum();
    if range.start >= prefix + old_len - suffix {
        let old_suffix = prefix + old_len - suffix;
        let new_suffix = prefix + new_len - suffix;
        return new_suffix + (range.start - old_suffix)..new_suffix + (range.end - old_suffix);
    }
    range.clone()
}

fn text_rects<'a>(
    block: &'a FlowBlock,
    hit: &'a Hit,
    live_range: Option<&'a Range<usize>>,
) -> impl Iterator<Item = FlowRect> + 'a {
    let text = if let Some(index) = hit.cell {
        block
            .body
            .table_cells
            .get(index)
            .map(|cell| (&cell.text, cell.text_origin))
    } else {
        block
            .body
            .text
            .as_ref()
            .map(|text| (&text.layout, (text.x, text.y)))
    };
    text.into_iter().flat_map(move |(layout, (x, y))| {
        let line_height = layout.line_height();
        let range = match layout {
            FlowTextLayout::Rich(_) => live_range.unwrap_or(&hit.range),
            FlowTextLayout::Plain(_) => &hit.range,
        };
        layout
            .selection_spans(range.start, range.end)
            .into_iter()
            .map(move |(line, start, end)| {
                FlowRect::new(
                    block.x + x + start,
                    block.y + y + line as f32 * line_height,
                    end - start,
                    line_height,
                )
            })
    })
}

#[cfg(test)]
mod tests {
    use super::shifted_range;

    #[test]
    fn page_find_maps_unchanged_utf16_ranges_through_text_edits() {
        for (old, new, range, expected) in [
            ("a hit", "a 🐈 hit", 2..5, 5..8),
            ("a 🐈 hit", "a hit", 5..8, 2..5),
            ("hit or miss", "hit or draw", 0..3, 0..3),
            ("hit or miss", "win or miss", 0..3, 0..3),
        ] {
            assert_eq!(shifted_range(old, new, &range), expected);
        }
    }
}
