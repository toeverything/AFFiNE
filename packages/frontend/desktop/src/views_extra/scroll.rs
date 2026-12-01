use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
};

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    AnyElement, App, AvailableSpace, ElementId, InteractiveElement, IntoElement, ParentElement,
    Pixels, RenderOnce, Styled, TextStyle, Window, canvas, div, px,
};

use ui_kit::{ScrollAnchor, VirtualList, VirtualListMetrics, VirtualWindow};

use crate::doc_store::{DesktopDocMeta, DocViews};

pub(super) fn vertical_scroll(
    id: impl Into<ElementId>,
    content: impl IntoElement,
) -> impl IntoElement {
    ui::ViewElement::new(ScrollView {
        id: id.into(),
        content: content.into_any_element(),
    })
}

struct ScrollView {
    id: ElementId,
    content: AnyElement,
}

impl RenderOnce for ScrollView {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let scroll = window.use_keyed_state(self.id.clone(), app, |_, _| 0.0_f32);
        let offset = *scroll.read(app);
        let measured = Rc::new(Cell::new(0.0_f32));
        let wheel_scroll = scroll.clone();
        let wheel_limit = Rc::clone(&measured);
        let measure = canvas(
            move |bounds, window, app| {
                let visible_height: f32 = window.content_mask().bounds.size.height.into();
                let content_height: f32 = bounds.size.height.into();
                let limit = (content_height - visible_height).max(0.0);
                measured.set(limit);
                if offset > limit {
                    window.defer(app, move |_, app| {
                        scroll.update(app, |offset, cx| {
                            if *offset > limit {
                                *offset = limit;
                                cx.notify();
                            }
                        });
                    });
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0();

        div()
            .id(self.id)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .on_scroll(move |event, _, app| {
                wheel_scroll.update(app, |offset, cx| {
                    let (_, dy) = wheel_delta(event, 0.0);
                    let mut axis = ScrollAxis::new(*offset, wheel_limit.get());
                    if axis.apply(dy) {
                        *offset = axis.offset;
                        cx.stop_propagation();
                        cx.notify();
                    }
                });
            })
            .child(
                div()
                    .relative()
                    .top(px(-offset))
                    .flex_shrink(0.0)
                    .w_full()
                    .child(self.content)
                    .child(measure),
            )
    }
}

pub(super) fn doc_identity(id: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct DocRowKey {
    pub(super) id: String,
    /// The key of the group that shows the document, for its snapshot surface. A document can
    /// show in more than one group. Builds without snapshot support keep nothing.
    pub(super) group: ui::harness::SnapshotStorage<String>,
    content: u64,
    /// The key fills a row of its own, as a group header does in a grid.
    full_width: bool,
}

impl DocRowKey {
    pub(super) fn overview(id: String, index: usize) -> Self {
        Self {
            id,
            group: Default::default(),
            content: index as u64,
            full_width: false,
        }
    }

    pub(super) fn overview_heading() -> Self {
        Self::overview(String::new(), usize::MAX)
    }

    pub(super) fn overview_index(&self) -> Option<usize> {
        let index = self.content as usize;
        (index != usize::MAX).then_some(index)
    }

    pub(super) fn explorer(doc: &DesktopDocMeta, views: &DocViews) -> Self {
        let mut tags = DefaultHasher::new();
        for tag in &doc.tags {
            (tag.as_str(), views.tag_label(tag)).hash(&mut tags);
        }
        Self::new(
            doc,
            (
                tags.finish(),
                &doc.summary,
                doc.default_mode == affine_store::directory::DocMode::Page,
            ),
        )
    }

    pub(super) fn trash(doc: &DesktopDocMeta) -> Self {
        Self::new(doc, ())
    }

    pub(super) fn full_width(self) -> Self {
        Self {
            full_width: true,
            ..self
        }
    }

    pub(super) fn in_group(self, group: &str) -> Self {
        Self {
            group: std::array::from_fn(|_| group.to_string()),
            ..self
        }
    }

    fn new(doc: &DesktopDocMeta, content: impl Hash) -> Self {
        let mut hasher = DefaultHasher::new();
        (&doc.title, doc.updated_at_ms, content).hash(&mut hasher);
        Self {
            id: doc.id.clone(),
            group: Default::default(),
            content: hasher.finish(),
            full_width: false,
        }
    }
}

/// The desktop `Masonry` metrics of the web docs explorer: the minimum card width, the gap between
/// grid cards, the card height to width ratio, the gap between list rows, and the gap around group
/// headers.
const GRID_MIN_WIDTH: f32 = 220.0;
const GRID_GAP: f32 = 24.0;
const GRID_RATIO: f32 = 1.26;
const LIST_GAP: f32 = 12.0;
const GROUP_GAP: f32 = 12.0;
const LIST_ROW_HEIGHT: f32 = 42.0;
pub(super) const TRASH_ROW_HEIGHT: f32 = LIST_ROW_HEIGHT;
const OVERVIEW_HEADING_HEIGHT: f32 = 130.0;

/// The number of grid columns for an available width. Like the web `calcColumns`, the minimum
/// widths and the gaps of all columns stay strictly narrower than the available width, and a
/// narrow pane keeps one column.
pub(super) fn grid_columns(available: f32) -> usize {
    // The cast takes NaN to zero and saturates an infinite width.
    let columns = ((available + GRID_GAP) / (GRID_MIN_WIDTH + GRID_GAP)).ceil() as usize;
    columns.saturating_sub(1).clamp(1, 64)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum RowStyle {
    List { selecting: bool },
    Grid { selecting: bool },
    Trash,
    Overview { create_form: bool },
}

impl RowStyle {
    fn gap(self) -> f32 {
        match self {
            Self::List { .. } => LIST_GAP,
            Self::Grid { .. } => GRID_GAP,
            Self::Trash | Self::Overview { .. } => 0.0,
        }
    }

    fn bottom_padding(self) -> f32 {
        if self == Self::Trash { 0.0 } else { 20.0 }
    }
}

/// The columns of a row and the size of each grid card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RowTrack {
    pub(super) columns: usize,
    pub(super) item_width: f32,
    pub(super) item_height: f32,
}

/// The keys of one row and the gap above it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RowSpan {
    start: usize,
    end: usize,
    gap: f32,
}

/// Puts each full-width key in a row of its own and packs the other keys into rows of `columns`.
fn partition(documents: &[DocRowKey], columns: usize, gap: f32) -> Vec<RowSpan> {
    let mut spans: Vec<RowSpan> = Vec::with_capacity(documents.len().div_ceil(columns));
    let mut start = 0;
    while start < documents.len() {
        let end = if documents[start].full_width {
            start + 1
        } else {
            documents[start..]
                .iter()
                .take(columns)
                .position(|key| key.full_width)
                .map_or((start + columns).min(documents.len()), |offset| {
                    start + offset
                })
        };
        let gap = match spans.last() {
            None => 0.0,
            Some(previous)
                if documents[start].full_width || documents[previous.start].full_width =>
            {
                GROUP_GAP
            }
            Some(_) => gap,
        };
        spans.push(RowSpan { start, end, gap });
        start = end;
    }
    spans
}

#[derive(PartialEq)]
pub(super) struct RowGeometry {
    pub(super) width: Pixels,
    pub(super) rem: Pixels,
    pub(super) scale: f32,
    pub(super) text: TextStyle,
    pub(super) style: RowStyle,
}

impl RowGeometry {
    fn track(&self) -> RowTrack {
        let width = f32::from(self.width);
        let columns = if matches!(self.style, RowStyle::Grid { .. }) {
            grid_columns(width)
        } else {
            1
        };
        let item_width = ((width - (columns - 1) as f32 * GRID_GAP) / columns as f32).max(0.0);
        RowTrack {
            columns,
            item_width,
            item_height: item_width * GRID_RATIO,
        }
    }

    fn estimate(&self) -> f32 {
        match self.style {
            RowStyle::List { .. } => LIST_ROW_HEIGHT + LIST_GAP,
            RowStyle::Grid { .. } => self.track().item_height + GRID_GAP,
            RowStyle::Trash => TRASH_ROW_HEIGHT,
            RowStyle::Overview { .. } => 54.0,
        }
    }
}

pub(super) struct RowLayout {
    documents: Rc<Vec<DocRowKey>>,
    spans: Rc<Vec<RowSpan>>,
    geometry: Option<RowGeometry>,
    list: VirtualList,
    measured: Vec<bool>,
    first_unmeasured: usize,
    scroll: f32,
    wheel: Vec<f32>,
    pending_anchor: Option<ScrollAnchor>,
}

impl Default for RowLayout {
    fn default() -> Self {
        Self {
            documents: Rc::new(Vec::new()),
            spans: Rc::new(Vec::new()),
            geometry: None,
            list: VirtualList::fixed(0, 0.0),
            measured: Vec::new(),
            first_unmeasured: 0,
            scroll: 0.0,
            wheel: Vec::new(),
            pending_anchor: None,
        }
    }
}

impl RowLayout {
    pub(super) fn configure(
        &mut self,
        documents: impl Into<Rc<Vec<DocRowKey>>>,
        geometry: RowGeometry,
    ) {
        let documents = documents.into();
        let same_geometry = self.geometry.as_ref() == Some(&geometry);
        if same_geometry {
            if Rc::ptr_eq(&self.documents, &documents) {
                return;
            }
            if *self.documents == *documents {
                self.documents = documents;
                return;
            }
        }

        let spans = partition(&documents, geometry.track().columns, geometry.style.gap());
        let anchor = self.list.capture_anchor(self.scroll).and_then(|anchor| {
            let positions: HashMap<_, _> = spans
                .iter()
                .enumerate()
                .flat_map(|(index, span)| {
                    documents[span.start..span.end]
                        .iter()
                        .map(move |key| (&key.id, index))
                })
                .collect();
            let old = self.spans.get(anchor.index)?;
            let (before, from_start) = self.documents.split_at(old.start);
            let (row, after) = from_start.split_at(old.end - old.start);
            let locate = |key: &DocRowKey| positions.get(&key.id).copied();
            row.iter()
                .find_map(locate)
                .map(|index| ScrollAnchor { index, ..anchor })
                .or_else(|| {
                    after
                        .iter()
                        .chain(before.iter().rev())
                        .find_map(locate)
                        .map(|index| ScrollAnchor {
                            index,
                            offset_in_item: 0.0,
                        })
                })
        });
        let estimate = geometry.estimate();
        let row_count = spans.len();
        let mut measured = vec![false; row_count];
        self.list = if let RowStyle::Overview { create_form } = geometry.style {
            if !measured.is_empty() {
                measured[1..].fill(true);
            }
            let heading_height = OVERVIEW_HEADING_HEIGHT + if create_form { 48.0 } else { 0.0 };
            VirtualList::variable(
                (0..row_count)
                    .map(|index| if index == 0 { heading_height } else { estimate })
                    .collect(),
            )
        } else if same_geometry {
            // A measured height includes the gap above the row, so the gap is part of the key.
            let heights: HashMap<_, _> = self
                .spans
                .iter()
                .enumerate()
                .filter(|(index, _)| self.measured[*index])
                .filter_map(|(index, span)| {
                    let row = &self.documents[span.start..span.end];
                    Some(((row, span.gap.to_bits()), self.list.item_height(index)?))
                })
                .collect();
            VirtualList::variable(
                spans
                    .iter()
                    .zip(&mut measured)
                    .map(|(span, measured)| {
                        let row = &documents[span.start..span.end];
                        let height = heights.get(&(row, span.gap.to_bits()));
                        *measured = height.is_some();
                        height.copied().unwrap_or(estimate)
                    })
                    .collect(),
            )
        } else {
            VirtualList::fixed(row_count, estimate)
        };
        self.first_unmeasured = measured
            .iter()
            .position(|measured| !measured)
            .unwrap_or(row_count);
        self.measured = measured;
        self.geometry = Some(geometry);
        self.documents = documents;
        self.spans = Rc::new(spans);
        self.pending_anchor = anchor;
        if anchor.is_none() {
            self.scroll = 0.0;
        }
    }

    fn padding(&self) -> f32 {
        self.geometry
            .as_ref()
            .map_or(0.0, |g| g.style.bottom_padding())
    }

    fn limit(&self, viewport: f32) -> f32 {
        (self.list.total_height() + self.padding() - viewport).max(0.0)
    }

    pub(super) fn queue_wheel(&mut self, delta: f32, viewport: f32) -> bool {
        if delta == 0.0 || !delta.is_finite() {
            return false;
        }
        if self.wheel.is_empty() {
            let at_top = delta > 0.0 && self.scroll == 0.0;
            let at_bottom = delta < 0.0
                && self.first_unmeasured == self.list.len()
                && self.scroll >= self.limit(viewport);
            if at_top || at_bottom {
                return false;
            }
        }
        self.wheel.push(delta);
        true
    }

    pub(super) fn window(&self, height: f32, overscan: f32) -> VirtualWindow {
        // Give the list only the viewport space that excludes the bottom padding.
        let scroll = self.scroll;
        let height = height.min((self.list.total_height() - scroll).max(0.0));
        self.list.window(height, scroll, overscan)
    }

    pub(super) fn prepare_window(
        &mut self,
        viewport: f32,
        overscan: f32,
        mut measure: impl FnMut(usize, f32, &[DocRowKey]) -> f32,
    ) -> VirtualWindow {
        if let Some(anchor) = self.pending_anchor.take() {
            self.measure_through(anchor.index + 1, 0.0, &mut measure);
            self.scroll = self.resolve(anchor);
        }

        if !self.wheel.is_empty() {
            self.measure_through(0, self.scroll + viewport, &mut measure);
            self.scroll = self.scroll.min(self.limit(viewport));
        }
        let mut wheel = std::mem::take(&mut self.wheel).into_iter().peekable();
        while let Some(delta) = wheel.next() {
            let target = (self.scroll - delta).max(0.0);
            if wheel.peek().is_none() {
                self.scroll = target;
            } else {
                self.measure_through(0, target + viewport, &mut measure);
                self.scroll = target.min(self.limit(viewport));
            }
        }
        self.measure_through(0, self.scroll + viewport + overscan, &mut measure);
        self.scroll = self.scroll.min(self.limit(viewport));
        self.window(viewport, overscan)
    }

    fn measure_through(
        &mut self,
        row_count: usize,
        bottom: f32,
        measure: &mut impl FnMut(usize, f32, &[DocRowKey]) -> f32,
    ) {
        let mut index = self.first_unmeasured;
        let Some(mut top) = self.list.item_offset(index) else {
            return;
        };
        if index >= row_count && top >= bottom {
            return;
        }

        // Complete the prefix in row order so wheel offsets use measured heights.
        let mut updated = None;
        while index < self.measured.len() && (index < row_count || top < bottom) {
            let previous = self.list.item_height(index).unwrap_or_default();
            let height = if self.measured[index] {
                previous
            } else {
                self.measured[index] = true;
                let height = measure(index, top, self.row(index));
                if height != previous {
                    let heights = updated.get_or_insert_with(|| match self.list.metrics() {
                        VirtualListMetrics::Fixed { count, item_height } => {
                            vec![*item_height; *count]
                        }
                        VirtualListMetrics::Variable { heights, .. } => heights.clone(),
                    });
                    heights[index] = height;
                }
                height
            };
            top += height;
            index += 1;
        }
        self.first_unmeasured = self.measured[index..]
            .iter()
            .position(|measured| !measured)
            .map_or(self.measured.len(), |next| index + next);
        if let Some(heights) = updated {
            self.list = VirtualList::variable(heights);
        }
    }

    fn row(&self, index: usize) -> &[DocRowKey] {
        self.spans
            .get(index)
            .map_or(&[], |span| &self.documents[span.start..span.end])
    }

    fn resolve(&self, anchor: ScrollAnchor) -> f32 {
        let start = self.list.item_offset(anchor.index).unwrap_or_default();
        let height = self.list.item_height(anchor.index).unwrap_or_default();
        (start + anchor.offset_in_item).min((start + height).next_down().max(start))
    }
}

pub(super) fn virtual_scroll(
    id: impl Into<ElementId>,
    state_key: impl Into<ElementId>,
    documents: Rc<Vec<DocRowKey>>,
    style: RowStyle,
    render: impl Fn(&DocRowKey, &App) -> AnyElement + 'static,
) -> impl IntoElement {
    virtual_scroll_at_width(id, state_key, documents, style, move |key, _, app| {
        render(key, app)
    })
}

pub(super) fn virtual_scroll_at_width(
    id: impl Into<ElementId>,
    state_key: impl Into<ElementId>,
    documents: Rc<Vec<DocRowKey>>,
    style: RowStyle,
    render: impl Fn(&DocRowKey, Pixels, &App) -> AnyElement + 'static,
) -> impl IntoElement {
    virtual_scroll_with_offset(id, state_key, documents, style, render, |_, _, _| {})
}

pub(super) fn virtual_scroll_with_offset(
    id: impl Into<ElementId>,
    state_key: impl Into<ElementId>,
    documents: Rc<Vec<DocRowKey>>,
    style: RowStyle,
    render: impl Fn(&DocRowKey, Pixels, &App) -> AnyElement + 'static,
    offset_changed: impl Fn(f32, &Window, &mut App) + 'static,
) -> impl IntoElement {
    ui::ViewElement::new(VirtualScroll {
        id: id.into(),
        state_key: state_key.into(),
        documents,
        style,
        render,
        offset_changed,
    })
}

struct VirtualScroll<F, O> {
    id: ElementId,
    state_key: ElementId,
    documents: Rc<Vec<DocRowKey>>,
    style: RowStyle,
    render: F,
    offset_changed: O,
}

impl<F, O> RenderOnce for VirtualScroll<F, O>
where
    F: Fn(&DocRowKey, Pixels, &App) -> AnyElement + 'static,
    O: Fn(f32, &Window, &mut App) + 'static,
{
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.state_key, app, |_, _| {
            Rc::new(RefCell::new(RowLayout::default()))
        });
        let rows = Rc::clone(state.read(app));
        let viewport = Rc::new(Cell::new(0.0_f32));
        let wheel_viewport = Rc::clone(&viewport);
        let style = self.style;
        let draw = canvas(
            move |bounds, window, app| {
                let height: f32 = bounds.size.height.into();
                viewport.set(height);
                let mut rows = rows.borrow_mut();
                rows.configure(
                    self.documents,
                    RowGeometry {
                        width: bounds.size.width,
                        rem: window.rem_size(),
                        scale: window.scale_factor(),
                        text: window.text_style(),
                        style,
                    },
                );
                let overscan = 120.0;
                let available = ui::size(bounds.size.width.into(), AvailableSpace::MaxContent);
                let spans = Rc::clone(&rows.spans);
                let track = rows.geometry.as_ref().map(RowGeometry::track);
                let grid = matches!(style, RowStyle::Grid { .. });
                let layout_row =
                    |index: usize, keys: &[DocRowKey], window: &mut Window, app: &mut App| {
                        let content = match (keys, track) {
                            ([key], _) if key.full_width || !grid => {
                                (self.render)(key, bounds.size.width, app)
                            }
                            (keys, Some(track)) => div()
                                .flex()
                                .w_full()
                                .gap(px(GRID_GAP))
                                .children(keys.iter().map(|key| {
                                    div()
                                        .flex_shrink(0.0)
                                        .w(px(track.item_width))
                                        .h(px(track.item_height))
                                        .child((self.render)(key, px(track.item_width), app))
                                }))
                                .into_any_element(),
                            _ => div().into_any_element(),
                        };
                        let gap = spans.get(index).map_or(0.0, |span| span.gap);
                        let row_id_hash = virtual_row_id_hash(index, keys, gap, style);
                        let mut element = div()
                            .id(("virtual-row", row_id_hash))
                            .flex()
                            .flex_col()
                            .w_full()
                            .pt(px(gap))
                            .child(content)
                            .into_any_element();
                        let height = element.layout_as_root(available, window, app).height.into();
                        (element, height)
                    };
                let mut measured = VecDeque::new();
                let mounted = rows.prepare_window(height, overscan, |index, top, keys| {
                    let (element, row_height) = layout_row(index, keys, window, app);
                    // Keep enough elements for the viewport if the wheel reaches the end.
                    let before = top - height - 2.0 * overscan;
                    while measured.front().is_some_and(|&(_, end, _)| end <= before) {
                        measured.pop_front();
                    }
                    measured.push_back((index, top + row_height, element));
                    row_height
                });
                let mut elements = Vec::with_capacity(mounted.visible_range.len());
                for index in mounted.visible_range {
                    while measured.front().is_some_and(|&(row, _, _)| row < index) {
                        measured.pop_front();
                    }
                    let element = if measured.front().is_some_and(|&(row, _, _)| row == index) {
                        measured.pop_front().map(|(_, _, element)| element)
                    } else {
                        None
                    }
                    .unwrap_or_else(|| layout_row(index, rows.row(index), window, app).0);
                    let top = rows.list.item_offset(index).unwrap_or_default() - rows.scroll;
                    elements.push((element, bounds.origin + ui::point(px(0.0), px(top))));
                }
                let offset = rows.scroll;
                drop(rows);
                (self.offset_changed)(offset, window, app);
                for (element, origin) in &mut elements {
                    element.prepaint_at(*origin, window, app);
                }
                elements
            },
            |_, mut elements, window, app| {
                for (element, _) in &mut elements {
                    element.paint(window, app);
                }
            },
        )
        .size_full();

        div()
            .id(self.id)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll(move |event, _, app| {
                state.update(app, |rows, cx| {
                    let mut rows = rows.borrow_mut();
                    let (_, dy) = wheel_delta(event, 0.0);
                    if rows.queue_wheel(dy, wheel_viewport.get()) {
                        cx.stop_propagation();
                        cx.notify();
                    }
                });
            })
            .child(draw)
    }
}

