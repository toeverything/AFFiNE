use crate::{
    App, Bounds, DevicePixels, Half, Hsla, LineLayout, Pixels, Point, RenderGlyphParams, Result,
    SharedString, StrikethroughStyle, TextAlign, UnderlineStyle, Window, WrapBoundary,
    WrappedLineLayout, black, fill, point, px, size, underline_y_offset,
};
use derive_more::{Deref, DerefMut};
use smallvec::SmallVec;
use std::{ops::Range, sync::Arc};

/// Pre-computed glyph data for efficient painting without per-glyph cache lookups.
///
/// This is produced by `ShapedLine::compute_glyph_raster_data` during prepaint
/// and consumed by `ShapedLine::paint_with_raster_data` during paint.
#[derive(Clone, Debug)]
pub struct GlyphRasterData {
    /// The raster bounds for each glyph, in paint order.
    pub bounds: Vec<Bounds<DevicePixels>>,
    /// The render params for each glyph (needed for sprite atlas lookup).
    pub params: Vec<RenderGlyphParams>,
}

/// Set the text decoration for a run of text.
#[derive(Debug, Clone)]
pub struct DecorationRun {
    /// The length of the run in utf-8 bytes.
    pub len: u32,

    /// The color for this run
    pub color: Hsla,

    /// The background color for this run
    pub background_color: Option<Hsla>,

    /// The underline style for this run
    pub underline: Option<UnderlineStyle>,

    /// The strikethrough style for this run
    pub strikethrough: Option<StrikethroughStyle>,
}

/// A line of text that has been shaped and decorated.
#[derive(Clone, Default, Debug, Deref, DerefMut)]
pub struct ShapedLine {
    #[deref]
    #[deref_mut]
    pub(crate) layout: Arc<LineLayout>,
    /// The text that was shaped for this line.
    pub text: SharedString,
    pub(crate) decoration_runs: SmallVec<[DecorationRun; 1]>,
}

impl ShapedLine {
    /// Returns a forward-only cursor for this shaped line.
    pub fn cursor(&self) -> ShapedLineCursor<'_> {
        assert_eq!(
            self.len(),
            self.text.len(),
            "cannot split a shaped line with an adjusted length"
        );
        let byte_ordered = self
            .layout
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.index))
            .is_sorted();
        ShapedLineCursor {
            line: self,
            unordered_remainder: (!byte_ordered).then(|| self.clone()),
            byte_index: 0,
            run_index: 0,
            glyph_index: 0,
            decoration_index: 0,
            decoration_offset: 0,
            x_offset: px(0.),
        }
    }

    /// The length of the line in utf-8 bytes.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.layout.len
    }

    /// The width of the shaped line in pixels.
    ///
    /// This is the glyph advance width computed by the text shaping system and is useful for
    /// incrementally advancing a "pen" when painting multiple fragments on the same row.
    pub fn width(&self) -> Pixels {
        self.layout.width
    }

    /// Compatibility index lookup returning the cluster start byte index at `x`, or `None` past `width`.
    pub fn index_for_x(&self, x: Pixels) -> Option<usize> {
        self.layout.legacy_index_for_x(x)
    }

    /// Override the len, useful if you're rendering text a
    /// as text b (e.g. rendering invisibles).
    pub fn with_len(mut self, len: usize) -> Self {
        let layout = self.layout.as_ref();
        self.layout = Arc::new(LineLayout {
            font_size: layout.font_size,
            width: layout.width,
            ascent: layout.ascent,
            descent: layout.descent,
            runs: layout.runs.clone(),
            len,
            base_direction: layout.base_direction,
        });
        self
    }

    /// Paint the line of text to the window.
    pub fn paint(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        align: TextAlign,
        align_width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        self.paint_with_underline_handler(
            origin,
            line_height,
            align,
            align_width,
            window,
            cx,
            |_, origin, width, style, window| window.paint_underline(origin, width, style),
        )
    }

    /// Paint the line with a handler for each underline.
    pub fn paint_with_underline_handler(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        align: TextAlign,
        align_width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
        mut paint_underline: impl FnMut(
            Range<usize>,
            Point<Pixels>,
            Pixels,
            &UnderlineStyle,
            &mut Window,
        ),
    ) -> Result<()> {
        paint_line(
            origin,
            &self.layout,
            line_height,
            align,
            align_width,
            &self.decoration_runs,
            &[],
            window,
            cx,
            &mut paint_underline,
        )
    }

    /// Paint the background of the line to the window.
    pub fn paint_background(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        align: TextAlign,
        align_width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        if !has_background(&self.decoration_runs) {
            return Ok(());
        }
        paint_line_background(
            origin,
            &self.layout,
            line_height,
            align,
            align_width,
            &self.decoration_runs,
            &[],
            window,
            cx,
        )?;

        Ok(())
    }

    /// Split this shaped line at a byte index, returning `(prefix, suffix)`.
    ///
    /// - `prefix` contains glyphs for bytes `[0, byte_index)` with original positions.
    ///   Its width equals the x-advance up to the split point.
    /// - `suffix` contains glyphs for bytes `[byte_index, len)` with positions
    ///   shifted left so the first glyph starts at x=0, and byte indices rebased to 0.
    /// - Decoration runs are partitioned at the boundary; a run that straddles it is
    ///   split into two with adjusted lengths.
    /// - `font_size`, `ascent`, and `descent` are copied to both halves.
    pub fn split_at(&self, byte_index: usize) -> (ShapedLine, ShapedLine) {
        let (left_layout, right_layout) = self.layout.split_at(byte_index);

        // Partition decoration runs. A run straddling the boundary is split into two.
        let mut left_decorations = SmallVec::new();
        let mut right_decorations = SmallVec::new();
        let mut decoration_offset = 0u32;
        let split_point = byte_index as u32;

        for decoration in &self.decoration_runs {
            let run_end = decoration_offset + decoration.len;

            if run_end <= split_point {
                left_decorations.push(decoration.clone());
            } else if decoration_offset >= split_point {
                right_decorations.push(decoration.clone());
            } else {
                let left_len = split_point - decoration_offset;
                let right_len = run_end - split_point;
                left_decorations.push(DecorationRun {
                    len: left_len,
                    color: decoration.color,
                    background_color: decoration.background_color,
                    underline: decoration.underline,
                    strikethrough: decoration.strikethrough,
                });
                right_decorations.push(DecorationRun {
                    len: right_len,
                    color: decoration.color,
                    background_color: decoration.background_color,
                    underline: decoration.underline,
                    strikethrough: decoration.strikethrough,
                });
            }

            decoration_offset = run_end;
        }

        // Split text
        let left_text = if byte_index == self.text.len() {
            self.text.clone()
        } else {
            SharedString::new(&self.text[..byte_index])
        };
        let right_text = if byte_index == 0 {
            self.text.clone()
        } else {
            SharedString::new(&self.text[byte_index..])
        };

        let left = ShapedLine {
            layout: Arc::new(left_layout),
            text: left_text,
            decoration_runs: left_decorations,
        };

        let right = ShapedLine {
            layout: Arc::new(right_layout),
            text: right_text,
            decoration_runs: right_decorations,
        };

        (left, right)
    }
}

