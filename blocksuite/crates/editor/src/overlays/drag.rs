//! Pure multi-level tree drag-and-drop target resolution (`TreeDropTarget`) and shared
//! parent-child nesting legality predicate used by both drag-and-drop and `Tab` indentation.

use std::collections::{HashMap, HashSet};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, slot_after_collapsed_heading},
    schema::ParagraphType,
};

use crate::block_flow::{CHILD_INDENT, FlowKind, FlowLayout, FlowRect};

use super::{OverlayScene, find_parent};

/// Minimum pointer displacement (logical px) from drag-handle mouse-down before a handle
/// press transitions from a click (block menu) into a drag gesture.
pub const DRAG_START_THRESHOLD_PX: f32 = 4.0;
/// Minimum pointer displacement (logical px) from a page-margin mouse-down before a plain
/// margin click transitions into a marquee block-selection drag.
pub const MARQUEE_START_THRESHOLD_PX: f32 = 6.0;
/// Side of the `+` quick-insert button hit target hanging immediately left of the drag handle.
pub const ADD_BLOCK_BUTTON_SIZE: f32 = 24.0;
/// Gap between the `+` quick-insert button and the drag handle target.
pub const ADD_BLOCK_BUTTON_GAP: f32 = 0.0;
/// Top header height of a `Database` block where the outer Page-level drag handle stays active.
pub const DATABASE_HEADER_HOVER_HEIGHT: f32 = 44.0;
/// Duration of drag-handle hover stretch and press background expansion in ms.
pub const HANDLE_STRETCH_MS: f64 = 250.0;
/// Duration of drop-indicator position/width transitions in ms.
pub const DROP_INDICATOR_MOTION_MS: f64 = 100.0;

/// Distance (logical px) from the top/bottom page viewport edge that activates continuous
/// edge auto-scrolling during block drag or page marquee selection.
pub const EDGE_AUTO_SCROLL_THRESHOLD_PX: f32 = 50.0;

/// Per-frame scroll speed factor matching BlockSuite `autoScroll` (`(50 - d) * 0.25`).
pub const EDGE_AUTO_SCROLL_SPEED: f32 = 0.25;

/// Maximum per-frame vertical scroll step (logical px) when the pointer moves past the viewport edge.
pub const EDGE_AUTO_SCROLL_MAX_DELTA_PX: f32 = 40.0;

/// Compute the vertical scroll delta (px per frame) when `pointer_y` enters or moves past the
/// top or bottom [`EDGE_AUTO_SCROLL_THRESHOLD_PX`] band of `[viewport_top, viewport_bottom]`.
pub fn edge_auto_scroll_delta(pointer_y: f32, viewport_top: f32, viewport_bottom: f32) -> f32 {
    if viewport_bottom <= viewport_top {
        return 0.0;
    }
    let dy_top = pointer_y - viewport_top;
    if dy_top < EDGE_AUTO_SCROLL_THRESHOLD_PX {
        let raw = (EDGE_AUTO_SCROLL_THRESHOLD_PX - dy_top) * EDGE_AUTO_SCROLL_SPEED;
        return -raw.min(EDGE_AUTO_SCROLL_MAX_DELTA_PX);
    }
    let dy_bot = viewport_bottom - pointer_y;
    if dy_bot < EDGE_AUTO_SCROLL_THRESHOLD_PX {
        let raw = (EDGE_AUTO_SCROLL_THRESHOLD_PX - dy_bot) * EDGE_AUTO_SCROLL_SPEED;
        return raw.min(EDGE_AUTO_SCROLL_MAX_DELTA_PX);
    }
    0.0
}

