//! Page-layer rendering for the drag handle (250 ms hover stretch + press hover-rect),
//! `+` quick-insert button, 3 px drop indicator (100 ms transition), floating drag preview,
//! Page-margin marquee selection (`PageDraggingArea`), and 2-phase ringless to-do burst.

use ui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, SharedString, canvas, div, point,
    prelude::*, px, size,
};

use crate::{
    block_flow::{FlowRect, PAGE_SURFACE_ID, PageViewport},
    i18n::{self, Key},
    theme::Palette,
};

use super::*;

const TODO_BURST_PAD: f32 = 30.0;
const TODO_PHASE1_MS: f32 = 240.0;
const TODO_PHASE2_MS: f32 = 360.0;
const TODO_DOT_RADIUS: f32 = 2.0;

/// Exact 6 radial offsets from Web `components/src/icons/list.ts:19-36` (`-90°` vertical-axis start).
const TODO_PHASE1_OFFSETS: [(f32, f32); 6] = [
    (0.0, -18.0),
    (16.0, -8.0),
    (16.0, 8.0),
    (0.0, 18.0),
    (-16.0, 8.0),
    (-16.0, -8.0),
];
const TODO_PHASE2_OFFSETS: [(f32, f32); 6] = [
    (0.0, -36.0),
    (32.0, -16.0),
    (32.0, 16.0),
    (0.0, 36.0),
    (-32.0, 16.0),
    (-32.0, -16.0),
];

/// Compute a block's gutter handle rect in world space, shifting Callout child blocks outside
/// the Callout card's outer border so `+⋮⋮` never overlaps the Callout's `ⓘ` / emoji icon.
pub(crate) fn effective_drag_handle_rect(
    scene: &OverlayScene<'_>,
    block: &crate::block_flow::FlowBlock,
) -> Option<FlowRect> {
    if scene.is_touch || scene.form_factor.is_touch_form_factor() {
        return None;
    }
    let mut base = drag_handle_rect(
        block,
        scene.geometry.column_x,
        scene.window.0,
        scene.direction,
    )?;
    if block.x <= 0.5 {
        return Some(base);
    }
    if let Some(root) = scene.snapshot.root.as_ref()
        && let Some(Some(callout_id)) = outermost_callout_of(root, &block.block_id, None)
        && let Some(callout_block) = scene.layout.block(callout_id)
        && let Some(callout_handle) = drag_handle_rect(
            callout_block,
            scene.geometry.column_x,
            scene.window.0,
            scene.direction,
        )
    {
        base.x = callout_handle.x;
    }
    Some(base)
}

/// World-space container and grabber rects of a block's Page drag handle at `stretch` in `0..=1`.
///
/// Mirrors BlockSuite `0.27.5` (`drag-handle/src/watchers/{pointer,handle}-event-watcher.ts` and
/// `helpers/rect-helper.ts`): at rest (`!active && stretch == 0.0`) the container keeps the
/// first-line `24 px` target so per-row database grips and resting bounds stay unchanged; once
/// hovered, dragging, or stretching (`active || stretch > 0.0`) it spans the full block height
/// unioned with `target`, while the visual grabber stretches strictly inside
/// `[block.y + inset/2, block.bottom() - inset/2]` (clamped to `block.h` for ultra-short blocks).
pub(crate) fn drag_handle_stretch_geometry(
    block: &crate::block_flow::FlowBlock,
    target: FlowRect,
    stretch: f32,
    active: bool,
) -> (FlowRect, FlowRect) {
    let stretch = stretch.clamp(0.0, 1.0);
    let block_rect = block.rect();
    let is_database = matches!(block.body.kind, FlowKind::Database);
    let vertical_inset = if matches!(
        block.body.kind,
        FlowKind::Paragraph(blocksuite_playground_doc::schema::ParagraphType::Quote)
    ) {
        36.0
    } else {
        16.0
    };
    let clamped_block_h = block_rect.h.max(1.0);
    let rest_h = DRAG_GRABBER_HEIGHT.min(clamped_block_h);
    let max_y = (block_rect.bottom() - rest_h).max(block_rect.y);
    let rest_y = (target.y + (target.h - rest_h) * 0.5).clamp(block_rect.y, max_y);
    let (stretched_h, stretched_y) = if is_database {
        (rest_h, rest_y)
    } else {
        let h = (block_rect.h - vertical_inset)
            .max(rest_h)
            .min(clamped_block_h);
        (h, block_rect.y + (block_rect.h - h) * 0.5)
    };

    let grabber_w = DRAG_GRABBER_WIDTH + (DRAG_GRABBER_HOT_WIDTH - DRAG_GRABBER_WIDTH) * stretch;
    let grabber_h = rest_h + (stretched_h - rest_h) * stretch;
    let grabber_y = rest_y + (stretched_y - rest_y) * stretch;
    let grabber_x = target.x + (target.w - grabber_w) * 0.5;

    let container = if !is_database && (active || stretch > 0.0) {
        let container_top = target.y.min(block_rect.y);
        let container_bottom = target.bottom().max(block_rect.bottom());
        FlowRect::new(
            target.x,
            container_top,
            target.w,
            container_bottom - container_top,
        )
    } else {
        target
    };
    let grabber = FlowRect::new(grabber_x, grabber_y, grabber_w, grabber_h);
    (container, grabber)
}

