//! Shared render primitive, layout output, and rendering context types for `affine:database`.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};

use blocksuite_playground_doc::read::{DatabaseData, DatabaseRow, DatabaseView};
use ui::{Hsla, Pixels, Point, Window};

use crate::{
    block_flow::{
        CodeScroll, FlowRect, InlineAlign, InlineBaseline, InlineLayout, InlineStyle, TableCellHit,
        layout_inline,
    },
    rich_text::LaidOutRichParagraph,
    theme::{IconPaint, Palette, PlaygroundTheme},
};

use super::{
    DatabaseAuthoringHit, DatabaseHitTarget, DatabasePopoverAnchor, DatabaseUiState,
    rich_cell_cache::DatabaseBlockCellCache,
};

/// Paint primitives emitted by the database renderer and converted into `block_flow::Prim`.
#[derive(Clone)]
pub enum DatabasePrim {
    Quad {
        rect: FlowRect,
        fill: Option<Hsla>,
        border: Option<Hsla>,
        radius: f32,
        dashed: bool,
    },
    Text {
        x: f32,
        y: f32,
        layout: Rc<InlineLayout>,
        clip: Option<FlowRect>,
    },
    Rich {
        x: f32,
        y: f32,
        layout: Arc<LaidOutRichParagraph>,
        clip: Option<FlowRect>,
    },
    Icon {
        rect: FlowRect,
        icon: IconPaint,
        color: Hsla,
    },
    Chevron {
        rect: FlowRect,
        collapsed: bool,
        color: Hsla,
    },
}

/// Block-local geometry and optional laid-out rich paragraph for the currently focused
/// inline-edited database cell (`LiveRichCell` or `ScalarCell`).
#[derive(Clone)]
pub struct DatabaseActiveCellLayout {
    pub rect: FlowRect,
    pub scrolls_x: bool,
    pub cell: Option<(String, String)>,
    pub rich_hit: Option<TableCellHit>,
}

/// Complete laid-out database block ready to wrap in `BlockBody`.
pub struct DatabaseLayoutOutput {
    pub height: f32,
    pub plain: String,
    pub prims: Vec<DatabasePrim>,
    pub sticky_prim_ranges: Vec<std::ops::Range<usize>>,
    pub code_scroll: Option<CodeScroll>,
    pub hits: Vec<DatabaseHitTarget>,
    pub authoring_hits: Vec<DatabaseAuthoringHit>,
    pub popover_anchor: Option<DatabasePopoverAnchor>,
    pub active_cell: Option<DatabaseActiveCellLayout>,
    pub overflow_tabs: Vec<usize>,
    pub view_tabs_scroll_px: f32,
    pub view_tabs_max_scroll_px: f32,
    pub(crate) accessibility: Option<super::DatabaseAccessibility>,
    pub(crate) snapshots: super::snapshot_regions::SnapshotLayout,
}

/// Shared rendering context passed into Table / Kanban / Calendar view painters.
pub(super) struct DbRenderCtx<'a> {
    pub data: &'a DatabaseData,
    pub view: &'a DatabaseView,
    pub rows: &'a [DatabaseRow],
    /// The rows that select-all and the selection bar of a Table act on.
    pub selectable_rows: &'a [String],
    pub ui_state: &'a DatabaseUiState,
    pub theme: PlaygroundTheme,
    pub palette: Palette,
    pub direction: ui::Direction,
    /// Language of the database texts.
    pub locale: crate::i18n::Locale,
    pub form_factor: crate::block_flow::FormFactor,
    pub width: f32,
    pub mobile_readonly: bool,
    pub now_ms: i64,
    pub offset_at_ms: &'a dyn Fn(i64) -> i32,
    pub page_titles: &'a BTreeMap<String, String>,
    pub pointer_in_view: Option<Point<Pixels>>,
    pub window: &'a Window,
    pub cell_cache: Option<&'a RefCell<DatabaseBlockCellCache>>,
}

