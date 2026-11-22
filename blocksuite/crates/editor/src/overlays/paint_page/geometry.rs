//! Pure geometry, hit-testing, and block-tree helpers for Page-layer overlays.

use blocksuite_playground_doc::read::{BlockContent, BlockNode, RichText};
use ui::{App, Context, Div, Hsla, Window, canvas, div, prelude::*, px};

use crate::{
    block_flow::{FlowBlock, FlowKind, FlowLayout, FlowRect},
    editor_session::DocumentSelection,
    theme::IconPaint,
};

use super::{
    ADD_BLOCK_BUTTON_GAP, ADD_BLOCK_BUTTON_SIZE, CONTROL_HIT_SIZE, DATABASE_HEADER_HOVER_HEIGHT,
    DRAG_HANDLE_MIN_X, DRAG_HANDLE_SIZE, HOVER_SLACK, OverlayEvent, OverlayHost, OverlayScene,
};

/// Hit target of the `+` quick-insert button hanging immediately outside the drag handle.
pub(crate) fn add_block_button_rect(
    handle: FlowRect,
    column_x: f32,
    window_width: f32,
    direction: ui::Direction,
) -> Option<FlowRect> {
    let x = match direction {
        ui::Direction::Ltr => {
            let wanted = handle.x - ADD_BLOCK_BUTTON_GAP - ADD_BLOCK_BUTTON_SIZE;
            let min_x = DRAG_HANDLE_MIN_X - column_x;
            if wanted < min_x {
                return None;
            }
            wanted
        }
        ui::Direction::Rtl => {
            let wanted = handle.right() + ADD_BLOCK_BUTTON_GAP;
            let max_x = window_width - DRAG_HANDLE_MIN_X - column_x - ADD_BLOCK_BUTTON_SIZE;
            if wanted > max_x {
                return None;
            }
            wanted
        }
    };
    Some(FlowRect::new(
        x,
        (handle.y + (handle.h - ADD_BLOCK_BUTTON_SIZE) / 2.0).round(),
        ADD_BLOCK_BUTTON_SIZE,
        ADD_BLOCK_BUTTON_SIZE,
    ))
}

/// Hit target of a block's gutter handle in world space, `None` where the gutter has no
/// room for it. The handle hangs left of the block on its first line; a block with a
/// gutter collapse chevron keeps the place next to its text for that chevron, so its
/// handle sits one step further out and is left away where the gutter is too narrow for both.
pub(crate) fn drag_handle_rect(
    block: &FlowBlock,
    column_x: f32,
    window_width: f32,
    direction: ui::Direction,
) -> Option<FlowRect> {
    let body = &block.body;
    if body.kind == FlowKind::Title {
        return None;
    }
    let has_gutter_chevron = block.has_gutter_chevron;
    let center_y = match &body.text {
        Some(text) if body.kind != FlowKind::Code => text.y + text.layout.line_height() / 2.0,
        _ => (body.height / 2.0).min(18.0),
    };
    let handle_x = match direction {
        ui::Direction::Ltr => {
            let wanted = block.x
                - DRAG_HANDLE_SIZE
                - if has_gutter_chevron {
                    CONTROL_HIT_SIZE
                } else {
                    0.0
                };
            // `DRAG_HANDLE_MIN_X` is a screen coordinate; the world starts at `column_x`.
            let min_x = DRAG_HANDLE_MIN_X - column_x;
            if has_gutter_chevron && wanted < min_x {
                return None;
            }
            wanted.max(min_x)
        }
        ui::Direction::Rtl => {
            let wanted = block.rect().right()
                + if has_gutter_chevron {
                    CONTROL_HIT_SIZE
                } else {
                    0.0
                };
            let max_x = window_width - DRAG_HANDLE_MIN_X - column_x - DRAG_HANDLE_SIZE;
            if has_gutter_chevron && wanted > max_x {
                return None;
            }
            wanted.min(max_x)
        }
    };
    Some(FlowRect::new(
        handle_x,
        (block.y + center_y - DRAG_HANDLE_SIZE / 2.0).round(),
        DRAG_HANDLE_SIZE,
        DRAG_HANDLE_SIZE,
    ))
}

/// An absolutely positioned box at `rect`.
pub(crate) fn place(rect: FlowRect) -> Div {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
}

/// A generated icon as a fixed-size element.
pub(crate) fn icon(name: &'static str, side: f32, color: Hsla) -> impl IntoElement {
    icon_rotated(name, side, 0.0, color)
}

