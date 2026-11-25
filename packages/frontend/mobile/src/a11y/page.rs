//! Document header and editor accessibility nodes.

use std::{collections::BTreeMap, ops::Bound, rc::Rc};

use crate::state::{MobileAppState, MobileDocBlock, MobileSheet};
use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
    AccessibilityTree,
};
use affine_i18n::Key;
use playground::{
    PlaygroundView,
    block_flow::{FlowKind, FlowLayout, FlowRect},
};
use ui_i18n::Locale;

use super::{
    SafeAreaMetrics,
    database::{DATABASE_PREFIX, DatabaseViewport, database_id},
};
use crate::views::page_doc_info_row::{PAGE_INFO_ROW_ID, clip_info_row_a11y, insert_info_a11y};

/// ID prefix of the nodes of the document blocks.
const BLOCK_PREFIX: &str = "mobile.page.block.";
/// Estimated space below the viewport whose blocks the tree keeps when no editor measures them.
const ESTIMATE_PREFETCH: f32 = 360.0;
/// Estimated distance from the top of the title to the top of the first block.
const ESTIMATE_TITLE_TO_BODY: f32 = 86.0;
/// Estimated distance from the top of one block to the top of the next.
const ESTIMATE_ROW: f32 = 72.0;
/// Estimated block height.
const ESTIMATE_HEIGHT: f32 = 60.0;

