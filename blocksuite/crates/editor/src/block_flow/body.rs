use std::{
    collections::{BTreeMap, HashMap},
    rc::Rc,
    sync::Arc,
};

use blocksuite_playground_doc::{
    read::PageSnapshot,
    schema::{ListType, ParagraphType},
};
use ui::{App, Bounds, Corners, Hsla, Pixels, Point, Window, point, px};

use crate::{
    rich_text::{CaretPosition, LaidOutRichParagraph, WrapAffinity},
    scroll::snap_device_pixel,
    theme::{IconPaint, PlaygroundTheme},
};

use super::*;

/// What a laid-out block is, for tests and snapshot consumers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowKind {
    Title,
    Paragraph(ParagraphType),
    List(ListType),
    Divider,
    Code,
    Image,
    Bookmark,
    Latex,
    Callout,
    Table,
    Attachment,
    EmbedLinkedDoc,
    EmbedSyncedDoc,
    SurfaceRef,
    ExternalEmbed,
    Database,
    Unknown,
}

/// Four-state interaction contract for external embed cards (`showOverlay` pointer shield).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EmbedCardState {
    /// Unselected GPU card with pointer shield; scrolling over it never swallows gestures.
    #[default]
    Idle,
    /// Selected card showing brand outline and interactive activation affordance.
    Selected,
    /// Interactive embed view active (Web mounts sandboxed iframe in `#embed-layer`).
    Active,
    /// Temporarily shielded because an overlay/drawer/popover is open above the page.
    Shielded,
}

/// Laid-out text of a block: rich paragraph text or a plain single-style label.
#[derive(Clone)]
pub enum FlowTextLayout {
    Rich(Arc<LaidOutRichParagraph>),
    Plain(Rc<InlineLayout>),
}

impl FlowTextLayout {
    pub fn line_height(&self) -> f32 {
        match self {
            Self::Rich(layout) => f32::from(layout.line_height()),
            Self::Plain(layout) => layout.line_height,
        }
    }

    pub fn line_count(&self) -> usize {
        match self {
            Self::Rich(layout) => layout.lines().len(),
            Self::Plain(layout) => layout.line_count,
        }
    }

    pub fn height(&self) -> f32 {
        self.line_count() as f32 * self.line_height()
    }

    pub fn decorations(&self) -> &[crate::rich_text::InlineDecoration] {
        match self {
            Self::Rich(layout) => layout.inline_decorations(),
            Self::Plain(_) => &[],
        }
    }

    /// Effective inherited horizontal alignment used when laying out this block's text.
    pub fn block_align(&self) -> blocksuite_playground_doc::read::TextAlign {
        match self {
            Self::Rich(layout) => layout.block_align(),
            Self::Plain(layout) => layout.align.to_block_align(),
        }
    }

    /// Width of the widest line.
    pub fn content_width(&self) -> f32 {
        match self {
            Self::Rich(layout) => f32::from(layout.size().width),
            Self::Plain(layout) => layout.content_width(),
        }
    }

    /// Natural unshifted max line width (excluding center/right/RTL alignment offsets).
    pub fn natural_width(&self) -> f32 {
        match self {
            Self::Rich(layout) => layout
                .lines()
                .iter()
                .map(|l| f32::from(l.width))
                .fold(0.0_f32, f32::max),
            Self::Plain(layout) => layout.content_width(),
        }
    }

    /// Position of a UTF-16 source offset as `(x, line)`.
    pub fn caret(&self, source_offset: usize) -> (f32, usize) {
        match self {
            Self::Rich(layout) => {
                let (line, x) = layout.caret_line_and_x(CaretPosition {
                    utf16_offset: source_offset as u64,
                    affinity: WrapAffinity::Downstream,
                });
                (f32::from(x), line)
            }
            Self::Plain(layout) => layout.caret(source_offset),
        }
    }

    /// Per-line `(line, x0, x1)` spans covering the UTF-16 source range `start..end`.
    pub fn selection_spans(&self, start: usize, end: usize) -> Vec<(usize, f32, f32)> {
        match self {
            Self::Rich(layout) => {
                let line_height = f32::from(layout.line_height());
                layout
                    .selection_rects(start as u64, end as u64)
                    .into_iter()
                    .map(|rect| {
                        let x0 = f32::from(rect.origin.x);
                        (
                            (f32::from(rect.origin.y) / line_height).round() as usize,
                            x0,
                            x0 + f32::from(rect.size.width),
                        )
                    })
                    .collect()
            }
            Self::Plain(layout) => layout.selection_spans(start, end),
        }
    }

