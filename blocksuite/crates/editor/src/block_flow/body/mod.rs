use std::{
    cell::OnceCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
    sync::Arc,
};

use blocksuite_playground_doc::{
    read::{PageSnapshot, TextAlign as BlockAlign},
    schema::{ListType, ParagraphType},
};
use ui::{SharedString, point, px};

use crate::rich_text::{CaretPosition, LaidOutRichParagraph, WrapAffinity};
use crate::theme::{FONT_SANS, PlaygroundTheme};

mod lookup;
mod note_ink;
mod paint;

pub use lookup::FlowLookup;
#[cfg(test)]
pub(super) use lookup::LOOKUP_MIN_BLOCKS;

pub use paint::paint_chevron;
pub(super) use paint::patch_inline_latex_draft;

use super::{
    BlockPaint, CAPTION_GAP, CaptionSlot, CodeScroll, EditorTypography, FlowRect, ImageSlot,
    InlineLayout, PdfPreviewPage, Prim, audio_player::paint_audio_body, paint_quad,
};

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

    /// Vertical span `(top, bottom)`, relative to the text origin, outside which the
    /// text draws nothing into a content mask.
    pub(super) fn ink_extent<const TRANSFORMED: bool>(
        &self,
        glyphs: &mut crate::rich_text::GlyphInkSpan<'_, TRANSFORMED>,
    ) -> (f32, f32) {
        match self {
            Self::Rich(layout) => layout.ink_extent(glyphs),
            Self::Plain(layout) => layout.ink_extent(glyphs),
        }
    }

    pub(super) fn shared_plain(&self, expected: &str) -> SharedString {
        if expected.is_empty() {
            return SharedString::new_static("");
        }
        match self {
            Self::Rich(layout) => layout.shared_full_text(expected),
            Self::Plain(layout) => match layout.pieces.as_slice() {
                [piece] if piece.shaped.text.as_ref() == expected => {
                    Some(piece.shaped.text.clone())
                }
                _ => None,
            },
        }
        .unwrap_or_else(|| SharedString::from(expected))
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

/// Interactive controls of an embedded attachment block (PDF pagination or Audio player).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AttachmentControls {
    Pdf(AttachmentPdfControls),
    Audio(super::AttachmentAudioControls),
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

/// Cell hit boxes of an `affine:table` block in row order, with how far the paint of a
/// row can reach past the top and bottom of its row box. A table without cells keeps
/// no allocation, because almost every block body holds one.
#[derive(Clone, Default)]
pub struct TableCells(Option<Box<TableCellsStorage>>);

#[derive(Clone)]
enum TableCellsStorage {
    Cells(TableCellsInner),
    StickyPrims(Vec<std::ops::Range<usize>>),
}

#[derive(Clone)]
struct TableCellsInner {
    cells: Vec<TableCellHit>,
    /// `None` when the rows cannot be bisected: then every row paints.
    ink_reach: Option<f32>,
    /// Smallest left and top and largest right and bottom of the cell boxes.
    extent: (f32, f32, f32, f32),
    /// The last cell with the largest right edge, and the last one with the largest bottom.
    last_column: usize,
    last_row: usize,
    /// Starts of the runs of cells that share a row ID, sorted by that ID and then by
    /// position. The first lookup by ID builds it.
    row_runs: OnceCell<Box<[usize]>>,
}

impl TableCells {
    /// `ink_reach` is the largest distance above or below its row box at which any row
    /// can draw into a content mask. The cells must come row by row with finite boxes
    /// whose tops and bottoms never decrease; otherwise every row paints.
    pub(crate) fn new(cells: Vec<TableCellHit>, ink_reach: f32) -> Self {
        if cells.is_empty() {
            return Self(None);
        }
        let ordered = cells.windows(2).all(|pair| {
            pair[0].rect.y <= pair[1].rect.y && pair[0].rect.bottom() <= pair[1].rect.bottom()
        }) && cells
            .iter()
            .all(|cell| cell.rect.y.is_finite() && cell.rect.bottom().is_finite());
        let extent = cells.iter().fold(
            (
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ),
            |(l, t, r, b), c| {
                (
                    l.min(c.rect.x),
                    t.min(c.rect.y),
                    r.max(c.rect.right()),
                    b.max(c.rect.bottom()),
                )
            },
        );
        let last_by = |edge: fn(&FlowRect) -> f32| {
            (0..cells.len())
                .max_by(|&a, &b| edge(&cells[a].rect).total_cmp(&edge(&cells[b].rect)))
                .unwrap_or_default()
        };
        Self(Some(Box::new(TableCellsStorage::Cells(TableCellsInner {
            ink_reach: (ordered && ink_reach.is_finite() && ink_reach >= 0.0).then_some(ink_reach),
            extent,
            last_column: last_by(FlowRect::right),
            last_row: last_by(FlowRect::bottom),
            row_runs: OnceCell::new(),
            cells,
        }))))
    }

    pub(crate) fn sticky_prim_ranges(ranges: Vec<std::ops::Range<usize>>) -> Self {
        if ranges.is_empty() {
            Self(None)
        } else {
            Self(Some(Box::new(TableCellsStorage::StickyPrims(ranges))))
        }
    }

    pub(crate) fn sticky_ranges(&self) -> &[std::ops::Range<usize>] {
        match self.0.as_deref() {
            Some(TableCellsStorage::StickyPrims(ranges)) => ranges.as_slice(),
            _ => &[],
        }
    }

    fn inner(&self) -> Option<&TableCellsInner> {
        match self.0.as_deref() {
            Some(TableCellsStorage::Cells(inner)) => Some(inner),
            _ => None,
        }
    }

    /// Smallest left and top and largest right and bottom of the cell boxes: infinite
    /// when there are no cells.
    pub fn extent(&self) -> (f32, f32, f32, f32) {
        self.inner().map_or(
            (
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ),
            |inner| inner.extent,
        )
    }

    /// The last cell with the largest right edge.
    pub fn last_column_cell(&self) -> Option<&TableCellHit> {
        self.inner().map(|inner| &inner.cells[inner.last_column])
    }

    /// The last cell with the largest bottom edge.
    pub fn last_row_cell(&self) -> Option<&TableCellHit> {
        self.inner().map(|inner| &inner.cells[inner.last_row])
    }

    /// The cells of the row `row_id`, in table order.
    pub fn row<'a>(&'a self, row_id: &str) -> impl Iterator<Item = &'a TableCellHit> {
        self.inner()
            .into_iter()
            .flat_map(move |inner| inner.row(row_id))
    }

    /// The first cell of row `row_id` and column `column_id` in table order.
    pub fn find(&self, row_id: &str, column_id: &str) -> Option<&TableCellHit> {
        self.row(row_id).find(|cell| cell.column_id == column_id)
    }

    #[cfg(test)]
    pub(crate) fn ink_reach(&self) -> Option<f32> {
        self.inner().and_then(|inner| inner.ink_reach)
    }

    #[cfg(test)]
    pub(crate) fn has_row_index(&self) -> bool {
        self.inner()
            .is_some_and(|inner| inner.row_runs.get().is_some())
    }

    #[cfg(test)]
    pub(crate) fn row_index_ptr(&self) -> Option<*const usize> {
        self.inner()
            .and_then(|inner| inner.row_runs.get().map(|runs| runs.as_ptr()))
    }

    /// Cells whose rows can draw into the block-local band `top..bottom`: every cell
    /// when the band is empty or not finite, or when the rows cannot be bisected.
    pub fn in_band(&self, top: f32, bottom: f32) -> std::ops::Range<usize> {
        let Some(inner) = self.inner() else {
            return 0..0;
        };
        let Some(reach) = inner.ink_reach else {
            return 0..inner.cells.len();
        };
        if !(top.is_finite() && bottom.is_finite() && top < bottom) {
            return 0..inner.cells.len();
        }
        let start = inner
            .cells
            .partition_point(|cell| cell.rect.bottom() + reach <= top);
        let end = inner
            .cells
            .partition_point(|cell| cell.rect.y - reach < bottom);
        start..end.max(start)
    }
}