fn virtual_row_id_hash(index: usize, keys: &[DocRowKey], gap: f32, style: RowStyle) -> u64 {
    let mut hasher = DefaultHasher::new();
    gap.to_bits().hash(&mut hasher);
    style.hash(&mut hasher);
    keys.len().hash(&mut hasher);
    for key in keys {
        key.id.hash(&mut hasher);
        key.full_width.hash(&mut hasher);
        if key.id.is_empty() {
            (key.content ^ (index as u64)).hash(&mut hasher);
        }
    }
    hasher.finish()
}

#[cfg(test)]
impl RowLayout {
    pub(super) fn shares_documents(&self, documents: &Rc<Vec<DocRowKey>>) -> bool {
        Rc::ptr_eq(&self.documents, documents)
    }
}

#[cfg(test)]
mod tests {
    use super::{DocRowKey, RowSpan, grid_columns, partition};

    #[test]
    fn grid_columns_match_the_web_masonry_breakpoints() {
        // Container widths less the 24 px padding on each side.
        for (container, columns) in [
            (100.0, 1),
            (252.0, 1),
            (512.0, 1),
            (513.0, 2),
            (756.0, 2),
            (757.0, 3),
            (1000.0, 3),
            (1001.0, 4),
            (1040.0, 4),
            (1280.0, 5),
        ] {
            assert_eq!(grid_columns(container - 48.0), columns, "{container}");
        }
        assert_eq!(grid_columns(f32::NAN), 1);
        assert_eq!(grid_columns(f32::INFINITY), 64);
    }