/// Incrementally splits a [`ShapedLine`] at increasing UTF-8 byte boundaries.
///
/// Each piece preserves the original glyphs and decorations, rebased as in
/// [`ShapedLine::split_at`]. Byte-ordered glyphs are advanced in linear time,
/// copying each glyph and byte at most once; visually reordered glyphs fall
/// back to the existing split operation.
pub struct ShapedLineCursor<'a> {
    line: &'a ShapedLine,
    /// Bidirectional shaping can put glyphs out of byte order.
    unordered_remainder: Option<ShapedLine>,
    byte_index: usize,
    run_index: usize,
    glyph_index: usize,
    decoration_index: usize,
    decoration_offset: u32,
    x_offset: Pixels,
}

impl<'a> ShapedLineCursor<'a> {
    /// Returns the original line's x position at the current boundary.
    pub fn x_offset(&self) -> Pixels {
        self.x_offset
    }
}

impl LineLayout {
    /// Paint this layout to the window, using the given decoration runs to color
    /// glyphs and draw underlines and strikethroughs.
    ///
    /// This is a lower-level alternative to [`ShapedLine::paint`] for callers that
    /// hold a bare layout and track decorations themselves.
    pub fn paint(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        align: TextAlign,
        align_width: Option<Pixels>,
        decoration_runs: &[DecorationRun],
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        paint_line(
            origin,
            self,
            line_height,
            align,
            align_width,
            decoration_runs,
            &[],
            window,
            cx,
            &mut |_, origin, width, style, window| window.paint_underline(origin, width, style),
        )
    }

    /// Paint the background of this layout to the window, using the given
    /// decoration runs to determine background colors.
    ///
    /// This is a lower-level alternative to [`ShapedLine::paint_background`] for
    /// callers that hold a bare layout and track decorations themselves.
    pub fn paint_background(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        align: TextAlign,
        align_width: Option<Pixels>,
        decoration_runs: &[DecorationRun],
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        if !has_background(decoration_runs) {
            return Ok(());
        }
        paint_line_background(
            origin,
            self,
            line_height,
            align,
            align_width,
            decoration_runs,
            &[],
            window,
            cx,
        )
    }
}

/// A line of text that has been shaped, decorated, and wrapped by the text layout system.
#[derive(Default, Debug, Deref, DerefMut)]
pub struct WrappedLine {
    #[deref]
    #[deref_mut]
    pub(crate) layout: Arc<WrappedLineLayout>,
    /// The text that was shaped for this line.
    pub text: SharedString,
    pub(crate) decoration_runs: Vec<DecorationRun>,
}

impl WrappedLine {
    /// The length of the underlying, unwrapped layout, in utf-8 bytes.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.layout.len()
    }

    /// Paint this line of text to the window.
    pub fn paint(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        align: TextAlign,
        bounds: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        let align_width = match bounds {
            Some(bounds) => Some(bounds.size.width),
            None => self.layout.wrap_width,
        };

        if !self.layout.visual_rows.is_empty() {
            for (row_ix, row) in self.layout.visual_rows.iter().enumerate() {
                paint_line(
                    point(origin.x, origin.y + line_height * row_ix as f32),
                    &row.layout,
                    line_height,
                    align,
                    align_width,
                    &self.decoration_runs,
                    &[],
                    window,
                    cx,
                    &mut |_, origin, width, style, window| {
                        window.paint_underline(origin, width, style)
                    },
                )?;
            }
            return Ok(());
        }

        paint_line(
            origin,
            &self.layout.unwrapped_layout,
            line_height,
            align,
            align_width,
            &self.decoration_runs,
            &self.wrap_boundaries,
            window,
            cx,
            &mut |_, origin, width, style, window| window.paint_underline(origin, width, style),
        )?;

        Ok(())
    }

    /// Paint the background of line of text to the window.
    pub fn paint_background(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        align: TextAlign,
        bounds: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        let align_width = match bounds {
            Some(bounds) => Some(bounds.size.width),
            None => self.layout.wrap_width,
        };

        if !has_background(&self.decoration_runs) {
            return Ok(());
        }
        if !self.layout.visual_rows.is_empty() {
            for (row_ix, row) in self.layout.visual_rows.iter().enumerate() {
                paint_line_background(
                    point(origin.x, origin.y + line_height * row_ix as f32),
                    &row.layout,
                    line_height,
                    align,
                    align_width,
                    &self.decoration_runs,
                    &[],
                    window,
                    cx,
                )?;
            }
            return Ok(());
        }
        paint_line_background(
            origin,
            &self.layout.unwrapped_layout,
            line_height,
            align,
            align_width,
            &self.decoration_runs,
            &self.wrap_boundaries,
            window,
            cx,
        )?;

        Ok(())
    }
}