/// Insert the page header, the title, and the document blocks. With `defer_blocks`, a live
/// editor shows the document in Page mode, and [`measure_page_content`] adds the blocks that it
/// paints in this frame.
#[allow(clippy::too_many_arguments)]
pub(super) fn insert_page_a11y_nodes(
    state: &MobileAppState,
    doc_id: &str,
    (content_left, content_w): (f32, f32),
    chrome_hidden: bool,
    defer_blocks: bool,
    (viewport_width, viewport_height): (f32, f32),
    safe: SafeAreaMetrics,
    is_rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    main_children: &mut Vec<String>,
) {
    let locale = state.locale();
    let safe_top = safe.top;
    let in_trash = state.doc_by_id(doc_id).is_some_and(|doc| doc.trashed);
    let header = !chrome_hidden;
    if chrome_hidden {
        // The hidden chrome of an immersive page: one action shows `Back` and the tab bar.
        push_button(
            crate::views::page_immersive::PAGE_SHOW_CHROME_ID.to_string(),
            Key::MobileShellShowPageChrome.t(locale).to_string(),
            AccessibilityState::default(),
            AccessibilityBounds {
                x: content_left,
                y: safe_top,
                width: content_w,
                height: 44.0,
            },
            nodes,
            main_children,
        );
    }
    let toggles_readonly = header && !in_trash && state.page_toggles_readonly(doc_id);
    let shows_share = header && state.page_shows_share(doc_id);
    // Header buttons from the end edge: `More`, then `Share`, then the `Read-only` toggle.
    let end_slot = |slot: f32| {
        let inset = 8.0 + slot * 48.0;
        if is_rtl {
            content_left + inset
        } else {
            content_left + (content_w - inset - 44.0).max(0.0)
        }
    };

    if toggles_readonly {
        let readonly = state.page_readonly(doc_id);
        let name = if readonly {
            Key::MobileShellReadonlyToggleReadOnly
        } else {
            Key::MobileShellReadonlyToggleEditing
        };
        push_button(
            "mobile.page.readonly_toggle".to_string(),
            name.t(locale).to_string(),
            AccessibilityState {
                checked: Some(readonly),
                ..AccessibilityState::default()
            },
            AccessibilityBounds {
                x: end_slot(if shows_share { 2.0 } else { 1.0 }),
                y: safe_top + 4.0,
                width: 44.0,
                height: 44.0,
            },
            nodes,
            main_children,
        );
    }

    if shows_share {
        push_button(
            crate::views::page_immersive::PAGE_SHARE_ID.to_string(),
            Key::MobileCollabShareTitle.t(locale).to_string(),
            AccessibilityState {
                expanded: Some(state.active_sheet == MobileSheet::Share),
                ..AccessibilityState::default()
            },
            AccessibilityBounds {
                x: end_slot(1.0),
                y: safe_top + 4.0,
                width: 44.0,
                height: 44.0,
            },
            nodes,
            main_children,
        );
    }

    if header && !in_trash {
        for (idx, (id, label)) in state.contrib_page_header_a11y.iter().enumerate() {
            let slot = (idx as f32) + 1.0 + f32::from(shows_share) + f32::from(toggles_readonly);
            push_button(
                (*id).to_string(),
                (*label).to_string(),
                AccessibilityState::default(),
                AccessibilityBounds {
                    x: end_slot(slot),
                    y: safe_top + 4.0,
                    width: 44.0,
                    height: 44.0,
                },
                nodes,
                main_children,
            );
        }
        push_button(
            "mobile.page.more_btn".to_string(),
            Key::MobileShellDocActionsTitle.t(locale).to_string(),
            AccessibilityState {
                expanded: Some(state.active_sheet == MobileSheet::DocActions),
                ..AccessibilityState::default()
            },
            AccessibilityBounds {
                x: end_slot(0.0),
                y: safe_top + 4.0,
                width: 44.0,
                height: 44.0,
            },
            nodes,
            main_children,
        );
    }

    if !in_trash
        && !state.page_readonly(doc_id)
        && state.page_session.keyboard_toolbar_visible
        && !state.contrib_keyboard_toolbar_a11y.is_empty()
    {
        let bottom_inset = safe.keyboard.max(safe.bottom);
        let bar_y = (viewport_height
            - bottom_inset
            - playground::overlays::KEYBOARD_TOOLBAR_HEIGHT
            - 4.0
            - 44.0)
            .max(safe_top);
        for (idx, (id, label)) in state.contrib_keyboard_toolbar_a11y.iter().enumerate() {
            let node_id = (*id).to_string();
            nodes.insert(
                node_id.clone(),
                AccessibilityNode {
                    id: node_id.clone(),
                    role: AccessibilityRole::Button,
                    name: (*label).to_string(),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: end_slot(idx as f32),
                        y: bar_y,
                        width: 44.0,
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(node_id);
        }
    }

    if !in_trash
        && !state.page_readonly(doc_id)
        && state.page_view_mode(doc_id) == crate::state::DocMode::Edgeless
        && !state.contrib_edgeless_selection_a11y.is_empty()
    {
        let bar_y = (viewport_height - safe.bottom - 12.0 - 44.0).max(safe_top);
        for (idx, (id, label)) in state.contrib_edgeless_selection_a11y.iter().enumerate() {
            let node_id = crate::contributions::edgeless_selection_a11y_id(id);
            nodes.insert(
                node_id.clone(),
                AccessibilityNode {
                    id: node_id.clone(),
                    role: AccessibilityRole::Button,
                    name: (*label).to_string(),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: end_slot(idx as f32),
                        y: bar_y,
                        width: 44.0,
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(node_id);
        }
    }

    if header && !in_trash {
        main_children.extend(super::insert_journal_strip_nodes(
            state,
            viewport_height - safe.top - safe.bottom,
            doc_id,
            content_left,
            content_w,
            safe_top,
            is_rtl,
            nodes,
        ));
    }

    let ws_id = state.active_workspace_id();
    let Some(doc) = state.doc_by_id(doc_id) else {
        let nf_id = "mobile.page.not_found_back_btn".to_string();
        nodes.insert(
            nf_id.clone(),
            AccessibilityNode {
                id: nf_id.clone(),
                role: AccessibilityRole::Button,
                name: Key::MobileShellBackLabel.t(locale).to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + (content_w - 120.0).max(0.0) * 0.5,
                    y: safe_top + 200.0,
                    width: 120.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(nf_id);
        return;
    };

    let writable = state.can_write_doc(ws_id, doc_id);
    if header && !writable && !in_trash {
        let id = "mobile.page.readonly_status".to_string();
        nodes.insert(
            id.clone(),
            AccessibilityNode {
                id: id.clone(),
                role: AccessibilityRole::Region,
                name: Key::MobileShellReadonlyToggleReadOnly.t(locale).to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + (content_w - 144.0).max(0.0),
                    y: safe_top + 12.0,
                    width: 90.0,
                    height: 26.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(id);
    }
    if in_trash && writable {
        let scoped = crate::encode_scoped_doc_target(ws_id, doc_id);
        let restore_id = format!("mobile.page.trash_restore_btn.{scoped}");
        nodes.insert(
            restore_id.clone(),
            AccessibilityNode {
                id: restore_id.clone(),
                role: AccessibilityRole::Button,
                name: Key::MobileShellRestoreDocLabel.t(locale).to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + 16.0,
                    y: safe_top + 114.0,
                    width: 72.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(restore_id);

        let delete_id = format!("mobile.page.trash_delete_btn.{scoped}");
        nodes.insert(
            delete_id.clone(),
            AccessibilityNode {
                id: delete_id.clone(),
                role: AccessibilityRole::Button,
                name: Key::MobileShellDeletePermanentlyLabel.t(locale).to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + 96.0,
                    y: safe_top + 114.0,
                    width: 120.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(delete_id);
    }

    let title_id = "mobile.page.title".to_string();
    nodes.insert(
        title_id.clone(),
        AccessibilityNode {
            id: title_id.clone(),
            role: AccessibilityRole::Heading,
            name: doc.display_title(locale),
            value: None,
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: content_left + 16.0,
                y: safe_top + 114.0,
                width: (content_w - 32.0).max(44.0),
                height: 28.0,
            },
            children: Vec::new(),
        },
    );
    main_children.push(title_id);
    insert_info_a11y(state, doc_id, viewport_width, nodes, main_children);

    if doc.blocks.is_empty() {
        let body_id = "mobile.page.block.body".to_string();
        nodes.insert(
            body_id.clone(),
            AccessibilityNode {
                id: body_id.clone(),
                role: AccessibilityRole::Document,
                name: if doc.body_preview.trim().is_empty() {
                    Key::MobileShellPageBodyPlaceholder.t(locale).to_string()
                } else {
                    doc.body_preview.clone()
                },
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + 16.0,
                    y: estimated_body_top(nodes, safe_top + 200.0),
                    width: (content_w - 32.0).max(44.0),
                    height: 60.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(body_id);
    } else if !defer_blocks {
        insert_estimated_blocks(
            &doc.blocks,
            locale,
            state.focused_a11y_id.as_deref(),
            EstimatedRows {
                x: content_left + 16.0,
                width: (content_w - 32.0).max(44.0),
                top: estimated_body_top(nodes, safe_top + 114.0 + ESTIMATE_TITLE_TO_BODY),
                limit: viewport_height + ESTIMATE_PREFETCH,
            },
            nodes,
            main_children,
        );
    }
}

fn estimated_body_top(nodes: &BTreeMap<String, AccessibilityNode>, fallback_top: f32) -> f32 {
    let info_bottom = nodes
        .get(crate::views::page_doc_info_row::PAGE_INFO_ROW_ID)
        .map_or(0.0, |n| n.bounds.y + n.bounds.height);
    fallback_top.max(info_bottom)
}

fn push_button(
    id: String,
    name: String,
    state: AccessibilityState,
    bounds: AccessibilityBounds,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    main_children: &mut Vec<String>,
) {
    nodes.insert(
        id.clone(),
        AccessibilityNode {
            id: id.clone(),
            role: AccessibilityRole::Button,
            name,
            value: None,
            state,
            focused: false,
            bounds,
            children: Vec::new(),
        },
    );
    main_children.push(id);
}

/// Estimated block rows of a page that no editor measures.
#[derive(Clone, Copy)]
struct EstimatedRows {
    x: f32,
    width: f32,
    /// Top of the first block.
    top: f32,
    /// Blocks that start at or below this edge stay out of the tree.
    limit: f32,
}

impl EstimatedRows {
    fn bounds(self, idx: usize) -> AccessibilityBounds {
        AccessibilityBounds {
            x: self.x,
            y: self.top + idx as f32 * ESTIMATE_ROW,
            width: self.width,
            height: ESTIMATE_HEIGHT,
        }
    }

    /// Number of leading blocks that start above `limit`.
    fn count(self, len: usize) -> usize {
        (((self.limit - self.top) / ESTIMATE_ROW).ceil().max(0.0) as usize).min(len)
    }
}

/// Insert the blocks whose estimated rows start above `rows.limit`, and the focused block also
/// when it is below. Return whether the focused block is in the tree.
fn insert_estimated_blocks(
    blocks: &[MobileDocBlock],
    locale: Locale,
    focused: Option<&str>,
    rows: EstimatedRows,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    out: &mut Vec<String>,
) -> bool {
    let focused = focused.and_then(|id| id.strip_prefix(BLOCK_PREFIX));
    let count = rows.count(blocks.len());
    let mut focus_in_tree = false;
    for (idx, block) in blocks.iter().enumerate().take(count) {
        let focus = focused == Some(block.id());
        focus_in_tree |= focus;
        out.push(insert_block_node(
            block,
            locale,
            rows.bounds(idx),
            focus,
            nodes,
        ));
    }
    if !focus_in_tree
        && let Some(id) = focused
        && let Some(offset) = blocks[count..].iter().position(|b| b.id() == id)
    {
        let idx = count + offset;
        out.push(insert_block_node(
            &blocks[idx],
            locale,
            rows.bounds(idx),
            true,
            nodes,
        ));
        focus_in_tree = true;
    }
    focus_in_tree
}

/// Insert the node of `block` and return its ID.
fn insert_block_node(
    block: &MobileDocBlock,
    locale: Locale,
    bounds: AccessibilityBounds,
    focused: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
) -> String {
    let id = format!("{BLOCK_PREFIX}{}", block.id());
    let (role, name, value) = match block {
        MobileDocBlock::Paragraph { text, .. } => (AccessibilityRole::Document, text.clone(), None),
        MobileDocBlock::Image {
            caption,
            width,
            height,
            mime_type,
            ..
        } => (
            AccessibilityRole::Image,
            if caption.trim().is_empty() {
                format!(
                    "{} {width}×{height}",
                    Key::MobileShellMediaImageLabel.t(locale)
                )
            } else {
                caption.clone()
            },
            Some(mime_type.clone()),
        ),
        MobileDocBlock::Attachment {
            name, mime_type, ..
        } => (
            AccessibilityRole::Region,
            name.clone(),
            Some(mime_type.clone()),
        ),
    };
    nodes.insert(
        id.clone(),
        AccessibilityNode {
            id: id.clone(),
            role,
            name,
            value,
            state: AccessibilityState::default(),
            focused,
            bounds,
            children: Vec::new(),
        },
    );
    id
}

/// The index of the block `id` in `blocks`, searched from `cursor` to the end and then from the
/// start. A hit moves `cursor` past it, so blocks in document order cost one step each.
fn find_block(blocks: &[MobileDocBlock], cursor: &mut usize, id: &str) -> Option<usize> {
    let start = (*cursor).min(blocks.len());
    let hit = (start..blocks.len())
        .chain(0..start)
        .find(|&idx| blocks[idx].id() == id)?;
    *cursor = hit + 1;
    Some(hit)
}

/// Put `ids` into the children of `app.main` right after the page title, in place of the block
/// nodes that the frame had.
fn place_block_ids(tree: &mut AccessibilityTree, ids: Vec<String>, focus_in_tree: bool) {
    let Some(main) = tree.nodes.get_mut("app.main") else {
        return;
    };
    main.children
        .retain(|id| !id.starts_with(BLOCK_PREFIX) && !id.starts_with(DATABASE_PREFIX));
    let at = main
        .children
        .iter()
        .rposition(|id| id == PAGE_INFO_ROW_ID || id == "mobile.page.title")
        .map_or(main.children.len(), |idx| idx + 1);
    main.children.splice(at..at, ids);
    if focus_in_tree {
        main.focused = false;
    }
}

/// IDs of the block nodes in `tree`.
fn block_node_ids(tree: &AccessibilityTree) -> impl Iterator<Item = &String> {
    tree.nodes
        .range::<str, _>((Bound::Included(BLOCK_PREFIX), Bound::Unbounded))
        .map(|(id, _)| id)
        .take_while(|id| id.starts_with(BLOCK_PREFIX))
}

/// The embedded Page canvas and its visible bounds in window coordinates.
pub(crate) struct PaintedPage<'a> {
    pub editor: &'a PlaygroundView,
    pub editor_id: u64,
    pub window: &'a ui::Window,
    pub clip: ui::Bounds<ui::Pixels>,
}

impl PaintedPage<'_> {
    pub(crate) fn layout_and_origin(&self) -> Option<(Rc<FlowLayout>, (f32, f32))> {
        use playground::{PlaygroundMode, SelectionEndpointAnchor, editor_session::DocPoint};
        if self.editor.mode() != PlaygroundMode::Page {
            return None;
        }
        let layout = self.editor.flow_layout()?;
        let title = layout.blocks.first().filter(|block| block.is_title_block)?;
        let position = DocPoint::new(&title.block_id, 0);
        let world = title.caret_rect(position.caret)?;
        let screen = self
            .editor
            .caret_rect_for_anchor(&SelectionEndpointAnchor::Doc(position), self.window)?;
        Some((layout, (screen.x - world.x, screen.y - world.y)))
    }

    pub(crate) fn clip_rect(&self) -> FlowRect {
        FlowRect::new(
            self.clip.origin.x.into(),
            self.clip.origin.y.into(),
            self.clip.size.width.into(),
            self.clip.size.height.into(),
        )
    }
}

/// Put the document blocks of the page `doc_id` into `tree` with the geometry of the editor
/// that painted this frame: only the blocks inside `clip`, and the focused block also when it is
/// outside. Without a measurable editor, a tree whose frame left the blocks to the editor gets
/// the estimated rows instead.
pub(crate) fn measure_page_content(
    tree: &mut AccessibilityTree,
    state: &MobileAppState,
    doc_id: &str,
    painted: Option<PaintedPage<'_>>,
) {
    use ui::{Bounds, point, px, size};

    let Some(doc) = state.doc_by_id(doc_id) else {
        return;
    };
    let Some(title) = tree.nodes.get("mobile.page.title").map(|n| n.bounds) else {
        return;
    };
    let locale = state.locale();
    let focused = state.focused_a11y_id.as_deref();
    let measured = painted.as_ref().and_then(|page| {
        let (layout, origin) = page.layout_and_origin()?;
        Some((page, layout, origin))
    });
    let Some((page, layout, (dx, dy))) = measured else {
        if !doc.blocks.is_empty() && block_node_ids(tree).next().is_none() {
            let rows = EstimatedRows {
                x: title.x,
                width: title.width,
                top: estimated_body_top(&tree.nodes, title.y + ESTIMATE_TITLE_TO_BODY),
                limit: tree
                    .nodes
                    .get(&tree.root_id)
                    .map_or(0.0, |n| n.bounds.height)
                    + ESTIMATE_PREFETCH,
            };
            let mut ids = Vec::new();
            let focus_in_tree = insert_estimated_blocks(
                &doc.blocks,
                locale,
                focused,
                rows,
                &mut tree.nodes,
                &mut ids,
            );
            place_block_ids(tree, ids, focus_in_tree);
        }
        return;
    };
    let clip = page.clip;
    let measure = |rect: playground::block_flow::FlowRect| {
        let visible = Bounds::new(
            point(px(dx + rect.x), px(dy + rect.y)),
            size(px(rect.w), px(rect.h)),
        )
        .intersect(&clip);
        AccessibilityBounds {
            x: visible.origin.x.into(),
            y: visible.origin.y.into(),
            width: f32::from(visible.size.width).max(0.0),
            height: f32::from(visible.size.height).max(0.0),
        }
    };
    if let Some(node) = tree.nodes.get_mut("mobile.page.title") {
        node.bounds = measure(layout.blocks[0].rect());
    }
    clip_info_row_a11y(tree, state, doc_id, &layout, &measure);
    let keep_body_placeholder =
        doc.blocks.is_empty() && layout.blocks.get(1).is_none_or(|block| block.editable());
    if keep_body_placeholder {
        if let Some(body) = tree.nodes.get_mut("mobile.page.block.body")
            && let Some(first) = layout.blocks.get(1)
        {
            body.bounds = measure(first.rect());
        }
    }
    if !tree.nodes.contains_key("app.main") {
        return;
    }
    let stale: Vec<String> = block_node_ids(tree)
        .filter(|id| !keep_body_placeholder || id.as_str() != "mobile.page.block.body")
        .chain(
            tree.nodes
                .range::<str, _>((Bound::Included(DATABASE_PREFIX), Bound::Unbounded))
                .map(|(id, _)| id)
                .take_while(|id| id.starts_with(DATABASE_PREFIX)),
        )
        .cloned()
        .collect();
    for id in &stale {
        tree.nodes.remove(id);
    }
    let top = f32::from(clip.origin.y) - dy;
    let bottom = f32::from(clip.bottom()) - dy;
    let focused_block = focused.and_then(|id| id.strip_prefix(BLOCK_PREFIX));
    let mut cursor = 0;
    let mut shown = Vec::new();
    let mut focus_in_tree = false;
    let mut database_blocked = None;
    if keep_body_placeholder {
        shown.push((f32::NEG_INFINITY, "mobile.page.block.body".into()));
    }
    for block in FlowLayout::blocks_intersecting_y(&layout, top, bottom) {
        if block.is_title_block {
            continue;
        }
        let bounds = measure(block.rect());
        if bounds.height <= 0.0 || bounds.width <= 0.0 {
            continue;
        }
        if block.body.kind == FlowKind::Database {
            if *database_blocked
                .get_or_insert_with(|| page.editor.database_accessibility_blocked(page.window))
            {
                continue;
            }
            let Some(data) = page.editor.database_accessibility(&block.block_id) else {
                continue;
            };
            let viewport = DatabaseViewport::new(
                page.editor,
                block,
                (dx, dy),
                page.clip_rect(),
                page.window.scale_factor(),
            );
            let id = database_id(
                page.editor_id,
                page.editor.page_generation(),
                &block.block_id,
            );
            if let Some(id) =
                viewport.insert_nodes(&mut tree.nodes, block, data, id, locale, focused)
            {
                focus_in_tree |= focused.is_some_and(|focused| {
                    focused.starts_with(&id)
                        && tree.nodes.get(focused).is_some_and(|node| node.focused)
                });
                shown.push((block.y, id));
            }
        } else if matches!(
            block.body.kind,
            FlowKind::Paragraph(_) | FlowKind::List(_) | FlowKind::Image | FlowKind::Attachment
        ) && let Some(idx) = find_block(&doc.blocks, &mut cursor, &block.block_id)
        {
            let block_model = &doc.blocks[idx];
            let focus = focused_block == Some(block_model.id());
            focus_in_tree |= focus;
            let id = insert_block_node(block_model, locale, bounds, focus, &mut tree.nodes);
            shown.push((block.y, id));
        }
    }
    if let Some(id) = focused_block
        && !focus_in_tree
        && let Some(idx) = find_block(&doc.blocks, &mut cursor, id)
    {
        let y = layout.block(id).map_or(f32::INFINITY, |block| block.y);
        let at = shown.partition_point(|(top, _)| *top < y);
        let id = insert_block_node(
            &doc.blocks[idx],
            locale,
            AccessibilityBounds::default(),
            true,
            &mut tree.nodes,
        );
        shown.insert(at, (y, id));
        focus_in_tree = true;
    }
    let ids = shown.into_iter().map(|(_, id)| id).collect();
    place_block_ids(tree, ids, focus_in_tree);
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::{BLOCK_PREFIX, find_block};
    use crate::{
        Locale, MobileDocBlock, MobileDocRecord, MobileRoute, SafeAreaMetrics,
        a11y::build_accessibility_tree_with_layout, seed_showcase_state, state::DocMode,
        validate_accessibility_tree,
    };

    fn paragraphs(count: usize) -> Vec<MobileDocBlock> {
        (0..count)
            .map(|i| MobileDocBlock::Paragraph {
                id: format!("p{i}"),
                text: format!("Line {i}"),
            })
            .collect()
    }

    fn page_state(blocks: Vec<MobileDocBlock>) -> crate::MobileAppState {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-10");
        state
            .active_workspace_mut()
            .docs_mut()
            .push(MobileDocRecord {
                id: "long".into(),
                title: "Long".into(),
                body_preview: String::new(),
                tags: Vec::new(),
                updated_date_ms: Some(1),
                updated_at_ms: 1,
                is_favorite: false,
                trashed: false,
                journal_date: None,
                primary_mode: DocMode::Page,
                clock: 1,
                outgoing_edges: Vec::new(),
                blocks,
            });
        state.route = MobileRoute::Page("long".into());
        state
    }

    fn block_ids(tree: &affine_client::AccessibilityTree) -> Vec<&str> {
        tree.nodes["app.main"]
            .children
            .iter()
            .filter(|id| id.starts_with(BLOCK_PREFIX))
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn estimated_page_blocks_cover_the_viewport_window_focus_and_reading_order() {
        let safe = SafeAreaMetrics {
            top: 47.0,
            bottom: 34.0,
            ..SafeAreaMetrics::default()
        };
        // (block count, focused block, expected block IDs in reading order)
        let window: Vec<String> = (0..14).map(|i| format!("{BLOCK_PREFIX}p{i}")).collect();
        let mut window_and_focus = window.clone();
        window_and_focus.push(format!("{BLOCK_PREFIX}p500"));
        let short: Vec<String> = (0..3).map(|i| format!("{BLOCK_PREFIX}p{i}")).collect();
        let cases: [(usize, Option<(&str, f32)>, &[String]); 4] = [
            (1_000, None, &window),
            (
                1_000,
                Some(("mobile.page.block.p500", 247.0 + 72.0 * 500.0)),
                &window_and_focus,
            ),
            (
                1_000,
                Some(("mobile.page.block.p5", 247.0 + 72.0 * 5.0)),
                &window,
            ),
            (3, None, &short),
        ];
        for (count, focus, expected) in cases {
            let focused = focus.map(|(id, _)| id);
            let mut state = page_state(paragraphs(count));
            state.focused_a11y_id = focused.map(str::to_string);
            let tree = build_accessibility_tree_with_layout(&mut state, 390.0, 844.0, safe);
            assert!(validate_accessibility_tree(&tree).is_empty());
            assert_eq!(
                block_ids(&tree),
                expected,
                "{count} blocks, focus {focused:?}"
            );
            let children = &tree.nodes["app.main"].children;
            let title = children.iter().position(|id| id == "mobile.page.title");
            assert_eq!(
                children
                    .get(title.map_or(usize::MAX, |at| at + 1))
                    .map(String::as_str),
                Some(crate::views::page_doc_info_row::PAGE_INFO_ROW_ID)
            );
            assert_eq!(
                children.get(title.map_or(usize::MAX, |at| at + 2)),
                expected.first()
            );
            assert_eq!(
                children.last().map(String::as_str),
                Some("mobile.page.back_btn")
            );
            let first = &tree.nodes[&format!("{BLOCK_PREFIX}p0")].bounds;
            assert_eq!((first.y, first.height), (47.0 + 200.0, 60.0));
            if let Some((id, y)) = focus {
                assert!(tree.nodes[id].focused);
                assert!(!tree.nodes["app.main"].focused);
                assert_eq!(tree.nodes[id].bounds.y, y);
            }
        }
    }

    #[test]
    fn empty_page_keeps_the_body_placeholder_node() {
        let mut state = page_state(Vec::new());
        let tree = build_accessibility_tree_with_layout(
            &mut state,
            390.0,
            844.0,
            SafeAreaMetrics::default(),
        );
        assert!(validate_accessibility_tree(&tree).is_empty());
        assert_eq!(block_ids(&tree), ["mobile.page.block.body"]);
    }

    #[test]
    fn estimated_info_row_follows_viewport_margin_and_never_overlaps_body() {
        for (width, expected_gap, first_id) in [
            (390.0, 10.0, "mobile.page.block.body"),
            (768.0, 38.0, "mobile.page.block.body"),
        ] {
            let mut empty = page_state(Vec::new());
            let tree = build_accessibility_tree_with_layout(
                &mut empty,
                width,
                1024.0,
                SafeAreaMetrics::default(),
            );
            let title = tree.nodes["mobile.page.title"].bounds;
            let info = tree.nodes[crate::views::page_doc_info_row::PAGE_INFO_ROW_ID].bounds;
            let body = tree.nodes[first_id].bounds;
            assert!((info.y - (title.y + title.height + expected_gap)).abs() < 0.01);
            assert!(info.y + info.height <= body.y + 0.01);
        }

        let mut non_empty = page_state(paragraphs(2));
        let tablet = build_accessibility_tree_with_layout(
            &mut non_empty,
            768.0,
            1024.0,
            SafeAreaMetrics::default(),
        );
        let info = tablet.nodes[crate::views::page_doc_info_row::PAGE_INFO_ROW_ID].bounds;
        let p0 = tablet.nodes[&format!("{BLOCK_PREFIX}p0")].bounds;
        assert!(info.y + info.height <= p0.y + 0.01);
    }

    #[test]
    fn measure_page_content_estimated_fallback_respects_info_row_bottom() {
        let mut state = page_state(paragraphs(2));
        let mut tree = super::super::build_frame_accessibility_tree(
            &mut state,
            768.0,
            1024.0,
            SafeAreaMetrics::default(),
            true,
        );
        super::measure_page_content(&mut tree, &state, "long", None);
        let info = tree.nodes[crate::views::page_doc_info_row::PAGE_INFO_ROW_ID].bounds;
        let p0 = tree.nodes[&format!("{BLOCK_PREFIX}p0")].bounds;
        assert!(p0.y >= info.y + info.height - 0.01);
    }

    #[test]
    fn estimated_info_row_uses_raw_viewport_width_across_640_breakpoint() {
        let mut state = page_state(Vec::new());
        let safe = SafeAreaMetrics {
            left: 16.0,
            right: 16.0,
            ..SafeAreaMetrics::default()
        };
        let tree = build_accessibility_tree_with_layout(&mut state, 672.0, 1024.0, safe);
        let title = tree.nodes["mobile.page.title"].bounds;
        let info = tree.nodes[crate::views::page_doc_info_row::PAGE_INFO_ROW_ID].bounds;
        assert!((info.y - (title.y + title.height) - 38.0).abs() < 0.01);
    }

    #[test]
    fn find_block_walks_forward_and_wraps_once() {
        let blocks = paragraphs(6);
        let mut cursor = 0;
        // (wanted ID, expected index, cursor after)
        for (id, index, after) in [
            ("p2", Some(2), 3),
            ("p3", Some(3), 4),
            ("missing", None, 4),
            ("p1", Some(1), 2),
            ("p5", Some(5), 6),
            ("p0", Some(0), 1),
        ] {
            assert_eq!(find_block(&blocks, &mut cursor, id), index, "{id}");
            assert_eq!(cursor, after, "{id}");
        }
    }
}