impl DbRenderCtx<'_> {
    /// Resolve `(row_bg, icon_color, label_color)` for a database context menu item, matching
    /// BlockSuite `0.27.5` `MenuButton` / `MobileMenuButton`:
    /// - Desktop (`!touch`): destructive items stay neutral at rest and switch to
    ///   `--affine-background-error-color` + `--affine-v2-status-error` icon & text on hover.
    /// - Touch (`touch`): destructive items show `--affine-v2-status-error` on the icon at rest
    ///   while keeping primary label color and no hover background.
    pub(super) fn menu_item_colors(
        &self,
        rect: FlowRect,
        is_destructive: bool,
    ) -> (Option<Hsla>, Hsla, Hsla) {
        if !is_destructive {
            return (None, self.palette.icon, self.palette.text_primary);
        }
        let error_ink = self
            .theme
            .css_var("--affine-v2-status-error")
            .unwrap_or(self.palette.error);
        if self.form_factor.is_touch_form_factor() {
            (None, error_ink, self.palette.text_primary)
        } else if self
            .pointer_in_view
            .is_some_and(|p| rect.contains(p.x.into(), p.y.into()))
        {
            let error_bg = self
                .theme
                .css_var("--affine-background-error-color")
                .unwrap_or(self.palette.error_background);
            (Some(error_bg), error_ink, error_ink)
        } else {
            (None, self.palette.icon, self.palette.text_primary)
        }
    }
    pub(super) fn inside_border(&self) -> Hsla {
        self.theme
            .css_var("--affine-v2-layer-insideBorder-border")
            .unwrap_or(self.palette.border)
    }

    pub(super) fn hairline(rect: FlowRect, color: Hsla) -> DatabasePrim {
        DatabasePrim::Quad {
            rect,
            fill: Some(color),
            border: None,
            radius: 0.0,
            dashed: false,
        }
    }

    /// Pushes the 8 px progress track and its fill when `ratio` is above zero.
    /// Exact completion (`is_complete`, matching JS `progress === 100`) uses
    /// `--affine-success-color`; all other non-zero values (including `> 100`) use
    /// `--affine-processing-color`.
    pub(super) fn push_progress_bar(
        &self,
        prims: &mut Vec<DatabasePrim>,
        x: f32,
        y: f32,
        width: f32,
        ratio: f32,
        is_complete: bool,
    ) {
        prims.push(DatabasePrim::Quad {
            rect: FlowRect::new(x, y, width, 8.0),
            fill: Some(self.palette.background_secondary),
            border: Some(self.palette.border),
            radius: 4.0,
            dashed: false,
        });
        if ratio > 0.0 {
            let fill_color = if is_complete {
                self.theme
                    .css_var("--affine-success-color")
                    .unwrap_or(self.palette.brand)
            } else {
                self.theme
                    .css_var("--affine-processing-color")
                    .unwrap_or(self.palette.brand)
            };
            prims.push(DatabasePrim::Quad {
                rect: FlowRect::new(x, y, (width * ratio).max(4.0), 8.0),
                fill: Some(fill_color),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
    }

    pub(super) fn inline(
        &self,
        text: &str,
        style: InlineStyle,
        max_width: f32,
        line_height: f32,
        align: InlineAlign,
    ) -> Rc<InlineLayout> {
        Rc::new(layout_inline(
            text,
            &style,
            max_width.max(1.0),
            line_height,
            InlineBaseline::Of(&style),
            align,
            self.window,
        ))
    }

    /// Truncate `text` to fit within `max_width`, appending `…` (trimming trailing whitespace
    /// before `…`) while preserving any outer `\u{2066}...\u{2069}` `BidiIsolation::LtrIsolate`
    /// wrapper.
    pub(super) fn truncate_text(
        &self,
        text: &str,
        style: InlineStyle,
        max_width: f32,
        line_height: f32,
    ) -> (String, Rc<InlineLayout>) {
        let (cut, layout) = self.truncate(text, style, max_width, line_height);
        let shown = match cut {
            None => text.to_string(),
            Some(end) => {
                let (isolated, inner) = split_isolation(text);
                let mut shown = String::with_capacity(end + 9);
                if isolated {
                    shown.push('\u{2066}');
                }
                push_ellipsized(&mut shown, inner.get(..end).unwrap_or_default(), isolated);
                shown
            }
        };
        (shown, layout)
    }

    /// The layout of [`Self::truncate_text`] without its text.
    pub(super) fn truncate_text_layout(
        &self,
        text: &str,
        style: InlineStyle,
        max_width: f32,
        line_height: f32,
    ) -> Rc<InlineLayout> {
        self.truncate(text, style, max_width, line_height).1
    }

    /// Truncates `text` and lays out the result. Gives `None` when the whole text fits. Else gives the
    /// byte end of the trimmed prefix before `…`, in the text inside the isolation.
    ///
    /// On one line, `layout_inline` keeps the pieces of the full text before the piece that
    /// holds the cut, so a probe shapes only that last word with its `…`.
    fn truncate(
        &self,
        text: &str,
        style: InlineStyle,
        max_width: f32,
        line_height: f32,
    ) -> (Option<usize>, Rc<InlineLayout>) {
        let max_width = max_width.max(1.0);
        let full = self.inline(
            text,
            style.clone(),
            f32::MAX,
            line_height,
            InlineAlign::Left,
        );
        let limit = max_width + 0.25;
        if full.content_width() <= limit {
            return (None, full);
        }
        let (isolated, inner) = split_isolation(text);
        let offset = if isolated { '\u{2066}'.len_utf8() } else { 0 };
        let mut buf = String::with_capacity(text.len() + 6);
        if text.contains('\n') {
            let mut layout_of = |end: usize| {
                buf.clear();
                push_ellipsized(
                    &mut buf,
                    text.get(..offset + end).unwrap_or_default(),
                    isolated,
                );
                self.inline(
                    &buf,
                    style.clone(),
                    f32::MAX,
                    line_height,
                    InlineAlign::Left,
                )
            };
            let best = bisect_cut(inner, |end| {
                Some(layout_of(end)).filter(|layout| layout.content_width() <= limit)
            });
            return match best {
                Some((end, layout)) => (Some(end), layout),
                None => (Some(0), layout_of(0)),
            };
        }
        // `(byte start, x, widest right edge before it)` of each piece of `full`.
        let mut pieces = Vec::new();
        let (mut start, mut right) = (0usize, 0.0_f32);
        for (x, visible_width, shaped) in full.line_pieces() {
            pieces.push((start, x, right));
            start += shaped.text.len();
            right = right.max(x + visible_width);
        }
        // For a shown prefix: the piece that holds its last byte, the width of the prefix with
        // `…`, and the shaped tail. The tail is the prefix from the start of that piece, with `…`.
        let mut tail_of = |end: usize| {
            let end = offset + end;
            let m = pieces
                .partition_point(|&(s, _, _)| s < end)
                .saturating_sub(1);
            let (start, x, right) = pieces.get(m).copied().unwrap_or_default();
            buf.clear();
            push_ellipsized(&mut buf, text.get(start..end).unwrap_or_default(), isolated);
            let tail = InlineLayout::shape_piece(self.window, &buf, &style);
            // The tail ends in `…` or `\u{2069}`, so all of its width is visible.
            (m, right.max(x + f32::from(tail.width())), tail)
        };
        let best = bisect_cut(inner, |end| {
            let (m, width, tail) = tail_of(end);
            (width <= limit).then_some((m, tail))
        });
        let (end, (m, tail)) = best.unwrap_or_else(|| {
            let (m, _, tail) = tail_of(0);
            (0, (m, tail))
        });
        (Some(end), Rc::new(full.with_tail(m, tail)))
    }

    pub(super) fn single_line_clipped(
        &self,
        text: &str,
        style: InlineStyle,
        x: f32,
        y: f32,
        max_width: f32,
        line_height: f32,
        align: InlineAlign,
    ) -> DatabasePrim {
        let layout = self.truncate_text_layout(text, style, max_width, line_height);
        let draw_x = match align {
            InlineAlign::Left => x,
            InlineAlign::Center => x + ((max_width - layout.content_width()) * 0.5).max(0.0),
            InlineAlign::Right => x + (max_width - layout.content_width()).max(0.0),
        };
        DatabasePrim::Text {
            x: draw_x,
            y,
            layout,
            clip: Some(FlowRect::new(x, y, max_width.max(1.0), line_height)),
        }
    }
}

/// Splits an outer `\u{2066}...\u{2069}` isolation off `text`.
fn split_isolation(text: &str) -> (bool, &str) {
    match text
        .strip_prefix('\u{2066}')
        .and_then(|s| s.strip_suffix('\u{2069}'))
    {
        Some(inner) => (true, inner),
        None => (false, text),
    }
}

/// Appends `head`, `…`, and the closing `\u{2069}` of an isolated text to `buf`.
fn push_ellipsized(buf: &mut String, head: &str, isolated: bool) {
    buf.push_str(head);
    buf.push('\u{2026}');
    if isolated {
        buf.push('\u{2069}');
    }
}

/// Bisects the character cuts of `inner` for the longest prefix that fits. Gives the byte end of
/// the trimmed prefix and the fit of the last cut that `probe` accepts.
fn bisect_cut<T>(inner: &str, mut probe: impl FnMut(usize) -> Option<T>) -> Option<(usize, T)> {
    let starts: Vec<usize> = inner.char_indices().map(|(i, _)| i).collect();
    let (mut lo, mut hi, mut best) = (0usize, starts.len(), None);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cut = starts.get(mid).copied().unwrap_or(inner.len());
        let end = inner.get(..cut).unwrap_or_default().trim_end().len();
        match probe(end) {
            Some(fit) => (lo, best) = (mid, Some((end, fit))),
            None => hi = mid - 1,
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{DatabaseData, DatabaseView, DatabaseViewMode, RichText};
    use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions, point, px};

    use super::*;
    use crate::{
        block_flow::FormFactor,
        database::{DatabaseUiState, view_tabs::default_table_view},
        theme::{FONT_SANS, TYPOGRAPHY},
    };

    /// The truncation that lays out every bisected candidate whole.
    fn relayout_truncation(
        ctx: &DbRenderCtx<'_>,
        text: &str,
        style: InlineStyle,
        max_width: f32,
        line_height: f32,
    ) -> (String, Rc<InlineLayout>) {
        let max_width = max_width.max(1.0);
        let layout =
            |s: &str| ctx.inline(s, style.clone(), f32::MAX, line_height, InlineAlign::Left);
        let full = layout(text);
        if full.content_width() <= max_width + 0.25 {
            return (text.to_string(), full);
        }
        let (isolated, inner) = split_isolation(text);
        let wrap = |c: &str| {
            if isolated {
                format!("\u{2066}{c}\u{2069}")
            } else {
                c.to_string()
            }
        };
        let boundaries: Vec<usize> = inner.char_indices().map(|(i, _)| i).collect();
        let (mut lo, mut hi) = (0usize, boundaries.len());
        let mut best_text = wrap("\u{2026}");
        let mut best_layout = layout(&best_text);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let cut = boundaries.get(mid).copied().unwrap_or(inner.len());
            let candidate = wrap(&format!("{}\u{2026}", inner[..cut].trim_end()));
            let candidate_layout = layout(&candidate);
            if candidate_layout.content_width() <= max_width + 0.25 {
                (best_text, best_layout, lo) = (candidate, candidate_layout, mid);
            } else {
                hi = mid - 1;
            }
        }
        (best_text, best_layout)
    }

    type Fields = (usize, u32, u32, u32, usize, usize, String);

    fn fields(layout: &InlineLayout) -> (Vec<Fields>, [u32; 4], usize) {
        let pieces = layout
            .piece_fields()
            .into_iter()
            .map(|(line, x, w, shift, start, len, text)| {
                (
                    line,
                    x.to_bits(),
                    w.to_bits(),
                    shift.to_bits(),
                    start,
                    len,
                    text,
                )
            })
            .collect();
        let scalars = [
            layout.content_width().to_bits(),
            layout.width.to_bits(),
            layout.baseline.to_bits(),
            layout.line_height.to_bits(),
        ];
        (pieces, scalars, layout.line_count)
    }

    fn with_ctx(f: impl FnOnce(&DbRenderCtx<'_>)) {
        let data = DatabaseData {
            title: Default::default(),
            columns: vec![],
            views: vec![],
            cells: BTreeMap::new(),
            rows: vec![],
        };
        let view = DatabaseView {
            id: "v".into(),
            name: "Table".into(),
            mode: DatabaseViewMode::Table,
            columns: vec![],
            filter: None,
            sort: None,
            group_by: None,
            group_properties: vec![],
            header: None,
            date: None,
            card: None,
            ui: None,
            extra: BTreeMap::new(),
        };
        let ui_state = DatabaseUiState::default();
        let titles = BTreeMap::new();
        let theme = PlaygroundTheme::Light;
        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).expect("register fonts"));
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                f(&DbRenderCtx {
                    cell_cache: None,
                    data: &data,
                    view: &view,
                    rows: &[],
                    selectable_rows: &[],
                    ui_state: &ui_state,
                    theme,
                    palette: theme.palette(),
                    direction: Direction::Ltr,
                    locale: crate::i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    width: 600.0,
                    mobile_readonly: false,
                    now_ms: 0,
                    offset_at_ms: &|_| 0,
                    page_titles: &titles,
                    pointer_in_view: None,
                    window,
                })
            })
            .expect("update window");
        });
    }

    #[test]
    fn truncation_matches_whole_candidate_relayout_bisection_at_every_width() {
        let texts = [
            "Quarterly Product Launch Review Meeting Notes",
            "https://example.com/very/long/path/without/any/spaces?query=value&x=1",
            "中文混排 Emoji 😀🎉 测试文本内容很长 👨‍👩‍👧 end",
            "\u{2066}Alpha Beta Gamma Delta Epsilon\u{2069}",
            "\u{2066}https://example.com/isolated/url/without/spaces\u{2069}",
            "Alpha     Beta     Gamma     Delta",
            "      ",
            "\u{2066}   \u{2069}",
            "مرحبا بالعالم هذا نص عربي طويل جدا",
            "First line is long enough\nSecond line is even longer than it",
            "trailing spaces stay out of the ellipsis   ",
            "  leading spaces then words",
            "x",
            "short",
        ];
        let mut mismatches = Vec::new();
        with_ctx(|ctx| {
            for text in texts {
                for (size, weight) in [
                    (TYPOGRAPHY.font_sm_px, 400.0),
                    (TYPOGRAPHY.font_xs_px, 500.0),
                ] {
                    let style = InlineStyle::new(FONT_SANS, size, weight, ctx.palette.text_primary);
                    let full = ctx.inline(text, style.clone(), f32::MAX, 20.0, InlineAlign::Left);
                    let full_w = full.content_width();
                    let mut widths = vec![0.5, 1.0, 4.0, 9.0, full_w, full_w + 1.0];
                    widths.extend((1..60).map(|i| full_w * i as f32 / 60.0));
                    for max_width in widths {
                        let (want_text, want) =
                            relayout_truncation(ctx, text, style.clone(), max_width, 20.0);
                        let (got_text, got) =
                            ctx.truncate_text(text, style.clone(), max_width, 20.0);
                        let only = ctx.truncate_text_layout(text, style.clone(), max_width, 20.0);
                        if got_text != want_text
                            || fields(&got) != fields(&want)
                            || fields(&only) != fields(&want)
                        {
                            mismatches.push(format!(
                                "{text:?} at {max_width}: {got_text:?} != {want_text:?}"
                            ));
                        }
                    }
                }
            }
        });
        assert!(
            mismatches.is_empty(),
            "{} mismatches: {mismatches:#?}",
            mismatches.len()
        );
    }

    #[test]
    fn menu_item_colors_none_pointer_never_triggers_origin_sentinel_hover() {
        let data = DatabaseData {
            title: RichText::default(),
            columns: Vec::new(),
            rows: Vec::new(),
            views: vec![default_table_view(crate::i18n::Locale::En)],
            cells: BTreeMap::new(),
        };
        let ui_state = DatabaseUiState::default();
        let titles = BTreeMap::new();
        let theme = PlaygroundTheme::Light;
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let origin_rect = FlowRect::new(0.0, 0.0, 120.0, 28.0);
                let mut ctx = DbRenderCtx {
                    cell_cache: None,
                    data: &data,
                    view: &data.views[0],
                    rows: &[],
                    selectable_rows: &[],
                    ui_state: &ui_state,
                    theme,
                    palette: theme.palette(),
                    direction: Direction::Ltr,
                    locale: crate::i18n::Locale::En,
                    form_factor: crate::block_flow::FormFactor::Desktop,
                    width: 600.0,
                    mobile_readonly: false,
                    now_ms: 0,
                    offset_at_ms: &|_| 0,
                    page_titles: &titles,
                    pointer_in_view: None,
                    window,
                };
                // None pointer never falsely highlights a rect covering (0, 0).
                let (bg_none, icon_none, ink_none) = ctx.menu_item_colors(origin_rect, true);
                assert_eq!(bg_none, None);
                assert_eq!(icon_none, ctx.palette.icon);
                assert_eq!(ink_none, ctx.palette.text_primary);

                // Explicit pointer inside origin_rect highlights destructive item.
                ctx.pointer_in_view = Some(point(px(10.0), px(10.0)));
                let (bg_hit, icon_hit, ink_hit) = ctx.menu_item_colors(origin_rect, true);
                assert!(bg_hit.is_some());
                assert_ne!(icon_hit, ctx.palette.icon);
                assert_eq!(icon_hit, ink_hit);

                // Progress bar color matches 0.27.5 in both Light and Dark themes.
                for mode in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
                    ctx.theme = mode;
                    ctx.palette = mode.palette();
                    let success = mode
                        .css_var("--affine-success-color")
                        .expect("--affine-success-color token");
                    let processing = mode
                        .css_var("--affine-processing-color")
                        .expect("--affine-processing-color token");
                    assert_ne!(success, processing);

                    let mut zero = Vec::new();
                    ctx.push_progress_bar(&mut zero, 0.0, 0.0, 100.0, 0.0, false);
                    assert_eq!(zero.len(), 1, "0% draws track only");

                    let mut partial = Vec::new();
                    ctx.push_progress_bar(&mut partial, 0.0, 0.0, 100.0, 0.995, false);
                    assert!(matches!(
                        partial.get(1),
                        Some(DatabasePrim::Quad { fill: Some(c), .. }) if *c == processing
                    ));

                    let mut full = Vec::new();
                    ctx.push_progress_bar(&mut full, 0.0, 0.0, 100.0, 1.0, true);
                    assert!(matches!(
                        full.get(1),
                        Some(DatabasePrim::Quad { fill: Some(c), .. }) if *c == success
                    ));

                    let mut overflow = Vec::new();
                    ctx.push_progress_bar(&mut overflow, 0.0, 0.0, 100.0, 1.0, false);
                    assert!(matches!(
                        overflow.get(1),
                        Some(DatabasePrim::Quad { fill: Some(c), rect, .. })
                            if *c == processing && (rect.w - 100.0).abs() < 0.01
                    ));
                }

                // Table created-time cell leaves Some(0) blank while rendering non-zero timestamps
                // and leaving ordinary date cells with 0 untouched.
                let ts_data = DatabaseData {
                    columns: vec![
                        blocksuite_playground_doc::read::DatabaseColumn {
                            id: "ctime".into(),
                            name: "Created".into(),
                            column_type: "created-time".into(),
                            data: serde_json::json!({}),
                        },
                        blocksuite_playground_doc::read::DatabaseColumn {
                            id: "due".into(),
                            name: "Due".into(),
                            column_type: "date".into(),
                            data: serde_json::json!({}),
                        },
                    ],
                    rows: vec![
                        blocksuite_playground_doc::read::DatabaseRow {
                            row_id: "r0".into(),
                            title: RichText::default(),
                            created_at: Some(0),
                        },
                        blocksuite_playground_doc::read::DatabaseRow {
                            row_id: "r1".into(),
                            title: RichText::default(),
                            created_at: Some(1_772_980_542_000),
                        },
                    ],
                    views: vec![default_table_view(crate::i18n::Locale::En)],
                    cells: BTreeMap::from([(
                        ("r0".into(), "due".into()),
                        blocksuite_playground_doc::read::DatabaseCellValue::Integer(0),
                    )]),
                    ..Default::default()
                };
                let ts_ctx = DbRenderCtx {
                    data: &ts_data,
                    view: &ts_data.views[0],
                    ..ctx
                };
                let ctime_col = crate::database::column_ops::ResolvedTableCol {
                    id: "ctime".into(),
                    name: Some("Created".into()),
                    col_type: "created-time".into(),
                    width: 160.0,
                    schema: Some(&ts_data.columns[0]),
                };
                let date_col = crate::database::column_ops::ResolvedTableCol {
                    id: "due".into(),
                    name: Some("Due".into()),
                    col_type: "date".into(),
                    width: 160.0,
                    schema: Some(&ts_data.columns[1]),
                };
                let rect = FlowRect::new(0.0, 0.0, 160.0, 34.0);
                let mut prims_zero = Vec::new();
                crate::database::render_table_parts::render_table_cell_value(
                    &ts_ctx,
                    &ctime_col,
                    None,
                    &ts_data.rows[0],
                    None,
                    rect,
                    8.0,
                    144.0,
                    34.0,
                    InlineAlign::Left,
                    &mut prims_zero,
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut None,
                );
                assert!(prims_zero.is_empty(), "created-time Some(0) renders blank");

                let mut prims_real = Vec::new();
                crate::database::render_table_parts::render_table_cell_value(
                    &ts_ctx,
                    &ctime_col,
                    None,
                    &ts_data.rows[1],
                    None,
                    rect,
                    8.0,
                    144.0,
                    34.0,
                    InlineAlign::Left,
                    &mut prims_real,
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut None,
                );
                assert_eq!(prims_real.len(), 1, "created-time non-zero renders text");

                let mut prims_date = Vec::new();
                crate::database::render_table_parts::render_table_cell_value(
                    &ts_ctx,
                    &date_col,
                    None,
                    &ts_data.rows[0],
                    None,
                    rect,
                    8.0,
                    144.0,
                    34.0,
                    InlineAlign::Left,
                    &mut prims_date,
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut None,
                );
                assert_eq!(prims_date.len(), 1, "ordinary date Some(0) still renders");
            })
            .expect("update window");
        });
    }
}