/// Clips a drag-handle rect to the gutter outside `block_rect` in `direction`, keeping the full
/// rect untouched on zero-gutter layouts where clipping would leave no reachable width.
pub(crate) fn clip_drag_handle_to_gutter(
    mut rect: FlowRect,
    block_rect: FlowRect,
    direction: ui::Direction,
) -> FlowRect {
    match direction {
        ui::Direction::Ltr => {
            let clipped_w = block_rect.x - rect.x;
            if clipped_w > 0.0 && clipped_w < rect.w {
                rect.w = clipped_w;
            }
        }
        ui::Direction::Rtl => {
            let orig_right = rect.right();
            let clipped_x = rect.x.max(block_rect.right());
            let clipped_w = orig_right - clipped_x;
            if clipped_w > 0.0 && clipped_w < rect.w {
                rect.x = clipped_x;
                rect.w = clipped_w;
            }
        }
    }
    rect
}

/// Hit rect for `handle_hot`: full-block-height gutter strip for non-database blocks so horizontal
/// entry from any part of a tall block hits immediately, while database blocks always keep their
/// `24 px` header target so per-row left-gutter grips remain reachable in cold, hot, and shrinking
/// states.
pub(crate) fn drag_handle_hit_rect(
    scene: &OverlayScene<'_>,
    block: &crate::block_flow::FlowBlock,
) -> Option<FlowRect> {
    let target = effective_drag_handle_rect(scene, block)?;
    let hit = if matches!(block.body.kind, FlowKind::Database) {
        target
    } else {
        drag_handle_stretch_geometry(block, target, 0.0, true).0
    };
    Some(clip_drag_handle_to_gutter(
        hit,
        block.rect(),
        scene.direction,
    ))
}