fn paint_line(
    origin: Point<Pixels>,
    layout: &LineLayout,
    line_height: Pixels,
    align: TextAlign,
    align_width: Option<Pixels>,
    decoration_runs: &[DecorationRun],
    wrap_boundaries: &[WrapBoundary],
    window: &mut Window,
    cx: &mut App,
    paint_underline: &mut dyn FnMut(
        Range<usize>,
        Point<Pixels>,
        Pixels,
        &UnderlineStyle,
        &mut Window,
    ),
) -> Result<()> {
    let line_bounds = line_paint_bounds(
        origin,
        layout,
        line_height,
        align,
        align_width,
        wrap_boundaries,
    );
    window.paint_layer(line_bounds, |window| {
        let padding_top = (line_height - layout.ascent - layout.descent) / 2.;
        let baseline_offset = point(px(0.), padding_top + layout.ascent);
        let underline_y_offset = underline_y_offset(line_height, layout.ascent, layout.descent);
        let all_decorations = decoration_runs;
        let mut decoration_runs = all_decorations.iter();
        let mut run_start = 0;
        let mut wraps = wrap_boundaries.iter().peekable();
        let mut run_end = 0;
        let mut color = black();
        let mut current_underline: Option<(Point<Pixels>, UnderlineStyle, Range<usize>)> = None;
        let mut current_strikethrough: Option<(Point<Pixels>, StrikethroughStyle)> = None;
        let mut glyph_painter = crate::fast::glyphs::LineGlyphPainter::new(window);
        let mut glyph_origin = point(
            aligned_origin_x(
                origin,
                align_width.unwrap_or(layout.width),
                px(0.0),
                &align,
                layout,
                wraps.peek(),
            ),
            origin.y,
        );
        let mut prev_glyph_position = Point::default();
        let mut max_glyph_size = size(px(0.), px(0.));
        let mut last_row_origin_x = glyph_origin.x;
        for (run_ix, run) in layout.runs.iter().enumerate() {
            max_glyph_size =
                crate::fast::glyphs::bounding_box(window, cx, run.font_id, layout.font_size).size;

            for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                glyph_origin.x += glyph.position.x - prev_glyph_position.x;

                if wraps.peek() == Some(&&WrapBoundary { run_ix, glyph_ix }) {
                    wraps.next();
                    let next_origin_x = aligned_origin_x(
                        origin,
                        align_width.unwrap_or(layout.width),
                        glyph.position.x,
                        &align,
                        layout,
                        wraps.peek(),
                    );
                    if let Some((underline_origin, underline_style, underline_range)) =
                        current_underline.as_mut()
                    {
                        if glyph_origin.x == underline_origin.x {
                            underline_origin.x -= max_glyph_size.width.half();
                        };
                        paint_underline(
                            underline_range.clone(),
                            *underline_origin,
                            glyph_origin.x - underline_origin.x,
                            underline_style,
                            window,
                        );
                        if glyph.index < run_end {
                            underline_origin.x = next_origin_x;
                            underline_origin.y += line_height;
                        } else {
                            current_underline = None;
                        }
                    }
                    if let Some((strikethrough_origin, strikethrough_style)) =
                        current_strikethrough.as_mut()
                    {
                        if glyph_origin.x == strikethrough_origin.x {
                            strikethrough_origin.x -= max_glyph_size.width.half();
                        };
                        window.paint_strikethrough(
                            *strikethrough_origin,
                            glyph_origin.x - strikethrough_origin.x,
                            strikethrough_style,
                        );
                        if glyph.index < run_end {
                            strikethrough_origin.x = next_origin_x;
                            strikethrough_origin.y += line_height;
                        } else {
                            current_strikethrough = None;
                        }
                    }

                    glyph_origin.x = next_origin_x;
                    last_row_origin_x = next_origin_x;
                    glyph_origin.y += line_height;
                }
                prev_glyph_position = glyph.position;

                let mut finished_underline: Option<(Point<Pixels>, UnderlineStyle, Range<usize>)> =
                    None;
                let mut finished_strikethrough: Option<(Point<Pixels>, StrikethroughStyle)> = None;
                if glyph.index < run_start {
                    // Visual order may traverse the logical color runs backwards.
                    decoration_runs = all_decorations.iter();
                    run_end = 0;
                }
                if glyph.index >= run_end {
                    let mut style_run = decoration_runs.next();

                    // ignore style runs that apply to a partial glyph
                    while let Some(run) = style_run {
                        if glyph.index < run_end + (run.len as usize) {
                            break;
                        }
                        run_end += run.len as usize;
                        style_run = decoration_runs.next();
                    }

                    if let Some(style_run) = style_run {
                        run_start = run_end;
                        let style_run_start = run_end;
                        if let Some((_, underline_style, underline_range)) = &mut current_underline
                        {
                            if style_run.underline.as_ref() != Some(underline_style) {
                                finished_underline = current_underline.take();
                            } else {
                                underline_range.end = style_run_start + style_run.len as usize;
                            }
                        }
                        if let Some(run_underline) = style_run.underline.as_ref() {
                            current_underline.get_or_insert((
                                point(glyph_origin.x, glyph_origin.y + underline_y_offset),
                                UnderlineStyle {
                                    color: Some(run_underline.color.unwrap_or(style_run.color)),
                                    thickness: run_underline.thickness,
                                    wavy: run_underline.wavy,
                                },
                                style_run_start..style_run_start + style_run.len as usize,
                            ));
                        }
                        if let Some((_, strikethrough_style)) = &mut current_strikethrough
                            && style_run.strikethrough.as_ref() != Some(strikethrough_style)
                        {
                            finished_strikethrough = current_strikethrough.take();
                        }
                        if let Some(run_strikethrough) = style_run.strikethrough.as_ref() {
                            current_strikethrough.get_or_insert((
                                point(
                                    glyph_origin.x,
                                    glyph_origin.y
                                        + (((layout.ascent * 0.5) + baseline_offset.y) * 0.5),
                                ),
                                StrikethroughStyle {
                                    color: Some(run_strikethrough.color.unwrap_or(style_run.color)),
                                    thickness: run_strikethrough.thickness,
                                },
                            ));
                        }

                        run_end += style_run.len as usize;
                        color = style_run.color;
                    } else {
                        run_end = layout.len;
                        finished_underline = current_underline.take();
                        finished_strikethrough = current_strikethrough.take();
                    }
                }

                if let Some((mut underline_origin, underline_style, underline_range)) =
                    finished_underline
                {
                    if underline_origin.x == glyph_origin.x {
                        underline_origin.x -= max_glyph_size.width.half();
                    };
                    paint_underline(
                        underline_range,
                        underline_origin,
                        glyph_origin.x - underline_origin.x,
                        &underline_style,
                        window,
                    );
                }

                if let Some((mut strikethrough_origin, strikethrough_style)) =
                    finished_strikethrough
                {
                    if strikethrough_origin.x == glyph_origin.x {
                        strikethrough_origin.x -= max_glyph_size.width.half();
                    };
                    window.paint_strikethrough(
                        strikethrough_origin,
                        glyph_origin.x - strikethrough_origin.x,
                        &strikethrough_style,
                    );
                }

                let max_glyph_bounds = Bounds {
                    origin: glyph_origin,
                    size: max_glyph_size,
                };

                let content_mask = window.content_mask();
                if crate::fast::glyphs::LineGlyphPainter::may_reach(
                    &mut glyph_painter,
                    max_glyph_bounds,
                    baseline_offset.y + glyph.position.y,
                    &content_mask.bounds,
                ) {
                    let vertical_offset = point(px(0.0), glyph.position.y);
                    if glyph.is_emoji {
                        window.paint_emoji(
                            glyph_origin + baseline_offset + vertical_offset,
                            run.font_id,
                            glyph.id,
                            layout.font_size,
                        )?;
                    } else {
                        crate::fast::glyphs::LineGlyphPainter::paint_glyph(
                            &mut glyph_painter,
                            window,
                            glyph_origin + baseline_offset + vertical_offset,
                            run.font_id,
                            glyph.id,
                            layout.font_size,
                            color,
                        )?;
                    }
                }
            }
        }

        let last_line_end_x = last_row_end_x(last_row_origin_x, layout, wrap_boundaries);

        if let Some((mut underline_start, underline_style, underline_range)) =
            current_underline.take()
        {
            if last_line_end_x == underline_start.x {
                underline_start.x -= max_glyph_size.width.half()
            };
            paint_underline(
                underline_range,
                underline_start,
                last_line_end_x - underline_start.x,
                &underline_style,
                window,
            );
        }

        if let Some((mut strikethrough_start, strikethrough_style)) = current_strikethrough.take() {
            if last_line_end_x == strikethrough_start.x {
                strikethrough_start.x -= max_glyph_size.width.half()
            };
            window.paint_strikethrough(
                strikethrough_start,
                last_line_end_x - strikethrough_start.x,
                &strikethrough_style,
            );
        }

        Ok(())
    })
}