/// Single source of truth for whether a content block may accept a direct `in` drop as a nested
/// child, matching BlockSuite `0.27.5` `drag-event-watcher.ts:218-242` and `:267-278`.
///
/// Only a `List` block accepts direct `in` nesting (an expanded list with visible children lands
/// new first children through the before-first-child slot instead). Paragraphs (including quotes
/// and headings) and callouts hold children via `Tab` indentation ([`can_hold_children`]) and
/// accept drops only before, between, or after their existing visible children.
pub fn can_accept_nested_child(node: &BlockNode) -> bool {
    matches!(
        node.content,
        BlockContent::List { collapsed, .. } if node.children.is_empty() || collapsed
    )
}

fn can_nest_under_parent(target: &BlockNode, dragged: &BlockNode) -> bool {
    if target.is_page_visible_note() {
        return !matches!(
            dragged.content,
            BlockContent::Page { .. } | BlockContent::Note { .. } | BlockContent::Surface { .. }
        );
    }
    // Collapsed heading sections stay at Note level so heading collapse semantics never leak
    // into nested list/paragraph/callout containers.
    if matches!(
        &dragged.content,
        BlockContent::Paragraph {
            kind,
            collapsed: true,
            ..
        } if kind.heading_level().is_some()
    ) {
        return false;
    }
    match &target.content {
        BlockContent::Callout { .. } => matches!(
            dragged.content,
            BlockContent::Paragraph { .. } | BlockContent::List { .. }
        ),
        BlockContent::List { .. } | BlockContent::Paragraph { .. } => !matches!(
            dragged.content,
            BlockContent::Page { .. }
                | BlockContent::Note { .. }
                | BlockContent::Surface { .. }
                | BlockContent::Database(_)
                | BlockContent::Table(_)
                | BlockContent::Divider
        ),
        _ => false,
    }
}

/// Whether `node` may hold child blocks under BlockSuite's flavour schema: any paragraph (a
/// heading or quote too), a list, or a callout. `Tab` indentation (`indentBlock`) checks only this.
pub fn can_hold_children(node: &BlockNode) -> bool {
    matches!(
        node.content,
        BlockContent::Paragraph { .. } | BlockContent::List { .. } | BlockContent::Callout { .. }
    )
}

/// Returns `true` when `target_parent_id` is a valid drop/reparent container for `dragged_ids`
/// (must be a Page-visible `Note` or satisfy [`can_hold_children`], satisfy BlockSuite's
/// parent-child flavour schema, and must not be one of `dragged_ids` or any descendant of them).
/// `Tab` indentation uses it; a drop uses [`is_valid_drop_parent`].
pub fn is_valid_reparent_target(
    root: &BlockNode,
    dragged_ids: &[String],
    target_parent_id: &str,
) -> bool {
    let Some(target) = root.walk().find(|n| n.id == target_parent_id) else {
        return false;
    };
    if !(target.is_page_visible_note() || can_hold_children(target)) {
        return false;
    }
    for dragged in dragged_ids {
        if dragged == target_parent_id {
            return false;
        }
        if let Some(node) = root.walk().find(|n| n.id == *dragged) {
            if !can_nest_under_parent(target, node) {
                return false;
            }
            if node.walk().any(|sub| sub.id == target_parent_id) {
                return false;
            }
        }
    }
    true
}

/// Whether a drop may put `dragged_ids` under `parent_id`: [`is_valid_reparent_target`], and
/// the parent is a Page-visible `Note`, a `List` (which accepts a direct `in` drop when empty or
/// collapsed, and stays valid when all of its children are dragged in place), or another container
/// that keeps a child that is not dragged to land before or after. Both the drop target and its
/// commit check this, so a remote edit that empties a paragraph, heading, or callout under a held
/// drop writes nothing.
pub fn is_valid_drop_parent(root: &BlockNode, dragged_ids: &[String], parent_id: &str) -> bool {
    is_valid_reparent_target(root, dragged_ids, parent_id)
        && root
            .walk()
            .find(|n| n.id == parent_id)
            .is_some_and(|parent| {
                parent.is_page_visible_note()
                    || matches!(parent.content, BlockContent::List { .. })
                    || (parent.children.iter()).any(|c| !dragged_ids.contains(&c.id))
            })
}