impl Overlays {
    /// Two-phase ringless 6-dot radial burst (`240ms` full-alpha shoot to `18px` + `360ms`
    /// fade-out to `36px`, `-90°` start angle) matching Web `components/src/icons/list.ts`.
    pub(super) fn push_todo_burst(
        &self,
        block_id: &str,
        target: FlowRect,
        viewport: PageViewport,
        palette: &Palette,
        now_ms: f64,
        elements: &mut Vec<AnyElement>,
    ) {
        let Some(pulse) = self.todo_pulses.get(block_id) else {
            return;
        };
        let linear = pulse.value_at(now_ms) as f32;
        if linear >= 1.0 {
            return;
        }
        let elapsed_ms = linear * TODO_PULSE_MS as f32;
        let burst_rect = FlowRect::new(
            target.x - TODO_BURST_PAD,
            target.y - TODO_BURST_PAD,
            target.w + 2.0 * TODO_BURST_PAD,
            target.h + 2.0 * TODO_BURST_PAD,
        );
        let brand = palette.brand;
        elements.push(
            place(viewport.to_local(&burst_rect))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let cx =
                                f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                            let cy =
                                f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                            let (dot_r, alpha, phase2, t) = if elapsed_ms <= TODO_PHASE1_MS {
                                let t1 =
                                    ease_out_cubic((elapsed_ms / TODO_PHASE1_MS) as f64) as f32;
                                (TODO_DOT_RADIUS, 1.0_f32, false, t1)
                            } else {
                                let t2 = ease_out_cubic(
                                    ((elapsed_ms - TODO_PHASE1_MS) / TODO_PHASE2_MS) as f64,
                                ) as f32;
                                (
                                    TODO_DOT_RADIUS * (1.0 - t2),
                                    (1.0 - t2).clamp(0.0, 1.0),
                                    true,
                                    t2,
                                )
                            };
                            if dot_r <= 0.05 || alpha <= 0.01 {
                                return;
                            }
                            for idx in 0..6 {
                                let (p1x, p1y) = TODO_PHASE1_OFFSETS[idx];
                                let (ox, oy) = if !phase2 {
                                    (p1x * t, p1y * t)
                                } else {
                                    let (p2x, p2y) = TODO_PHASE2_OFFSETS[idx];
                                    (p1x + (p2x - p1x) * t, p1y + (p2y - p1y) * t)
                                };
                                let dx = cx + ox;
                                let dy = cy + oy;
                                window.paint_quad(ui::quad(
                                    ui::Bounds::new(
                                        point(px(dx - dot_r), px(dy - dot_r)),
                                        size(px(dot_r * 2.0), px(dot_r * 2.0)),
                                    ),
                                    ui::Corners::all(px(dot_r)),
                                    brand.opacity(alpha),
                                    ui::Edges::all(px(0.0)),
                                    ui::transparent_black(),
                                    ui::BorderStyle::Solid,
                                ));
                            }
                        },
                    )
                    .size_full(),
                )
                .into_any_element(),
        );
    }

    /// Dim source blocks to 0.7 opacity during drag, or paint the 250 ms expanding hover-rect
    /// when hovering/pressing the drag handle.
    pub(super) fn push_drag_source_feedback(
        &self,
        scene: &OverlayScene<'_>,
        viewport: PageViewport,
        palette: &Palette,
        now_ms: f64,
        elements: &mut Vec<AnyElement>,
    ) {
        let layout = scene.layout;
        if let Some(drag) = self.drag.as_ref() {
            if drag.moved {
                // Source blocks sit at 0.7 opacity while dragged (matching Web `opacity: 0.7`).
                for dragged_id in &drag.dragged_ids {
                    if let Some(block) = layout.block(dragged_id) {
                        let rect = block.rect();
                        if viewport.intersects(&rect) {
                            elements.push(
                                place(viewport.to_local(&rect))
                                    .rounded(px(4.0))
                                    .bg(palette.background.opacity(0.30))
                                    .into_any_element(),
                            );
                        }
                    }
                }
            } else if let Some(block) = layout.block(&drag.block_id) {
                // 250 ms expanding hover-rect on handle press (`.affine-drag-hover-rect`).
                let p = drag.press_rect_anim.value_at(now_ms) as f32;
                let full = block.rect();
                let w = full.w * p;
                let h = full.h * p;
                let rect = FlowRect::new(
                    full.x + (full.w - w) * 0.5,
                    full.y + (full.h - h) * 0.5,
                    w,
                    h,
                );
                if viewport.intersects(&full) && w > 0.5 && h > 0.5 {
                    elements.push(
                        place(viewport.to_local(&rect))
                            .rounded(px(6.0))
                            .bg(palette.hover)
                            .into_any_element(),
                    );
                }
            }
            return;
        }
        // Subtle hover preview frame when pointer rests on the drag handle itself.
        let stretch = self.handle_stretch_progress(now_ms);
        if stretch > 0.01
            && let Some(block_id) = self.hovered.as_deref()
            && let Some(block) = layout.block(block_id)
        {
            let rect = block.rect();
            if viewport.intersects(&rect) {
                elements.push(
                    place(viewport.to_local(&rect))
                        .rounded(px(6.0))
                        .bg(palette.hover.opacity(stretch * 0.75))
                        .into_any_element(),
                );
            }
        }
    }

    /// Paint the gutter drag handle (with 250 ms hover stretch) and the `+` quick-insert button.
    ///
    /// Mounted before block controls so leading controls (`checkbox`, `toggle`) win hit-testing
    /// and cursor priority on the 4 px overlap that narrow gutters create when `drag_handle_rect`
    /// clamps to `DRAG_HANDLE_MIN_X`.
    pub(super) fn push_gutter_handle<V: OverlayHost>(
        &self,
        scene: &OverlayScene<'_>,
        viewport: PageViewport,
        palette: &Palette,
        now_ms: f64,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        let direction = scene.direction;
        let layout = scene.layout;
        let dragging = self.drag.is_some();
        let handle_block = self
            .drag
            .as_ref()
            .map(|drag| drag.block_id.as_str())
            .or(self.hovered.as_deref())
            .and_then(|block_id| layout.block(block_id));

        if !scene.page_readonly
            && let Some(block) = handle_block
            && let Some(target) = effective_drag_handle_rect(scene, block)
        {
            let stretch = self.handle_stretch_progress(now_ms);
            let (container, grabber) =
                drag_handle_stretch_geometry(block, target, stretch, dragging || self.handle_hot);

            // `+` quick-insert button immediately outside the drag handle (hidden while dragging).
            if !dragging
                && viewport.intersects(&target)
                && let Some(plus_rect) = add_block_button_rect(
                    target,
                    scene.geometry.column_x,
                    scene.window.0,
                    direction,
                )
                && viewport.intersects(&plus_rect)
            {
                let add_id = block.block_id.clone();
                let hover_bg = palette.hover;
                let mut plus = place(viewport.to_local(&plus_rect))
                    .id(SharedString::from(format!("add-block-{}", block.block_id)))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit(cx, move |_: &ClickEvent| {
                        OverlayEvent::AddBlockBelow(add_id.clone())
                    }))
                    .child(icon("PlusIcon", 14.0, palette.icon));
                if viewport.fully_visible(&plus_rect) {
                    plus = plus
                        .snapshot(
                            ui::snap_id!("overlay.add_block_button"),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        )
                        .snapshot_text(block.block_id.clone());
                }
                elements.push(plus.into_any_element());
            }

            if viewport.intersects(&container) {
                let block_id = block.block_id.clone();
                let grabber_r = 1.0 + 3.0 * stretch;
                let theme = palette.theme;
                let hot_color = theme
                    .css_var("--affine-v2-icon-secondary")
                    .unwrap_or(palette.icon);
                let grip_color = if dragging || self.handle_hot {
                    hot_color
                } else {
                    palette.placeholder
                };

                let hit_rect = clip_drag_handle_to_gutter(container, block.rect(), direction);
                let grip = div()
                    .absolute()
                    .left(px(grabber.x - container.x))
                    .top(px(grabber.y - container.y))
                    .w(px(grabber.w))
                    .h(px(grabber.h))
                    .rounded(px(grabber_r))
                    .bg(grip_color);
                let on_press = cx.listener(move |view, ev: &MouseDownEvent, window, cx| {
                    view.dispatch_overlay(
                        OverlayEvent::DragHandlePress {
                            block_id: block_id.clone(),
                            anchor: (f32::from(ev.position.x), f32::from(ev.position.y)),
                        },
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                });
                let clipped = (hit_rect.x - container.x).abs() > 1e-3
                    || (hit_rect.w - container.w).abs() > 1e-3;
                let mut outer = place(viewport.to_local(&container));
                if viewport.fully_visible(&container) {
                    outer = outer
                        .snapshot(
                            ui::snap_id!("overlay.drag_handle"),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        )
                        .snapshot_focused(dragging)
                        .snapshot_text(block.block_id.clone());
                }
                let attach_hit = |el: ui::Div| {
                    let el = el
                        .id("drag-handle")
                        .on_mouse_down(MouseButton::Left, on_press);
                    if dragging {
                        el.cursor_grabbing()
                    } else {
                        el.cursor_grab()
                    }
                };
                let element = if clipped {
                    let hit_layer = attach_hit(
                        div()
                            .absolute()
                            .left(px(hit_rect.x - container.x))
                            .top(px(0.0))
                            .w(px(hit_rect.w))
                            .h(px(hit_rect.h)),
                    );
                    outer.child(grip).child(hit_layer).into_any_element()
                } else {
                    attach_hit(outer).child(grip).into_any_element()
                };
                elements.push(element);
            }
        }
    }

    /// Paint active drag-and-marquee layers above block controls: the 3 px drop indicator
    /// (100 ms transition, suppressed on no-op), the floating drag ghost, and the Page-margin
    /// marquee selection box.
    pub(super) fn push_active_drag_layers(
        &self,
        scene: &OverlayScene<'_>,
        viewport: PageViewport,
        palette: &Palette,
        now_ms: f64,
        elements: &mut Vec<AnyElement>,
    ) {
        // 3 px square-cornered drop indicator with 100 ms smooth transition; never painted on no-op.
        if let Some(slot) = self.tree_drop_target()
            && self.drag.as_ref().is_some_and(|d| {
                d.moved
                    && !scene
                        .snapshot
                        .root
                        .as_ref()
                        .is_some_and(|root| slot.is_noop_for(root, &d.dragged_ids))
            })
        {
            let (ix, iy, iw) = self.drop_indicator_motion.map_or(
                (
                    slot.indicator_world_x,
                    slot.indicator_world_y,
                    slot.indicator_world_width,
                ),
                |m| m.value_at(now_ms),
            );
            let line = FlowRect::new(
                ix,
                iy - DROP_INDICATOR_THICKNESS / 2.0,
                iw.max(0.0),
                DROP_INDICATOR_THICKNESS,
            );
            if viewport.intersects(&line) {
                let mut element = place(viewport.to_local(&line)).bg(palette.brand);
                if viewport.fully_visible(&line) {
                    element = element.snapshot(
                        ui::snap_id!("overlay.drop_indicator"),
                        Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                    );
                }
                elements.push(element.into_any_element());
            }
        }

        // Semi-transparent floating block summary preview tracking the pointer during block drag.
        if let Some(drag) = self.drag.as_ref().filter(|d| d.moved)
            && let Some((sx, sy)) = drag.pointer_screen
        {
            let raw_text = scene
                .snapshot
                .block(&drag.block_id)
                .and_then(block_text)
                .map_or("", |rt| rt.plain.as_str());
            let trimmed = raw_text.trim();
            let first_line = trimmed.lines().next().unwrap_or("").trim();
            let summary = if first_line.is_empty() {
                Key::EditorBlockDragBlock.t(scene.locale).to_string()
            } else {
                first_line.to_string()
            };
            let count = drag.dragged_ids.len();
            let ghost_w = 248.0_f32;
            let ghost_h = 36.0_f32;
            let gx = (sx + 14.0).clamp(4.0, (scene.window.0 - ghost_w - 4.0).max(4.0));
            let top_offset = (scene.window.1 - viewport.height - scene.bottom_inset).max(0.0);
            let max_gy = (viewport.height - ghost_h - 4.0).max(4.0);
            let below_gy = sy - top_offset + 14.0;
            let gy = if below_gy + ghost_h > viewport.height - 4.0 {
                (sy - top_offset - ghost_h - 14.0).clamp(4.0, max_gy)
            } else {
                below_gy.clamp(4.0, max_gy)
            };
            let mut ghost = div()
                .absolute()
                .left(px(gx.round()))
                .top(px(gy.round()))
                .w(px(ghost_w))
                .h(px(ghost_h))
                .px(px(10.0))
                .rounded(px(8.0))
                .bg(palette.background.opacity(0.92))
                .border_1()
                .border_color(palette.brand.opacity(0.65))
                .flex()
                .items_center()
                .gap(px(6.0))
                .snapshot(ui::snap_id!("overlay.block_drag_ghost"), None)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_primary.opacity(0.9))
                        .truncate()
                        .child(summary),
                );
            if count > 1 {
                ghost = ghost.child(
                    div()
                        .flex_none()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(10.0))
                        .bg(palette.brand)
                        .text_size(px(10.0))
                        .text_color(palette.on_accent)
                        .child(i18n::editor_block_drag_count(scene.locale, &count)),
                );
            }
            elements.push(ghost.into_any_element());
        }

        // Page-margin marquee selection rectangle (`PageDraggingArea`).
        if let Some(marquee) = self.marquee.as_ref().filter(|m| m.active) {
            let rect = marquee.world_rect();
            if rect.w > 1.0 && rect.h > 1.0 && viewport.intersects(&rect) {
                let mut box_el = place(viewport.to_local(&rect))
                    .rounded(px(2.0))
                    .bg(palette.hover)
                    .border_1()
                    .border_color(palette.brand.opacity(0.45));
                if viewport.fully_visible(&rect) {
                    box_el = box_el.snapshot(
                        ui::snap_id!("overlay.page_marquee"),
                        Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                    );
                }
                elements.push(box_el.into_any_element());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, HashMap};

    use blocksuite_playground_doc::{
        read::{BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText},
        schema::{ListType, ParagraphType},
    };
    use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions};

    use super::*;
    use crate::block_flow::{BlockFlow, FlowBlock, FlowInput, FormFactor, page_geometry};

    fn node(id: &str, content: BlockContent, children: Vec<BlockNode>) -> BlockNode {
        BlockNode {
            id: id.to_string(),
            flavour: String::new(),
            version: None,
            content,
            props: BTreeMap::new(),
            children,
        }
    }

    fn text(id: &str) -> RichText {
        RichText {
            plain: id.to_string(),
            delta: vec![y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(id.to_string()),
                format: None,
            }],
        }
    }

    fn paragraph(id: &str, kind: ParagraphType, children: Vec<BlockNode>) -> BlockNode {
        let content = BlockContent::Paragraph {
            kind,
            text: text(id),
            collapsed: false,
            text_align: None,
        };
        node(id, content, children)
    }

    fn list(id: &str, children: Vec<BlockNode>) -> BlockNode {
        let content = BlockContent::List {
            kind: ListType::Bulleted,
            checked: false,
            collapsed: false,
            text: text(id),
            order: None,
            numbered_index: None,
            text_align: None,
        };
        node(id, content, children)
    }

    fn callout(id: &str, children: Vec<BlockNode>) -> BlockNode {
        let content = BlockContent::Callout {
            icon: "💡".to_string(),
            text: text(""),
            background_color: None,
        };
        node(id, content, children)
    }

    #[test]
    fn callout_blocks_use_outer_callout_drag_handle_and_other_blocks_keep_their_own() {
        let text_paragraph = |id: &str, children| paragraph(id, ParagraphType::Text, children);
        let mut blocks: Vec<BlockNode> = (0..300)
            .map(|index| text_paragraph(&format!("flat-{index}"), vec![]))
            .collect();
        blocks.push(callout(
            "outer",
            vec![
                text_paragraph("outer-p", vec![text_paragraph("outer-p-child", vec![])]),
                list("outer-l", vec![list("outer-l-child", vec![])]),
                callout(
                    "inner",
                    vec![
                        text_paragraph("inner-p", vec![]),
                        list("inner-l", vec![list("inner-l-child", vec![])]),
                    ],
                ),
            ],
        ));
        blocks.push(paragraph(
            "quote",
            ParagraphType::Quote,
            vec![text_paragraph("quote-child", vec![])],
        ));
        blocks.extend((0..12).rev().fold(Vec::new(), |children, depth| {
            vec![list(&format!("deep-{depth}"), children)]
        }));
        let note = node(
            "note",
            BlockContent::Note {
                display_mode: NoteDisplayMode::Both,
                xywh: String::new(),
                background: serde_json::Value::Null,
                hidden: false,
            },
            blocks,
        );
        let snapshot = PageSnapshot {
            doc_id: "doc:handle".to_string(),
            surface_ref_registration: Default::default(),
            root: Some(node(
                "page",
                BlockContent::Page {
                    title: text("Handles"),
                },
                vec![note],
            )),
            detached: vec![],
            lookup: Default::default(),
        };

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let (titles, images, local_collapsed) = (BTreeMap::new(), HashMap::new(), BTreeSet::new());
        for direction in [Direction::Ltr, Direction::Rtl] {
            for window_width in [1280.0_f32, 320.0] {
                let geometry = page_geometry(window_width);
                let input = FlowInput {
                    typography: Default::default(),
                    snapshot: &snapshot,
                    width: geometry.column_width,
                    theme: crate::theme::PlaygroundTheme::Light,
                    page_titles: &titles,
                    images: &images,
                    pdf_previews: None,
                    doc_directory: None,
                    equation_draft: None,
                    env_rev: 0,
                    direction,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    default_code_line_numbers: None,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                };
                let layout = std::rc::Rc::new(app.update(|cx| {
                    win.update(cx, |_, window, _| BlockFlow::new().layout(&input, window))
                        .expect("layout")
                }));
                let scene = OverlayScene {
                    snapshot: &snapshot,
                    surface_ref_owner: None,
                    layout: &layout,
                    geometry,
                    window: (window_width, 800.0),
                    pane_origin: point(px(0.0), px(0.0)),
                    bottom_inset: 0.0,
                    bottom_toolbar_inset: 0.0,
                    scroll_y: 0.0,
                    direction,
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
                    selected_callout_block: None,
                    selected_latex_block: None,
                    selected_embed_block: None,
                    selection: None,
                    selection_inside_callout: false,
                    screen_transform: None,
                    suppress_floating_format_buttons: false,
                    page_readonly: false,
                    local_collapsed: &local_collapsed,
                    topbar_height: crate::TOPBAR_HEIGHT,
                    audio_ui: None,
                };
                let case = format!("{direction:?} at {window_width} px");
                assert_eq!(layout.blocks.len(), 1 + 300 + 9 + 2 + 12, "{case}");
                let own_rect = |block: &FlowBlock| {
                    drag_handle_rect(block, geometry.column_x, window_width, direction)
                };
                let outer_x = own_rect(layout.block("outer").expect("outer Callout"))
                    .expect("handle of the outer Callout")
                    .x;
                let bits =
                    |rect: Option<FlowRect>| rect.map(|r| [r.x, r.y, r.w, r.h].map(f32::to_bits));
                let mut in_callout = 0;
                for block in &layout.blocks {
                    // Each block in a Callout, also in a nested one, has the handle x of the
                    // outer Callout. Each other block keeps the handle of its own indent level.
                    let mut expected = own_rect(block);
                    if block.block_id.starts_with("outer-") || block.block_id.starts_with("inner") {
                        expected = expected.map(|rect| FlowRect { x: outer_x, ..rect });
                        in_callout += 1;
                    }
                    assert_eq!(
                        bits(effective_drag_handle_rect(&scene, block)),
                        bits(expected),
                        "{case}: block {}",
                        block.block_id
                    );
                }
                assert_eq!(in_callout, 8, "{case}");
                if window_width > 1000.0 {
                    let x_of = |id: &str| own_rect(layout.block(id).expect("block")).map(|r| r.x);
                    assert_ne!(x_of("outer-l-child"), Some(outer_x), "{case}");
                    assert_ne!(x_of("deep-11"), x_of("deep-0"), "{case}");
                }
            }
        }
    }

    #[test]
    fn drag_handle_stretch_stays_within_block_bounds_for_images_and_tall_blocks() {
        use blocksuite_playground_doc::read::TextAlign;

        let make_image = |id: &str, w: f64, h: f64, align: Option<TextAlign>| {
            node(
                id,
                BlockContent::Image {
                    source_id: format!("src-{id}"),
                    caption: String::new(),
                    width: Some(w),
                    height: Some(h),
                    text_align: align,
                },
                vec![],
            )
        };
        let code_block = node(
            "code",
            BlockContent::Code {
                text: "line 1\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8".into(),
                language: "rust".into(),
                caption: String::new(),
                wrap: false,
            },
            vec![],
        );
        let divider_block = node("div", BlockContent::Divider, vec![]);
        let note = node(
            "note",
            BlockContent::Note {
                display_mode: NoteDisplayMode::Both,
                xywh: String::new(),
                background: serde_json::Value::Null,
                hidden: false,
            },
            vec![
                paragraph("p-single", ParagraphType::Text, vec![]),
                make_image("img-center-tall", 600.0, 360.0, Some(TextAlign::Center)),
                make_image("img-left-tall", 420.0, 280.0, Some(TextAlign::Left)),
                make_image("img-right-short", 180.0, 64.0, Some(TextAlign::Right)),
                make_image("img-ultra-short", 180.0, 8.0, Some(TextAlign::Center)),
                code_block,
                paragraph("quote", ParagraphType::Quote, vec![]),
                divider_block,
            ],
        );
        let snapshot = PageSnapshot {
            doc_id: "doc:stretch".into(),
            surface_ref_registration: Default::default(),
            root: Some(node(
                "page",
                BlockContent::Page {
                    title: text("Stretch"),
                },
                vec![note],
            )),
            detached: vec![],
            lookup: Default::default(),
        };

        let platform = HeadlessPlatform::new(1280, 900, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let (titles, images, local_collapsed) = (BTreeMap::new(), HashMap::new(), BTreeSet::new());

        for direction in [Direction::Ltr, Direction::Rtl] {
            let geometry = page_geometry(1280.0);
            let input = FlowInput {
                typography: Default::default(),
                snapshot: &snapshot,
                width: geometry.column_width,
                theme: crate::theme::PlaygroundTheme::Light,
                page_titles: &titles,
                images: &images,
                pdf_previews: None,
                doc_directory: None,
                equation_draft: None,
                env_rev: 0,
                direction,
                locale: ui_i18n::Locale::En,
                form_factor: FormFactor::Desktop,
                default_code_line_numbers: None,
                utc_offset_minutes: 0,
                utc_offset_at: None,
            };
            let layout = std::rc::Rc::new(app.update(|cx| {
                win.update(cx, |_, window, _| BlockFlow::new().layout(&input, window))
                    .expect("layout")
            }));
            let scene = OverlayScene {
                snapshot: &snapshot,
                surface_ref_owner: None,
                layout: &layout,
                geometry,
                window: (1280.0, 900.0),
                pane_origin: point(px(0.0), px(0.0)),
                bottom_inset: 0.0,
                bottom_toolbar_inset: 0.0,
                scroll_y: 120.0,
                direction,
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
                selected_callout_block: None,
                selected_latex_block: None,
                selected_embed_block: None,
                selection: None,
                selection_inside_callout: false,
                screen_transform: None,
                suppress_floating_format_buttons: false,
                page_readonly: false,
                local_collapsed: &local_collapsed,
                topbar_height: crate::TOPBAR_HEIGHT,
                audio_ui: None,
            };

            let cases: [(&str, f32); 8] = [
                ("p-single", 16.0),
                ("img-center-tall", 16.0),
                ("img-left-tall", 16.0),
                ("img-right-short", 16.0),
                ("img-ultra-short", 16.0),
                ("code", 16.0),
                ("quote", 36.0),
                ("div", 16.0),
            ];
            for (id, inset) in cases {
                let block = layout.block(id).expect("block in layout");
                let rect = block.rect();
                let target = effective_drag_handle_rect(&scene, block).expect("handle target");

                let (c0, g0) = drag_handle_stretch_geometry(block, target, 0.0, false);
                assert_eq!(
                    c0, target,
                    "{direction:?} {id}: rest container equals target"
                );
                let (c0_active, _) = drag_handle_stretch_geometry(block, target, 0.0, true);
                let expected_container = FlowRect::new(
                    target.x,
                    target.y.min(rect.y),
                    target.w,
                    target.bottom().max(rect.bottom()) - target.y.min(rect.y),
                );
                assert_eq!(
                    c0_active, expected_container,
                    "{direction:?} {id}: active container covers full block height unioned with target"
                );
                assert!((g0.w - DRAG_GRABBER_WIDTH).abs() < 1e-4);
                assert!((g0.h - DRAG_GRABBER_HEIGHT.min(rect.h.max(1.0))).abs() < 1e-4);
                assert!(
                    g0.y >= rect.y - 0.5 && g0.bottom() <= rect.bottom() + 0.5,
                    "{direction:?} {id}: rest grabber [{}, {}] escapes block [{}, {}]",
                    g0.y,
                    g0.bottom(),
                    rect.y,
                    rect.bottom(),
                );

                for stretch in [0.5_f32, 1.0_f32] {
                    let (container, grabber) =
                        drag_handle_stretch_geometry(block, target, stretch, true);
                    assert!(
                        grabber.y >= rect.y - 0.5 && grabber.bottom() <= rect.bottom() + 0.5,
                        "{direction:?} {id} stretch={stretch}: grabber [{}, {}] escapes block [{}, {}]",
                        grabber.y,
                        grabber.bottom(),
                        rect.y,
                        rect.bottom(),
                    );
                    assert!(
                        container.y <= target.y + 1e-4
                            && container.bottom() >= target.bottom() - 1e-4
                            && container.y <= grabber.y + 1e-4
                            && container.bottom() >= grabber.bottom() - 1e-4,
                        "{direction:?} {id} stretch={stretch}: container must cover target and grabber",
                    );
                }

                let (_, g1) = drag_handle_stretch_geometry(block, target, 1.0, true);
                let rest_h = DRAG_GRABBER_HEIGHT.min(rect.h.max(1.0));
                let expected_h = (rect.h - inset).max(rest_h).min(rect.h.max(1.0));
                let expected_y = rect.y + (rect.h - expected_h) * 0.5;
                assert!(
                    (g1.w - DRAG_GRABBER_HOT_WIDTH).abs() < 1e-4
                        && (g1.h - expected_h).abs() < 1e-4
                        && (g1.y - expected_y).abs() < 1e-4,
                    "{direction:?} {id}: stretched grabber mismatch: got {g1:?}, expected y={expected_y} h={expected_h}",
                );
            }
        }
    }

    #[test]
    fn drag_handle_hit_rect_clips_block_overlap_in_ltr_and_rtl() {
        let todo = node(
            "todo-1",
            BlockContent::List {
                kind: ListType::Todo,
                text: text("Check narrow gutter hit rect"),
                checked: false,
                collapsed: false,
                order: None,
                numbered_index: None,
                text_align: None,
            },
            Vec::new(),
        );
        let note = node(
            "note",
            BlockContent::Note {
                display_mode: NoteDisplayMode::Both,
                xywh: String::new(),
                background: serde_json::Value::Null,
                hidden: false,
            },
            vec![todo],
        );
        let snapshot = PageSnapshot {
            doc_id: "doc:narrow-gutter".to_string(),
            surface_ref_registration: Default::default(),
            root: Some(node(
                "page",
                BlockContent::Page {
                    title: text("Narrow gutter"),
                },
                vec![note],
            )),
            detached: Vec::new(),
            lookup: Default::default(),
        };

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let (titles, images, local_collapsed) = (BTreeMap::new(), HashMap::new(), BTreeSet::new());

        for direction in [Direction::Ltr, Direction::Rtl] {
            for window_width in [500.0_f32, 1280.0_f32] {
                let geometry = page_geometry(window_width);
                let input = FlowInput {
                    typography: Default::default(),
                    snapshot: &snapshot,
                    width: geometry.column_width,
                    theme: crate::theme::PlaygroundTheme::Light,
                    page_titles: &titles,
                    images: &images,
                    pdf_previews: None,
                    doc_directory: None,
                    equation_draft: None,
                    env_rev: 0,
                    direction,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    default_code_line_numbers: None,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                };
                let layout = std::rc::Rc::new(app.update(|cx| {
                    win.update(cx, |_, window, _| BlockFlow::new().layout(&input, window))
                        .expect("layout")
                }));
                let scene = OverlayScene {
                    snapshot: &snapshot,
                    surface_ref_owner: None,
                    layout: &layout,
                    geometry,
                    window: (window_width, 800.0),
                    pane_origin: point(px(0.0), px(0.0)),
                    bottom_inset: 0.0,
                    bottom_toolbar_inset: 0.0,
                    scroll_y: 0.0,
                    direction,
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
                    selected_callout_block: None,
                    selected_latex_block: None,
                    selected_embed_block: None,
                    selection: None,
                    selection_inside_callout: false,
                    screen_transform: None,
                    suppress_floating_format_buttons: false,
                    page_readonly: false,
                    local_collapsed: &local_collapsed,
                    topbar_height: crate::TOPBAR_HEIGHT,
                    audio_ui: None,
                };
                let block = layout.block("todo-1").expect("todo-1");
                let rect = block.rect();
                let hit = drag_handle_hit_rect(&scene, block).expect("hit rect");
                let target = effective_drag_handle_rect(&scene, block).expect("target rect");
                let (container, _) = drag_handle_stretch_geometry(block, target, 0.0, false);
                let mounted_hit = clip_drag_handle_to_gutter(container, rect, direction);
                let case = format!("{direction:?} at {window_width}px");
                assert_eq!(
                    (mounted_hit.x, mounted_hit.w),
                    (hit.x, hit.w),
                    "{case}: mounted press hit must match hover hit x/width"
                );
                match direction {
                    Direction::Ltr => {
                        assert!(
                            hit.right() <= rect.x + 1e-4,
                            "{case}: hit {hit:?} must not overlap block left {}",
                            rect.x
                        );
                        assert!(
                            hit.w >= 20.0 - 1e-4,
                            "{case}: gutter hit width must stay reachable: {hit:?}"
                        );
                        assert!(
                            !hit.contains(rect.x + 0.5, rect.y + 12.0),
                            "{case}: checkbox left edge must not mark handle_hot"
                        );
                        assert!(
                            hit.contains(hit.x + hit.w * 0.5, rect.y + 12.0),
                            "{case}: gutter center must mark handle_hot"
                        );
                    }
                    Direction::Rtl => {
                        assert!(
                            hit.x >= rect.right() - 1e-4,
                            "{case}: hit {hit:?} must not overlap block right {}",
                            rect.right()
                        );
                        assert!(
                            hit.w >= 20.0 - 1e-4,
                            "{case}: gutter hit width must stay reachable: {hit:?}"
                        );
                        assert!(
                            !hit.contains(rect.right() - 0.5, rect.y + 12.0),
                            "{case}: checkbox right edge must not mark handle_hot"
                        );
                        assert!(
                            hit.contains(hit.x + hit.w * 0.5, rect.y + 12.0),
                            "{case}: gutter center must mark handle_hot"
                        );
                    }
                }

                // Degenerate zero-gutter geometry keeps the unclipped 24 px hit rect reachable.
                if (window_width - 500.0).abs() < 1e-3 {
                    let degen_scene = OverlayScene {
                        geometry: crate::block_flow::PageGeometry {
                            column_x: 0.0,
                            column_width: rect.w,
                            ..geometry
                        },
                        window: (rect.w, 800.0),
                        ..scene
                    };
                    let degen_hit =
                        drag_handle_hit_rect(&degen_scene, block).expect("degenerate hit");
                    assert_eq!(
                        degen_hit.w, DRAG_HANDLE_SIZE,
                        "{direction:?} degenerate zero-gutter must keep full 24 px hit width"
                    );
                }
            }
        }
    }
}
