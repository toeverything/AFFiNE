//! Two-dimensional shortest-column masonry waterfall layout and `O(C * log(N / C))`
//! virtualized scroll container for `DocsExplorer`, matching AFFiNE Web `0.27.5`.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    AnyElement, App, AvailableSpace, ElementId, Hsla, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, Styled, Window, canvas, div, point, px, size,
};

use crate::doc_store::ExplorerGroupBy;

/// Web `0.27.5` `docs-list.tsx` card height-to-width ratio cycle.
pub(crate) const MASONRY_RATIOS: [f32; 5] = [1.26, 1.304, 1.13, 1.391, 1.521];
pub(crate) const MASONRY_MIN_CARD_WIDTH: f32 = 220.0;
pub(crate) const MASONRY_GAP_X: f32 = 24.0;
pub(crate) const MASONRY_GAP_Y: f32 = 24.0;
pub(crate) const MASONRY_GROUPS_GAP: f32 = 12.0;
pub(crate) const MASONRY_GROUP_HEADER_HEIGHT: f32 = 24.0;
pub(crate) const MASONRY_GROUP_HEADER_GAP: f32 = 12.0;
pub(crate) const MASONRY_PRELOAD_OVERSCAN: f32 = 100.0;
pub(crate) const MASONRY_BOTTOM_PADDING: f32 = 20.0;

/// Deterministic card height-to-width ratio matching Web `0.27.5` `id.charCodeAt(0) % 5`.
#[inline]
pub(crate) fn calc_card_ratio_by_id(id: &str) -> f32 {
    id.encode_utf16().next().map_or(MASONRY_RATIOS[0], |code| {
        MASONRY_RATIOS[usize::from(code) % MASONRY_RATIOS.len()]
    })
}

/// Adaptive column count and stretched card width matching Web `0.27.5` `masonry/utils.ts`
/// `calcColumns(..., 'stretch', 220, 24)`.
#[inline]
pub(crate) fn calc_columns(available_width: f32) -> (usize, f32) {
    let available = if available_width.is_finite() {
        available_width.max(0.0)
    } else {
        0.0
    };
    let columns =
        ((available + MASONRY_GAP_X) / (MASONRY_MIN_CARD_WIDTH + MASONRY_GAP_X)).ceil() as usize;
    let columns = columns.saturating_sub(1).clamp(1, 64);
    let card_width = ((available - (columns - 1) as f32 * MASONRY_GAP_X) / columns as f32).max(0.0);
    (columns, card_width)
}

/// Cache invalidation key for [`MasonryLayout`]. High-frequency non-geometric states (`scroll_y`,
/// `viewport_height`, selection, hover, popups, theme) are deliberately excluded so they achieve
/// zero layout recomputation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MasonryLayoutKey {
    pub workspace_id: SharedString,
    pub scope_key: SharedString,
    pub layout_gen: u64,
    pub order_len: usize,
    pub group_by: Option<ExplorerGroupBy>,
    pub collapsed_rev: u64,
    pub available_width_bits: u32,
    pub scale_factor_bits: u32,
    pub rem_size_bits: u32,
}

/// One placed card inside a single column. Within each column `y` and `y_end` are strictly
/// monotonic with zero overlap (`prev.y_end < next.y`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PlacedCard {
    pub group_idx: Option<u32>,
    pub item_idx: u32,
    pub x: f32,
    pub y: f32,
    pub h: f32,
    pub y_end: f32,
}

/// One full-width group header. Headers are strictly monotonic in `y` and `y_end`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PlacedGroupHeader {
    pub group_idx: usize,
    pub y: f32,
    pub h: f32,
    pub y_end: f32,
}

/// One input group passed to [`MasonryLayout::compute_groups`].
pub(crate) struct MasonryGroupInput<'a> {
    pub doc_ids: &'a [String],
    pub collapsed: bool,
}

/// Precomputed 2D shortest-column layout supporting `O(C * log(N / C))` viewport culling.
#[derive(Clone, Debug, Default)]
pub(crate) struct MasonryLayout {
    pub card_width: f32,
    pub headers: Vec<PlacedGroupHeader>,
    pub per_col: Vec<Vec<PlacedCard>>,
    pub total_height: f32,
}

impl MasonryLayout {
    /// Compute an ungrouped masonry layout for `doc_ids`.
    pub(crate) fn compute_ungrouped(available_width: f32, doc_ids: &[String]) -> Self {
        let (columns, card_width) = calc_columns(available_width);
        let mut per_col = vec![Vec::new(); columns];
        let body_h = place_cards(None, doc_ids, 0.0, columns, card_width, &mut per_col);
        let total_height = if body_h > 0.0 {
            body_h + MASONRY_BOTTOM_PADDING
        } else {
            0.0
        };
        Self {
            card_width,
            headers: Vec::new(),
            per_col,
            total_height,
        }
    }