impl TableCellsInner {
    fn row<'a>(&'a self, row_id: &str) -> impl Iterator<Item = &'a TableCellHit> {
        let runs = self.row_runs.get_or_init(|| {
            let mut runs: Vec<usize> = (0..self.cells.len())
                .filter(|&i| i == 0 || self.cells[i - 1].row_id != self.cells[i].row_id)
                .collect();
            // A stable sort keeps runs of one ID in table order.
            runs.sort_by(|&a, &b| self.cells[a].row_id.cmp(&self.cells[b].row_id));
            runs.into()
        });
        let id_at = |start: usize| self.cells[start].row_id.as_str();
        let first = runs.partition_point(|&start| id_at(start) < row_id);
        let count = runs[first..].partition_point(|&start| id_at(start) == row_id);
        runs[first..first + count].iter().flat_map(move |&start| {
            self.cells[start..]
                .iter()
                .take_while(move |cell| cell.row_id == row_id)
        })
    }
}

impl std::ops::Deref for TableCells {
    type Target = [TableCellHit];

    fn deref(&self) -> &[TableCellHit] {
        self.inner().map_or(&[], |inner| &inner.cells)
    }
}

#[cfg(test)]
impl From<Vec<TableCellHit>> for TableCells {
    /// Cells without a known reach: every row paints.
    fn from(cells: Vec<TableCellHit>) -> Self {
        Self::new(cells, f32::NAN)
    }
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
    pub plain: SharedString,
    pub text: Option<FlowText>,
    /// Box of the list prefix (bullet, number, checkbox or toggle), if the block has one.
    pub prefix: Option<FlowRect>,
    /// Horizontal scroll range of an unwrapped code block whose lines overflow.
    pub code_scroll: Option<CodeScroll>,
    /// Interactive controls of an embedded PDF or audio attachment block, if active.
    pub attachment_controls: Option<Box<AttachmentControls>>,
    /// Cell hit boxes of an `affine:table` block.
    pub table_cells: TableCells,
    /// Laid-out caption slot of a captioned block, when non-empty or actively edited.
    pub caption_slot: Option<Box<CaptionSlot>>,
    pub(super) prims: Vec<Prim>,
}