/// Return all collapsed ancestor headings in `siblings[..insert_index]` (skipping any block for
/// which `skip_id` returns `true`, such as dragged blocks moving out of the same sibling list)
/// whose sections cover a block inserted at `insert_index` with `inserted_heading_level` (`None`
/// for non-headings).
///
/// Uses a monotonic heading-level stack so nested collapsed sections (for example a collapsed `H1`
/// containing a collapsed `H2`) are all returned and can be expanded in one atomic undo step.
pub fn covering_collapsed_headings_for_slot(
    siblings: &[BlockNode],
    insert_index: usize,
    inserted_heading_level: Option<u8>,
    mut skip_id: impl FnMut(&str) -> bool,
) -> Vec<String> {
    let mut stack: Vec<(u8, &str, bool)> = Vec::new();
    for node in siblings.iter().take(insert_index) {
        if skip_id(node.id.as_str()) {
            continue;
        }
        if let Some(level) = node.heading_level() {
            while stack
                .last()
                .is_some_and(|(top_lvl, _, _)| *top_lvl >= level)
            {
                stack.pop();
            }
            let collapsed = matches!(
                node.content,
                BlockContent::Paragraph {
                    collapsed: true,
                    ..
                }
            );
            stack.push((level, node.id.as_str(), collapsed));
        }
    }
    stack
        .into_iter()
        .filter(|(lvl, _, collapsed)| {
            *collapsed && inserted_heading_level.is_none_or(|ins| *lvl < ins)
        })
        .map(|(_, id, _)| id.to_string())
        .collect()
}

/// Active block drag-and-drop state.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct BlockDrag {
    pub(super) block_id: String,
    pub(super) dragged_ids: Vec<String>,
    pub(super) start_screen: Option<(f32, f32)>,
    pub(super) pointer_screen: Option<(f32, f32)>,
    pub(super) moved: bool,
    pub(super) slot: Option<TreeDropTarget>,
    pub(super) press_rect_anim: super::EaseOut,
}

/// Active Page-margin marquee selection (`PageDraggingArea`) state.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PageMarquee {
    pub(super) start_world: (f32, f32),
    pub(super) current_world: (f32, f32),
    pub(super) start_screen: (f32, f32),
    pub(super) pointer_screen: (f32, f32),
    pub(super) active: bool,
}

impl PageMarquee {
    pub(super) fn world_rect(&self) -> FlowRect {
        let left = self.start_world.0.min(self.current_world.0);
        let top = self.start_world.1.min(self.current_world.1);
        let right = self.start_world.0.max(self.current_world.0);
        let bottom = self.start_world.1.max(self.current_world.1);
        FlowRect::new(left, top, right - left, bottom - top)
    }
}

/// Smooth 100 ms transition for the drop indicator line geometry `(x, y, width)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DropIndicatorMotion {
    pub(super) from: (f32, f32, f32),
    pub(super) to: (f32, f32, f32),
    pub(super) progress: super::EaseOut,
}

impl DropIndicatorMotion {
    pub(super) fn value_at(&self, now_ms: f64) -> (f32, f32, f32) {
        let t = self.progress.value_at(now_ms) as f32;
        (
            self.from.0 + (self.to.0 - self.from.0) * t,
            self.from.1 + (self.to.1 - self.from.1) * t,
            self.from.2 + (self.to.2 - self.from.2) * t,
        )
    }
}

/// Resolved multi-level drop destination computed from pointer `(world_x, world_y)`.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeDropTarget {
    pub parent_id: String,
    /// Raw child index in `parent_id.children` to insert before (with dragged blocks still in place).
    pub insert_index: usize,
    /// Logical nesting depth (`0` = direct child of Note, `1` = first nested level, ...).
    pub depth: usize,
    /// World y of the drop indicator line's center.
    pub indicator_world_y: f32,
    /// World x of the drop indicator line's left end (aligned with target depth indent).
    pub indicator_world_x: f32,
    /// World width of the target level column spanned by the indicator line.
    pub indicator_world_width: f32,
}