    /// Compute a grouped masonry layout with independent column stacks per group and collapsed
    /// group handling matching Web `0.27.5` `masonry/utils.ts`.
    pub(crate) fn compute_groups(available_width: f32, groups: &[MasonryGroupInput<'_>]) -> Self {
        let (columns, card_width) = calc_columns(available_width);
        let mut per_col = vec![Vec::new(); columns];
        let mut headers = Vec::with_capacity(groups.len());
        let mut cursor_y: f32 = 0.0;

        for (group_idx, group) in groups.iter().enumerate() {
            if group_idx != 0 {
                cursor_y += MASONRY_GROUPS_GAP;
            }
            let header_y = cursor_y;
            let header_end = header_y + MASONRY_GROUP_HEADER_HEIGHT;
            headers.push(PlacedGroupHeader {
                group_idx,
                y: header_y,
                h: MASONRY_GROUP_HEADER_HEIGHT,
                y_end: header_end,
            });
            if group.collapsed {
                cursor_y = header_end;
                continue;
            }
            cursor_y = header_end + MASONRY_GROUP_HEADER_GAP;
            let body_h = place_cards(
                Some(group_idx as u32),
                group.doc_ids,
                cursor_y,
                columns,
                card_width,
                &mut per_col,
            );
            cursor_y += body_h;
        }

        let total_height = if cursor_y > 0.0 {
            cursor_y + MASONRY_BOTTOM_PADDING
        } else {
            0.0
        };
        Self {
            card_width,
            headers,
            per_col,
            total_height,
        }
    }

    #[inline]
    pub(crate) fn visible_window(scroll_y: f32, viewport_h: f32) -> (f32, f32) {
        let win_top = (scroll_y - MASONRY_PRELOAD_OVERSCAN).max(0.0);
        let win_bottom = scroll_y + viewport_h.max(0.0) + MASONRY_PRELOAD_OVERSCAN;
        (win_top, win_bottom)
    }

    /// Binary-search the visible slice of one column in `O(log(N / C))`.
    pub(crate) fn visible_cards_in_col(
        &self,
        col: usize,
        scroll_y: f32,
        viewport_h: f32,
    ) -> &[PlacedCard] {
        let Some(cards) = self.per_col.get(col) else {
            return &[];
        };
        let (win_top, win_bottom) = Self::visible_window(scroll_y, viewport_h);
        let lo = cards.partition_point(|card| card.y_end <= win_top);
        let hi = lo + cards[lo..].partition_point(|card| card.y < win_bottom);
        &cards[lo..hi]
    }

    /// Binary-search the visible group headers in `O(log G)`.
    pub(crate) fn visible_headers(&self, scroll_y: f32, viewport_h: f32) -> &[PlacedGroupHeader] {
        let (win_top, win_bottom) = Self::visible_window(scroll_y, viewport_h);
        let lo = self.headers.partition_point(|hdr| hdr.y_end <= win_top);
        let hi = lo + self.headers[lo..].partition_point(|hdr| hdr.y < win_bottom);
        &self.headers[lo..hi]
    }

    /// Return the active sticky group header `(group_idx, push_offset_y)` when scrolled past its
    /// natural top, with smooth upward push as the next group header approaches.
    pub(crate) fn sticky_header(&self, scroll_y: f32) -> Option<(usize, f32)> {
        if self.headers.is_empty() || scroll_y <= 0.0 {
            return None;
        }
        let idx = self.headers.partition_point(|hdr| hdr.y <= scroll_y);
        let active_idx = idx.checked_sub(1)?;
        let active = self.headers[active_idx];
        if scroll_y <= active.y {
            return None;
        }
        let push = self.headers.get(active_idx + 1).map_or(0.0, |next| {
            (next.y - scroll_y - MASONRY_GROUP_HEADER_HEIGHT).min(0.0)
        });
        Some((active.group_idx, push))
    }

    /// Total number of cards visible across all columns for `(scroll_y, viewport_h)`.
    #[cfg(test)]
    pub(crate) fn visible_card_count(&self, scroll_y: f32, viewport_h: f32) -> usize {
        (0..self.per_col.len())
            .map(|col| self.visible_cards_in_col(col, scroll_y, viewport_h).len())
            .sum()
    }
}

/// Dual-tracking shortest-column placement matching Web `0.27.5` `masonry/utils.ts`:
/// column selection minimizes `ratio_stack` (excluding `GAP_Y`), while physical `y` coordinates
/// track `height_stack` (including `GAP_Y = 24.0` after the first card in each column).
fn place_cards(
    group_idx: Option<u32>,
    doc_ids: &[String],
    origin_y: f32,
    columns: usize,
    card_width: f32,
    per_col: &mut [Vec<PlacedCard>],
) -> f32 {
    if columns == 0 || doc_ids.is_empty() {
        return 0.0;
    }
    let mut height_stack = vec![0.0_f32; columns];
    let mut ratio_stack = vec![0.0_f32; columns];
    let col_stride = card_width + MASONRY_GAP_X;

    for (item_idx, doc_id) in doc_ids.iter().enumerate() {
        let ratio = calc_card_ratio_by_id(doc_id);
        let card_h = ratio * card_width;

        let mut col = 0usize;
        let mut min_ratio = ratio_stack[0];
        for (c, &r) in ratio_stack.iter().enumerate().skip(1) {
            if r < min_ratio {
                min_ratio = r;
                col = c;
            }
        }

        let has_gap = if height_stack[col] > 0.0 {
            MASONRY_GAP_Y
        } else {
            0.0
        };
        let x = col as f32 * col_stride;
        let y = origin_y + height_stack[col] + has_gap;
        ratio_stack[col] += ratio * 10_000.0;
        height_stack[col] += card_h + has_gap;

        if let Some(slot) = per_col.get_mut(col) {
            slot.push(PlacedCard {
                group_idx,
                item_idx: item_idx as u32,
                x,
                y,
                h: card_h,
                y_end: y + card_h,
            });
        }
    }

    height_stack.into_iter().fold(0.0_f32, f32::max)
}

thread_local! {
    static MASONRY_LAYOUT_RECOMPUTES: Cell<u64> = const { Cell::new(0) };
}

/// Per-pane persisted masonry layout cache and scroll offset.
#[derive(Default)]
pub(crate) struct MasonryViewState {
    key: Option<MasonryLayoutKey>,
    layout: MasonryLayout,
    scroll_y: f32,
    recompute_count: u64,
}

impl MasonryViewState {
    pub(crate) fn ensure_layout(
        &mut self,
        key: MasonryLayoutKey,
        compute: impl FnOnce() -> MasonryLayout,
    ) -> &MasonryLayout {
        if self.key.as_ref() != Some(&key) {
            self.layout = compute();
            self.key = Some(key);
            self.recompute_count = self.recompute_count.saturating_add(1);
            MASONRY_LAYOUT_RECOMPUTES.with(|count| count.set(count.get().saturating_add(1)));
        }
        &self.layout
    }