    pub(super) fn prim(&self, x: f32, y: f32) -> Prim {
        match self {
            Self::Rich(layout) => Prim::Rich {
                x,
                y,
                layout: layout.clone(),
                clip: None,
            },
            Self::Plain(layout) => Prim::Text {
                x,
                y,
                layout: layout.clone(),
                clip: None,
            },
        }
    }
}

/// Primary text of a block, kept for caret and selection geometry.
#[derive(Clone)]
pub struct FlowText {
    pub x: f32,
    pub y: f32,
    pub layout: FlowTextLayout,
    /// UTF-16 length of the block's plain text: where a selection that leaves the block ends.
    pub plain_utf16_len: usize,
}

/// Interactive Prev/Next/CenterPeek hit targets and geometry of an embedded PDF attachment block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttachmentPdfControls {
    pub canvas: FlowRect,
    pub page_rect: FlowRect,
    pub prev: FlowRect,
    pub next: FlowRect,
    pub peek: FlowRect,
    pub page_index: usize,
    pub page_count: usize,
}

/// Interactive hit target and laid-out rich text geometry of one `affine:table` cell,
/// relative to the table block.
#[derive(Clone)]
pub struct TableCellHit {
    pub row_id: String,
    pub column_id: String,
    pub rect: FlowRect,
    pub text_origin: (f32, f32),
    pub text: FlowTextLayout,
}

impl TableCellHit {
    /// Hit-test table-block-local `(x, y)` against this cell's laid-out text.
    pub fn hit_text(&self, local_x: f32, local_y: f32, plain: &str) -> CaretPosition {
        let x = local_x - self.text_origin.0;
        let y = local_y - self.text_origin.1;
        match &self.text {
            FlowTextLayout::Rich(rich) => rich.hit_test(point(px(x), px(y))),
            FlowTextLayout::Plain(p) => {
                let line = ((y / p.line_height).floor().max(0.0) as usize)
                    .min(p.line_count.saturating_sub(1));
                let index = crate::rich_text::TextBiIndex::new(plain);
                let mut offset = 0;
                let mut best = (usize::MAX, f32::MAX, 0);
                loop {
                    let (at, row) = p.caret(offset as usize);
                    let distance = (line.abs_diff(row), (at - x).abs(), offset);
                    if distance < best {
                        best = distance;
                    }
                    if offset == index.utf16_len() {
                        break;
                    }
                    offset = index.next_grapheme_utf16(offset);
                }
                CaretPosition {
                    utf16_offset: best.2,
                    affinity: WrapAffinity::Downstream,
                }
            }
        }
    }
}

/// Position-independent layout of one block: size, margins and paint primitives.
#[derive(Clone)]
pub struct BlockBody {
    pub kind: FlowKind,
    pub width: f32,
    pub height: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
    /// Plain text recorded on the block's element snapshot.
    pub plain: String,
    pub text: Option<FlowText>,
    /// Box of the list prefix (bullet, number, checkbox or toggle), if the block has one.
    pub prefix: Option<FlowRect>,
    /// Horizontal scroll range of an unwrapped code block whose lines overflow.
    pub code_scroll: Option<CodeScroll>,
    /// Pagination buttons of an embedded PDF attachment block, if active.
    pub pdf_controls: Option<AttachmentPdfControls>,
    /// Cell hit boxes of an `affine:table` block.
    pub table_cells: Vec<TableCellHit>,
    /// Laid-out caption slot of a captioned block, when non-empty or actively edited.
    pub caption_slot: Option<CaptionSlot>,
    pub(super) prims: Vec<Prim>,
}

impl BlockBody {
    /// Local box `(x, y, w, h)` of the rendered image card (above any caption) on an
    /// `affine:image` block.
    pub fn image_box(&self) -> Option<FlowRect> {
        if !matches!(self.kind, FlowKind::Image) {
            return None;
        }
        match self.prims.first()? {
            Prim::Image { rect, .. } | Prim::Quad { rect, .. } => Some(*rect),
            _ => None,
        }
    }