impl BlockBody {
    /// Number of paint primitives, including the implicit primary text when `prims` is empty.
    pub(super) fn prim_count(&self) -> usize {
        if self.prims.is_empty() {
            usize::from(self.text.is_some())
        } else {
            self.prims.len()
        }
    }

    /// Consume the body into its paint primitives, materializing the implicit primary text
    /// when a plain paragraph omitted `prims` to avoid a heap allocation.
    pub(super) fn into_prims(self) -> Vec<Prim> {
        if self.prims.is_empty() {
            self.text
                .map(|text| vec![text.layout.prim(text.x, text.y)])
                .unwrap_or_default()
        } else {
            self.prims
        }
    }

    /// Prim ranges inside `prims` that stay pinned to the horizontal viewport origin when
    /// painting a horizontally scrolled database block.
    pub fn sticky_prim_ranges(&self) -> &[std::ops::Range<usize>] {
        self.table_cells.sticky_ranges()
    }

    /// Embedded PDF pagination controls, if this block rendered an embedded PDF.
    pub fn pdf_controls(&self) -> Option<&AttachmentPdfControls> {
        match self.attachment_controls.as_deref() {
            Some(AttachmentControls::Pdf(pdf)) => Some(pdf),
            _ => None,
        }
    }

    /// Embedded audio player controls, if this block rendered an embedded audio player.
    pub fn audio_controls(&self) -> Option<&super::AttachmentAudioControls> {
        match self.attachment_controls.as_deref() {
            Some(AttachmentControls::Audio(audio)) => Some(audio),
            _ => None,
        }
    }

