use std::{rc::Rc, sync::Arc};

use ui::{
    App, BorderStyle, Bounds, Corners, Edges, Font, FontWeight, Hsla, Pixels, Point, RenderImage,
    ShapedLine, SharedString, TextAlign, TextRun, Window, point, px,
};

use crate::{rich_text::LaidOutRichParagraph, theme::IconPaint};

use super::FlowRect;

mod image_header;
mod wrap;

pub use image_header::{
    ImageHeader, ImageHeaderProbe, probe_image_header, probe_image_header_status,
};

#[cfg(test)]
pub(super) use wrap::inline_segments;
pub use wrap::layout_inline;
pub(crate) use wrap::truncate_to_width;
pub(super) use wrap::{CodeLineScratch, layout_highlighted_code_line_with_scratch};

/// Style of a plain, single-style run of text.
#[derive(Clone, Debug, PartialEq)]
pub struct InlineStyle {
    pub family: SharedString,
    pub size: f32,
    pub weight: f32,
    pub color: Hsla,
}

impl InlineStyle {
    pub fn new(family: impl Into<SharedString>, size: f32, weight: f32, color: Hsla) -> Self {
        Self {
            family: family.into(),
            size,
            weight,
            color,
        }
    }

    fn font(&self) -> Font {
        let mut font = ui::font(self.family.clone());
        font.weight = FontWeight(self.weight);
        font.fallbacks = Some(crate::default_font_fallbacks());
        font
    }
}

/// Horizontal alignment of inline lines inside their box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineAlign {
    Left,
    Center,
    Right,
}

impl InlineAlign {
    pub fn to_block_align(self) -> blocksuite_playground_doc::read::TextAlign {
        use blocksuite_playground_doc::read::TextAlign as BlockAlign;
        match self {
            Self::Left => BlockAlign::Left,
            Self::Center => BlockAlign::Center,
            Self::Right => BlockAlign::Right,
        }
    }
}

/// Where the baseline of an [`InlineLayout`] sits inside its lines.
#[derive(Clone, Copy)]
pub enum InlineBaseline<'a> {
    /// Centered font metrics of this style, so text of another size or family lines up
    /// with text set in it.
    Of(&'a InlineStyle),
    /// A fixed distance from the top of the line.
    At(f32),
}

#[derive(Clone)]
pub(super) struct InlinePiece {
    pub(super) line: usize,
    pub(super) x: f32,
    pub(super) visible_width: f32,
    pub(super) baseline_shift: f32,
    pub(super) shaped: ShapedLine,
    /// Position of the piece in the text, in UTF-16 code units.
    pub(super) source_start: usize,
    pub(super) source_len: usize,
}

#[inline]
fn is_pure_ltr(shaped: &ShapedLine) -> bool {
    shaped.runs.iter().all(|run| !run.is_rtl())
}

impl InlinePiece {
    fn source_end(&self) -> usize {
        self.source_start + self.source_len
    }

    fn utf16_to_byte(&self, rel_utf16: usize) -> usize {
        if rel_utf16 == 0 {
            return 0;
        }
        let mut units = 0;
        for (index, ch) in self.shaped.text.char_indices() {
            if units >= rel_utf16 {
                return index;
            }
            units += ch.len_utf16();
        }
        self.shaped.text.len()
    }

    /// X of a UTF-16 offset inside this piece, relative to the inline box.
    fn x_at(&self, source_offset: usize) -> f32 {
        if is_pure_ltr(&self.shaped) {
            if source_offset <= self.source_start {
                return self.x;
            }
            if source_offset >= self.source_end() {
                return self.x + self.visible_width;
            }
            let byte = self.utf16_to_byte(source_offset - self.source_start);
            return self.x + f32::from(self.shaped.x_for_index(byte));
        }
        let byte = if source_offset <= self.source_start {
            0
        } else if source_offset >= self.source_end() {
            self.shaped.text.len()
        } else {
            self.utf16_to_byte(source_offset - self.source_start)
        };
        let shaped_w = f32::from(self.shaped.width());
        self.x + f32::from(self.shaped.x_for_index(byte)).clamp(0.0, shaped_w)
    }
}