    pub(crate) fn max_scroll(&self, viewport_h: f32) -> f32 {
        (self.layout.total_height - viewport_h.max(0.0)).max(0.0)
    }

    pub(crate) fn clamp_scroll(&mut self, viewport_h: f32) -> (f32, f32) {
        let max_scroll = self.max_scroll(viewport_h);
        if self.scroll_y > max_scroll {
            self.scroll_y = max_scroll;
        }
        if self.scroll_y < 0.0 || !self.scroll_y.is_finite() {
            self.scroll_y = 0.0;
        }
        (self.scroll_y, max_scroll)
    }

    pub(crate) fn apply_wheel(&mut self, delta_y: f32, viewport_h: f32) -> bool {
        let max_scroll = self.max_scroll(viewport_h);
        let mut axis = ScrollAxis::new(self.scroll_y, max_scroll);
        if axis.apply(delta_y) {
            self.scroll_y = axis.offset;
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub(crate) fn recompute_count(&self) -> u64 {
        self.recompute_count
    }
}

/// Virtualized 2D masonry scroll view for `DocsExplorer`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn masonry_scroll(
    id: impl Into<ElementId>,
    state_key: impl Into<ElementId>,
    base_key: MasonryLayoutKey,
    sticky_bg: Hsla,
    compute_layout: impl Fn(f32) -> MasonryLayout + 'static,
    render_card: impl Fn(PlacedCard, &App) -> AnyElement + 'static,
    render_header: impl Fn(usize, &App) -> AnyElement + 'static,
) -> impl IntoElement {
    ui::ViewElement::new(MasonryScroll {
        id: id.into(),
        state_key: state_key.into(),
        base_key,
        sticky_bg,
        compute_layout,
        render_card,
        render_header,
    })
}

struct MasonryScroll<C, F, H> {
    id: ElementId,
    state_key: ElementId,
    base_key: MasonryLayoutKey,
    sticky_bg: Hsla,
    compute_layout: C,
    render_card: F,
    render_header: H,
}

impl<C, F, H> RenderOnce for MasonryScroll<C, F, H>
where
    C: Fn(f32) -> MasonryLayout + 'static,
    F: Fn(PlacedCard, &App) -> AnyElement + 'static,
    H: Fn(usize, &App) -> AnyElement + 'static,
{
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.state_key, app, |_, _| {
            Rc::new(RefCell::new(MasonryViewState::default()))
        });
        let view_state = Rc::clone(state.read(app));
        let sticky_bg = self.sticky_bg;