    /// Read the text and checkbox state of a database cell from its paint primitives.
    pub fn database_cell_accessibility(
        &self,
        cell: &crate::database::DatabaseTableCell<'_>,
    ) -> (String, Option<bool>) {
        let mut text = String::new();
        let mut checked = None;
        for prim in self
            .prims
            .get(cell.primitives.clone())
            .into_iter()
            .flatten()
        {
            match prim {
                Prim::Text { layout, .. } => {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    for piece in &layout.pieces {
                        text.push_str(piece.shaped.text.as_ref());
                    }
                }
                Prim::Rich { layout, .. } => layout.append_accessibility_text(&mut text),
                Prim::Icon { icon, .. }
                    if icon.svg_str() == ui_tokens::icons::CHECKBOX_CHECKED_SOLID.svg =>
                {
                    checked = Some(true)
                }
                Prim::Icon { icon, .. }
                    if icon.svg_str() == ui_tokens::icons::CHECKBOX_UNCHECKED.svg =>
                {
                    checked = Some(false)
                }
                _ => {}
            }
        }
        (text, checked)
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

/// The flow width, list depth and inherited alignment that a block body was laid out at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyArgs {
    pub width: f32,
    /// Saturated at `u16::MAX`, which keeps `FlowBlock` at 56 bytes.
    pub list_depth: u16,
    pub align: BlockAlign,
}

// One `FlowBlock` per block is built in every page pass.
const _: () = assert!(std::mem::size_of::<FlowBlock>() <= 56);
// Every block holds one `BlockBody`: the rare table, PDF and caption parts stay boxed.
const _: () = assert!(std::mem::size_of::<TableCells>() <= 8);
const _: () = assert!(std::mem::size_of::<BlockBody>() <= 176);

/// A block placed in world space.
#[derive(Clone)]
pub struct FlowBlock {
    pub block_id: String,
    pub is_title_block: bool,
    pub x: f32,
    pub y: f32,
    /// Whether this block renders a hover/collapsed chevron in the inline-start gutter.
    pub has_gutter_chevron: bool,
    pub args: BodyArgs,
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

impl FlowInput<'_> {
    pub(super) fn font_family(&self) -> SharedString {
        self.typography.as_ref().map_or_else(
            || SharedString::new_static(FONT_SANS),
            EditorTypography::family,
        )
    }
}

/// Everything the layout pass reads besides the window's text system.
pub struct FlowInput<'a> {
    /// Page text settings. Canvas flows retain their fixed world-space metrics.
    pub typography: Option<EditorTypography>,
    pub snapshot: &'a PageSnapshot,
    /// Width of the page column, the world-space width of the flow.
    pub width: f32,
    pub theme: PlaygroundTheme,
    /// Titles of the workspace pages by id, for linked-page references.
    pub page_titles: &'a BTreeMap<String, String>,
    /// Image blobs by `sourceId`; a missing entry is still loading.
    pub images: &'a HashMap<String, ImageSlot>,
    /// Rasterized PDF attachment previews keyed by block id or `sourceId`.
    pub pdf_previews: Option<&'a HashMap<String, PdfPreviewPage>>,
    /// Host document directory providing read-only summaries and snapshots for embedded docs.
    pub doc_directory: Option<&'a dyn crate::directory::WorkspaceDocDirectory>,
    /// Transient committed draft from an open equation editor (zero CRDT writeback).
    pub equation_draft: Option<&'a EquationDraft>,
    /// Bumped whenever `page_titles` or `pdf_previews` change.
    pub env_rev: u64,
    /// Explicit layout direction supplied by the host shell.
    pub direction: ui::Direction,
    /// Language of the editor texts, supplied by the host shell. A change must also change
    /// `env_rev`, so that cached bodies take the new texts.
    pub locale: ui_i18n::Locale,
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

/// Counters of the latest [`super::BlockFlow::layout`] pass.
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
    pub lookup: FlowLookup,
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
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::ParagraphType;