/// Laid-out plain text for labels, titles and code: one style, wrapped at spaces (inside
/// a word only when the word alone is wider than the line), on lines of one height.
pub struct InlineLayout {
    pub(super) pieces: Vec<InlinePiece>,
    pub line_count: usize,
    pub line_height: f32,
    /// Width the content was wrapped to.
    pub width: f32,
    /// Distance from the top of a line to the baseline.
    pub baseline: f32,
    /// Effective horizontal alignment applied when laying out the lines.
    pub align: InlineAlign,
}

#[cfg(test)]
impl InlineLayout {
    pub(crate) fn test_empty(width: f32, line_height: f32) -> Self {
        Self {
            pieces: Vec::new(),
            line_count: 1,
            line_height,
            width,
            baseline: line_height * 0.8,
            align: InlineAlign::Left,
        }
    }
}

impl InlineLayout {
    pub fn height(&self) -> f32 {
        self.line_count as f32 * self.line_height
    }

    /// Width of the widest line's visible content.
    pub fn content_width(&self) -> f32 {
        self.pieces
            .iter()
            .map(|piece| piece.x + piece.visible_width)
            .fold(0.0, f32::max)
    }

    /// Position of a UTF-16 source offset as `(x, line)`.
    pub fn caret(&self, source_offset: usize) -> (f32, usize) {
        let mut best: Option<&InlinePiece> = None;
        for piece in &self.pieces {
            if source_offset < piece.source_start {
                break;
            }
            best = Some(piece);
            if source_offset < piece.source_end() {
                break;
            }
        }
        match best {
            Some(piece) => (piece.x_at(source_offset), piece.line),
            None => (0.0, 0),
        }
    }

    pub(crate) fn laid_out_utf16_end(&self) -> usize {
        self.pieces.last().map_or(0, InlinePiece::source_end)
    }