    /// True when this `affine:image` block rendered a decoded [`ImageSlot::Ready`] bitmap
    /// (as opposed to a `Loading` or `Unavailable` fallback card) and is therefore resizable.
    pub fn is_resizable_image(&self) -> bool {
        matches!(self.kind, FlowKind::Image)
            && matches!(self.prims.first(), Some(Prim::Image { .. }))
    }
}

/// Paint a disclosure chevron: `progress` runs from `0.0` (collapsed, pointing right) to
/// `1.0` (expanded, pointing down); in between the collapsed glyph turns.
pub fn paint_chevron(
    bounds: Bounds<Pixels>,
    progress: f32,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    if progress <= 0.0 {
        IconPaint::named("ToggleRightIcon").paint(bounds, color, window, cx);
    } else if progress >= 1.0 {
        IconPaint::named("ToggleDownIcon").paint(bounds, color, window, cx);
    } else {
        IconPaint::named("ToggleRightIcon").paint_rotated(
            bounds,
            color,
            progress * std::f32::consts::FRAC_PI_2,
            window,
            cx,
        );
    }
}

impl BlockBody {
    /// The block's own disclosure chevron, as its box relative to the block and whether it
    /// shows the collapsed state. A toggle list always has one, a heading only while it
    /// is collapsed.
    pub fn chevron(&self) -> Option<(FlowRect, bool)> {
        self.prims.iter().find_map(|prim| match prim {
            Prim::Chevron {
                rect, collapsed, ..
            } => Some((*rect, *collapsed)),
            _ => None,
        })
    }

    pub(crate) fn paint(
        &self,
        origin: Point<Pixels>,
        state: &BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let scale = window.scale_factor();
        if let Some(scroll_cfg) = self.code_scroll
            && matches!(self.kind, FlowKind::Table | FlowKind::Database)
        {
            let scroll = snap_device_pixel(state.code_scroll_x.clamp(0.0, scroll_cfg.max_x), scale);
            let shifted = point(origin.x - px(scroll), origin.y);
            let bounds = scroll_cfg.area.bounds(origin);
            if self.kind == FlowKind::Table {
                window.with_local_paint_mask(ui::ContentMask { bounds }, |window| {
                    self.paint_prims(shifted, state, window, cx);
                });
            } else {
                let split_y = scroll_cfg.area.y;
                // Two passes over the prims in place: the fixed ones, then the scrolled ones.
                let fixed = |idx: usize, prim: &Prim| idx == 0 || prim_top_y(prim) < split_y;
                let prims = || self.prims.iter().enumerate();
                for (_, prim) in prims().filter(|(idx, prim)| fixed(*idx, prim)) {
                    self.paint_single_prim(prim, origin, state, window, cx);
                }
                if let Some(frozen) = crate::database::frozen_table_area(scroll_cfg.area) {
                    window.with_local_paint_mask(
                        ui::ContentMask {
                            bounds: frozen.bounds(origin),
                        },
                        |window| self.paint_prims(origin, state, window, cx),
                    );
                }
                window.with_local_paint_mask(ui::ContentMask { bounds }, |window| {
                    for (_, prim) in prims().filter(|(idx, prim)| !fixed(*idx, prim)) {
                        self.paint_single_prim(prim, shifted, state, window, cx);
                    }
                });
            }
            return;
        }
        self.paint_prims(origin, state, window, cx);
    }

    /// Paint everything but the caption slot, so a canvas block can clip its content to its
    /// frame and place the caption with [`Self::paint_caption`].
    pub fn paint_content(
        &self,
        origin: Point<Pixels>,
        state: BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let content = self.prims.len() - usize::from(self.caption_slot.is_some());
        for prim in &self.prims[..content] {
            self.paint_single_prim(prim, origin, &state, window, cx);
        }
    }

    /// Paint only the caption slot text (the last prim `push_caption` adds).
    pub(crate) fn paint_caption(
        &self,
        origin: Point<Pixels>,
        state: BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.caption_slot.is_some()
            && let Some(prim) = self.prims.last()
        {
            self.paint_single_prim(prim, origin, &state, window, cx);
        }
    }

    /// Height of the block content above its caption slot.
    pub fn content_height(&self) -> f32 {
        self.caption_slot
            .as_ref()
            .map_or(self.height, |slot| slot.rect.y - CAPTION_GAP)
    }

    fn paint_prims(
        &self,
        origin: Point<Pixels>,
        state: &BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        for prim in &self.prims {
            self.paint_single_prim(prim, origin, state, window, cx);
        }
    }