        let draw = canvas(
            move |bounds, window, app| {
                let avail_w: f32 = bounds.size.width.into();
                let vp_h: f32 = bounds.size.height.into();

                let mut key = self.base_key;
                key.available_width_bits = avail_w.to_bits();
                key.scale_factor_bits = window.scale_factor().to_bits();
                key.rem_size_bits = f32::from(window.rem_size()).to_bits();

                let (
                    card_width,
                    clamped_scroll,
                    max_scroll,
                    visible_cards,
                    visible_headers,
                    sticky,
                ) = {
                    let mut st = view_state.borrow_mut();
                    let _ = st.ensure_layout(key, || (self.compute_layout)(avail_w));
                    let (clamped_scroll, max_scroll) = st.clamp_scroll(vp_h);
                    let layout = &st.layout;
                    let mut cards = Vec::new();
                    for col in 0..layout.per_col.len() {
                        cards.extend_from_slice(layout.visible_cards_in_col(
                            col,
                            clamped_scroll,
                            vp_h,
                        ));
                    }
                    let headers = layout.visible_headers(clamped_scroll, vp_h).to_vec();
                    let sticky = layout.sticky_header(clamped_scroll);
                    (
                        layout.card_width,
                        clamped_scroll,
                        max_scroll,
                        cards,
                        headers,
                        sticky,
                    )
                };

                let wheel_state = state.clone();
                let mut viewport_div = div()
                    .relative()
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .overflow_hidden()
                    .snapshot_scroll_range(
                        point(px(0.0), px(clamped_scroll)),
                        point(px(0.0), px(max_scroll)),
                    )
                    .on_scroll(move |event, _, app| {
                        wheel_state.update(app, |view_state, cx| {
                            let (_, dy) = wheel_delta(event, 0.0);
                            if view_state.borrow_mut().apply_wheel(dy, vp_h) {
                                cx.stop_propagation();
                                cx.notify();
                            }
                        });
                    });

                for card in visible_cards {
                    viewport_div = viewport_div.child(
                        div()
                            .id(("masonry-card", masonry_card_id(&card)))
                            .absolute()
                            .left(px(card.x))
                            .top(px(card.y - clamped_scroll))
                            .w(px(card_width))
                            .h(px(card.h))
                            .child((self.render_card)(card, app)),
                    );
                }

                for hdr in visible_headers {
                    if sticky.is_some_and(|(active_group, _)| active_group == hdr.group_idx) {
                        continue;
                    }
                    viewport_div = viewport_div.child(
                        div()
                            .id(("masonry-hdr", hdr.group_idx as u64))
                            .absolute()
                            .left(px(0.0))
                            .top(px(hdr.y - clamped_scroll))
                            .w(bounds.size.width)
                            .h(px(hdr.h))
                            .child((self.render_header)(hdr.group_idx, app)),
                    );
                }

                if let Some((group_idx, push_y)) = sticky {
                    viewport_div = viewport_div.child(
                        div()
                            .id(("masonry-sticky", group_idx as u64))
                            .absolute()
                            .left(px(0.0))
                            .top(px(push_y))
                            .w(bounds.size.width)
                            .h(px(MASONRY_GROUP_HEADER_HEIGHT))
                            .bg(sticky_bg)
                            .child((self.render_header)(group_idx, app)),
                    );
                }

                let mut el = viewport_div.into_any_element();
                let _ = el.layout_as_root(
                    size(
                        AvailableSpace::Definite(bounds.size.width),
                        AvailableSpace::Definite(bounds.size.height),
                    ),
                    window,
                    app,
                );
                el.prepaint_at(bounds.origin, window, app);
                el
            },
            |_, mut el, window, app| {
                el.paint(window, app);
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
            .child(draw)
    }
}

fn masonry_card_id(card: &PlacedCard) -> u64 {
    let group = card.group_idx.unwrap_or(u32::MAX);
    (u64::from(group) << 32) | u64::from(card.item_idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DesktopAppState, DesktopRoute, DesktopShellView,
        doc_store::{ExplorerRouteScope, ExplorerViewMode},
        register_desktop_fonts,
    };
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, Modifiers, MouseButton, MouseDownEvent,
        MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase,
        WindowBounds, WindowOptions,
    };
    use ui_tokens::ThemeMode;

    #[test]
    fn card_ratio_matches_web_utf16_char_code_cycle() {
        assert_eq!(calc_card_ratio_by_id(""), MASONRY_RATIOS[0]);
        for (id, expected) in [
            ("d", MASONRY_RATIOS[usize::from(b'd') % 5]), // 100 % 5 == 0 -> 1.26
            ("e", MASONRY_RATIOS[usize::from(b'e') % 5]), // 101 % 5 == 1 -> 1.304
            ("f", MASONRY_RATIOS[usize::from(b'f') % 5]), // 102 % 5 == 2 -> 1.13
            ("g", MASONRY_RATIOS[usize::from(b'g') % 5]), // 103 % 5 == 3 -> 1.391
            ("h", MASONRY_RATIOS[usize::from(b'h') % 5]), // 104 % 5 == 4 -> 1.521
            ("😀", MASONRY_RATIOS[0xD83D % 5]),           // surrogate pair first UTF-16 code unit
        ] {
            assert_eq!(calc_card_ratio_by_id(id), expected, "id={id}");
        }
    }

    #[test]
    fn column_breakpoints_match_web_masonry_and_protect_narrow_windows() {
        for (avail, expected_cols) in [
            (f32::NAN, 1),
            (-10.0, 1),
            (0.0, 1),
            (180.0, 1),
            (464.0, 1),
            (465.0, 2),
            (708.0, 2),
            (709.0, 3),
            (952.0, 3),
            (953.0, 4),
            (1196.0, 4),
            (1197.0, 5),
        ] {
            let (cols, card_w) = calc_columns(avail);
            assert_eq!(cols, expected_cols, "avail={avail}");
            if avail.is_finite() && avail > 0.0 {
                let used = cols as f32 * card_w + (cols - 1) as f32 * MASONRY_GAP_X;
                assert!(
                    (used - avail).abs() <= 1e-2,
                    "avail={avail} cols={cols} card_w={card_w} used={used}"
                );
            }
        }
    }