    /// `(x, visible_width, shaped)` of each piece, in text order.
    pub(crate) fn line_pieces(&self) -> impl Iterator<Item = (f32, f32, &ShapedLine)> + '_ {
        self.pieces
            .iter()
            .map(|piece| (piece.x, piece.visible_width, &piece.shaped))
    }

    /// Shape `text` in `style` as [`layout_inline`] shapes one of its pieces.
    pub(crate) fn shape_piece(window: &Window, text: &str, style: &InlineStyle) -> ShapedLine {
        shape(window, text, style)
    }

    /// This one-line, left-aligned layout with the pieces from `keep` on replaced by `tail`.
    /// The result equals the [`layout_inline`] layout of the first `keep` pieces' text followed
    /// by `tail`'s text when `tail` is one word that [`layout_inline`] keeps in one piece.
    pub(crate) fn with_tail(&self, keep: usize, tail: ShapedLine) -> Self {
        let keep = keep.min(self.pieces.len());
        let (x, source_start) = match (self.pieces.get(keep), self.pieces.last()) {
            (Some(next), _) => (next.x, next.source_start),
            (None, Some(last)) => (last.x + f32::from(last.shaped.width()), last.source_end()),
            (None, None) => (0.0, 0),
        };
        let trimmed_len = tail.text.trim_end_matches(char::is_whitespace).len();
        let visible_width = if trimmed_len == tail.text.len() {
            f32::from(tail.width())
        } else {
            f32::from(tail.x_for_index(trimmed_len))
        };
        let mut pieces = Vec::with_capacity(keep + 1);
        pieces.extend(self.pieces.iter().take(keep).cloned());
        pieces.push(InlinePiece {
            line: 0,
            x,
            visible_width,
            baseline_shift: self.baseline - baseline_in_line(self.line_height, &tail),
            source_start,
            source_len: tail.text.encode_utf16().count(),
            shaped: tail,
        });
        Self {
            pieces,
            line_count: 1,
            line_height: self.line_height,
            width: self.width,
            baseline: self.baseline,
            align: self.align,
        }
    }

    /// `(line, x, visible_width, baseline_shift, source_start, source_len, text)` of each piece.
    #[cfg(test)]
    pub(crate) fn piece_fields(&self) -> Vec<(usize, f32, f32, f32, usize, usize, String)> {
        self.pieces
            .iter()
            .map(|p| {
                let text = p.shaped.text.to_string();
                let fields = (p.x, p.visible_width, p.baseline_shift);
                (
                    p.line,
                    fields.0,
                    fields.1,
                    fields.2,
                    p.source_start,
                    p.source_len,
                    text,
                )
            })
            .collect()
    }

    /// Per-line `(line, x0, x1)` spans covering the UTF-16 source range `start..end`.
    pub fn selection_spans(&self, start: usize, end: usize) -> Vec<(usize, f32, f32)> {
        let mut spans: Vec<(usize, f32, f32)> = Vec::new();
        if end <= start {
            return spans;
        }
        let mut has_non_ltr = false;
        for piece in &self.pieces {
            if piece.source_end() <= start || piece.source_start >= end {
                continue;
            }
            if is_pure_ltr(&piece.shaped) {
                let x0 = piece.x_at(start.max(piece.source_start));
                let x1 = if end >= piece.source_end() {
                    piece.x + f32::from(piece.shaped.width())
                } else {
                    piece.x_at(end)
                };
                match spans.last_mut() {
                    Some((line, _, right)) if *line == piece.line && !has_non_ltr => {
                        *right = right.max(x1);
                    }
                    _ => spans.push((piece.line, x0.min(x1), x0.max(x1))),
                }
                continue;
            }
            has_non_ltr = true;
            let sel_start = start.max(piece.source_start);
            let sel_end = end.min(piece.source_end());
            let byte_start = piece.utf16_to_byte(sel_start - piece.source_start);
            let byte_end = piece.utf16_to_byte(sel_end - piece.source_start);
            if byte_start >= byte_end {
                continue;
            }
            for rect in piece.shaped.selection_rects_for_range(byte_start..byte_end) {
                let a = piece.x + f32::from(rect.origin.x);
                let b = piece.x + f32::from(rect.origin.x + rect.size.width);
                let (lo, hi) = (a.min(b), a.max(b));
                if hi > lo {
                    spans.push((piece.line, lo, hi));
                }
            }
        }
        if has_non_ltr && spans.len() > 1 {
            spans.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
            let mut merged: Vec<(usize, f32, f32)> = Vec::with_capacity(spans.len());
            for (line, lo, hi) in spans {
                match merged.last_mut() {
                    Some((prev_line, _, prev_hi)) if *prev_line == line && lo <= *prev_hi + 0.5 => {
                        *prev_hi = prev_hi.max(hi);
                    }
                    _ => merged.push((line, lo, hi)),
                }
            }
            return merged;
        }
        spans
    }

    pub fn paint(&self, origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
        for piece in &self.pieces {
            let piece_origin = point(
                origin.x + px(piece.x),
                origin.y + px(piece.line as f32 * self.line_height + piece.baseline_shift),
            );
            let _ = piece.shaped.paint(
                piece_origin,
                px(self.line_height),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }

    /// Vertical span `(top, bottom)`, relative to the layout origin, outside which
    /// [`Self::paint`] draws nothing into a content mask (see `GlyphInkSpan`).
    pub(crate) fn ink_extent<const TRANSFORMED: bool>(
        &self,
        glyphs: &mut crate::rich_text::GlyphInkSpan<'_, TRANSFORMED>,
    ) -> (f32, f32) {
        let mut span = (f32::INFINITY, f32::NEG_INFINITY);
        for piece in &self.pieces {
            let top = piece.line as f32 * self.line_height + piece.baseline_shift;
            glyphs.widen(
                &piece.shaped,
                top + baseline_in_line(self.line_height, &piece.shaped),
                &mut span,
            );
        }
        span
    }
}

pub(super) fn baseline_in_line(line_height: f32, shaped: &ShapedLine) -> f32 {
    let ascent = f32::from(shaped.ascent);
    let descent = f32::from(shaped.descent);
    (line_height - ascent - descent) / 2.0 + ascent
}

pub(super) fn shape(window: &Window, text: &str, style: &InlineStyle) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(style.size),
        &[run],
        None,
    )
}