    fn paint_single_prim(
        &self,
        prim: &Prim,
        origin: Point<Pixels>,
        state: &BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        match prim {
            Prim::CodeLine { x, y, layout, clip } => {
                let scale = window.scale_factor();
                let scroll = self.code_scroll.map_or(0.0, |c| {
                    snap_device_pixel(state.code_scroll_x.clamp(0.0, c.max_x), scale)
                });
                let text_origin = point(origin.x + px(*x - scroll), origin.y + px(*y));
                window.with_local_paint_mask(
                    ui::ContentMask {
                        bounds: clip.bounds(origin),
                    },
                    |window| layout.paint(text_origin, window, cx),
                );
            }
            Prim::Chevron {
                rect,
                collapsed,
                color,
            } => paint_chevron(
                rect.bounds(origin),
                state.chevron.unwrap_or(if *collapsed { 0.0 } else { 1.0 }),
                *color,
                window,
                cx,
            ),
            Prim::Quad {
                rect,
                fill,
                border,
                radius,
                dashed,
            } => paint_quad(
                window,
                rect.bounds(origin),
                *radius,
                *fill,
                *border,
                *dashed,
            ),
            Prim::Text { x, y, layout, clip } => {
                let text_origin = point(origin.x + px(*x), origin.y + px(*y));
                match clip {
                    Some(clip) => window.with_local_paint_mask(
                        ui::ContentMask {
                            bounds: clip.bounds(origin),
                        },
                        |window| layout.paint(text_origin, window, cx),
                    ),
                    None => layout.paint(text_origin, window, cx),
                }
            }
            Prim::Rich { x, y, layout, clip } => {
                let text_origin = point(origin.x + px(*x), origin.y + px(*y));
                layout.paint_block_at(
                    text_origin,
                    clip.map(|clip| clip.bounds(origin)),
                    state.focused_comment.as_deref(),
                    window,
                    cx,
                );
            }
            Prim::Icon { rect, icon, color } => {
                icon.paint(rect.bounds(origin), *color, window, cx);
            }
            Prim::Image { rect, image } => {
                let bounds = rect.bounds(origin);
                let _ = window.paint_image(
                    bounds,
                    bounds,
                    Corners::all(px(0.0)),
                    image.clone(),
                    0,
                    false,
                );
            }
            Prim::Surface {
                rect,
                layout,
                world_origin: (wx, wy),
                scale,
            } => {
                let bounds = rect.bounds(origin);
                let matrix = crate::edgeless::EdgelessCamera::new(*wx, *wy, *scale)
                    .to_transformation_matrix(bounds.origin);
                window.with_local_paint_mask(ui::ContentMask { bounds }, |window| {
                    crate::surface::paint_surface_transformed(layout, matrix, bounds, window, cx);
                });
            }
        }
    }
}

fn prim_top_y(prim: &Prim) -> f32 {
    match prim {
        Prim::Quad { rect, .. }
        | Prim::Chevron { rect, .. }
        | Prim::Icon { rect, .. }
        | Prim::Image { rect, .. }
        | Prim::Surface { rect, .. } => rect.y,
        Prim::Text { y, .. } | Prim::CodeLine { y, .. } | Prim::Rich { y, .. } => *y,
    }
}

/// The snapshot ID of a laid-out block.
#[derive(Clone, Copy, Debug)]
pub struct BlockSnapshotId<'a> {
    block_id: &'a str,
    is_title: bool,
}

impl core::fmt::Display for BlockSnapshotId<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.is_title {
            f.write_str("page.title_block")
        } else {
            write!(f, "page.block.{}", self.block_id)
        }
    }
}

/// A block placed in world space.
#[derive(Clone)]
pub struct FlowBlock {
    pub block_id: String,
    pub is_title_block: bool,
    pub x: f32,
    pub y: f32,
    /// Whether this block renders a hover/collapsed chevron in the inline-start gutter.
    pub has_gutter_chevron: bool,
    pub body: Rc<BlockBody>,
}