    #[test]
    fn dual_tracking_shortest_column_placement_has_zero_overlap_and_strict_monotonicity() {
        // 500px -> 2 columns, card_w = (500 - 24) / 2 = 238px.
        // Ratios: 'f'->1.13, 'h'->1.521, 'f'->1.13, 'd'->1.26.
        // Card 0 ('f', 1.13) -> col 0 (ratio_stack = [11300, 0])
        // Card 1 ('h', 1.521) -> col 1 (ratio_stack = [11300, 15210])
        // Card 2 ('f', 1.13) -> col 0 (ratio_stack = [22600, 15210], height_stack[0] includes GAP_Y)
        // Card 3 ('d', 1.26) -> col 1 (ratio_stack = [22600, 27810])
        let ids: Vec<String> = ["f-0", "h-1", "f-2", "d-3"]
            .into_iter()
            .map(String::from)
            .collect();
        let layout = MasonryLayout::compute_ungrouped(500.0, &ids);
        assert_eq!(layout.per_col.len(), 2);
        assert_eq!(layout.card_width, 238.0);
        assert_eq!(layout.per_col[0].len(), 2);
        assert_eq!(layout.per_col[1].len(), 2);
        assert_eq!(layout.per_col[0][0].item_idx, 0);
        assert_eq!(layout.per_col[1][0].item_idx, 1);
        assert_eq!(layout.per_col[0][1].item_idx, 2);
        assert_eq!(layout.per_col[1][1].item_idx, 3);
        let expected_y2 = layout.per_col[0][0].h + MASONRY_GAP_Y;
        assert!((layout.per_col[0][1].y - expected_y2).abs() <= 1e-3);
        assert_eq!(layout.per_col[1][0].x, 238.0 + MASONRY_GAP_X);

        for col in &layout.per_col {
            for pair in col.windows(2) {
                assert!(pair[0].y_end + MASONRY_GAP_Y <= pair[1].y + 1e-3);
            }
        }
    }

    #[test]
    fn grouped_masonry_handles_collapse_and_sticky_header_push() {
        let g0: Vec<String> = (0..6)
            .map(|i| format!("{}-g0-{i}", (b'd' + (i % 5) as u8) as char))
            .collect();
        let g1: Vec<String> = (0..4).map(|i| format!("d-g1-{i}")).collect();
        let g2: Vec<String> = (0..4).map(|i| format!("e-g2-{i}")).collect();
        let inputs = [
            MasonryGroupInput {
                doc_ids: &g0,
                collapsed: false,
            },
            MasonryGroupInput {
                doc_ids: &g1,
                collapsed: true,
            },
            MasonryGroupInput {
                doc_ids: &g2,
                collapsed: false,
            },
        ];
        let layout = MasonryLayout::compute_groups(720.0, &inputs);
        assert_eq!(layout.per_col.len(), 3);
        assert_eq!(layout.headers.len(), 3);
        let total_placed: usize = layout.per_col.iter().map(Vec::len).sum();
        assert_eq!(total_placed, 10, "collapsed group g1 places 0 cards");
        // Collapsed group 1 takes only header height + groups gap before group 2.
        assert!(
            (layout.headers[2].y - (layout.headers[1].y_end + MASONRY_GROUPS_GAP)).abs() <= 1e-3
        );
        assert_eq!(layout.sticky_header(0.0), None);
        assert_eq!(layout.sticky_header(50.0), Some((0, 0.0)));
        // When scroll_y is 10px before group 1 header, sticky header 0 pushes up by -14px.
        let near_g1 = layout.headers[1].y - 10.0;
        let (active_g, push) = layout.sticky_header(near_g1).unwrap();
        assert_eq!(active_g, 0);
        assert!((push - (-14.0)).abs() <= 1e-3);
        // Columns remain strictly monotonic across group boundaries.
        for col in &layout.per_col {
            for pair in col.windows(2) {
                assert!(pair[0].y_end < pair[1].y);
            }
        }
    }