/// Lay out a 1-based code block line number using stack formatting and a precomputed baseline.
pub(super) fn layout_code_line_number(
    line_number: usize,
    style: &InlineStyle,
    line_height: f32,
    baseline: f32,
    window: &Window,
) -> InlineLayout {
    let mut buf = [0u8; 20];
    let mut n = line_number;
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let num_str = std::str::from_utf8(&buf[pos..]).unwrap_or("");
    let shaped = shape(window, num_str, style);
    let piece = InlinePiece {
        line: 0,
        x: 0.0,
        visible_width: f32::from(shaped.width()),
        baseline_shift: baseline - baseline_in_line(line_height, &shaped),
        shaped,
        source_start: 0,
        source_len: num_str.len(),
    };
    InlineLayout {
        pieces: vec![piece],
        line_count: 1,
        line_height,
        width: f32::MAX,
        baseline,
        align: InlineAlign::Left,
    }
}

/// Shape `text` with one text run for each highlight span and for each gap between them. The
/// caller gives spans that follow the contract of [`crate::highlight::HighlightSpan`]. The runs
/// cover `text` exactly because the platform text system takes consecutive slices of the text.
pub(super) fn shape_highlighted_with_scratch(
    window: &Window,
    text: &str,
    style: &InlineStyle,
    spans: &[crate::highlight::HighlightSpan],
    mode: crate::theme::ThemeMode,
    runs_scratch: &mut Vec<TextRun>,
) -> ShapedLine {
    runs_scratch.clear();
    if text.is_empty() || spans.is_empty() {
        return shape(window, text, style);
    }
    let font = style.font();
    let make_run = |len, font, color| TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let mut cursor = 0usize;
    for span in spans {
        let start = span.bytes.start.min(text.len());
        let end = span.bytes.end.min(text.len());
        if start > cursor {
            runs_scratch.push(make_run(start - cursor, font.clone(), style.color));
        }
        if end > start {
            runs_scratch.push(make_run(
                end - start,
                font.clone(),
                crate::highlight::syntax_color(span.kind, mode),
            ));
            cursor = end;
        }
    }
    if cursor < text.len() {
        runs_scratch.push(make_run(text.len() - cursor, font, style.color));
    }
    debug_assert_eq!(
        runs_scratch.iter().map(|run| run.len).sum::<usize>(),
        text.len()
    );
    window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(style.size),
        runs_scratch,
        None,
    )
}

#[cfg(test)]
pub(super) fn shape_highlighted(
    window: &Window,
    text: &str,
    style: &InlineStyle,
    spans: &[crate::highlight::HighlightSpan],
    mode: crate::theme::ThemeMode,
) -> ShapedLine {
    let mut runs = Vec::with_capacity(spans.len());
    shape_highlighted_with_scratch(window, text, style, spans, mode, &mut runs)
}

/// Collapse hard line breaks (`\r\n`, `\n`, `\r`) into spaces for single-line text shaping.
pub(super) fn sanitize_single_line(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(['\n', '\r']) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut prev_cr = false;
    for ch in text.chars() {
        if ch == '\r' {
            out.push(' ');
            prev_cr = true;
        } else if ch == '\n' {
            if !prev_cr {
                out.push(' ');
            }
            prev_cr = false;
        } else {
            out.push(ch);
            prev_cr = false;
        }
    }
    std::borrow::Cow::Owned(out)
}