/// A generated icon rotated clockwise by `turn` radians around its center.
pub(crate) fn icon_rotated(
    name: &'static str,
    side: f32,
    turn: f32,
    color: Hsla,
) -> impl IntoElement {
    let icon = IconPaint::named(name);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            if turn.abs() > 1e-5 {
                icon.paint_rotated(bounds, color, turn, window, cx);
            } else {
                icon.paint(bounds, color, window, cx);
            }
        },
    )
    .flex_none()
    .w(px(side))
    .h(px(side))
}

/// A listener that turns an input event into an [`OverlayEvent`] for the view.
pub(crate) fn emit<V: OverlayHost, E: 'static>(
    cx: &Context<V>,
    event: impl Fn(&E) -> OverlayEvent + 'static,
) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    cx.listener(move |view: &mut V, input: &E, window, cx| {
        view.dispatch_overlay(event(input), window, cx);
    })
}

/// Forwards scroll deltas to a docked touch bar and stops non-touch wheel events from scrolling
/// the page or canvas behind the bar.
pub(crate) fn emit_bar_scroll<V: OverlayHost>(
    cx: &Context<V>,
    event: impl Fn(&ui::ScrollEvent) -> OverlayEvent + 'static,
) -> impl Fn(&ui::ScrollEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |view: &mut V, input: &ui::ScrollEvent, window, cx| {
        if input.source != ui::ScrollSource::Touch {
            cx.stop_propagation();
        }
        view.dispatch_overlay(event(input), window, cx);
    })
}

/// A listener that dispatches a fixed [`OverlayEvent`] value for the view.
pub(crate) fn emit_val<V: OverlayHost, E: 'static>(
    cx: &Context<V>,
    event: OverlayEvent,
) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    cx.listener(move |view: &mut V, _: &E, window, cx| {
        view.dispatch_overlay(event.clone(), window, cx);
    })
}

/// Parent of block `id` and the block's index among the parent's children.
pub fn find_parent<'a>(node: &'a BlockNode, id: &str) -> Option<(&'a BlockNode, usize)> {
    if let Some(index) = node.children.iter().position(|child| child.id == id) {
        return Some((node, index));
    }
    node.children
        .iter()
        .find_map(|child| find_parent(child, id))
}

pub fn block_text(node: &BlockNode) -> Option<&RichText> {
    match &node.content {
        BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => Some(text),
        _ => None,
    }
}

pub(crate) fn text_len(scene: &OverlayScene<'_>, block_id: &str) -> usize {
    scene
        .snapshot
        .block(block_id)
        .and_then(block_text)
        .map_or(0, |text| text.plain.encode_utf16().count())
}

/// The block whose row the pointer is on, if any. The title is not a block of the flow.
pub(crate) fn hover_block(scene: &OverlayScene<'_>, x: f32, y: f32) -> Option<String> {
    if y < scene.topbar_height || x < 0.0 || x >= scene.window.0 {
        return None;
    }
    let (world_x, world_y) = scene.screen_to_world(x, y);
    let mut best: Option<(f32, &FlowBlock)> = None;
    for block in crate::block_flow::FlowLayout::blocks_intersecting_y(
        scene.layout,
        world_y - HOVER_SLACK,
        world_y + HOVER_SLACK,
    ) {
        if block.body.kind == FlowKind::Title {
            continue;
        }
        let rect = block.rect();
        let distance = if world_y < rect.y {
            rect.y - world_y
        } else if world_y >= rect.bottom() {
            world_y - rect.bottom()
        } else {
            0.0
        };
        if distance <= HOVER_SLACK
            && best.is_none_or(|(nearest, prev)| {
                if distance < nearest {
                    return true;
                }
                if distance == 0.0 && nearest == 0.0 && block.x > prev.x {
                    let gutter = DRAG_HANDLE_SIZE
                        + ADD_BLOCK_BUTTON_SIZE
                        + ADD_BLOCK_BUTTON_GAP
                        + if block.has_gutter_chevron {
                            CONTROL_HIT_SIZE
                        } else {
                            0.0
                        };
                    return match scene.direction {
                        ui::Direction::Ltr => world_x >= block.x - gutter,
                        ui::Direction::Rtl => world_x <= rect.right() + gutter,
                    };
                }
                false
            })
        {
            best = Some((distance, block));
        }
    }
    best.and_then(|(_, block)| {
        // Inside a Database table body (below its title/header band), hide the outer Page-level
        // drag handle so row interactions stay unobstructed (matching Web `insideDatabaseTable`).
        if block.body.kind == FlowKind::Database {
            let rect = block.rect();
            let in_body_x = match scene.direction {
                ui::Direction::Ltr => world_x >= rect.x,
                ui::Direction::Rtl => world_x <= rect.right(),
            };
            if in_body_x && world_y > rect.y + DATABASE_HEADER_HOVER_HEIGHT {
                return None;
            }
        }
        Some(block.block_id.clone())
    })
}