/// Painting backgrounds walks every glyph and opens a layer, so callers skip it when there's
/// nothing to paint.
fn has_background(decoration_runs: &[DecorationRun]) -> bool {
    decoration_runs
        .iter()
        .any(|run| run.background_color.is_some())
}

fn paint_line_background(
    origin: Point<Pixels>,
    layout: &LineLayout,
    line_height: Pixels,
    align: TextAlign,
    align_width: Option<Pixels>,
    decoration_runs: &[DecorationRun],
    wrap_boundaries: &[WrapBoundary],
    window: &mut Window,
    cx: &mut App,
) -> Result<()> {
    if crate::fast::glyphs::has_no_background(decoration_runs) {
        return Ok(());
    }
    let line_bounds = line_paint_bounds(
        origin,
        layout,
        line_height,
        align,
        align_width,
        wrap_boundaries,
    );
    window.paint_layer(line_bounds, |window| {
        let all_decorations = decoration_runs;
        let mut decoration_runs = all_decorations.iter();
        let mut wraps = wrap_boundaries.iter().peekable();
        let mut run_start = 0;
        let mut run_end = 0;
        let mut current_background: Option<(Point<Pixels>, Hsla)> = None;
        let text_system = cx.text_system().clone();
        let mut glyph_origin = point(
            aligned_origin_x(
                origin,
                align_width.unwrap_or(layout.width),
                px(0.0),
                &align,
                layout,
                wraps.peek(),
            ),
            origin.y,
        );
        let mut prev_glyph_position = Point::default();
        let mut max_glyph_size = size(px(0.), px(0.));
        let mut last_row_origin_x = glyph_origin.x;
        for (run_ix, run) in layout.runs.iter().enumerate() {
            max_glyph_size = text_system.bounding_box(run.font_id, layout.font_size).size;

            for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                glyph_origin.x += glyph.position.x - prev_glyph_position.x;

                if wraps.peek() == Some(&&WrapBoundary { run_ix, glyph_ix }) {
                    wraps.next();
                    let next_origin_x = aligned_origin_x(
                        origin,
                        align_width.unwrap_or(layout.width),
                        glyph.position.x,
                        &align,
                        layout,
                        wraps.peek(),
                    );
                    if let Some((background_origin, background_color)) = current_background.as_mut()
                    {
                        if glyph_origin.x == background_origin.x {
                            background_origin.x -= max_glyph_size.width.half()
                        }
                        window.paint_quad(fill(
                            Bounds {
                                origin: *background_origin,
                                size: size(glyph_origin.x - background_origin.x, line_height),
                            },
                            *background_color,
                        ));
                        if glyph.index < run_end {
                            background_origin.x = next_origin_x;
                            background_origin.y += line_height;
                        } else {
                            current_background = None;
                        }
                    }

                    glyph_origin.x = next_origin_x;
                    last_row_origin_x = next_origin_x;
                    glyph_origin.y += line_height;
                }
                prev_glyph_position = glyph.position;

                let mut finished_background: Option<(Point<Pixels>, Hsla)> = None;
                if glyph.index < run_start {
                    // Visual order may traverse the logical decoration runs backwards.
                    decoration_runs = all_decorations.iter();
                    run_end = 0;
                }
                if glyph.index >= run_end {
                    let mut style_run = decoration_runs.next();

                    // ignore style runs that apply to a partial glyph
                    while let Some(run) = style_run {
                        if glyph.index < run_end + (run.len as usize) {
                            break;
                        }
                        run_end += run.len as usize;
                        style_run = decoration_runs.next();
                    }

                    if let Some(style_run) = style_run {
                        run_start = run_end;
                        if let Some((_, background_color)) = &mut current_background
                            && style_run.background_color.as_ref() != Some(background_color)
                        {
                            finished_background = current_background.take();
                        }
                        if let Some(run_background) = style_run.background_color {
                            current_background.get_or_insert((
                                point(glyph_origin.x, glyph_origin.y),
                                run_background,
                            ));
                        }
                        run_end += style_run.len as usize;
                    } else {
                        run_end = layout.len;
                        finished_background = current_background.take();
                    }
                }

                if let Some((mut background_origin, background_color)) = finished_background {
                    let width = glyph_origin.x - background_origin.x;
                    if background_origin.x == glyph_origin.x {
                        background_origin.x -= max_glyph_size.width.half();
                    };
                    window.paint_quad(fill(
                        Bounds {
                            origin: background_origin,
                            size: size(width, line_height),
                        },
                        background_color,
                    ));
                }
            }
        }

        let last_line_end_x = last_row_end_x(last_row_origin_x, layout, wrap_boundaries);

        if let Some((mut background_origin, background_color)) = current_background.take() {
            if last_line_end_x == background_origin.x {
                background_origin.x -= max_glyph_size.width.half()
            };
            window.paint_quad(fill(
                Bounds {
                    origin: background_origin,
                    size: size(last_line_end_x - background_origin.x, line_height),
                },
                background_color,
            ));
        }

        Ok(())
    })
}

fn line_paint_bounds(
    origin: Point<Pixels>,
    layout: &LineLayout,
    line_height: Pixels,
    align: TextAlign,
    align_width: Option<Pixels>,
    wrap_boundaries: &[WrapBoundary],
) -> Bounds<Pixels> {
    let mut bounds = Bounds::new(
        origin,
        size(
            layout.width,
            line_height * (wrap_boundaries.len() as f32 + 1.),
        ),
    );
    if align == TextAlign::Left || layout.len == 0 {
        return bounds;
    }

    let align_width = align_width.unwrap_or(layout.width);
    let mut row_start = Pixels::ZERO;
    let row_ends = wrap_boundaries
        .iter()
        .map(|boundary| {
            layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix]
                .position
                .x
        })
        .chain([layout.width]);
    for (row, row_end) in row_ends.enumerate() {
        let width = row_end - row_start;
        let offset = match align {
            TextAlign::Left => Pixels::ZERO,
            TextAlign::Center => (align_width - width) / 2.,
            TextAlign::Right => align_width - width,
        };
        bounds = bounds.union(&Bounds::new(
            point(origin.x + offset, origin.y + line_height * row as f32),
            size(width, line_height),
        ));
        row_start = row_end;
    }
    bounds
}