pub(super) fn paint_quad(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    radius: f32,
    fill: Option<Hsla>,
    border: Option<Hsla>,
    dashed: bool,
) {
    window.paint_quad(ui::quad(
        bounds,
        Corners::all(px(radius)),
        fill.unwrap_or_else(ui::transparent_black),
        Edges::all(px(if border.is_some() { 1.0 } else { 0.0 })),
        border.unwrap_or_else(ui::transparent_black),
        if dashed {
            BorderStyle::Dashed
        } else {
            BorderStyle::Solid
        },
    ));
}

/// What an `affine:image` block shows for its blob.
#[derive(Clone)]
pub enum ImageSlot {
    /// The pixels have not arrived yet. The size is the shown size that the header of the bytes
    /// gives, when the bytes are there and the header probe read it.
    Loading(Option<(u32, u32)>),
    /// The blob cannot be decoded, or has stayed missing for several fetches.
    Unavailable,
    Ready(Arc<RenderImage>),
}

impl ImageSlot {
    /// Fingerprint of a source without a slot.
    pub const ABSENT: (u8, u64) = (0, 0);

    /// Shown size of the image, from the pixels or from the header. An empty size is no size.
    pub fn natural_size(&self) -> Option<(u32, u32)> {
        let size = match self {
            Self::Loading(size) => *size,
            Self::Unavailable => None,
            Self::Ready(image) => {
                let size = image.size(0);
                Some((size.width.0 as u32, size.height.0 as u32))
            }
        };
        size.filter(|&(w, h)| w > 0 && h > 0)
    }

    /// Deterministic `(state, value)` tag for per-block layout caching. A loading slot without a
    /// size shares the absent fingerprint, since both paint the same placeholder.
    pub fn fingerprint(&self) -> (u8, u64) {
        match self {
            Self::Loading(_) => self.natural_size().map_or(Self::ABSENT, |(w, h)| {
                (1, (u64::from(w) << 32) | u64::from(h))
            }),
            Self::Unavailable => (2, 0),
            Self::Ready(img) => (3, img.id.0 as u64),
        }
    }
}

/// Fingerprint of `source_id` in `images`, [`ImageSlot::ABSENT`] when it has no slot.
pub fn image_slot_fingerprint(
    images: &std::collections::HashMap<String, ImageSlot>,
    source_id: &str,
) -> (u8, u64) {
    images
        .get(source_id)
        .map_or(ImageSlot::ABSENT, ImageSlot::fingerprint)
}

/// Maximum encoded image payload decoded on the UI thread, matching the room relay's
/// 64 MiB blob limit so existing workspace images up to [`blocksuite_playground_doc::MAX_BLOB_BYTES`]
/// remain readable (picker admission enforces its own stricter limit separately).
const MAX_IMAGE_DECODE_BYTES: usize = blocksuite_playground_doc::MAX_BLOB_BYTES;