impl FlowBlock {
    pub fn snapshot_id(&self) -> BlockSnapshotId<'_> {
        BlockSnapshotId {
            block_id: &self.block_id,
            is_title: self.is_title_block,
        }
    }

    pub fn editable(&self) -> bool {
        matches!(
            self.body.kind,
            FlowKind::Title | FlowKind::Paragraph(_) | FlowKind::List(_) | FlowKind::Code
        )
    }

    pub fn caret_rect(&self, caret: CaretPosition) -> Option<FlowRect> {
        let text = self.body.text.as_ref()?;
        let height = text.layout.line_height();
        let (x, line) = match &text.layout {
            FlowTextLayout::Rich(rich) => {
                let (line, x) = rich.caret_line_and_x(caret);
                (f32::from(x), line)
            }
            FlowTextLayout::Plain(plain) => plain.caret(caret.utf16_offset as usize),
        };
        Some(FlowRect::new(
            self.x + text.x + x,
            self.y + text.y + line as f32 * height,
            1.0,
            height,
        ))
    }

    pub fn hit_text(&self, x: f32, y: f32) -> Option<CaretPosition> {
        let text = self.body.text.as_ref()?;
        let x = x - self.x - text.x;
        let y = y - self.y - text.y;
        Some(match &text.layout {
            FlowTextLayout::Rich(rich) => rich.hit_test(point(px(x), px(y))),
            FlowTextLayout::Plain(plain) => {
                let line =
                    ((y / plain.line_height).floor().max(0.0) as usize).min(plain.line_count - 1);
                let index = crate::rich_text::TextBiIndex::new(&self.body.plain);
                let mut offset = 0;
                let mut best = (usize::MAX, f32::MAX, 0);
                loop {
                    let (at, row) = plain.caret(offset as usize);
                    let distance = (line.abs_diff(row), (at - x).abs(), offset);
                    if distance < best {
                        best = distance;
                    }
                    if offset == index.utf16_len() {
                        break;
                    }
                    offset = index.next_grapheme_utf16(offset);
                }
                CaretPosition {
                    utf16_offset: best.2,
                    affinity: WrapAffinity::Downstream,
                }
            }
        })
    }

    pub fn rect(&self) -> FlowRect {
        FlowRect::new(self.x, self.y, self.body.width, self.body.height)
    }
}

/// Transient committed draft of an open equation editor, used for live zero-writeback preview.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum EquationDraft {
    Block {
        block_id: String,
        latex: String,
    },
    Inline {
        block_id: String,
        utf16_offset: u64,
        latex: String,
    },
}

pub use crate::capabilities::FormFactor;

/// Everything the layout pass reads besides the window's text system.
pub struct FlowInput<'a> {
    /// Page text settings. Canvas flows retain their fixed world-space metrics.
    pub typography: Option<super::EditorTypography>,
    pub snapshot: &'a PageSnapshot,
    /// Width of the page column, the world-space width of the flow.
    pub width: f32,
    pub theme: PlaygroundTheme,
    /// Titles of the workspace pages by id, for linked-page references.
    pub page_titles: &'a BTreeMap<String, String>,
    /// Image blobs by `sourceId`; a missing entry is still loading.
    pub images: &'a HashMap<String, ImageSlot>,
    /// Rasterized PDF attachment previews keyed by block id or `sourceId`.
    pub pdf_previews: Option<&'a HashMap<String, super::PdfPreviewPage>>,
    /// Host document directory providing read-only summaries and snapshots for embedded docs.
    pub doc_directory: Option<&'a dyn crate::directory::WorkspaceDocDirectory>,
    /// Transient committed draft from an open equation editor (zero CRDT writeback).
    pub equation_draft: Option<&'a EquationDraft>,
    /// Bumped whenever `page_titles` or `pdf_previews` change.
    pub env_rev: u64,
    /// Explicit layout direction supplied by the host shell.
    pub direction: ui::Direction,
    /// Explicit device form factor supplied by the host shell.
    pub form_factor: FormFactor,
    /// Optional host override for code block line numbers when a block has no explicit
    /// `prop:lineNumber` set (`None` falls back to [`super::code_line_number_default`]).
    pub default_code_line_numbers: Option<bool>,
    /// Fallback local timezone offset in minutes east of UTC (e.g. `+480` for UTC+8, `-300` for EST).
    pub utc_offset_minutes: i32,
    /// Optional per-timestamp timezone offset resolver (`utc_ms -> offset_minutes_east`) so historical
    /// document timestamps honor DST rules at the instant of update without wall-clock I/O.
    pub utc_offset_at: Option<&'a dyn Fn(i64) -> i32>,
}