    #[test]
    fn thousand_docs_virtual_culling_is_o_visible_and_scroll_recomputes_zero_times() {
        let ids: Vec<String> = (0..1_000)
            .map(|i| format!("{}-doc-{i:04}", (b'd' + (i % 5) as u8) as char))
            .collect();
        let base_key = MasonryLayoutKey {
            workspace_id: "ws-1".into(),
            scope_key: "all_docs".into(),
            layout_gen: 1,
            order_len: ids.len(),
            group_by: None,
            collapsed_rev: 0,
            available_width_bits: 1000.0_f32.to_bits(),
            scale_factor_bits: 1.0_f32.to_bits(),
            rem_size_bits: 16.0_f32.to_bits(),
        };
        let mut state = MasonryViewState::default();
        let _ = state.ensure_layout(base_key.clone(), || {
            MasonryLayout::compute_ungrouped(1000.0, &ids)
        });
        assert_eq!(state.recompute_count(), 1);
        assert_eq!(state.layout.per_col.len(), 4);

        let viewport_h = 800.0;
        let max_scroll = state.max_scroll(viewport_h);
        assert!(max_scroll > 50_000.0);

        // Simulate 20 scroll positions + selection/theme-invariant key re-checks: 0 recomputes!
        for step in 0..=20 {
            let y = max_scroll * (step as f32 / 20.0);
            state.scroll_y = y;
            let _ = state.ensure_layout(base_key.clone(), || {
                MasonryLayout::compute_ungrouped(1000.0, &ids)
            });
            assert_eq!(
                state.recompute_count(),
                1,
                "scroll step {step} must not relayout"
            );
            let visible = state.layout.visible_card_count(y, viewport_h);
            assert!(
                visible > 0 && visible <= 32,
                "step {step} at y={y}: visible={visible} must be O(visible) << 1000"
            );
        }

        // Changing available width triggers exactly 1 recompute.
        let mut resized = base_key;
        resized.available_width_bits = 720.0_f32.to_bits();
        let _ = state.ensure_layout(resized, || MasonryLayout::compute_ungrouped(720.0, &ids));
        assert_eq!(state.recompute_count(), 2);
        assert_eq!(state.layout.per_col.len(), 3);
    }

    #[test]
    fn headless_masonry_view_renders_variable_heights_culls_scroll_and_hides_toggle_on_tag() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let mut app_state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        for i in 0..60 {
            let prefix = (b'd' + (i % 5) as u8) as char;
            app_state.store.create_linked_doc(
                format!("Masonry Note {i}"),
                affine_store::directory::DocMode::Page,
                1_900_000_000_000 + i64::from(i),
                &format!("{prefix}-masonry-{i:03}"),
            );
        }
        app_state.navigate_active_pane(DesktopRoute::AllDocs);