/// World-space caret box of a UTF-16 offset in a block; the block's top-left corner for a
/// block without text.
pub(crate) fn caret_world_rect(
    layout: &FlowLayout,
    block_id: &str,
    utf16_offset: usize,
) -> Option<FlowRect> {
    let block = layout.block(block_id)?;
    Some(match &block.body.text {
        Some(text) => {
            let (x, line) = text.layout.caret(utf16_offset);
            let line_height = text.layout.line_height();
            FlowRect::new(
                block.x + text.x + x,
                block.y + text.y + line as f32 * line_height,
                1.0,
                line_height,
            )
        }
        None => FlowRect::new(block.x, block.y, 1.0, block.body.height.min(24.0)),
    })
}

pub fn bounding_rect(rects: &[FlowRect]) -> Option<FlowRect> {
    let first = rects.first()?;
    let (mut left, mut top, mut right, mut bottom) =
        (first.x, first.y, first.right(), first.bottom());
    for rect in &rects[1..] {
        left = left.min(rect.x);
        top = top.min(rect.y);
        right = right.max(rect.right());
        bottom = bottom.max(rect.bottom());
    }
    Some(FlowRect::new(left, top, right - left, bottom - top))
}

/// Running totals of selection geometry passes on this thread. A frame that reuses cached
/// rectangles adds nothing, which the benchmarks assert.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectionGeometryWork {
    /// Layout blocks indexed for whole-block selection boxes.
    pub block_lookups: u64,
    /// Blocks whose selected line boxes were computed.
    pub text_span_blocks: u64,
}

thread_local! {
    static SELECTION_GEOMETRY_WORK: std::cell::Cell<SelectionGeometryWork> = const {
        std::cell::Cell::new(SelectionGeometryWork {
            block_lookups: 0,
            text_span_blocks: 0,
        })
    };
}

/// The totals of the calling thread.
pub fn selection_geometry_work() -> SelectionGeometryWork {
    SELECTION_GEOMETRY_WORK.with(std::cell::Cell::get)
}

fn record_selection_geometry_work(record: impl FnOnce(&mut SelectionGeometryWork)) {
    SELECTION_GEOMETRY_WORK.with(|work| {
        let mut totals = work.get();
        record(&mut totals);
        work.set(totals);
    });
}

/// What differs between the surfaces that paint a text selection from one geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSelectionStyle {
    /// Smallest width of a selected line box. Without one, a box keeps its measured width.
    pub min_width: Option<f32>,
    /// Whether an empty editable block inside a multi-block selection gets a 1 px marker.
    pub marks_empty_blocks: bool,
}

impl TextSelectionStyle {
    /// Page selections keep the measured widths and mark the empty blocks they cross.
    pub const PAGE: Self = Self {
        min_width: None,
        marks_empty_blocks: true,
    };
    /// Edgeless inline editing keeps every line box at least 2 px wide and skips empty blocks.
    pub const EDGELESS: Self = Self {
        min_width: Some(2.0),
        marks_empty_blocks: false,
    };
}

/// World-space line boxes of the UTF-16 source range `start..end` of `block`, each at least
/// `min_width` wide. Without an `end` the range runs to the end of the block's plain text.
pub fn block_text_spans(
    block: &FlowBlock,
    start: u64,
    end: Option<u64>,
    min_width: Option<f32>,
) -> Vec<FlowRect> {
    let Some(text) = &block.body.text else {
        return Vec::new();
    };
    let end = end.map_or(text.plain_utf16_len, |end| end as usize);
    let line_height = text.layout.line_height();
    text.layout
        .selection_spans(start as usize, end)
        .into_iter()
        .map(|(line, x0, x1)| {
            FlowRect::new(
                block.x + text.x + x0,
                block.y + text.y + line as f32 * line_height,
                min_width.map_or(x1 - x0, |min_width| (x1 - x0).max(min_width)),
                line_height,
            )
        })
        .collect()
}

/// World-space line boxes of the text selection `sel`, in paint order: the selected glyph
/// runs of every block from the first to the last selected one.
pub fn text_selection_rects(
    sel: &DocumentSelection,
    layout: &FlowLayout,
    style: TextSelectionStyle,
) -> Vec<FlowRect> {
    let mut out = Vec::new();
    if sel.empty() {
        return out;
    }
    let Some((start, end, a, b, _)) = sel.ordered(layout) else {
        return out;
    };
    record_selection_geometry_work(|work| work.text_span_blocks += (b - a + 1) as u64);
    for block in &layout.blocks[a..=b] {
        let from = if start.block_id == block.block_id {
            start.offset()
        } else {
            0
        };
        let to = (end.block_id == block.block_id).then(|| end.offset());
        let runs = block_text_spans(block, from, to, style.min_width);
        if runs.is_empty()
            && style.marks_empty_blocks
            && a != b
            && block.editable()
            && block.body.plain.is_empty()
        {
            out.push(FlowRect::new(block.x, block.y, 1.0, block.body.height));
        }
        out.extend(runs);
    }
    out
}