fn last_row_end_x(
    last_row_origin_x: Pixels,
    layout: &LineLayout,
    wrap_boundaries: &[WrapBoundary],
) -> Pixels {
    let last_row_width = wrap_boundaries.last().map_or(layout.width, |boundary| {
        layout.width
            - layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix]
                .position
                .x
    });
    last_row_origin_x + last_row_width
}

fn aligned_origin_x(
    origin: Point<Pixels>,
    align_width: Pixels,
    last_glyph_x: Pixels,
    align: &TextAlign,
    layout: &LineLayout,
    wrap_boundary: Option<&&WrapBoundary>,
) -> Pixels {
    let end_of_line = if let Some(WrapBoundary { run_ix, glyph_ix }) = wrap_boundary {
        layout.runs[*run_ix].glyphs[*glyph_ix].position.x
    } else {
        layout.width
    };

    let line_width = end_of_line - last_glyph_x;
    origin.x + crate::text_system::line_layout::row_align_x(*align, align_width, line_width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AppContext, Application, BaseDirection, BidiWrappedRow, Context, FontId, GlyphId,
        HeadlessPlatform, IntoElement, NoopTextSystem, Render, ShapedGlyph, ShapedRun,
        WindowOptions, canvas, rgb,
    };

    #[test]
    fn wrapped_line_paints_bidi_visual_rows_with_multicolor_decorations() {
        let platform =
            HeadlessPlatform::new_with_text_system(320, 200, 1.0, Arc::new(NoopTextSystem::new()));
        let painted_rows = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let painted_rows_clone = painted_rows.clone();

        struct BidiPaintView {
            painted_rows: std::rc::Rc<std::cell::Cell<usize>>,
        }

        impl Render for BidiPaintView {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                let painted_rows = self.painted_rows.clone();
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        // Two deterministic visual rows with reversed RTL logical indices
                        // crossing two foreground/background DecorationRuns.
                        let row0 = LineLayout {
                            font_size: px(16.0),
                            width: px(40.0),
                            ascent: px(12.0),
                            descent: px(4.0),
                            runs: vec![ShapedRun {
                                font_id: FontId(0),
                                bidi_level: 1,
                                glyphs: vec![
                                    ShapedGlyph {
                                        id: GlyphId(1),
                                        position: point(px(0.0), px(0.0)),
                                        index: 4,
                                        is_emoji: false,
                                    },
                                    ShapedGlyph {
                                        id: GlyphId(2),
                                        position: point(px(20.0), px(0.0)),
                                        index: 0,
                                        is_emoji: false,
                                    },
                                ],
                            }],
                            len: 8,
                            base_direction: BaseDirection::Rtl,
                        };
                        let row1 = LineLayout {
                            font_size: px(16.0),
                            width: px(40.0),
                            ascent: px(12.0),
                            descent: px(4.0),
                            runs: vec![ShapedRun {
                                font_id: FontId(0),
                                bidi_level: 1,
                                glyphs: vec![
                                    ShapedGlyph {
                                        id: GlyphId(3),
                                        position: point(px(0.0), px(0.0)),
                                        index: 12,
                                        is_emoji: false,
                                    },
                                    ShapedGlyph {
                                        id: GlyphId(4),
                                        position: point(px(20.0), px(0.0)),
                                        index: 8,
                                        is_emoji: false,
                                    },
                                ],
                            }],
                            len: 16,
                            base_direction: BaseDirection::Rtl,
                        };
                        let layout = Arc::new(WrappedLineLayout {
                            unwrapped_layout: Arc::new(LineLayout {
                                font_size: px(16.0),
                                width: px(80.0),
                                ascent: px(12.0),
                                descent: px(4.0),
                                runs: Vec::new(),
                                len: 16,
                                base_direction: BaseDirection::Rtl,
                            }),
                            wrap_boundaries: SmallVec::new(),
                            wrap_width: Some(px(50.0)),
                            visual_rows: smallvec::smallvec![
                                BidiWrappedRow {
                                    byte_range: 0..8,
                                    layout: row0,
                                },
                                BidiWrappedRow {
                                    byte_range: 8..16,
                                    layout: row1,
                                },
                            ],
                        });
                        let line = WrappedLine {
                            layout,
                            text: SharedString::from("0123456789abcdef"),
                            decoration_runs: vec![
                                DecorationRun {
                                    len: 6,
                                    color: rgb(0xff3344).into(),
                                    background_color: Some(rgb(0x223344).into()),
                                    underline: None,
                                    strikethrough: None,
                                },
                                DecorationRun {
                                    len: 10,
                                    color: rgb(0x33cc66).into(),
                                    background_color: Some(rgb(0x443322).into()),
                                    underline: None,
                                    strikethrough: None,
                                },
                            ],
                        };
                        line.paint_background(
                            bounds.origin,
                            px(20.0),
                            TextAlign::Left,
                            Some(bounds),
                            window,
                            cx,
                        )
                        .expect("paint_background on bidi visual_rows succeeds");
                        line.paint(
                            bounds.origin,
                            px(20.0),
                            TextAlign::Left,
                            Some(bounds),
                            window,
                            cx,
                        )
                        .expect("paint on bidi visual_rows succeeds");
                        painted_rows.set(line.layout.visual_rows.len());
                    },
                )
            }
        }

        Application::with_platform(platform).run(move |cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|_| BidiPaintView {
                        painted_rows: painted_rows_clone,
                    })
                })
                .expect("open headless window");
            cx.update_window(handle.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
            })
            .expect("draw headless window");
            cx.quit();
        });
        assert_eq!(painted_rows.get(), 2);
    }

    #[test]
    fn shaped_line_inline_decoration_cap_preserves_decorations_split_and_utf16_hit_tests() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<ShapedLine>(), 136);

        for run_count in [0usize, 1, 2, 4, 5, 40] {
            let chunk = "a🚀x"; // 1 + 4 + 1 = 6 UTF-8 bytes, 4 UTF-16 units
            let chunk_bytes = chunk.len();
            let text = chunk.repeat(run_count);
            let mut glyphs = Vec::with_capacity(run_count * 3);
            let mut decoration_runs = SmallVec::new();

            for run_ix in 0..run_count {
                let base_byte = run_ix * chunk_bytes;
                let base_x = (run_ix * 30) as f32;
                glyphs.push(ShapedGlyph {
                    id: GlyphId((run_ix * 3 + 1) as u32),
                    position: point(px(base_x), px(0.0)),
                    index: base_byte,
                    is_emoji: false,
                });
                glyphs.push(ShapedGlyph {
                    id: GlyphId((run_ix * 3 + 2) as u32),
                    position: point(px(base_x + 10.0), px(0.0)),
                    index: base_byte + 1,
                    is_emoji: true,
                });
                glyphs.push(ShapedGlyph {
                    id: GlyphId((run_ix * 3 + 3) as u32),
                    position: point(px(base_x + 20.0), px(0.0)),
                    index: base_byte + 5,
                    is_emoji: false,
                });
                decoration_runs.push(DecorationRun {
                    len: chunk_bytes as u32,
                    color: rgb(0x112233 + run_ix as u32).into(),
                    background_color: (run_ix % 2 == 0)
                        .then(|| rgb(0x445566 + run_ix as u32).into()),
                    underline: (run_ix % 3 == 0).then(|| UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(rgb(0x778899 + run_ix as u32).into()),
                        wavy: run_ix % 2 == 1,
                    }),
                    strikethrough: (run_ix % 4 == 0).then(|| StrikethroughStyle {
                        thickness: px(1.0),
                        color: Some(rgb(0xaabbcc + run_ix as u32).into()),
                    }),
                });
            }

            let line = ShapedLine {
                layout: Arc::new(LineLayout {
                    font_size: px(16.0),
                    width: px((run_count * 30) as f32),
                    ascent: px(12.0),
                    descent: px(4.0),
                    runs: vec![ShapedRun {
                        font_id: FontId(0),
                        bidi_level: 0,
                        glyphs,
                    }],
                    len: text.len(),
                    base_direction: BaseDirection::Ltr,
                }),
                text: SharedString::from(text),
                decoration_runs,
            };

            assert_eq!(line.decoration_runs.len(), run_count);
            assert_eq!(line.decoration_runs.spilled(), run_count > 1);
            if run_count == 0 {
                let (left, right) = line.split_at(0);
                assert!(left.decoration_runs.is_empty());
                assert!(right.decoration_runs.is_empty());
                continue;
            }
            assert_eq!(line.x_for_index(1), px(10.0));
            assert_eq!(line.x_for_index(5), px(20.0));
            assert_eq!(line.index_for_x(px(12.0)), Some(1));
            assert_eq!(line.index_for_x(px(22.0)), Some(5));

            let mid_run = run_count / 2;
            let split_byte = mid_run * chunk_bytes + 5; // straddles mid_run after "a🚀"
            let (left, right) = line.split_at(split_byte);

            assert_eq!(left.text.as_ref(), &line.text[..split_byte]);
            assert_eq!(right.text.as_ref(), &line.text[split_byte..]);
            assert_eq!(
                left.decoration_runs
                    .iter()
                    .map(|r| r.len as usize)
                    .sum::<usize>(),
                split_byte
            );
            assert_eq!(
                right
                    .decoration_runs
                    .iter()
                    .map(|r| r.len as usize)
                    .sum::<usize>(),
                line.len() - split_byte
            );

            let left_last = left.decoration_runs.last().expect("left last decoration");
            let right_first = right
                .decoration_runs
                .first()
                .expect("right first decoration");
            let orig_mid = &line.decoration_runs[mid_run];
            assert_eq!(left_last.len, 5);
            assert_eq!(right_first.len, 1);
            assert_eq!(left_last.color, orig_mid.color);
            assert_eq!(right_first.color, orig_mid.color);
            assert_eq!(left_last.background_color, orig_mid.background_color);
            assert_eq!(right_first.background_color, orig_mid.background_color);
            assert_eq!(left_last.underline, orig_mid.underline);
            assert_eq!(right_first.underline, orig_mid.underline);
            assert_eq!(left_last.strikethrough, orig_mid.strikethrough);
            assert_eq!(right_first.strikethrough, orig_mid.strikethrough);

            assert_eq!(
                left.x_for_index(mid_run * chunk_bytes + 1),
                px((mid_run * 30 + 10) as f32)
            );
            assert_eq!(right.x_for_index(0), px(0.0));
            assert_eq!(right.index_for_x(px(2.0)), Some(0));
        }
    }

    #[test]
    fn aligned_single_and_wrapped_lines_align_backgrounds_underlines_and_strikethroughs() {
        let origin = point(px(10.0), px(20.0));
        let align_width = px(200.0);
        let line_height = px(20.0);
        let bg_color: Hsla = rgb(0x114477).into();
        let ul_color: Hsla = rgb(0x22aa55).into();
        let st_color: Hsla = rgb(0xcc3344).into();

        let single_layout = LineLayout {
            font_size: px(16.0),
            width: px(40.0),
            ascent: px(12.0),
            descent: px(4.0),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                bidi_level: 0,
                glyphs: vec![
                    ShapedGlyph {
                        id: GlyphId(1),
                        position: point(px(0.0), px(0.0)),
                        index: 0,
                        is_emoji: false,
                    },
                    ShapedGlyph {
                        id: GlyphId(2),
                        position: point(px(20.0), px(0.0)),
                        index: 1,
                        is_emoji: false,
                    },
                ],
            }],
            len: 2,
            base_direction: BaseDirection::Ltr,
        };

        let wrapped_layout = LineLayout {
            font_size: px(16.0),
            width: px(140.0),
            ascent: px(12.0),
            descent: px(4.0),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                bidi_level: 0,
                glyphs: vec![
                    ShapedGlyph {
                        id: GlyphId(1),
                        position: point(px(0.0), px(0.0)),
                        index: 0,
                        is_emoji: false,
                    },
                    ShapedGlyph {
                        id: GlyphId(2),
                        position: point(px(50.0), px(0.0)),
                        index: 1,
                        is_emoji: false,
                    },
                    ShapedGlyph {
                        id: GlyphId(3),
                        position: point(px(100.0), px(0.0)),
                        index: 2,
                        is_emoji: false,
                    },
                    ShapedGlyph {
                        id: GlyphId(4),
                        position: point(px(120.0), px(0.0)),
                        index: 3,
                        is_emoji: false,
                    },
                ],
            }],
            len: 4,
            base_direction: BaseDirection::Ltr,
        };

        let cases: &[(&str, TextAlign, bool, &[(f32, f32)])] = &[
            ("center-single", TextAlign::Center, false, &[(90.0, 40.0)]),
            ("right-single", TextAlign::Right, false, &[(170.0, 40.0)]),
            (
                "center-wrapped",
                TextAlign::Center,
                true,
                &[(60.0, 100.0), (90.0, 40.0)],
            ),
            (
                "right-wrapped",
                TextAlign::Right,
                true,
                &[(110.0, 100.0), (170.0, 40.0)],
            ),
        ];

        for &(label, align, wrapped, expected_spans) in cases {
            let platform = HeadlessPlatform::new_with_text_system(
                320,
                200,
                1.0,
                Arc::new(NoopTextSystem::new()),
            );
            let layout = if wrapped {
                wrapped_layout.clone()
            } else {
                single_layout.clone()
            };
            let wrap_boundaries = if wrapped {
                vec![WrapBoundary {
                    run_ix: 0,
                    glyph_ix: 2,
                }]
            } else {
                Vec::new()
            };
            let captured_underlines =
                std::rc::Rc::new(std::cell::RefCell::new(Vec::<(f32, f32)>::new()));
            let captured_underlines_clone = captured_underlines.clone();

            struct AlignPaintView {
                origin: Point<Pixels>,
                align_width: Pixels,
                line_height: Pixels,
                align: TextAlign,
                layout: LineLayout,
                wrap_boundaries: Vec<WrapBoundary>,
                bg_color: Hsla,
                ul_color: Hsla,
                st_color: Hsla,
                captured_underlines: std::rc::Rc<std::cell::RefCell<Vec<(f32, f32)>>>,
            }

            impl Render for AlignPaintView {
                fn render(
                    &mut self,
                    _window: &mut Window,
                    _cx: &mut Context<Self>,
                ) -> impl IntoElement {
                    let origin = self.origin;
                    let align_width = self.align_width;
                    let line_height = self.line_height;
                    let align = self.align;
                    let layout = self.layout.clone();
                    let wrap_boundaries = self.wrap_boundaries.clone();
                    let decoration_runs = vec![DecorationRun {
                        len: layout.len as u32,
                        color: black(),
                        background_color: Some(self.bg_color),
                        underline: Some(UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(self.ul_color),
                            wavy: false,
                        }),
                        strikethrough: Some(StrikethroughStyle {
                            thickness: px(1.0),
                            color: Some(self.st_color),
                        }),
                    }];
                    let captured_underlines = self.captured_underlines.clone();
                    canvas(
                        |_, _, _| (),
                        move |_, (), window, cx| {
                            paint_line_background(
                                origin,
                                &layout,
                                line_height,
                                align,
                                Some(align_width),
                                &decoration_runs,
                                &wrap_boundaries,
                                window,
                                cx,
                            )
                            .expect("paint_line_background succeeds");
                            paint_line(
                                origin,
                                &layout,
                                line_height,
                                align,
                                Some(align_width),
                                &decoration_runs,
                                &wrap_boundaries,
                                window,
                                cx,
                                &mut |_, ul_origin, ul_width, ul_style, window| {
                                    captured_underlines
                                        .borrow_mut()
                                        .push((f32::from(ul_origin.x), f32::from(ul_width)));
                                    window.paint_underline(ul_origin, ul_width, ul_style);
                                },
                            )
                            .expect("paint_line succeeds");
                        },
                    )
                }
            }

            let bg_spans = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(f32, f32)>::new()));
            let st_spans = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(f32, f32)>::new()));
            let bg_spans_clone = bg_spans.clone();
            let st_spans_clone = st_spans.clone();

            Application::with_platform(platform).run(move |cx| {
                let handle = cx
                    .open_window(WindowOptions::default(), |_, cx| {
                        cx.new(|_| AlignPaintView {
                            origin,
                            align_width,
                            line_height,
                            align,
                            layout,
                            wrap_boundaries,
                            bg_color,
                            ul_color,
                            st_color,
                            captured_underlines: captured_underlines_clone,
                        })
                    })
                    .expect("open headless window");
                cx.update_window(handle.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    for quad in &window.rendered_frame.scene.quads {
                        if quad.background == bg_color.into() {
                            bg_spans_clone.borrow_mut().push((
                                quad.bounds.origin.x.as_f32(),
                                quad.bounds.size.width.as_f32(),
                            ));
                        }
                    }
                    for ul in &window.rendered_frame.scene.underlines {
                        if ul.color == st_color {
                            st_spans_clone
                                .borrow_mut()
                                .push((ul.bounds.origin.x.as_f32(), ul.bounds.size.width.as_f32()));
                        }
                    }
                })
                .expect("draw headless window");
                cx.quit();
            });

            assert_eq!(
                bg_spans.borrow().as_slice(),
                expected_spans,
                "{label}: background quad spans must align with glyphs and stay non-negative"
            );
            assert_eq!(
                captured_underlines.borrow().as_slice(),
                expected_spans,
                "{label}: underline spans must align with glyphs and stay non-negative"
            );
            assert_eq!(
                st_spans.borrow().as_slice(),
                expected_spans,
                "{label}: strikethrough spans must align with glyphs and stay non-negative"
            );
        }

        // Left-aligned single line with positive first glyph x and 3-row wrapped multi-run line.
        let offset_left_layout = LineLayout {
            font_size: px(16.0),
            width: px(50.0),
            ascent: px(12.0),
            descent: px(4.0),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                bidi_level: 0,
                glyphs: vec![
                    ShapedGlyph {
                        id: GlyphId(1),
                        position: point(px(6.0), px(0.0)),
                        index: 0,
                        is_emoji: false,
                    },
                    ShapedGlyph {
                        id: GlyphId(2),
                        position: point(px(26.0), px(0.0)),
                        index: 1,
                        is_emoji: false,
                    },
                ],
            }],
            len: 2,
            base_direction: BaseDirection::Ltr,
        };
        let multi_row_layout = LineLayout {
            font_size: px(16.0),
            width: px(140.0),
            ascent: px(12.0),
            descent: px(4.0),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                bidi_level: 0,
                glyphs: vec![
                    ShapedGlyph {
                        id: GlyphId(1),
                        position: point(px(0.0), px(0.0)),
                        index: 0,
                        is_emoji: false,
                    },
                    ShapedGlyph {
                        id: GlyphId(2),
                        position: point(px(30.0), px(0.0)),
                        index: 1,
                        is_emoji: false,
                    },
                    ShapedGlyph {
                        id: GlyphId(3),
                        position: point(px(60.0), px(0.0)),
                        index: 2,
                        is_emoji: false,
                    },
                    ShapedGlyph {
                        id: GlyphId(4),
                        position: point(px(85.0), px(0.0)),
                        index: 3,
                        is_emoji: false,
                    },
                    ShapedGlyph {
                        id: GlyphId(5),
                        position: point(px(110.0), px(0.0)),
                        index: 4,
                        is_emoji: false,
                    },
                ],
            }],
            len: 5,
            base_direction: BaseDirection::Ltr,
        };
        let bg_a: Hsla = rgb(0x114477).into();
        let bg_b: Hsla = rgb(0x336699).into();
        let ul_b: Hsla = rgb(0x55bb88).into();
        let st_a: Hsla = rgb(0xcc3344).into();
        let st_b: Hsla = rgb(0xee7722).into();

        // Case A: TextAlign::Left with first glyph position.x == 6.0 -> span [16.0, 60.0] (w=44.0).
        // Case B: TextAlign::Right 3-row wrap across 2 DecorationRuns (bytes 0..3 and 3..5):
        //   row 0 (run A): x=150, w=60
        //   row 1 (run A): x=160, w=25, (run B): x=185, w=25
        //   row 2 (run B): x=180, w=30
        let extra_cases: &[(
            &str,
            TextAlign,
            LineLayout,
            Vec<WrapBoundary>,
            Vec<DecorationRun>,
            &[(f32, f32)],
        )] = &[
            (
                "left-positive-first-glyph-x",
                TextAlign::Left,
                offset_left_layout,
                Vec::new(),
                vec![DecorationRun {
                    len: 2,
                    color: black(),
                    background_color: Some(bg_a),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(ul_color),
                        wavy: false,
                    }),
                    strikethrough: Some(StrikethroughStyle {
                        thickness: px(1.0),
                        color: Some(st_a),
                    }),
                }],
                &[(16.0, 44.0)],
            ),
            (
                "right-three-row-multi-run",
                TextAlign::Right,
                multi_row_layout,
                vec![
                    WrapBoundary {
                        run_ix: 0,
                        glyph_ix: 2,
                    },
                    WrapBoundary {
                        run_ix: 0,
                        glyph_ix: 4,
                    },
                ],
                vec![
                    DecorationRun {
                        len: 3,
                        color: black(),
                        background_color: Some(bg_a),
                        underline: Some(UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(ul_color),
                            wavy: false,
                        }),
                        strikethrough: Some(StrikethroughStyle {
                            thickness: px(1.0),
                            color: Some(st_a),
                        }),
                    },
                    DecorationRun {
                        len: 2,
                        color: black(),
                        background_color: Some(bg_b),
                        underline: Some(UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(ul_b),
                            wavy: false,
                        }),
                        strikethrough: Some(StrikethroughStyle {
                            thickness: px(1.0),
                            color: Some(st_b),
                        }),
                    },
                ],
                &[(150.0, 60.0), (160.0, 25.0), (185.0, 25.0), (180.0, 30.0)],
            ),
        ];

        for (label, align, layout, wrap_boundaries, decoration_runs, expected) in extra_cases {
            let platform = HeadlessPlatform::new_with_text_system(
                320,
                200,
                1.0,
                Arc::new(NoopTextSystem::new()),
            );
            let ul_spans = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(f32, f32)>::new()));
            let bg_spans = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(f32, f32)>::new()));
            let st_spans = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(f32, f32)>::new()));

            struct ExtraAlignView {
                origin: Point<Pixels>,
                align_width: Pixels,
                line_height: Pixels,
                align: TextAlign,
                layout: LineLayout,
                wrap_boundaries: Vec<WrapBoundary>,
                decoration_runs: Vec<DecorationRun>,
                ul_spans: std::rc::Rc<std::cell::RefCell<Vec<(f32, f32)>>>,
            }

            impl Render for ExtraAlignView {
                fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                    let origin = self.origin;
                    let align_width = self.align_width;
                    let line_height = self.line_height;
                    let align = self.align;
                    let layout = self.layout.clone();
                    let wrap_boundaries = self.wrap_boundaries.clone();
                    let decoration_runs = self.decoration_runs.clone();
                    let ul_spans = self.ul_spans.clone();
                    canvas(
                        |_, _, _| (),
                        move |_, (), window, cx| {
                            paint_line_background(
                                origin,
                                &layout,
                                line_height,
                                align,
                                Some(align_width),
                                &decoration_runs,
                                &wrap_boundaries,
                                window,
                                cx,
                            )
                            .expect("paint_line_background succeeds");
                            paint_line(
                                origin,
                                &layout,
                                line_height,
                                align,
                                Some(align_width),
                                &decoration_runs,
                                &wrap_boundaries,
                                window,
                                cx,
                                &mut |_, ul_origin, ul_width, ul_style, window| {
                                    ul_spans
                                        .borrow_mut()
                                        .push((f32::from(ul_origin.x), f32::from(ul_width)));
                                    window.paint_underline(ul_origin, ul_width, ul_style);
                                },
                            )
                            .expect("paint_line succeeds");
                        },
                    )
                }
            }

            let ul_clone = ul_spans.clone();
            let bg_clone = bg_spans.clone();
            let st_clone = st_spans.clone();
            let layout = layout.clone();
            let wrap_boundaries = wrap_boundaries.clone();
            let decoration_runs = decoration_runs.clone();
            let align = *align;

            Application::with_platform(platform).run(move |cx| {
                let handle = cx
                    .open_window(WindowOptions::default(), |_, cx| {
                        cx.new(|_| ExtraAlignView {
                            origin,
                            align_width,
                            line_height,
                            align,
                            layout,
                            wrap_boundaries,
                            decoration_runs,
                            ul_spans: ul_clone,
                        })
                    })
                    .expect("open headless window");
                cx.update_window(handle.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    for quad in &window.rendered_frame.scene.quads {
                        if quad.background == bg_a.into() || quad.background == bg_b.into() {
                            bg_clone.borrow_mut().push((
                                quad.bounds.origin.x.as_f32(),
                                quad.bounds.size.width.as_f32(),
                            ));
                        }
                    }
                    for ul in &window.rendered_frame.scene.underlines {
                        if ul.color == st_a || ul.color == st_b {
                            st_clone
                                .borrow_mut()
                                .push((ul.bounds.origin.x.as_f32(), ul.bounds.size.width.as_f32()));
                        }
                    }
                })
                .expect("draw headless window");
                cx.quit();
            });

            assert_eq!(bg_spans.borrow().as_slice(), *expected, "{label}: bg");
            assert_eq!(ul_spans.borrow().as_slice(), *expected, "{label}: ul");
            assert_eq!(st_spans.borrow().as_slice(), *expected, "{label}: st");
        }
    }
}