        let handle_cell = Rc::new(RefCell::new(None));
        let out = Rc::clone(&handle_cell);
        let state_cell = RefCell::new(Some(app_state));
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_desktop_fonts(cx).unwrap();
            let initial = state_cell.borrow_mut().take().unwrap();
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(initial, cx)),
                )
                .unwrap();
            *out.borrow_mut() = Some(win);
        });
        let win_handle = handle_cell.borrow_mut().take().unwrap();
        let headless = platform.windows().into_iter().next().unwrap();

        let snap = || {
            headless.request_frame();
            app.update(|cx| win_handle.update(cx, |_, window, _| window.frame_snapshot().clone()))
                .unwrap()
        };

        let click = |id: &str| {
            let frame = snap();
            let b = &frame.elements[id].bounds;
            let pos = point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5));
            headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
                ..Default::default()
            }));
            headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            snap()
        };

        // Switch to Masonry view via AUTO_TIDY_UP button.
        let frame = click("desktop.explorer.masonry");
        let mode = app.update(|cx| {
            let (ws, prefs) = {
                let view = win_handle.read(cx).unwrap();
                (
                    view.state.store.active_workspace().id.clone(),
                    view.explorer_prefs.clone(),
                )
            };
            prefs.update(cx, |store, _| {
                store
                    .workspace_prefs(&ws)
                    .route_state(ExplorerRouteScope::AllDocs)
                    .view
            })
        });
        assert_eq!(mode, ExplorerViewMode::Masonry);

        let mounted_cards: Vec<_> = frame
            .elements
            .iter()
            .filter(|(id, _)| ui::harness::local_id_of(id).starts_with("desktop.list.doc."))
            .collect();
        assert!(
            mounted_cards.len() >= 4 && mounted_cards.len() < 40,
            "expected O(visible) cards mounted, got {}",
            mounted_cards.len()
        );
        // Masonry cards must exhibit multiple distinct heights from RATIOS.
        let distinct_heights: std::collections::BTreeSet<i32> = mounted_cards
            .iter()
            .map(|(_, el)| el.bounds.height.round() as i32)
            .collect();
        assert!(
            distinct_heights.len() >= 3,
            "expected variable masonry card heights, got {distinct_heights:?}"
        );

        // Scroll down with mouse wheel and verify cards stay culled.
        let center = point(px(640.0), px(400.0));
        headless.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: center,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-600.0))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        }));
        let scrolled = snap();
        let scrolled_count = scrolled
            .elements
            .keys()
            .filter(|id| ui::harness::local_id_of(id).starts_with("desktop.list.doc."))
            .count();
        assert!(scrolled_count > 0 && scrolled_count < 40);

        // Tag route hides ViewToggle (#154).
        app.update(|cx| {
            win_handle
                .update(cx, |view, _, cx| {
                    view.state
                        .navigate_active_pane(DesktopRoute::Tag("architecture".into()));
                    cx.notify();
                })
                .unwrap();
        });
        let tag_frame = snap();
        assert!(!tag_frame.elements.contains_key("desktop.explorer.masonry"));
        assert!(!tag_frame.elements.contains_key("desktop.explorer.grid"));
        assert!(!tag_frame.elements.contains_key("desktop.explorer.list"));
        assert!(tag_frame.elements.contains_key("desktop.explorer.display"));
    }

    #[test]
    fn masonry_evidence_renders_light_dark_narrow_and_view_toggle() {
        let out_dir = std::env::var_os("MASONRY_EVIDENCE_DIR").map(std::path::PathBuf::from);
        if let Some(ref dir) = out_dir {
            std::fs::create_dir_all(dir).unwrap();
        }

        let seed_masonry_state = |theme: ThemeMode, collapse_sidebar: bool| {
            let mut app_state = DesktopAppState::seed_showcase(theme, "2026-12-08");
            if collapse_sidebar {
                app_state.sidebar.toggle_open();
            }
            for i in 0..18 {
                let prefix = (b'd' + (i % 5) as u8) as char;
                app_state.store.create_linked_doc(
                    format!("Waterfall Design Note #{:02}", i + 1),
                    if i % 3 == 0 {
                        affine_store::directory::DocMode::Edgeless
                    } else {
                        affine_store::directory::DocMode::Page
                    },
                    1_900_000_000_000 + i64::from(i) * 1000,
                    &format!("{prefix}-waterfall-{i:02}"),
                );
            }
            app_state.navigate_active_pane(DesktopRoute::AllDocs);
            app_state
        };

        let render_scene =
            |w: u32, h: u32, theme: ThemeMode, collapse_sidebar: bool, mode: &str| {
                let platform = HeadlessPlatform::new(w, h, 1.0);
                let handle_cell = Rc::new(RefCell::new(None));
                let out = Rc::clone(&handle_cell);
                let state_cell = RefCell::new(Some(seed_masonry_state(theme, collapse_sidebar)));
                let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                    register_desktop_fonts(cx).unwrap();
                    let initial = state_cell.borrow_mut().take().unwrap();
                    let win = cx
                        .open_window(
                            WindowOptions {
                                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                    point(px(0.0), px(0.0)),
                                    size(px(w as f32), px(h as f32)),
                                ))),
                                ..WindowOptions::default()
                            },
                            |_, cx| cx.new(|cx| DesktopShellView::new(initial, cx)),
                        )
                        .unwrap();
                    *out.borrow_mut() = Some(win);
                });
                let win_handle = handle_cell.borrow_mut().take().unwrap();
                let headless = platform.windows().into_iter().next().unwrap();
                headless.request_frame();
                let frame = app
                    .update(|cx| {
                        win_handle.update(cx, |_, window, _| window.frame_snapshot().clone())
                    })
                    .unwrap();
                let b = &frame.elements[mode].bounds;
                let pos = point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5));
                headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: pos,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    ..Default::default()
                }));
                headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: pos,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }));
                headless.request_frame();
                let (after, img) = app
                    .update(|cx| {
                        win_handle.update(cx, |_, window, _| {
                            let snap = window.frame_snapshot().clone();
                            let img = window.render_to_image().unwrap();
                            (snap, img)
                        })
                    })
                    .unwrap();
                if mode == "desktop.explorer.masonry" {
                    let report = ui::audit_frame_snapshot(&after);
                    assert!(
                        report.is_empty(),
                        "frame audit violations for {mode} ({w}x{h}, {theme:?}): {report:?}",
                    );
                }
                (img, after)
            };

        let (light_img, _) = render_scene(
            1280,
            800,
            ThemeMode::Light,
            false,
            "desktop.explorer.masonry",
        );
        let (dark_img, _) = render_scene(
            1280,
            800,
            ThemeMode::Dark,
            false,
            "desktop.explorer.masonry",
        );
        let (narrow_img, _) =
            render_scene(760, 800, ThemeMode::Light, true, "desktop.explorer.masonry");

        if let Some(dir) = out_dir {
            light_img
                .save(dir.join("masonry-1280x800-light.png"))
                .unwrap();
            dark_img
                .save(dir.join("masonry-1280x800-dark.png"))
                .unwrap();
            narrow_img
                .save(dir.join("masonry-narrow-760x800-light.png"))
                .unwrap();

            // Composite 3-state ViewToggle topbar strip (Masonry / Grid / List active).
            let (grid_img, _) =
                render_scene(1280, 800, ThemeMode::Light, false, "desktop.explorer.grid");
            let (list_img, _) =
                render_scene(1280, 800, ThemeMode::Light, false, "desktop.explorer.list");
            let crop_x = 248u32;
            let crop_y = 38u32;
            let crop_w = 1032u32;
            let row_h = 56u32;
            let pad = 6u32;
            let mut strip = image::RgbaImage::from_pixel(
                crop_w,
                row_h * 3 + pad * 2,
                image::Rgba([226, 229, 234, 255]),
            );
            for (idx, src) in [&light_img, &grid_img, &list_img].into_iter().enumerate() {
                let y_off = idx as u32 * (row_h + pad);
                for y in 0..row_h {
                    for x in 0..crop_w {
                        strip.put_pixel(x, y_off + y, *src.get_pixel(crop_x + x, crop_y + y));
                    }
                }
            }
            strip
                .save(dir.join("view-toggle-3state-topbar.png"))
                .unwrap();
        }
    }

    #[test]
    fn eight_docs_cold_switch_to_masonry_passes_frame_audit() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let mut app_state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        let existing = app_state.store.visible_docs().len();
        for i in existing..8 {
            let prefix = (b'd' + (i % 5) as u8) as char;
            app_state.store.create_linked_doc(
                format!("Medium Set Note {i}"),
                affine_store::directory::DocMode::Page,
                1_900_000_000_000 + i as i64 * 1000,
                &format!("{prefix}-medium-{i:02}"),
            );
        }
        assert_eq!(app_state.store.visible_docs().len(), 8);
        app_state.navigate_active_pane(DesktopRoute::AllDocs);

        let handle_cell = Rc::new(RefCell::new(None));
        let out = Rc::clone(&handle_cell);
        let state_cell = RefCell::new(Some(app_state));
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_desktop_fonts(cx).unwrap();
            let initial = state_cell.borrow_mut().take().unwrap();
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(initial, cx)),
                )
                .unwrap();
            *out.borrow_mut() = Some(win);
        });
        let win_handle = handle_cell.borrow_mut().take().unwrap();
        let headless = platform.windows().into_iter().next().unwrap();
        headless.request_frame();
        let before = app
            .update(|cx| win_handle.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .unwrap();
        let b = &before.elements["desktop.explorer.masonry"].bounds;
        let pos = point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5));
        headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: pos,
            modifiers: Modifiers::default(),
            click_count: 1,
            ..Default::default()
        }));
        headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: pos,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        headless.request_frame();
        let cold_frame = app
            .update(|cx| win_handle.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .unwrap();
        let violations = ui::audit_frame_snapshot(&cold_frame);
        assert!(
            violations.is_empty(),
            "8-doc cold masonry frame audit violations: {violations:?}"
        );
    }

    #[test]
    fn odd_width_scroll_recomputes_masonry_layout_only_once() {
        let platform = HeadlessPlatform::new(1281, 800, 1.0);
        let mut app_state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        for i in 0..30 {
            let prefix = (b'd' + (i % 5) as u8) as char;
            app_state.store.create_linked_doc(
                format!("Odd Width Note {i}"),
                affine_store::directory::DocMode::Page,
                1_900_000_000_000 + i64::from(i) * 1000,
                &format!("{prefix}-odd-{i:02}"),
            );
        }
        app_state.navigate_active_pane(DesktopRoute::AllDocs);

        let handle_cell = Rc::new(RefCell::new(None));
        let out = Rc::clone(&handle_cell);
        let state_cell = RefCell::new(Some(app_state));
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_desktop_fonts(cx).unwrap();
            let initial = state_cell.borrow_mut().take().unwrap();
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1281.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(initial, cx)),
                )
                .unwrap();
            *out.borrow_mut() = Some(win);
        });
        let win_handle = handle_cell.borrow_mut().take().unwrap();
        let headless = platform.windows().into_iter().next().unwrap();
        headless.request_frame();
        let before = app
            .update(|cx| win_handle.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .unwrap();
        let b = &before.elements["desktop.explorer.masonry"].bounds;
        let pos = point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5));

        let start_recomputes = MASONRY_LAYOUT_RECOMPUTES.with(Cell::get);
        headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: pos,
            modifiers: Modifiers::default(),
            click_count: 1,
            ..Default::default()
        }));
        headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: pos,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        headless.request_frame();
        assert_eq!(
            MASONRY_LAYOUT_RECOMPUTES.with(Cell::get) - start_recomputes,
            1,
            "cold switch to masonry at 1281x800 must compute layout exactly once"
        );

        let center = point(px(640.0), px(400.0));
        for step in 0..5 {
            headless.dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: center,
                delta: ScrollDelta::Pixels(point(px(0.0), px(-180.0))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
            headless.request_frame();
            assert_eq!(
                MASONRY_LAYOUT_RECOMPUTES.with(Cell::get) - start_recomputes,
                1,
                "odd-width scroll step {step} must never ping-pong recompute"
            );
        }
    }

    #[test]
    fn masonry_element_ids_isolate_namespaces_and_card_indices() {
        let ungrouped = PlacedCard {
            group_idx: None,
            item_idx: 0,
            x: 0.0,
            y: 0.0,
            h: 100.0,
            y_end: 100.0,
        };
        let grouped = PlacedCard {
            group_idx: Some(0),
            item_idx: 0,
            ..ungrouped
        };
        assert_ne!(masonry_card_id(&ungrouped), masonry_card_id(&grouped));

        let card_id = ElementId::from(("masonry-card", masonry_card_id(&grouped)));
        let hdr_id = ElementId::from(("masonry-hdr", 0_u64));
        let sticky_id = ElementId::from(("masonry-sticky", 0_u64));
        assert_ne!(card_id, hdr_id);
        assert_ne!(card_id, sticky_id);
        assert_ne!(hdr_id, sticky_id);
    }
}