impl TreeDropTarget {
    /// Returns `true` when dropping `dragged_ids` at this target would leave the tree unchanged.
    pub fn is_noop_for(&self, root: &BlockNode, dragged_ids: &[String]) -> bool {
        if dragged_ids.is_empty() {
            return true;
        }
        let Some(parent) = root.walk().find(|n| n.id == self.parent_id) else {
            return true;
        };
        if dragged_ids.len() == 1 {
            let Some((cur_parent, old_index)) = find_parent(root, &dragged_ids[0]) else {
                return true;
            };
            return cur_parent.id == self.parent_id
                && (self.insert_index == old_index || self.insert_index == old_index + 1);
        }
        // Multi-block: check if every dragged block is already in `parent_id` in the exact
        // contiguous range touching `insert_index`.
        let mut indices = Vec::with_capacity(dragged_ids.len());
        for cid in dragged_ids {
            let Some(pos) = parent.children.iter().position(|c| c.id == *cid) else {
                return false;
            };
            indices.push(pos);
        }
        let first = indices[0];
        let contiguous = indices.iter().enumerate().all(|(i, &pos)| pos == first + i);
        contiguous && self.insert_index >= first && self.insert_index <= first + indices.len()
    }
}

#[derive(Clone, Debug)]
struct VisualRow<'a> {
    node: &'a BlockNode,
    parent_id: String,
    child_index: usize,
    depth: usize,
    rect: FlowRect,
}

fn is_node_collapsed(
    node: &BlockNode,
    local_collapsed: &std::collections::BTreeSet<String>,
) -> bool {
    match &node.content {
        BlockContent::List { collapsed, .. } => *collapsed,
        BlockContent::Paragraph {
            kind: ParagraphType::Text | ParagraphType::Quote,
            ..
        } => !node.children.is_empty() && local_collapsed.contains(&node.id),
        BlockContent::Paragraph { collapsed, .. } => *collapsed,
        _ => false,
    }
}