/// Decode PNG, JPEG, WebP, GIF (first frame) or BMP bytes, with the EXIF orientation
/// applied, into a renderable image; any other format or a payload over
/// [`MAX_IMAGE_DECODE_BYTES`] is rejected. The Web decodes with [`decode_image_async`].
#[cfg(not(target_family = "wasm"))]
pub fn decode_image(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    use image::{DynamicImage, ImageDecoder, ImageReader};
    let format = image::ImageFormat::from_mime_type(probe_image_header_status(bytes).mime()?)?;
    let mut decoder = ImageReader::with_format(std::io::Cursor::new(bytes), format)
        .into_decoder()
        .ok()?;
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    let mut buffer = image.into_rgba8();
    if buffer.width() == 0 || buffer.height() == 0 {
        return None;
    }
    // The renderer samples BGRA.
    for pixel in buffer.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

/// Decode an image as [`decode_image`] does. On the Web the browser decodes it.
pub async fn decode_image_async(bytes: Arc<Vec<u8>>) -> Option<Arc<RenderImage>> {
    #[cfg(not(target_family = "wasm"))]
    {
        decode_image(&bytes)
    }
    #[cfg(target_family = "wasm")]
    {
        let mime = probe_image_header_status(&bytes).mime()?;
        ui::web::image_decode::decode_web_image(&bytes, mime)
            .await
            .ok()
    }
}

/// Paint primitive of a block, positioned relative to the block's own origin.
#[derive(Clone)]
pub(super) enum Prim {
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
    /// One line of an unwrapped code block: clipped to the code area and shifted left by
    /// the block's horizontal scroll.
    CodeLine {
        x: f32,
        y: f32,
        layout: Rc<InlineLayout>,
        clip: FlowRect,
    },
    /// Disclosure chevron of a toggle list or a collapsed heading.
    Chevron {
        rect: FlowRect,
        collapsed: bool,
        color: Hsla,
    },
    Icon {
        rect: FlowRect,
        icon: IconPaint,
        color: Hsla,
    },
    /// A bitmap scaled into `rect`; only its part inside `clip` shows.
    Image {
        rect: FlowRect,
        image: Arc<RenderImage>,
        clip: Option<FlowRect>,
    },
    /// Procedural Edgeless dot-grid background clipped to `rect` with rounded corners.
    DotGrid {
        rect: FlowRect,
        background: Hsla,
        dot: Hsla,
        gap: f32,
        dot_radius: f32,
        radius: f32,
    },
    Surface {
        rect: FlowRect,
        layout: Rc<crate::surface::SurfaceLayout>,
        items: std::ops::Range<usize>,
        world_origin: (f32, f32),
        scale: f32,
    },
    /// Read-only scaled Note card and its laid-out blocks inside a `SurfaceRef` preview.
    ScaledNote(Box<ScaledNotePrim>),
    ScaledEdgelessText(Box<ScaledEdgelessTextPrim>),
    /// Dynamic body of an embedded audio attachment block painted from `BlockPaint::audio`.
    AudioBody(Box<super::audio_player::AudioBodyPrim>),
}

#[derive(Clone)]
pub(super) struct ScaledEdgelessTextPrim {
    pub(super) clip: FlowRect,
    pub(super) world_origin: (f32, f32),
    pub(super) viewport_scale: f32,
    pub(super) geometry: crate::edgeless::EdgelessTextGeometry,
    pub(super) layout: Rc<super::FlowLayout>,
}

/// Laid-out Note card projected inside a `SurfaceRef` miniature viewport.
#[derive(Clone)]
pub(super) struct ScaledNotePrim {
    /// Clip box of the parent `SurfaceRef` viewport in block-local coordinates.
    pub(super) clip: FlowRect,
    /// Note card bounds in world coordinates.
    pub(super) world_rect: FlowRect,
    /// Parent `SurfaceRef` world origin mapped to `(clip.x, clip.y)`.
    pub(super) world_origin: (f32, f32),
    /// Viewport scale from world coordinates to block-local pixels.
    pub(super) viewport_scale: f32,
    /// Scale of the Note from `prop:edgeless.scale` (default `1.0`).
    pub(super) note_scale: f32,
    pub(super) fill: Hsla,
    pub(super) border: Hsla,
    pub(super) layout: Rc<super::FlowLayout>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_slot_fingerprints_track_visible_state_and_size_changes() {
        let image = || {
            ImageSlot::Ready(Arc::new(RenderImage::new(vec![image::Frame::new(
                image::RgbaImage::new(4, 3),
            )])))
        };
        let states = [
            ImageSlot::ABSENT,
            ImageSlot::Loading(Some((4, 3))).fingerprint(),
            ImageSlot::Loading(Some((3, 4))).fingerprint(),
            ImageSlot::Unavailable.fingerprint(),
            image().fingerprint(),
            image().fingerprint(),
        ];
        for (i, a) in states.iter().enumerate() {
            for b in &states[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_eq!(ImageSlot::Loading(None).fingerprint(), ImageSlot::ABSENT);
        // An empty header size is no size.
        assert_eq!(
            ImageSlot::Loading(Some((0, 3))).fingerprint(),
            ImageSlot::Loading(None).fingerprint()
        );
        let ready = image();
        assert_eq!(ready.fingerprint(), ready.clone().fingerprint());
    }

    #[test]
    fn rtl_and_bidi_x_at_and_selection_spans_are_ordered_and_disjoint() {
        use ui::{AppContext, Application, HeadlessPlatform, WindowOptions, hsla};

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let style = InlineStyle::new("Inter", 14.0, 400.0, hsla(0.0, 0.0, 0.1, 1.0));

                // Pure LTR control group: caret increases monotonically and selection is one span.
                let ltr = layout_inline(
                    "hello world",
                    &style,
                    200.0,
                    20.0,
                    InlineBaseline::Of(&style),
                    InlineAlign::Left,
                    window,
                );
                let (ltr_start, _) = ltr.caret(0);
                let (ltr_end, _) = ltr.caret(11);
                assert!(ltr_start < ltr_end, "LTR caret should move left to right");
                let ltr_spans = ltr.selection_spans(1, 5);
                assert_eq!(ltr_spans.len(), 1);
                assert!(ltr_spans[0].1 < ltr_spans[0].2);

                // Pure RTL: offset 0 sits on the visual right edge, end sits on the visual left.
                let rtl = layout_inline(
                    "שלום",
                    &style,
                    200.0,
                    20.0,
                    InlineBaseline::Of(&style),
                    InlineAlign::Left,
                    window,
                );
                let (rtl_0, _) = rtl.caret(0);
                let (rtl_1, _) = rtl.caret(1);
                let (rtl_4, _) = rtl.caret(4);
                assert!(
                    rtl_0 > rtl_1 && rtl_1 > rtl_4,
                    "RTL caret should move right to left: 0={rtl_0}, 1={rtl_1}, 4={rtl_4}"
                );

                // Selecting 1..4 on "שלום" highlights only the left three characters, not char 0.
                let rtl_sel = rtl.selection_spans(1, 4);
                assert_eq!(rtl_sel.len(), 1);
                assert!(rtl_sel[0].1 < rtl_sel[0].2);
                assert!(
                    rtl_sel[0].2 <= rtl_1 + 0.5 && rtl_sel[0].2 < rtl_0 - 0.5,
                    "selection 1..4 must exclude char 0: sel={rtl_sel:?}, rtl_1={rtl_1}, rtl_0={rtl_0}"
                );

                // Mixed bidi "abc שלום def" selecting 2..6 produces two disjoint positive spans.
                let bidi = layout_inline(
                    "abc שלום def",
                    &style,
                    300.0,
                    20.0,
                    InlineBaseline::Of(&style),
                    InlineAlign::Left,
                    window,
                );
                let bidi_sel = bidi.selection_spans(2, 6);
                assert!(
                    bidi_sel.len() >= 2,
                    "mixed bidi selection 2..6 should be disjoint: {bidi_sel:?}"
                );
                for &(_, x0, x1) in &bidi_sel {
                    assert!(x0 < x1, "each bidi span must satisfy x0 < x1: ({x0}, {x1})");
                }
                for pair in bidi_sel.windows(2) {
                    assert!(
                        pair[0].2 < pair[1].1,
                        "disjoint bidi spans must not overlap: {bidi_sel:?}"
                    );
                }
            })
            .expect("run in window");
        });
    }
}