impl FlowInput<'_> {
    pub fn utc_offset_for(&self, utc_ms: i64) -> i32 {
        self.utc_offset_at
            .map_or(self.utc_offset_minutes, |f| f(utc_ms))
    }

    /// The logical start alignment of [`FlowInput::direction`], which blocks without their own
    /// `prop:textAlign` inherit.
    pub(super) fn start_align(&self) -> blocksuite_playground_doc::read::TextAlign {
        use blocksuite_playground_doc::read::TextAlign;
        match self.direction {
            ui::Direction::Ltr => TextAlign::Left,
            ui::Direction::Rtl => TextAlign::Right,
        }
    }
}

/// Counters of the latest [`BlockFlow::layout`] pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlowStats {
    /// Blocks whose body was laid out from scratch.
    pub laid_out: usize,
    /// Blocks whose unchanged body was reused from the previous pass.
    pub reused: usize,
}

/// Result of a layout pass: blocks in document order, in world space.
pub struct FlowLayout {
    pub blocks: Vec<FlowBlock>,
    pub width: f32,
    pub height: f32,
    pub direction: ui::Direction,
    pub stats: FlowStats,
}

impl FlowLayout {
    /// Hit-test document coordinates against the editable text, including margins
    /// between blocks while dragging. Ties go to the earlier block.
    pub fn hit_document(&self, x: f32, y: f32) -> Option<(String, CaretPosition)> {
        let block = self.blocks.iter().filter(|b| b.editable()).min_by(|a, b| {
            let distance =
                |block: &FlowBlock| (block.y - y).max(y - block.rect().bottom()).max(0.0);
            distance(a).total_cmp(&distance(b))
        })?;
        Some((block.block_id.clone(), block.hit_text(x, y)?))
    }

    pub fn block(&self, block_id: &str) -> Option<&FlowBlock> {
        self.blocks.iter().find(|block| block.block_id == block_id)
    }
}

/// Applies an in-flight committed equation draft to a single inline latex unit at `utf16_offset`
/// without mutating the CRDT document.
pub(super) fn patch_inline_latex_draft(
    text: &blocksuite_playground_doc::read::RichText,
    target_utf16: u64,
    draft: &str,
) -> blocksuite_playground_doc::read::RichText {
    let mut patched = Vec::with_capacity(text.delta.len() + 2);
    let mut pos = 0u64;
    for op in &text.delta {
        match op {
            y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(s),
                format,
            } => {
                let len = s.encode_utf16().count() as u64;
                if target_utf16 >= pos
                    && target_utf16 < pos + len
                    && format.as_ref().is_some_and(|f| f.contains_key("latex"))
                {
                    let rel = (target_utf16 - pos) as usize;
                    let mut u16_cursor = 0usize;
                    let mut byte_start = 0usize;
                    let mut byte_end = s.len();
                    for (b, ch) in s.char_indices() {
                        if u16_cursor == rel {
                            byte_start = b;
                            byte_end = b + ch.len_utf8();
                            break;
                        }
                        u16_cursor += ch.len_utf16();
                    }
                    if byte_start > 0 {
                        patched.push(y_octo::TextDeltaOp::Insert {
                            insert: y_octo::TextInsert::Text(s[..byte_start].to_string()),
                            format: format.clone(),
                        });
                    }
                    let mut new_fmt = format.clone().unwrap_or_default();
                    new_fmt.insert("latex".into(), y_octo::Any::String(draft.into()));
                    patched.push(y_octo::TextDeltaOp::Insert {
                        insert: y_octo::TextInsert::Text(s[byte_start..byte_end].to_string()),
                        format: Some(new_fmt),
                    });
                    if byte_end < s.len() {
                        patched.push(y_octo::TextDeltaOp::Insert {
                            insert: y_octo::TextInsert::Text(s[byte_end..].to_string()),
                            format: format.clone(),
                        });
                    }
                } else {
                    patched.push(op.clone());
                }
                pos += len;
            }
            y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Embed(v),
                ..
            } => {
                patched.push(op.clone());
                pos += v.len() as u64;
            }
            _ => patched.push(op.clone()),
        }
    }
    blocksuite_playground_doc::read::RichText {
        plain: text.plain.clone(),
        delta: patched,
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::ParagraphType;

    use super::{BlockBody, FlowKind};

    impl BlockBody {
        pub(crate) fn test_paragraph(width: f32, height: f32) -> Self {
            Self {
                kind: FlowKind::Paragraph(ParagraphType::Text),
                width,
                height,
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
            }
        }
    }
}