/// Unique pure multi-level drop resolver shared by mouse single-block drag, multi-block
/// selection drag, touch long-press drag, and collapsed heading section migration.
///
/// Uses Scheme A (`+24px` horizontal stepped indentation): vertical pointer position picks the
/// nearest visual gap, and horizontal pointer offset in steps of [`CHILD_INDENT`] selects the
/// nesting depth within the gap's valid `[min_depth, max_depth]` range.
pub fn resolve_tree_drop_target(
    scene: &OverlayScene<'_>,
    dragged_ids: &[String],
    world_x: f32,
    world_y: f32,
) -> Option<TreeDropTarget> {
    let root = scene.snapshot.root.as_ref()?;
    if dragged_ids.is_empty() {
        return None;
    }

    // Index every laid-out non-title block's rect.
    let mut laid_out: HashMap<&str, FlowRect> = HashMap::new();
    for block in &scene.layout.blocks {
        if block.body.kind != FlowKind::Title {
            laid_out.insert(block.block_id.as_str(), block.rect());
        }
    }

    // Collect visual rows in pre-order along with their tree parent, child index, and depth.
    let mut rows: Vec<VisualRow<'_>> = Vec::new();
    fn collect_rows<'a>(
        parent: &'a BlockNode,
        depth: usize,
        laid_out: &HashMap<&str, FlowRect>,
        rows: &mut Vec<VisualRow<'a>>,
    ) {
        for (idx, child) in parent.children.iter().enumerate() {
            if let Some(&rect) = laid_out.get(child.id.as_str()) {
                rows.push(VisualRow {
                    node: child,
                    parent_id: parent.id.clone(),
                    child_index: idx,
                    depth,
                    rect,
                });
                collect_rows(child, depth + 1, laid_out, rows);
            }
        }
    }
    for note in &root.children {
        if note.is_page_visible_note() {
            collect_rows(note, 0, &laid_out, &mut rows);
        }
    }
    let last_bottom = rows.last()?.rect.bottom();

    // Build all visual insertion gaps: before each row `i`, plus after the last row.
    let mut gaps: Vec<(Option<usize>, Option<usize>, f32)> = Vec::with_capacity(rows.len() + 1);
    for i in 0..rows.len() {
        let top = rows[i].rect.y;
        let above_bottom = if i > 0 {
            rows[i - 1].rect.bottom()
        } else {
            top
        };
        let gap_y = ((above_bottom + top) * 0.5).round();
        gaps.push((i.checked_sub(1), Some(i), gap_y));
    }
    gaps.push((
        Some(rows.len() - 1),
        None,
        ((last_bottom + last_bottom + 10.0) * 0.5).round(),
    ));

    let &(above_idx, below_idx, indicator_world_y) = gaps
        .iter()
        .min_by(|a, b| (a.2 - world_y).abs().total_cmp(&(b.2 - world_y).abs()))?;

    let min_depth = below_idx.map_or(0, |bi| rows[bi].depth);

    // Map horizontal pointer offset to desired nesting depth in +24px steps.
    let logical_indent = match scene.direction {
        ui::Direction::Ltr => world_x,
        ui::Direction::Rtl => scene.layout.width - world_x,
    };
    let desired_depth = (logical_indent / CHILD_INDENT).floor().max(0.0) as usize;

    // Build candidate (depth, parent_id, insert_index, indicator_world_y) chain for this gap from
    // shallowest to deepest.
    let mut candidates: Vec<(usize, String, usize, f32)> = Vec::new();

    match above_idx {
        None => {
            // Top of document: insert before the first row.
            let first = &rows[below_idx?];
            if is_valid_drop_parent(root, dragged_ids, &first.parent_id) {
                candidates.push((
                    first.depth,
                    first.parent_id.clone(),
                    first.child_index,
                    indicator_world_y,
                ));
            }
        }
        Some(ai) => {
            let above = &rows[ai];
            let before_first_child =
                below_idx.is_some_and(|bi| rows[bi].parent_id == above.node.id);

            // 1. Walk up from `above` down to `min_depth` for sibling / ancestor-sibling insertions.
            let mut cur_id = above.node.id.as_str();
            let mut cur_depth = above.depth;
            while let Some((parent, slot)) = find_parent(root, cur_id) {
                if cur_depth >= min_depth && is_valid_drop_parent(root, dragged_ids, &parent.id) {
                    let insert_index = slot_after_collapsed_heading(parent, slot);
                    candidates.push((
                        cur_depth,
                        parent.id.clone(),
                        insert_index,
                        indicator_world_y,
                    ));
                }
                if cur_depth <= min_depth || cur_depth == 0 {
                    break;
                }
                cur_id = parent.id.as_str();
                cur_depth -= 1;
            }

            // 2. Lower half of a parent with visible children (`before_first_child` with pointer
            // still at or above the gap and horizontally at or left of `above`'s depth): matching
            // BlockSuite `0.27.5` `drag-event-watcher.ts:267-278`, offer dropping after `above` and
            // its entire visible subtree at `above.depth`, with the indicator aligned below the
            // subtree. At child indent (`desired_depth >= above.depth + 1`, native 24 px stepped
            // indent model) or on the first child's upper half, step 3 lands before the first
            // child.
            if before_first_child
                && world_y <= indicator_world_y
                && desired_depth <= above.depth
                && let Some((parent, slot)) = find_parent(root, above.node.id.as_str())
                && is_valid_drop_parent(root, dragged_ids, &parent.id)
            {
                let mut subtree_end = ai;
                while subtree_end + 1 < rows.len() && rows[subtree_end + 1].depth > above.depth {
                    subtree_end += 1;
                }
                let subtree_end_y = gaps[subtree_end + 1].2;
                let insert_index = slot_after_collapsed_heading(parent, slot);
                candidates.push((above.depth, parent.id.clone(), insert_index, subtree_end_y));
            }

            // 3. Deeper level: nest directly inside `above.node` only when BlockSuite allows a
            // direct `in` drop (childless or collapsed list), or land before its first shown child.
            if (can_accept_nested_child(above.node) || before_first_child)
                && is_valid_drop_parent(root, dragged_ids, &above.node.id)
            {
                let child_depth = above.depth + 1;
                if child_depth >= min_depth {
                    let collapsed = is_node_collapsed(above.node, scene.local_collapsed);
                    let insert_index = if collapsed || above.node.children.is_empty() {
                        above.node.children.len()
                    } else {
                        0
                    };
                    candidates.push((
                        child_depth,
                        above.node.id.clone(),
                        insert_index,
                        indicator_world_y,
                    ));
                }
            }
        }
    }

    // Sort shallowest -> deepest and deduplicate by depth.
    blocksuite_playground_doc::wasm_sort::sort_by_key(&mut candidates, |c| c.0);
    candidates.dedup_by_key(|c| c.0);

    let min_avail = candidates.first()?.0;
    let max_avail = candidates.last()?.0;
    let clamped_depth = desired_depth.clamp(min_avail, max_avail);

    // Pick candidate matching `clamped_depth`, or nearest available depth.
    let (depth, parent_id, insert_index, indicator_world_y) = candidates
        .into_iter()
        .min_by_key(|(d, _, _, _)| d.abs_diff(clamped_depth))?;

    let indent_px = depth as f32 * CHILD_INDENT;
    let indicator_world_width = (scene.layout.width - indent_px).max(0.0);
    let indicator_world_x = match scene.direction {
        ui::Direction::Ltr => indent_px,
        ui::Direction::Rtl => 0.0,
    };

    // Guard against dropping an ancestor into its own dragged subtree (already checked above,
    // double-check dragged_set doesn't contain parent_id).
    let dragged_set: HashSet<&str> = dragged_ids.iter().map(String::as_str).collect();
    if dragged_set.contains(parent_id.as_str()) {
        return None;
    }

    Some(TreeDropTarget {
        parent_id,
        insert_index,
        depth,
        indicator_world_y,
        indicator_world_x,
        indicator_world_width,
    })
}