/// One visual box for whole-block `block_selection`, distinguishing `affine:surface-ref`
/// cards that paint only a focused border around the card body above any caption.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockSelectionVisualItem {
    pub rect: FlowRect,
    pub is_surface_ref: bool,
}

/// World-space selection highlight boxes for `block_selection`.
///
/// Each selected block expands to cover its currently visible nested subtree (omitting
/// collapsed/hidden descendants not present in `layout`), matching Web
/// `<affine-block-selection>`. Selected descendants already covered by a selected ancestor
/// are skipped so nested highlights do not double-blend.
pub fn block_selection_visual_rects(
    snapshot: Option<&blocksuite_playground_doc::read::PageSnapshot>,
    layout: &FlowLayout,
    selected_ids: &[String],
) -> Vec<FlowRect> {
    block_selection_visual_items(snapshot, layout, selected_ids)
        .into_iter()
        .map(|item| item.rect)
        .collect()
}

/// World-space selection highlight items for `block_selection`.
///
/// `FlowKind::SurfaceRef` uses `BlockBody::content_height()` so its focused border wraps
/// only the card body and excludes any sibling caption below it.
pub fn block_selection_visual_items(
    snapshot: Option<&blocksuite_playground_doc::read::PageSnapshot>,
    layout: &FlowLayout,
    selected_ids: &[String],
) -> Vec<BlockSelectionVisualItem> {
    use std::collections::{HashMap, HashSet};

    if selected_ids.is_empty() {
        return Vec::new();
    }

    record_selection_geometry_work(|work| work.block_lookups += layout.blocks.len() as u64);
    let mut layout_bounds: HashMap<&str, (f32, f32, f32, f32)> =
        HashMap::with_capacity(layout.blocks.len());
    let mut surface_ref_card_bounds: HashMap<&str, (f32, f32, f32, f32)> = HashMap::new();
    for block in &layout.blocks {
        let r = block.rect();
        if let std::collections::hash_map::Entry::Vacant(entry) =
            layout_bounds.entry(block.block_id.as_str())
        {
            entry.insert((r.x, r.y, r.right(), r.bottom()));
            if block.body.kind == crate::block_flow::FlowKind::SurfaceRef {
                let card_h = block.body.content_height();
                surface_ref_card_bounds
                    .insert(block.block_id.as_str(), (r.x, r.y, r.right(), r.y + card_h));
            }
        }
    }

    let selected_set: HashSet<&str> = selected_ids.iter().map(String::as_str).collect();
    let mut covered_descendants: HashSet<&str> = HashSet::new();
    let mut merged_bounds: HashMap<&str, (f32, f32, f32, f32)> =
        HashMap::with_capacity(selected_set.len());

    fn merge_bounds(
        a: Option<(f32, f32, f32, f32)>,
        b: Option<(f32, f32, f32, f32)>,
    ) -> Option<(f32, f32, f32, f32)> {
        match (a, b) {
            (Some((l1, t1, r1, b1)), Some((l2, t2, r2, b2))) => {
                Some((l1.min(l2), t1.min(t2), r1.max(r2), b1.max(b2)))
            }
            (a, b) => a.or(b),
        }
    }

    fn walk_root<'a>(
        node: &'a BlockNode,
        ancestor_selected: bool,
        selected: &HashSet<&str>,
        layout_bounds: &HashMap<&str, (f32, f32, f32, f32)>,
        covered: &mut HashSet<&'a str>,
        merged: &mut HashMap<&'a str, (f32, f32, f32, f32)>,
    ) -> Option<(f32, f32, f32, f32)> {
        let id = node.id.as_str();
        if ancestor_selected {
            covered.insert(id);
        }
        let is_selected = selected.contains(id);
        let next_ancestor = ancestor_selected || is_selected;
        let own = layout_bounds.get(id).copied();
        let mut subtree = own;
        for child in &node.children {
            let child_bounds = walk_root(
                child,
                next_ancestor,
                selected,
                layout_bounds,
                covered,
                merged,
            );
            subtree = merge_bounds(subtree, child_bounds);
        }
        if is_selected
            && !ancestor_selected
            && own.is_some()
            && let Some(bounds) = subtree
        {
            merged.entry(id).or_insert(bounds);
        }
        subtree
    }

    fn walk_detached<'a>(
        node: &'a BlockNode,
        selected: &HashSet<&str>,
        layout_bounds: &HashMap<&str, (f32, f32, f32, f32)>,
        merged: &mut HashMap<&'a str, (f32, f32, f32, f32)>,
    ) -> Option<(f32, f32, f32, f32)> {
        let id = node.id.as_str();
        let own = layout_bounds.get(id).copied();
        let mut subtree = own;
        for child in &node.children {
            let child_bounds = walk_detached(child, selected, layout_bounds, merged);
            subtree = merge_bounds(subtree, child_bounds);
        }
        if selected.contains(id)
            && own.is_some()
            && let Some(bounds) = subtree
        {
            merged.entry(id).or_insert(bounds);
        }
        subtree
    }

    if let Some(snap) = snapshot {
        if let Some(root) = snap.root.as_ref() {
            walk_root(
                root,
                false,
                &selected_set,
                &layout_bounds,
                &mut covered_descendants,
                &mut merged_bounds,
            );
        }
        for detached in &snap.detached {
            walk_detached(detached, &selected_set, &layout_bounds, &mut merged_bounds);
        }
    }

    let mut out = Vec::with_capacity(selected_ids.len());
    for block_id in selected_ids {
        let id = block_id.as_str();
        if covered_descendants.contains(id) {
            continue;
        }
        let own = layout_bounds.get(id).copied();
        let Some((left, top, right, bottom)) = merged_bounds.get(id).copied().or(own) else {
            continue;
        };
        if let Some(&(cl, ct, cr, cb)) = surface_ref_card_bounds.get(id)
            && own == Some((left, top, right, bottom))
        {
            out.push(BlockSelectionVisualItem {
                rect: FlowRect::new(cl, ct, cr - cl, cb - ct),
                is_surface_ref: true,
            });
        } else {
            out.push(BlockSelectionVisualItem {
                rect: FlowRect::new(left, top, right - left, bottom - top),
                is_surface_ref: false,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};
    use std::rc::Rc;

    use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, RichText};
    use blocksuite_playground_doc::schema::ParagraphType;

    use super::{
        BlockSelectionVisualItem, block_selection_visual_items, block_selection_visual_rects,
        bounding_rect,
    };
    use crate::block_flow::{
        BlockBody, CAPTION_GAP, CaptionSlot, FlowBlock, FlowKind, FlowLayout, FlowRect, FlowStats,
    };

    fn ref_block_selection_visual_rects(
        snapshot: Option<&PageSnapshot>,
        layout: &FlowLayout,
        selected_ids: &[String],
    ) -> Vec<FlowRect> {
        if selected_ids.is_empty() {
            return Vec::new();
        }
        let selected_set: HashSet<&str> = selected_ids.iter().map(String::as_str).collect();
        let mut covered_descendants: HashSet<&str> = HashSet::new();
        if let Some(root) = snapshot.and_then(|s| s.root.as_ref()) {
            fn mark_descendants<'a>(
                node: &'a BlockNode,
                ancestor_selected: bool,
                selected: &HashSet<&str>,
                covered: &mut HashSet<&'a str>,
            ) {
                if ancestor_selected {
                    covered.insert(node.id.as_str());
                }
                let next_ancestor = ancestor_selected || selected.contains(node.id.as_str());
                for child in &node.children {
                    mark_descendants(child, next_ancestor, selected, covered);
                }
            }
            mark_descendants(root, false, &selected_set, &mut covered_descendants);
        }
        fn collect_visible_subtree(
            node: &BlockNode,
            layout: &FlowLayout,
            rects: &mut Vec<FlowRect>,
        ) {
            if let Some(block) = layout.block(&node.id) {
                rects.push(block.rect());
            }
            for child in &node.children {
                collect_visible_subtree(child, layout, rects);
            }
        }
        let mut out = Vec::with_capacity(selected_ids.len());
        for block_id in selected_ids {
            if covered_descendants.contains(block_id.as_str()) {
                continue;
            }
            let Some(block) = layout.block(block_id) else {
                continue;
            };
            let mut rects = vec![block.rect()];
            if let Some(node) = snapshot.and_then(|s| s.block(block_id)) {
                for child in &node.children {
                    collect_visible_subtree(child, layout, &mut rects);
                }
            }
            if let Some(union) = bounding_rect(&rects) {
                out.push(union);
            }
        }
        out
    }

    fn make_node(id: &str, children: Vec<BlockNode>) -> BlockNode {
        BlockNode {
            id: id.to_string(),
            flavour: "affine:paragraph".to_string(),
            version: None,
            content: BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: RichText::default(),
                collapsed: false,
                text_align: None,
            },
            props: BTreeMap::new(),
            children,
        }
    }

    fn make_block(id: &str, x: f32, y: f32, w: f32, h: f32) -> FlowBlock {
        FlowBlock {
            block_id: id.to_string(),
            is_title_block: false,
            x,
            y,
            has_gutter_chevron: false,
            args: Default::default(),
            body: Rc::new(BlockBody::test_paragraph(w, h)),
        }
    }

    fn make_layout(blocks: Vec<FlowBlock>) -> FlowLayout {
        FlowLayout {
            blocks,
            width: 800.0,
            height: 2000.0,
            direction: ui::Direction::Ltr,
            stats: FlowStats::default(),
            lookup: Default::default(),
        }
    }

    #[test]
    fn block_selection_visual_rects_matches_reference_across_edge_cases_and_seeded_trees() {
        let tree = make_node(
            "root",
            vec![
                make_node(
                    "p1",
                    vec![
                        make_node("c1", vec![make_node("g1", vec![])]),
                        make_node("c2_hidden", vec![make_node("g2_hidden", vec![])]),
                    ],
                ),
                make_node("p2_offscreen", vec![make_node("c3_onscreen", vec![])]),
                make_node("p3_overlap", vec![make_node("c4_neg", vec![])]),
            ],
        );
        let detached = vec![make_node("d1", vec![make_node("d2", vec![])])];
        let full_snap = PageSnapshot {
            doc_id: "test-doc".into(),
            surface_ref_registration: Default::default(),
            root: Some(tree.clone()),
            detached: detached.clone(),
            lookup: Default::default(),
        };
        let no_root_snap = PageSnapshot {
            doc_id: "test-doc".into(),
            surface_ref_registration: Default::default(),
            root: None,
            detached,
            lookup: Default::default(),
        };
        let layout = make_layout(vec![
            make_block("p1", 10.0, 20.0, 200.0, 30.0),
            make_block("c1", 34.0, 55.0, 180.0, 25.0),
            make_block("g1", 58.0, 85.0, 260.0, 20.0),
            make_block("p2_offscreen", 10.0, -500.0, 200.0, 30.0),
            make_block("c3_onscreen", 34.0, 120.0, 190.0, 40.0),
            make_block("p3_overlap", 15.0, 200.0, 100.0, 50.0),
            make_block("c4_neg", -12.5, 190.0, 140.0, 80.0),
            make_block("d1", 100.0, 400.0, 120.0, 30.0),
            make_block("d2", 124.0, 440.0, 150.0, 35.0),
            make_block("orphan_only_in_layout", 5.0, 600.0, 90.0, 22.0),
            // Duplicate layout entry: first entry must win.
            make_block("p1", 999.0, 999.0, 1.0, 1.0),
        ]);

        let cases: Vec<(&str, Option<&PageSnapshot>, Vec<String>)> = vec![
            ("empty", Some(&full_snap), vec![]),
            (
                "no_snapshot",
                None,
                vec!["p1".into(), "d1".into(), "missing".into()],
            ),
            (
                "no_root_detached_both_selected",
                Some(&no_root_snap),
                vec!["d1".into(), "d2".into(), "orphan_only_in_layout".into()],
            ),
            (
                "ancestor_suppresses_descendant_and_preserves_order_and_duplicates",
                Some(&full_snap),
                vec![
                    "c1".into(),
                    "p1".into(),
                    "g1".into(),
                    "p1".into(),
                    "c2_hidden".into(),
                    "missing".into(),
                ],
            ),
            (
                "offscreen_parent_with_onscreen_child_and_negative_coords",
                Some(&full_snap),
                vec!["p2_offscreen".into(), "p3_overlap".into()],
            ),
            (
                "detached_no_ancestor_suppression",
                Some(&full_snap),
                vec!["d2".into(), "d1".into()],
            ),
        ];

        for (label, snap, selected) in cases {
            let expected = ref_block_selection_visual_rects(snap, &layout, &selected);
            let actual = block_selection_visual_rects(snap, &layout, &selected);
            assert_eq!(actual, expected, "case `{label}` mismatch");
        }

        // Seeded deterministic PRNG fuzzing across nested trees and random selections.
        let mut seed: u64 = 0x5EED_2A01_CAFE_BABEu64;
        let mut next_u64 = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            seed
        };
        for trial in 0..32 {
            let count = 24usize;
            let mut nodes: Vec<BlockNode> = (0..count)
                .map(|i| make_node(&format!("n{i}"), Vec::new()))
                .collect();
            let mut blocks = Vec::new();
            for i in 0..count {
                if (next_u64() % 5) != 0 {
                    let x = ((next_u64() % 400) as f32) - 50.0;
                    let y = ((next_u64() % 1000) as f32) - 100.0;
                    let w = ((next_u64() % 300) as f32) + 10.0;
                    let h = ((next_u64() % 120) as f32) + 8.0;
                    blocks.push(make_block(&format!("n{i}"), x, y, w, h));
                }
            }
            for i in (1..count).rev() {
                let node = nodes.remove(i);
                let parent = (next_u64() as usize) % i;
                nodes[parent].children.push(node);
            }
            let root = nodes.pop().unwrap();
            let snap = PageSnapshot {
                doc_id: "trial".into(),
                surface_ref_registration: Default::default(),
                root: Some(root),
                detached: vec![make_node("n24", vec![make_node("n25", vec![])])],
                lookup: Default::default(),
            };
            blocks.push(make_block("n24", 10.0, 20.0, 50.0, 20.0));
            blocks.push(make_block("n25", 30.0, 50.0, 60.0, 20.0));
            let trial_layout = make_layout(blocks);
            let mut selected = Vec::new();
            for _ in 0..18 {
                let idx = (next_u64() % 28) as usize;
                selected.push(format!("n{idx}"));
            }
            let expected = ref_block_selection_visual_rects(Some(&snap), &trial_layout, &selected);
            let actual = block_selection_visual_rects(Some(&snap), &trial_layout, &selected);
            assert_eq!(actual, expected, "seeded trial {trial} mismatch");
        }
    }

    #[test]
    fn hover_block_matches_exact_slack_closed_boundaries_and_nested_containers() {
        use std::collections::BTreeSet;
        use ui::{Direction, point, px};

        use crate::{
            block_flow::{FormFactor, PageGeometry},
            overlays::{HOVER_SLACK, OverlayScene},
        };

        let mut blocks: Vec<FlowBlock> = (0..2000)
            .map(|i| make_block(&format!("b{i}"), 10.0, i as f32 * 50.0, 400.0, 20.0))
            .collect();
        // Make b1000 a tall nested container wrapping b1001..b1003, with b1001 indented.
        blocks[1000] = make_block("b1000", 10.0, 50_000.0, 400.0, 200.0);
        blocks[1001] = make_block("b1001", 34.0, 50_025.0, 376.0, 20.0);
        blocks[1002] = make_block("b1002", 34.0, 50_075.0, 376.0, 20.0);

        let layout = Rc::new(make_layout(blocks));
        let snap = PageSnapshot {
            doc_id: "hover-doc".into(),
            surface_ref_registration: Default::default(),
            root: None,
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let local_collapsed = BTreeSet::new();
        fn make_scene<'a>(
            scroll_y: f32,
            snap: &'a PageSnapshot,
            layout: &'a Rc<FlowLayout>,
            local_collapsed: &'a BTreeSet<String>,
        ) -> OverlayScene<'a> {
            OverlayScene {
                snapshot: snap,
                surface_ref_owner: None,
                layout,
                geometry: PageGeometry {
                    viewport_width: 1280.0,
                    side_padding: 96.0,
                    column_x: 100.0,
                    column_width: 752.0,
                },
                window: (1280.0, 800.0),
                pane_origin: point(px(0.0), px(0.0)),
                bottom_inset: 0.0,
                bottom_toolbar_inset: 0.0,
                scroll_y,
                direction: Direction::Ltr,
                locale: ui_i18n::Locale::En,
                form_factor: FormFactor::Desktop,
                default_code_line_numbers: None,
                is_touch: false,
                focused_code_block: None,
                selected_code_block: None,
                selected_image_block: None,
                can_download_blobs: false,
                can_reload_attachment: false,
                selected_attachment_block: None,
                selected_bookmark_block: None,
                selected_embed_block: None,
                selected_callout_block: None,
                selected_latex_block: None,
                selection: None,
                selection_inside_callout: false,
                screen_transform: None,
                suppress_floating_format_buttons: false,
                page_readonly: false,
                local_collapsed,
                topbar_height: 52.0,
                audio_ui: None,
            }
        }

        // Block b500 sits at world_y 25000..25020, surrounded by 30 px gaps (> 2 * HOVER_SLACK).
        let scene = make_scene(24_900.0, &snap, &layout, &local_collapsed);
        for (label, world_x, world_y, expected) in [
            (
                "exact top -HOVER_SLACK boundary",
                200.0,
                25_000.0 - HOVER_SLACK,
                Some("b500"),
            ),
            (
                "just above -HOVER_SLACK misses",
                200.0,
                25_000.0 - HOVER_SLACK - 0.01,
                None,
            ),
            (
                "exact bottom +HOVER_SLACK boundary",
                200.0,
                25_020.0 + HOVER_SLACK,
                Some("b500"),
            ),
            (
                "just below +HOVER_SLACK misses",
                200.0,
                25_020.0 + HOVER_SLACK + 0.01,
                None,
            ),
            (
                "nested tall parent vs indented child on child body",
                150.0,
                50_035.0,
                Some("b1001"),
            ),
            (
                "nested tall parent far left margin keeps parent",
                -50.0,
                50_035.0,
                Some("b1000"),
            ),
            (
                "nested tall parent tail below children",
                150.0,
                50_150.0,
                Some("b1000"),
            ),
        ] {
            let screen_x = 100.0 + world_x;
            let mut s = scene.clone();
            s.scroll_y = (world_y - 200.0).max(0.0);
            let y_adj = 52.0 + world_y - s.scroll_y;
            assert_eq!(
                super::hover_block(&s, screen_x, y_adj).as_deref(),
                expected,
                "{label}"
            );
        }

        // Non-monotonic layout still falls back cleanly and matches full scan.
        let mut non_mono_blocks = (0..200)
            .map(|i| make_block(&format!("m{i}"), 10.0, i as f32 * 50.0, 400.0, 20.0))
            .collect::<Vec<_>>();
        non_mono_blocks.swap(90, 91);
        let non_mono = Rc::new(make_layout(non_mono_blocks));
        let nm_scene = make_scene(4500.0, &snap, &non_mono, &local_collapsed);
        assert_eq!(
            super::hover_block(&nm_scene, 200.0, 52.0 + 90.0 * 50.0 - 4500.0).as_deref(),
            Some("m90")
        );
    }

    #[test]
    fn block_selection_visual_items_exclude_surface_ref_caption_and_keep_paragraph_bounds() {
        let make_surface_ref_block = |id: &str, y: f32, card_h: f32, with_caption: bool| {
            let mut body = BlockBody::test_paragraph(
                400.0,
                if with_caption {
                    card_h + CAPTION_GAP + 20.0
                } else {
                    card_h
                },
            );
            body.kind = FlowKind::SurfaceRef;
            if with_caption {
                body.caption_slot = Some(Box::new(CaptionSlot {
                    rect: FlowRect::new(0.0, card_h + CAPTION_GAP, 400.0, 20.0),
                    text_origin: (0.0, card_h + CAPTION_GAP),
                    layout: Rc::new(crate::block_flow::InlineLayout::test_empty(400.0, 20.0)),
                    is_placeholder: false,
                }));
            }
            FlowBlock {
                block_id: id.to_string(),
                is_title_block: false,
                x: 0.0,
                y,
                has_gutter_chevron: false,
                args: Default::default(),
                body: Rc::new(body),
            }
        };

        let layout = make_layout(vec![
            make_block("p1", 0.0, 0.0, 400.0, 28.0),
            make_surface_ref_block("sr-cap", 40.0, 180.0, true),
            make_surface_ref_block("sr-nocap", 260.0, 160.0, false),
        ]);
        let snap = PageSnapshot {
            doc_id: "test-doc".into(),
            surface_ref_registration: Default::default(),
            root: Some(make_node(
                "root",
                vec![
                    make_node("p1", vec![make_node("sr-cap", vec![])]),
                    make_node("sr-nocap", vec![]),
                ],
            )),
            detached: vec![],
            lookup: Default::default(),
        };

        let cases = [
            (
                "single_with_caption",
                vec!["sr-cap".to_string()],
                vec![BlockSelectionVisualItem {
                    rect: FlowRect::new(0.0, 40.0, 400.0, 180.0),
                    is_surface_ref: true,
                }],
            ),
            (
                "single_without_caption",
                vec!["sr-nocap".to_string()],
                vec![BlockSelectionVisualItem {
                    rect: FlowRect::new(0.0, 260.0, 400.0, 160.0),
                    is_surface_ref: true,
                }],
            ),
            (
                "parent_paragraph_covering_indented_surface_ref_with_caption",
                vec!["p1".to_string()],
                vec![BlockSelectionVisualItem {
                    rect: FlowRect::new(0.0, 0.0, 400.0, 40.0 + 180.0 + CAPTION_GAP + 20.0),
                    is_surface_ref: false,
                }],
            ),
            (
                "multi_paragraph_and_sibling_surface_ref",
                vec!["p1".to_string(), "sr-nocap".to_string()],
                vec![
                    BlockSelectionVisualItem {
                        rect: FlowRect::new(0.0, 0.0, 400.0, 40.0 + 180.0 + CAPTION_GAP + 20.0),
                        is_surface_ref: false,
                    },
                    BlockSelectionVisualItem {
                        rect: FlowRect::new(0.0, 260.0, 400.0, 160.0),
                        is_surface_ref: true,
                    },
                ],
            ),
        ];
        for (label, selected, expected) in cases {
            assert_eq!(
                block_selection_visual_items(Some(&snap), &layout, &selected),
                expected,
                "case `{label}` mismatch"
            );
        }
    }
}