    #[test]
    fn partition_gives_headers_full_rows_and_packs_cards_left_to_right() {
        let key = |id: &str| DocRowKey {
            id: id.into(),
            group: Default::default(),
            content: 0,
            full_width: false,
        };
        let keys = [
            key("h1").full_width(),
            key("a"),
            key("b"),
            key("c"),
            key("d"),
            key("h2").full_width(),
            key("e"),
        ];
        let span = |start, end, gap| RowSpan { start, end, gap };
        assert_eq!(
            partition(&keys, 3, 24.0),
            [
                span(0, 1, 0.0),
                span(1, 4, 12.0),
                span(4, 5, 24.0),
                span(5, 6, 12.0),
                span(6, 7, 12.0),
            ]
        );
        assert_eq!(
            partition(&keys[1..5], 1, 12.0),
            [
                span(0, 1, 0.0),
                span(1, 2, 12.0),
                span(2, 3, 12.0),
                span(3, 4, 12.0),
            ]
        );
    }

    #[test]
    fn virtual_row_id_hash_is_stable_across_scroll_and_avoids_gap_and_empty_id_collisions() {
        use super::{RowStyle, virtual_row_id_hash};

        let row = [DocRowKey {
            id: "doc-42".into(),
            group: Default::default(),
            content: 99,
            full_width: false,
        }];
        let style = RowStyle::List { selecting: false };
        // Scrolling shifts index while non-zero gap stays 12.0: identity stays stable.
        assert_eq!(
            virtual_row_id_hash(5, &row, 12.0, style),
            virtual_row_id_hash(4, &row, 12.0, style)
        );
        // First row (gap=0.0) vs regular row (gap=12.0) must not collide in Taffy cache.
        assert_ne!(
            virtual_row_id_hash(0, &row, 0.0, style),
            virtual_row_id_hash(1, &row, 12.0, style)
        );
        // Empty-ID heading/placeholder rows at different indices must not collide.
        let heading_a = [DocRowKey::overview_heading()];
        let heading_b = [DocRowKey::overview(String::new(), 1)];
        assert_ne!(
            virtual_row_id_hash(
                0,
                &heading_a,
                0.0,
                RowStyle::Overview { create_form: false }
            ),
            virtual_row_id_hash(
                2,
                &heading_b,
                0.0,
                RowStyle::Overview { create_form: false }
            )
        );
    }
}