fn rects_intersect_2d(a: FlowRect, b: FlowRect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

fn union_rect(a: FlowRect, b: FlowRect) -> FlowRect {
    let left = a.x.min(b.x);
    let top = a.y.min(b.y);
    let right = a.right().max(b.right());
    let bottom = a.bottom().max(b.bottom());
    FlowRect::new(left, top, right - left, bottom - top)
}

fn subtree_world_rect(node: &BlockNode, laid_out: &HashMap<&str, FlowRect>) -> Option<FlowRect> {
    let mut acc = laid_out.get(node.id.as_str()).copied()?;
    for child in &node.children {
        if let Some(child_rect) = subtree_world_rect(child, laid_out) {
            acc = union_rect(acc, child_rect);
        }
    }
    Some(acc)
}

fn select_marquee_in_children(
    children: &[BlockNode],
    laid_out: &HashMap<&str, FlowRect>,
    rect: FlowRect,
) -> Vec<String> {
    let mut hits: Vec<(&BlockNode, FlowRect, FlowRect)> = Vec::new();
    for child in children {
        let Some(&own_rect) = laid_out.get(child.id.as_str()) else {
            continue;
        };
        let Some(sub_rect) = subtree_world_rect(child, laid_out) else {
            continue;
        };
        if rects_intersect_2d(rect, sub_rect) {
            hits.push((child, own_rect, sub_rect));
        }
    }
    if hits.len() == 1 {
        let (only, own_rect, sub_rect) = hits[0];
        if !only.children.is_empty()
            && rect.y >= sub_rect.y
            && rect.bottom() <= sub_rect.bottom()
            && rect.y >= own_rect.bottom() - 2.0
        {
            let nested = select_marquee_in_children(&only.children, laid_out, rect);
            if !nested.is_empty() {
                return nested;
            }
        }
    }
    hits.into_iter()
        .map(|(node, _, _)| node.id.clone())
        .collect()
}

/// Resolve the top-level blocks intersected by a world-space marquee rectangle
/// (`PageDraggingArea`), drilling into a single enclosing container when the marquee spans
/// only its nested children and deduplicating ancestor/descendant overlaps.
pub fn resolve_marquee_selection(
    root: &BlockNode,
    layout: &FlowLayout,
    rect: FlowRect,
) -> Vec<String> {
    let mut laid_out: HashMap<&str, FlowRect> = HashMap::new();
    for block in &layout.blocks {
        if block.body.kind != FlowKind::Title {
            laid_out.insert(block.block_id.as_str(), block.rect());
        }
    }
    let mut out = Vec::new();
    for note in &root.children {
        if note.is_page_visible_note() {
            out.extend(select_marquee_in_children(&note.children, &laid_out, rect));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::{
        read::RichText,
        schema::{ListType, ParagraphType},
    };
    use std::collections::BTreeMap;

    fn node(id: &str, content: BlockContent, children: Vec<BlockNode>) -> BlockNode {
        BlockNode {
            id: id.into(),
            flavour: match &content {
                BlockContent::Note { .. } => "affine:note",
                BlockContent::Paragraph { .. } => "affine:paragraph",
                BlockContent::List { .. } => "affine:list",
                BlockContent::Callout { .. } => "affine:callout",
                BlockContent::Code { .. } => "affine:code",
                BlockContent::Divider => "affine:divider",
                _ => "affine:page",
            }
            .into(),
            version: Some(1),
            content,
            props: BTreeMap::new(),
            children,
        }
    }

    fn para(id: &str, children: Vec<BlockNode>) -> BlockNode {
        node(
            id,
            BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: RichText::default(),
                collapsed: false,
                text_align: None,
            },
            children,
        )
    }

    fn list(id: &str, children: Vec<BlockNode>) -> BlockNode {
        node(
            id,
            BlockContent::List {
                kind: ListType::Bulleted,
                text: RichText::default(),
                checked: false,
                collapsed: false,
                order: None,
                numbered_index: Some(1),
                text_align: None,
            },
            children,
        )
    }

    #[test]
    fn shared_nesting_predicate_and_cycle_detection() {
        let child = para("child", vec![]);
        let expanded_list = list("parent", vec![child]);
        let empty_list = list("empty-list", vec![]);
        let collapsed_list = node(
            "collapsed-list",
            BlockContent::List {
                kind: ListType::Bulleted,
                text: RichText::default(),
                checked: false,
                collapsed: true,
                order: None,
                numbered_index: None,
                text_align: None,
            },
            vec![para("hidden-child", vec![])],
        );
        let quote = node(
            "quote",
            BlockContent::Paragraph {
                kind: ParagraphType::Quote,
                text: RichText::default(),
                collapsed: false,
                text_align: None,
            },
            vec![],
        );
        let heading = node(
            "heading",
            BlockContent::Paragraph {
                kind: ParagraphType::H2,
                text: RichText::default(),
                collapsed: false,
                text_align: None,
            },
            vec![],
        );
        let empty_callout = node(
            "empty-callout",
            BlockContent::Callout {
                icon: "\u{1F4A1}".into(),
                text: RichText::default(),
                background_color: None,
            },
            vec![],
        );
        let populated_callout = node(
            "populated-callout",
            BlockContent::Callout {
                icon: "\u{1F4A1}".into(),
                text: RichText::default(),
                background_color: None,
            },
            vec![para("callout-child", vec![])],
        );
        let code = node(
            "code",
            BlockContent::Code {
                language: String::new(),
                caption: String::new(),
                text: String::new(),
                wrap: false,
            },
            vec![],
        );
        let note = node(
            "note",
            BlockContent::Note {
                display_mode: blocksuite_playground_doc::read::NoteDisplayMode::Both,
                hidden: false,
                xywh: "[0,0,800,95]".into(),
                background: serde_json::Value::Null,
            },
            vec![
                expanded_list,
                empty_list,
                collapsed_list,
                quote,
                heading,
                empty_callout,
                populated_callout,
                code,
            ],
        );
        let root = node(
            "page",
            BlockContent::Page {
                title: RichText::default(),
            },
            vec![note],
        );

        // Table-driven check matching BlockSuite 0.27.5 `drag-event-watcher.ts:218-242` / `:267-278`:
        // (id, can_accept_nested_child, can_hold_children, is_valid_drop_parent_for_child)
        for (id, expect_in, expect_hold, expect_drop_parent) in [
            ("empty-list", true, true, true),
            ("collapsed-list", true, true, true),
            ("parent", false, true, true),
            ("child", false, true, false),
            ("quote", false, true, false),
            ("heading", false, true, false),
            ("empty-callout", false, true, false),
            ("populated-callout", false, true, true),
            ("code", false, false, false),
        ] {
            let n = root.walk().find(|n| n.id == id).unwrap();
            assert_eq!(
                can_accept_nested_child(n),
                expect_in,
                "can_accept_nested_child({id})"
            );
            assert_eq!(can_hold_children(n), expect_hold, "can_hold_children({id})");
            assert_eq!(
                is_valid_drop_parent(&root, &["child".into()], id),
                expect_drop_parent,
                "is_valid_drop_parent({id})"
            );
        }

        assert!(is_valid_reparent_target(&root, &["child".into()], "note"));
        assert!(is_valid_reparent_target(
            &root,
            &["child".into()],
            "empty-callout"
        ));
        assert!(!is_valid_reparent_target(&root, &["child".into()], "code"));
        assert!(!is_valid_reparent_target(
            &root,
            &["parent".into()],
            "parent"
        ));
        assert!(!is_valid_reparent_target(
            &root,
            &["parent".into()],
            "child"
        ));
    }

    #[test]
    fn covering_collapsed_headings_monotonic_stack_cases() {
        let heading = |id: &str, kind: ParagraphType, collapsed: bool| {
            node(
                id,
                BlockContent::Paragraph {
                    kind,
                    text: RichText::default(),
                    collapsed,
                    text_align: None,
                },
                vec![],
            )
        };
        let siblings = vec![
            heading("h1-a", ParagraphType::H1, true),
            heading("h2-b", ParagraphType::H2, true),
            para("body-p", vec![]),
            heading("h1-c", ParagraphType::H1, false),
        ];
        for (insert_idx, ins_lvl, skip, expected) in [
            (3, None, "", vec!["h1-a", "h2-b"]),
            (3, Some(3), "", vec!["h1-a", "h2-b"]),
            (3, Some(2), "", vec!["h1-a"]),
            (3, Some(1), "", vec![]),
            (4, None, "", vec![]),
            (3, None, "h2-b", vec!["h1-a"]),
            (2, None, "", vec!["h1-a", "h2-b"]),
            (1, None, "", vec!["h1-a"]),
        ] {
            let got = covering_collapsed_headings_for_slot(&siblings, insert_idx, ins_lvl, |id| {
                !skip.is_empty() && id == skip
            });
            assert_eq!(
                got,
                expected.into_iter().map(str::to_string).collect::<Vec<_>>(),
                "insert_idx={insert_idx} ins_lvl={ins_lvl:?} skip={skip}"
            );
        }
    }
}