    use super::{BlockAlign, BlockBody, BodyArgs, FlowKind, TableCells};

    impl Default for BodyArgs {
        fn default() -> Self {
            Self {
                width: 0.0,
                list_depth: 0,
                align: BlockAlign::Left,
            }
        }
    }

    impl BlockBody {
        pub(crate) fn test_paragraph(width: f32, height: f32) -> Self {
            Self {
                kind: FlowKind::Paragraph(ParagraphType::Text),
                width,
                height,
                margin_top: 0.0,
                margin_bottom: 0.0,
                plain: super::SharedString::new_static(""),
                text: None,
                prefix: None,
                code_scroll: None,
                attachment_controls: None,
                table_cells: Default::default(),
                caption_slot: None,
                prims: Vec::new(),
            }
        }
    }

    #[test]
    fn table_cells_without_cells_answer_every_lookup_empty() {
        let unbounded = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        for (label, cells) in [
            ("default", TableCells::default()),
            ("finite reach", TableCells::new(Vec::new(), 4.0)),
            ("no reach", TableCells::new(Vec::new(), f32::NAN)),
        ] {
            assert!(cells.0.is_none(), "{label}: no allocation");
            assert!(cells.is_empty(), "{label}");
            assert_eq!(cells.extent(), unbounded, "{label}");
            assert!(cells.last_column_cell().is_none(), "{label}");
            assert!(cells.last_row_cell().is_none(), "{label}");
            assert_eq!(cells.row("row").count(), 0, "{label}");
            assert!(cells.find("row", "column").is_none(), "{label}");
            assert_eq!(cells.ink_reach(), None, "{label}");
            assert!(!cells.has_row_index(), "{label}");
            let cloned = cells.clone();
            assert!(!cloned.has_row_index(), "{label}: warm/empty clone");
            for (top, bottom) in [(0.0, 10.0), (10.0, 0.0), (f32::NAN, 10.0)] {
                assert_eq!(cells.in_band(top, bottom), 0..0, "{label}: {top}..{bottom}");
            }
        }
    }

