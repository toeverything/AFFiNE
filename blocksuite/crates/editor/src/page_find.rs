use std::{
    collections::HashMap,
    ops::Range,
    rc::{Rc, Weak},
};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot},
    text_search::TextSearch,
};
use ui::{AnyElement, div, prelude::*, px};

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FindUpdate {
    Unchanged,
    Query,
    Layout,
}

#[derive(Default)]
pub struct PageFind {
    page: Option<(String, u64)>,
    layout: Weak<FlowLayout>,
    query: String,
    match_case: bool,
    hits: Vec<Hit>,
    active: usize,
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
        let doc_id = &snapshot.doc_id;
        let same_page = self.page.as_ref().is_some_and(|(id, _)| id == doc_id);
        let same_query = self.query == query && self.match_case == match_case;
        let same_layout = self.layout.ptr_eq(&Rc::downgrade(layout));
        if same_page
            && same_query
            && same_layout
            && self.page.as_ref().is_some_and(|(_, rev)| *rev == revision)
        {
            return FindUpdate::Unchanged;
        }

        let query_changed = self.page.is_none() || !same_query;
        self.page = Some((doc_id.to_owned(), revision));
        self.layout = Rc::downgrade(layout);
        self.query.replace_range(.., query);
        self.match_case = match_case;
        let previous = (same_page && same_query)
            .then(|| self.hits.get(self.active).cloned())
            .flatten();
        self.hits.clear();
        if !query.is_empty() {
            let mut search = TextSearch::new(query, match_case);
            let mut tables = None;
            let mut cell_key = (String::new(), String::new());
            for (index, block) in layout.blocks.iter().enumerate() {
                if !block.body.table_cells.is_empty() {
                    let tables = tables.get_or_insert_with(|| {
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
                            .collect::<HashMap<_, _>>()
                    });
                    if let Some(table) = tables.get(block.block_id.as_str()) {
                        for (cell_index, geometry) in block.body.table_cells.iter().enumerate() {
                            cell_key.0.replace_range(.., &geometry.row_id);
                            cell_key.1.replace_range(.., &geometry.column_id);
                            if let Some(cell) = table.cells.get(&cell_key) {
                                search.matches(&cell.text.plain, |range| {
                                    self.hits.push(Hit {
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
                    continue;
                };
                if block.is_title_block && snapshot.title().is_empty() {
                    continue;
                }
                let visible_end = match (&block.body.kind, &text.layout) {
                    (FlowKind::Code, FlowTextLayout::Plain(code)) => code.laid_out_utf16_end(),
                    _ => text.plain_utf16_len,
                };
                search.matches(&block.body.plain, |range| {
                    if range.end <= visible_end {
                        self.hits.push(Hit {
                            block: index,
                            cell: None,
                            range,
                        });
                    }
                });
            }
        }
        self.active = previous
            .map(|hit| {
                self.hits
                    .partition_point(|next| {
                        (next.block, next.cell, next.range.start)
                            < (hit.block, hit.cell, hit.range.start)
                    })
                    .min(self.hits.len().saturating_sub(1))
            })
            .unwrap_or_default();
        if query_changed {
            FindUpdate::Query
        } else {
            FindUpdate::Layout
        }
    }

    pub fn count(&self) -> (usize, usize) {
        let total = self.hits.len();
        (if total == 0 { 0 } else { self.active + 1 }, total)
    }

    pub fn step(&mut self, backward: bool) {
        let total = self.hits.len();
        if total > 0 {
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

    pub fn active_rect<'a>(
        &self,
        layout: &'a FlowLayout,
    ) -> Option<(&'a FlowBlock, FlowRect, Option<FlowRect>)> {
        let hit = self.hits.get(self.active)?;
        let block = layout.blocks.get(hit.block)?;
        let rect = text_rects(block, hit).into_iter().next()?;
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
        let first = layout
            .blocks
            .partition_point(|block| block.rect().bottom() <= viewport.scroll_y);
        let end = layout
            .blocks
            .partition_point(|block| block.y < viewport.scroll_y + viewport.height);
        let first_hit = self.hits.partition_point(|hit| hit.block < first);
        let tokens = palette.theme.tokens();
        let yellow = tokens
            .color("--affine-palette-line-yellow")
            .map_or(palette.brand, hsla);
        let orange = tokens
            .color("--affine-palette-line-orange")
            .map_or(palette.brand, hsla);
        let mut result = Vec::new();
        for (index, hit) in self
            .hits
            .iter()
            .enumerate()
            .skip(first_hit)
            .take_while(|(_, hit)| hit.block < end)
        {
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
            for (line, rect) in text_rects(block, hit).into_iter().enumerate() {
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
                            format_args!("page.find.{kind}.{index}.{line}"),
                            Some(crate::block_flow::PAGE_SURFACE_ID),
                        );
                    }
                    result.push(highlight.into_any_element());
                }
            }
        }
        result
    }
}

fn text_rects(block: &FlowBlock, hit: &Hit) -> Vec<FlowRect> {
    let (layout, (x, y)) = if let Some(index) = hit.cell {
        let Some(cell) = block.body.table_cells.get(index) else {
            return Vec::new();
        };
        (&cell.text, cell.text_origin)
    } else {
        let Some(text) = block.body.text.as_ref() else {
            return Vec::new();
        };
        (&text.layout, (text.x, text.y))
    };
    let line_height = layout.line_height();
    layout
        .selection_spans(hit.range.start, hit.range.end)
        .into_iter()
        .map(|(line, start, end)| {
            FlowRect::new(
                block.x + x + start,
                block.y + y + line as f32 * line_height,
                end - start,
                line_height,
            )
        })
        .collect()
}