    #[test]
    fn block_body_plain_shares_single_fragment_storage_and_falls_back_cleanly() {
        use std::collections::{BTreeMap, HashMap};

        use blocksuite_playground_doc::{
            read::{BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText},
            schema::ListType,
        };
        use ui::{
            AppContext as _, Application, Bounds, Direction, HeadlessPlatform, WindowBounds,
            WindowOptions, point, px, size,
        };
        use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

        use super::FlowTextLayout;
        use crate::{
            block_flow::{BlockFlow, FlowInput, FormFactor},
            theme::{PlaygroundTheme, register_bundled_fonts},
        };

        assert_eq!(std::mem::size_of::<ui::SharedString>(), 24);
        assert!(std::mem::size_of::<BlockBody>() <= 176);

        // Exceed the 23-byte inline SmolStr threshold so heap Arc<str> pointer sharing is observable.
        const LONG_SINGLE: &str = "Single-line paragraph text exceeding SmolStr inline threshold";
        const LONG_TITLE: &str = "DocumentTitleExceeding23Byte";
        const WRAPPED_TEXT: &str = "This paragraph is intentionally long enough to wrap across multiple visual lines inside the narrow 220px layout column.";
        const STYLED_SINGLE_PLAIN: &str = "Bold prefix and plain suffix exceeding inline threshold";
        const INLINE_CODE_PLAIN: &str = "Prefix code and suffix exceeding inline threshold";
        const MATH_PLAIN: &str = "Formula:   and trailing text exceeding inline threshold";

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(move |cx| {
            register_bundled_fonts(cx).expect("fonts");
            let _ = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(800.0), px(600.0)),
                    ))),
                    ..Default::default()
                },
                |window, cx| {
                    let plain_rich = |s: &str| RichText {
                        plain: s.into(),
                        delta: vec![TextDeltaOp::Insert {
                            insert: TextInsert::Text(s.into()),
                            format: None,
                        }],
                    };
                    let mut bold = TextAttributes::new();
                    bold.insert("bold".into(), Any::True);
                    let styled_single = RichText {
                        plain: STYLED_SINGLE_PLAIN.into(),
                        delta: vec![
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text("Bold prefix".into()),
                                format: Some(bold),
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text(
                                    " and plain suffix exceeding inline threshold".into(),
                                ),
                                format: None,
                            },
                        ],
                    };
                    let mut code = TextAttributes::new();
                    code.insert("code".into(), Any::True);
                    let inline_code = RichText {
                        plain: INLINE_CODE_PLAIN.into(),
                        delta: vec![
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text("Prefix ".into()),
                                format: None,
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text("code".into()),
                                format: Some(code),
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text(
                                    " and suffix exceeding inline threshold".into(),
                                ),
                                format: None,
                            },
                        ],
                    };
                    let mut latex = TextAttributes::new();
                    latex.insert("latex".into(), Any::String("x^2 + y^2".into()));
                    let inline_math = RichText {
                        plain: MATH_PLAIN.into(),
                        delta: vec![
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text("Formula: ".into()),
                                format: None,
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text(" ".into()),
                                format: Some(latex),
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text(
                                    " and trailing text exceeding inline threshold".into(),
                                ),
                                format: None,
                            },
                        ],
                    };
                    let para = |id: &str, text: RichText| BlockNode {
                        id: id.into(),
                        flavour: "affine:paragraph".into(),
                        version: None,
                        content: BlockContent::Paragraph {
                            kind: ParagraphType::Text,
                            text,
                            collapsed: false,
                            text_align: None,
                        },
                        props: BTreeMap::new(),
                        children: Vec::new(),
                    };
                    let note = |children: Vec<BlockNode>| BlockNode {
                        id: "note".into(),
                        flavour: "affine:note".into(),
                        version: None,
                        content: BlockContent::Note {
                            display_mode: NoteDisplayMode::Both,
                            xywh: String::new(),
                            background: serde_json::Value::Null,
                            hidden: false,
                        },
                        props: BTreeMap::new(),
                        children,
                    };
                    let make_snap =
                        |doc_id: &str, title: RichText, children: Vec<BlockNode>| PageSnapshot {
                            doc_id: doc_id.into(),
                            surface_ref_registration: Default::default(),
                            root: Some(BlockNode {
                                id: "root".into(),
                                flavour: "affine:page".into(),
                                version: None,
                                content: BlockContent::Page { title },
                                props: BTreeMap::new(),
                                children: vec![note(children)],
                            }),
                            detached: Vec::new(),
                            lookup: Default::default(),
                        };
                    let snapshot = make_snap(
                        "shared-plain-test",
                        plain_rich(LONG_TITLE),
                        vec![
                            para("single-para", plain_rich(LONG_SINGLE)),
                            BlockNode {
                                id: "single-list".into(),
                                flavour: "affine:list".into(),
                                version: None,
                                content: BlockContent::List {
                                    kind: ListType::Bulleted,
                                    checked: false,
                                    collapsed: false,
                                    text: plain_rich(LONG_SINGLE),
                                    order: None,
                                    numbered_index: None,
                                    text_align: None,
                                },
                                props: BTreeMap::new(),
                                children: Vec::new(),
                            },
                            para("empty-para", RichText::default()),
                            para("styled-single", styled_single),
                            para("inline-code", inline_code),
                            para("inline-math", inline_math),
                        ],
                    );
                    let titles = BTreeMap::new();
                    let images = HashMap::new();
                    let mut flow = BlockFlow::new();
                    let layout_for = |flow: &mut BlockFlow, snap: &PageSnapshot, width: f32| {
                        flow.layout(
                            &FlowInput {
                                typography: None,
                                snapshot: snap,
                                width,
                                theme: PlaygroundTheme::Light,
                                page_titles: &titles,
                                images: &images,
                                pdf_previews: None,
                                doc_directory: None,
                                equation_draft: None,
                                env_rev: 0,
                                direction: Direction::Ltr,
                                locale: ui_i18n::Locale::En,
                                form_factor: FormFactor::Desktop,
                                default_code_line_numbers: None,
                                utc_offset_minutes: 0,
                                utc_offset_at: None,
                            },
                            window,
                        )
                    };
                    let wide = layout_for(&mut flow, &snapshot, 900.0);

                    // Single-line, single-fragment paragraphs and lists share shaped text storage.
                    for (id, expected) in [
                        ("single-para", LONG_SINGLE),
                        ("single-list", LONG_SINGLE),
                        ("styled-single", STYLED_SINGLE_PLAIN),
                    ] {
                        let body = &wide.block(id).expect(id).body;
                        assert_eq!(body.plain.as_str(), expected, "{id}");
                        let FlowTextLayout::Rich(rich) = &body.text.as_ref().expect(id).layout
                        else {
                            panic!("{id}: expected rich layout");
                        };
                        let shared = rich
                            .shared_full_text(expected)
                            .expect("single-fragment rich paragraph should expose shared text");
                        assert!(
                            std::ptr::eq(body.plain.as_ptr(), shared.as_ptr()),
                            "{id}: BlockBody.plain should share ShapedLine.text heap storage"
                        );
                    }

                    // Single-piece title shares InlineLayout piece storage.
                    let title_body = &wide.block("root").expect("title").body;
                    assert_eq!(title_body.plain.as_str(), LONG_TITLE);
                    let FlowTextLayout::Plain(title_plain) =
                        &title_body.text.as_ref().unwrap().layout
                    else {
                        panic!("expected plain title layout");
                    };
                    assert_eq!(title_plain.pieces.len(), 1);
                    assert!(
                        std::ptr::eq(
                            title_body.plain.as_ptr(),
                            title_plain.pieces[0].shaped.text.as_ptr()
                        ),
                        "title BlockBody.plain should share InlinePiece.shaped.text storage"
                    );

                    // Empty, inline-code, and inline-math paragraphs preserve exact plain text.
                    assert_eq!(wide.block("empty-para").unwrap().body.plain.as_str(), "");
                    for (id, expected) in [
                        ("inline-code", INLINE_CODE_PLAIN),
                        ("inline-math", MATH_PLAIN),
                    ] {
                        let body = &wide.block(id).expect(id).body;
                        assert_eq!(body.plain.as_str(), expected, "{id}");
                        let FlowTextLayout::Rich(rich) = &body.text.as_ref().expect(id).layout
                        else {
                            panic!("{id}: expected rich layout");
                        };
                        assert!(rich.shared_full_text(expected).is_none(), "{id}");
                    }

                    // Multi-line wrapped paragraph falls back cleanly and preserves exact text.
                    let wrapped_snap = make_snap(
                        "shared-plain-wrap",
                        RichText::default(),
                        vec![para("wrapped", plain_rich(WRAPPED_TEXT))],
                    );
                    let narrow = layout_for(&mut flow, &wrapped_snap, 220.0);
                    let wrapped_body = &narrow.block("wrapped").expect("wrapped").body;
                    assert_eq!(wrapped_body.plain.as_str(), WRAPPED_TEXT);
                    let FlowTextLayout::Rich(rich) = &wrapped_body.text.as_ref().unwrap().layout
                    else {
                        panic!("expected rich layout");
                    };
                    assert!(
                        rich.lines().len() >= 2,
                        "expected wrapped multi-line layout"
                    );
                    assert!(rich.shared_full_text(WRAPPED_TEXT).is_none());

                    cx.new(|_| ui::Empty)
                },
            );
        });
        drop(app);
    }
}
