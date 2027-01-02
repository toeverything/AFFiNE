mod audio;
mod controls;
mod geometry;
mod handle;
mod media_controls;
#[cfg(test)]
mod table_tests;

pub use audio::{AudioControlHitRects, AudioHitSpace};
pub use geometry::{
    BlockSelectionVisualItem, SelectionGeometryWork, TextSelectionStyle,
    block_selection_visual_items, block_selection_visual_rects, block_text, block_text_spans,
    bounding_rect, find_parent, selection_geometry_work, text_selection_rects,
};
pub(super) use geometry::{
    add_block_button_rect, caret_world_rect, drag_handle_rect, emit, emit_bar_scroll, emit_val,
    hover_block, icon, place, text_len,
};
pub(super) use handle::drag_handle_hit_rect;

use blocksuite_playground_doc::{read::BlockContent, schema::ListType};
use ui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, SharedString, Window, canvas,
    point, prelude::*, px, size,
};

use crate::{
    block_flow::{
        FlowKind, FlowRect, PAGE_SURFACE_ID, PagePaint, TableCellHit, TableCells,
        heading_marker_rect_for_direction, paint_chevron,
    },
    rich_text::DecorationKind,
    theme::Palette,
};

use super::*;

/// Writes its text only when something formats it, so snapshot text costs nothing in builds
/// without element snapshots.
struct LazyDisplay<F>(F);

impl<F: Fn(&mut std::fmt::Formatter<'_>) -> std::fmt::Result> std::fmt::Display for LazyDisplay<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (self.0)(f)
    }
}

fn table_cell_candidates(
    cells: &TableCells,
    table: FlowRect,
    viewport: PageViewport,
    scale_factor: f32,
) -> &[TableCellHit] {
    if scale_factor >= 1.0 && viewport.height > 0.0 {
        // Allow for rounding when the final intersection adds the table origin to each cell.
        let roundoff = 2.0
            * f32::EPSILON
            * (table.y.abs() + table.h.abs() + viewport.scroll_y.abs() + viewport.height);
        let top = viewport.scroll_y - table.y - roundoff;
        let bottom = viewport.scroll_y + viewport.height - table.y + roundoff;
        &cells[cells.in_band(top, bottom)]
    } else {
        cells
    }
}

impl Overlays {
    /// Build what the overlays draw inside the page viewport, in the viewport element's
    /// coordinates and above every block: block controls, the drag handle and the drop
    /// indicator. Also returns the per-block paint state of the frame.
    pub fn page_layer<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> (PagePaint, Vec<AnyElement>) {
        self.reconcile(scene, now_ms);
        if self.in_flight(now_ms) {
            window.request_animation_frame();
        }

        let mut paint = PagePaint::default();
        for (block_id, motion) in &self.chevrons {
            paint.blocks.entry(block_id.clone()).or_default().chevron =
                Some(motion.value_at(now_ms) as f32);
        }
        crate::block_flow::FlowLayout::for_each_initial_code_scroll_block(
            scene.layout,
            |block, code| {
                if !self.code_scroll.contains_key(&block.block_id) {
                    paint
                        .blocks
                        .entry(block.block_id.clone())
                        .or_default()
                        .code_scroll_x = code.initial_x;
                }
            },
        );
        for (block_id, scroll) in &self.code_scroll {
            paint
                .blocks
                .entry(block_id.clone())
                .or_default()
                .code_scroll_x = *scroll;
        }

        let direction = scene.direction;
        let touch = scene.is_touch || scene.form_factor.is_touch_form_factor();
        let viewport = scene.page_viewport();
        let layout = scene.layout;
        let mut elements = Vec::new();

        self.push_drag_source_feedback(scene, viewport, palette, now_ms, &mut elements);
        self.push_gutter_handle(scene, viewport, palette, now_ms, cx, &mut elements);

        let hover_filled = palette
            .theme
            .css_var("--affine-hover-color-filled")
            .unwrap_or(palette.background_secondary);
        for block in crate::block_flow::FlowLayout::blocks_intersecting_y(
            layout,
            viewport.scroll_y,
            viewport.scroll_y + viewport.height,
        ) {
            let rect = block.rect();
            if !viewport.intersects(&rect) {
                continue;
            }
            let hovered = self.hovered.as_deref() == Some(block.block_id.as_str());
            if block.has_gutter_chevron {
                let own_marker = block.body.chevron();
                let turning = paint
                    .blocks
                    .get(&block.block_id)
                    .and_then(|state| state.chevron);
                let touch_heading = touch
                    && matches!(block.body.kind, FlowKind::Paragraph(kind) if kind.heading_level().is_some());
                if own_marker.is_some() || hovered || touch_heading || turning.is_some() {
                    let line_height = block
                        .body
                        .text
                        .as_ref()
                        .map_or(0.0, |text| text.layout.line_height());
                    let marker = heading_marker_rect_for_direction(line_height, rect.w, direction);
                    let target = FlowRect::new(
                        rect.x + marker.x + (marker.w - CONTROL_HIT_SIZE) / 2.0,
                        rect.y + marker.y + (marker.h - CONTROL_HIT_SIZE) / 2.0,
                        CONTROL_HIT_SIZE,
                        CONTROL_HIT_SIZE,
                    );
                    let mut hitbox = viewport.to_local(&target);
                    let glyph_x = hitbox.x + (CONTROL_HIT_SIZE - marker.w) / 2.0;
                    if touch_heading && scene.screen_transform.is_none() {
                        hitbox.x = hitbox.x.clamp(0.0, (scene.window.0 - hitbox.w).max(0.0));
                    }
                    let event = OverlayEvent::ToggleCollapsed(block.block_id.clone());
                    let hover_bg = palette.hover;
                    let mut element = place(hitbox)
                        .id(SharedString::from(format!("collapse-{}", block.block_id)))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(emit(cx, move |_: &ClickEvent| event.clone()));
                    if viewport.fully_visible(&target) {
                        element = element.snapshot(
                            ui::snap_id!("{}.collapse", block.snapshot_id()),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        );
                    }
                    if own_marker.is_none() {
                        let progress = turning.unwrap_or(1.0);
                        let color = palette.icon;
                        let inset = (CONTROL_HIT_SIZE - marker.w) / 2.0;
                        let glyph_inset_x = (glyph_x - hitbox.x).max(0.0);
                        element = element.child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, window, cx| {
                                    let glyph = ui::Bounds::new(
                                        point(
                                            bounds.origin.x + px(glyph_inset_x),
                                            bounds.origin.y + px(inset),
                                        ),
                                        size(px(marker.w), px(marker.h)),
                                    );
                                    paint_chevron(glyph, progress, color, window, cx);
                                },
                            )
                            .size_full(),
                        );
                    }
                    elements.push(element.into_any_element());
                }
            }
            match block.body.kind {
                FlowKind::List(kind @ (ListType::Todo | ListType::Toggle)) => {
                    let Some(prefix) = block.body.prefix else {
                        continue;
                    };
                    let target_x = match direction {
                        ui::Direction::Ltr => rect.x,
                        ui::Direction::Rtl => rect.right() - CONTROL_HIT_SIZE,
                    };
                    let target = FlowRect::new(
                        target_x,
                        rect.y + prefix.y + (prefix.h - CONTROL_HIT_SIZE) / 2.0,
                        CONTROL_HIT_SIZE,
                        CONTROL_HIT_SIZE,
                    );
                    let (suffix, event) = match kind {
                        ListType::Todo => (
                            "checkbox",
                            OverlayEvent::ToggleChecked(block.block_id.clone()),
                        ),
                        _ => (
                            "toggle",
                            OverlayEvent::ToggleCollapsed(block.block_id.clone()),
                        ),
                    };
                    let mut element = place(viewport.to_local(&target))
                        .id(SharedString::from(format!("{suffix}-{}", block.block_id)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                    if !(kind == ListType::Todo && scene.page_readonly) {
                        element = element
                            .cursor_pointer()
                            .on_click(emit(cx, move |_: &ClickEvent| event.clone()));
                    }
                    if viewport.fully_visible(&target) {
                        element = element.snapshot(
                            ui::snap_id!("{}.{suffix}", block.snapshot_id()),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        );
                    }
                    elements.push(element.into_any_element());
                    if kind == ListType::Todo && !scene.page_readonly {
                        self.push_todo_burst(
                            &block.block_id,
                            target,
                            viewport,
                            palette,
                            now_ms,
                            &mut elements,
                        );
                    }
                }
                FlowKind::Code => {
                    self.push_code_toolbar(
                        block,
                        rect,
                        scene,
                        viewport,
                        palette,
                        hover_filled,
                        now_ms,
                        cx,
                        &mut elements,
                    );
                    self.push_block_hscrollbar(
                        block,
                        hovered,
                        scene,
                        viewport,
                        window.scale_factor(),
                        palette,
                        cx,
                        &mut elements,
                    );
                }
                FlowKind::Database => self.push_block_hscrollbar(
                    block,
                    hovered,
                    scene,
                    viewport,
                    window.scale_factor(),
                    palette,
                    cx,
                    &mut elements,
                ),
                FlowKind::Image => self.push_image_controls(
                    block,
                    rect,
                    scene,
                    viewport,
                    palette,
                    cx,
                    &mut elements,
                ),
                FlowKind::Latex => {
                    if scene.page_readonly {
                        continue;
                    }
                    let initial = scene
                        .snapshot
                        .root
                        .as_ref()
                        .and_then(|root| find_parent(root, &block.block_id))
                        .and_then(|(parent, idx)| parent.children.get(idx))
                        .and_then(|node| match &node.content {
                            BlockContent::Latex { latex } => Some(latex.clone()),
                            _ => None,
                        })
                        .unwrap_or_default();
                    let already_selected =
                        scene.selected_latex_block == Some(block.block_id.as_str());
                    let select_ev = OverlayEvent::SelectBlock(block.block_id.clone());
                    let open_ev = OverlayEvent::OpenEquationEditor {
                        target: EquationTarget::Block {
                            block_id: block.block_id.clone(),
                        },
                        initial,
                    };
                    let hover_bg = palette.hover;
                    let mut element = place(viewport.to_local(&rect))
                        .id(SharedString::from(format!("latex-{}", block.block_id)))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(emit(cx, move |ev: &ClickEvent| {
                            if already_selected || ev.click_count() >= 2 {
                                open_ev.clone()
                            } else {
                                select_ev.clone()
                            }
                        }));
                    if hovered {
                        element = element.bg(hover_bg);
                    }
                    elements.push(element.into_any_element());
                }
                FlowKind::Bookmark => self.push_bookmark_controls(
                    block,
                    rect,
                    scene,
                    viewport,
                    palette,
                    cx,
                    &mut elements,
                ),
                FlowKind::Callout => self.push_callout_controls(
                    block,
                    rect,
                    scene,
                    viewport,
                    palette,
                    cx,
                    &mut elements,
                ),
                FlowKind::Table => {
                    self.push_block_hscrollbar(
                        block,
                        hovered,
                        scene,
                        viewport,
                        window.scale_factor(),
                        palette,
                        cx,
                        &mut elements,
                    );
                    // Only element snapshots read the cell text, so the table lookup runs on the
                    // first formatted cell and never in a build without snapshots.
                    let table_cells = std::cell::OnceCell::new();
                    let table_scroll_x = self.code_scroll_x(&block.block_id);
                    let vis_left = rect.x;
                    let vis_right = rect.right();
                    for cell in table_cell_candidates(
                        &block.body.table_cells,
                        rect,
                        viewport,
                        window.scale_factor(),
                    ) {
                        let raw_target = cell.rect.translated(rect.x - table_scroll_x, rect.y);
                        let left = raw_target.x.max(vis_left);
                        let right = raw_target.right().min(vis_right);
                        if right <= left {
                            continue;
                        }
                        let target = FlowRect::new(left, raw_target.y, right - left, raw_target.h);
                        if !viewport.intersects(&target) {
                            continue;
                        }
                        let (bid, rid, cid) = (
                            block.block_id.clone(),
                            cell.row_id.clone(),
                            cell.column_id.clone(),
                        );
                        let mut element = place(viewport.to_local(&target))
                            .id(SharedString::from(format!("table-cell-{bid}-{rid}-{cid}")))
                            .cursor(ui::CursorStyle::IBeam)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view: &mut V, ev: &MouseDownEvent, w, cx| {
                                    cx.stop_propagation();
                                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                                    view.dispatch_overlay(
                                        OverlayEvent::TableCellMouseDown {
                                            block_id: bid.clone(),
                                            row_id: rid.clone(),
                                            column_id: cid.clone(),
                                            screen_pos: pos,
                                            click_count: ev.click_count,
                                            shift: ev.modifiers.shift,
                                        },
                                        w,
                                        cx,
                                    );
                                }),
                            );
                        if viewport.fully_visible(&target) {
                            element = element
                                .snapshot(
                                    ui::snap_id!(
                                        "{}.cell.{}.{}",
                                        block.snapshot_id(),
                                        cell.row_id,
                                        cell.column_id
                                    ),
                                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                                )
                                .snapshot_text(format_args!(
                                    "{}",
                                    LazyDisplay(|f: &mut std::fmt::Formatter<'_>| {
                                        let cells = table_cells.get_or_init(|| {
                                            scene.snapshot.block(&block.block_id).and_then(|n| {
                                                match &n.content {
                                                    BlockContent::Table(t) => Some(&t.cells),
                                                    _ => None,
                                                }
                                            })
                                        });
                                        let key = (cell.row_id.clone(), cell.column_id.clone());
                                        match cells.and_then(|cells| cells.get(&key)) {
                                            Some(c) => f.write_str(&c.text.plain),
                                            None => Ok(()),
                                        }
                                    })
                                ));
                        }
                        elements.push(element.into_any_element());
                    }
                }
                FlowKind::Attachment => {
                    let selected = scene.selected_attachment_block == Some(block.block_id.as_str());
                    let can_open_pdf_viewer = block.body.pdf_controls().is_some()
                        || scene.snapshot.block(&block.block_id).is_some_and(|n| {
                            matches!(
                                &n.content,
                                blocksuite_playground_doc::read::BlockContent::Attachment {
                                    name,
                                    mime_type,
                                    source_id,
                                    ..
                                } if !source_id.is_empty()
                                    && blocksuite_playground_doc::read::is_pdf_attachment(
                                        name, mime_type,
                                    )
                            )
                        });
                    if viewport.intersects(&rect) {
                        let bid = block.block_id.clone();
                        let mut card = place(viewport.to_local(&rect))
                            .id(SharedString::from(format!(
                                "attachment-card-{}",
                                block.block_id
                            )))
                            .cursor_pointer()
                            .when(selected, |el| {
                                el.rounded(px(8.0)).border_2().border_color(palette.brand)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, ev: &MouseDownEvent, w, cx| {
                                    cx.stop_propagation();
                                    let event = if can_open_pdf_viewer && ev.click_count >= 2 {
                                        OverlayEvent::PdfViewer(PdfViewerEvent::Open {
                                            block_id: bid.clone(),
                                        })
                                    } else {
                                        OverlayEvent::SelectAttachmentBlock(bid.clone())
                                    };
                                    view.dispatch_overlay(event, w, cx);
                                }),
                            );
                        if viewport.fully_visible(&rect) {
                            card = card
                                .snapshot(
                                    ui::snap_id!("{}.attachment_card", block.snapshot_id()),
                                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                                )
                                .snapshot_focused(selected);
                        }
                        elements.push(card.into_any_element());
                    }
                    if let Some(audio) = block.body.audio_controls() {
                        self.push_audio_controls(
                            block,
                            rect,
                            audio,
                            scene,
                            viewport,
                            palette,
                            window,
                            cx,
                            &mut elements,
                        );
                    }
                    if let Some(pdf) = block.body.pdf_controls() {
                        let expand_hit = |r: FlowRect| -> FlowRect {
                            if scene.is_touch || scene.form_factor.is_touch_form_factor() {
                                let pad = ((44.0 - r.w).max(0.0) / 2.0).round();
                                FlowRect::new(
                                    r.x - pad,
                                    r.y - pad,
                                    r.w + 2.0 * pad,
                                    r.h + 2.0 * pad,
                                )
                            } else {
                                r
                            }
                        };
                        let prev_disabled = pdf.page_index == 0;
                        let next_disabled =
                            pdf.page_count == 0 || pdf.page_index + 1 >= pdf.page_count;
                        let controls = [
                            (
                                "pdf_prev",
                                pdf.prev,
                                prev_disabled,
                                OverlayEvent::AttachmentPdfPage {
                                    block_id: block.block_id.clone(),
                                    delta: -1,
                                },
                                "Prev",
                            ),
                            (
                                "pdf_next",
                                pdf.next,
                                next_disabled,
                                OverlayEvent::AttachmentPdfPage {
                                    block_id: block.block_id.clone(),
                                    delta: 1,
                                },
                                "Next",
                            ),
                            (
                                "pdf_peek",
                                pdf.peek,
                                false,
                                OverlayEvent::PdfViewer(PdfViewerEvent::Open {
                                    block_id: block.block_id.clone(),
                                }),
                                "CenterPeek",
                            ),
                        ];
                        for (suffix, local_rect, disabled, event, label) in controls {
                            let target = expand_hit(local_rect).translated(rect.x, rect.y);
                            if !viewport.intersects(&target) {
                                continue;
                            }
                            let mut element = place(viewport.to_local(&target))
                                .id(SharedString::from(format!("{suffix}-{}", block.block_id)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                            if !disabled {
                                element = element
                                    .cursor_pointer()
                                    .on_click(emit(cx, move |_: &ClickEvent| event.clone()));
                            }
                            if viewport.fully_visible(&target) {
                                element = element
                                    .snapshot(
                                        ui::snap_id!("{}.{suffix}", block.snapshot_id()),
                                        Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                                    )
                                    .snapshot_text(label);
                            }
                            elements.push(element.into_any_element());
                        }
                    }
                }
                FlowKind::EmbedLinkedDoc | FlowKind::EmbedSyncedDoc => {
                    if let Some(page_id) =
                        scene
                            .snapshot
                            .block(&block.block_id)
                            .and_then(|n| match &n.content {
                                BlockContent::EmbedLinkedDoc { page_id, .. }
                                | BlockContent::EmbedSyncedDoc { page_id, .. } => {
                                    Some(page_id.clone())
                                }
                                _ => None,
                            })
                    {
                        let card_rect =
                            FlowRect::new(rect.x, rect.y, rect.w, block.body.content_height());
                        let selected = scene.selected_embed_block == Some(block.block_id.as_str());
                        let deleted_synced = block.body.deleted_embed_card;
                        let select_ev = OverlayEvent::SelectBlock(block.block_id.clone());
                        let open_ev = OverlayEvent::OpenEmbedDoc { page_id };
                        let page_readonly = scene.page_readonly;
                        let hovered_synced = matches!(block.body.kind, FlowKind::EmbedSyncedDoc)
                            && !deleted_synced
                            && self.hovered.as_deref() == Some(block.block_id.as_str());
                        let ring = super::chrome_primary_border(palette);
                        let mut element = place(viewport.to_local(&card_rect))
                            .id(SharedString::from(format!("embed-doc-{}", block.block_id)))
                            .rounded(px(8.0))
                            .cursor_pointer()
                            .when(selected, |el| el.border_1().border_color(ring))
                            .when(!selected && hovered_synced, |el| {
                                el.border_1().border_color(palette.border)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(emit(cx, move |ev: &ClickEvent| {
                                if !deleted_synced && (ev.click_count() >= 2 || page_readonly) {
                                    open_ev.clone()
                                } else {
                                    select_ev.clone()
                                }
                            }));
                        if !selected
                            && matches!(block.body.kind, FlowKind::EmbedSyncedDoc)
                            && !deleted_synced
                        {
                            let border = palette.border;
                            element = element
                                .hover(move |s| s.rounded(px(8.0)).border_1().border_color(border));
                        }
                        if viewport.fully_visible(&card_rect) {
                            element = element
                                .snapshot(
                                    ui::snap_id!("{}.embed_card", block.snapshot_id()),
                                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                                )
                                .snapshot_focused(selected);
                        }
                        elements.push(element.into_any_element());
                    }
                }
                FlowKind::SurfaceRef => {
                    // A click selects the block, also on a read-only page
                    // (`surface-ref-block.ts` `_handleClick`). Exclude any caption below the card.
                    let card_rect =
                        FlowRect::new(rect.x, rect.y, rect.w, block.body.content_height());
                    let event = OverlayEvent::SelectBlock(block.block_id.clone());
                    let element = place(viewport.to_local(&card_rect))
                        .id(SharedString::from(format!(
                            "surface-ref-{}",
                            block.block_id
                        )))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(emit(cx, move |_: &ClickEvent| event.clone()));
                    elements.push(element.into_any_element());
                }
                FlowKind::ExternalEmbed => {
                    self.push_external_embed_controls(
                        block,
                        rect,
                        scene,
                        viewport,
                        cx,
                        &mut elements,
                    );
                }
                _ => {}
            }
            if !scene.page_readonly
                && let Some(slot) = block.body.caption_slot.as_ref()
            {
                let cap_world = slot.rect.translated(rect.x, rect.y);
                let cap_rect = FlowRect::new(
                    cap_world.x.round(),
                    cap_world.y.round(),
                    cap_world.w.round().max(CONTROL_HIT_SIZE),
                    cap_world.h.round().max(CONTROL_HIT_SIZE),
                );
                if viewport.intersects(&cap_rect) {
                    let bid = block.block_id.clone();
                    let mut cap = place(viewport.to_local(&cap_rect))
                        .id(SharedString::from(format!(
                            "block-caption-{}",
                            block.block_id
                        )))
                        .cursor(ui::CursorStyle::IBeam)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view: &mut V, ev: &MouseDownEvent, w, cx| {
                                cx.stop_propagation();
                                view.dispatch_overlay(
                                    OverlayEvent::CaptionMouseDown {
                                        block_id: bid.clone(),
                                        screen_pos: (
                                            f32::from(ev.position.x),
                                            f32::from(ev.position.y),
                                        ),
                                        click_count: ev.click_count,
                                        shift: ev.modifiers.shift,
                                    },
                                    w,
                                    cx,
                                );
                            }),
                        );
                    if viewport.fully_visible(&cap_rect) {
                        cap = cap.snapshot(
                            ui::snap_id!("{}.caption", block.snapshot_id()),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        );
                    }
                    elements.push(cap.into_any_element());
                }
            }
            if let Some(body_text) = &block.body.text {
                let is_desktop = scene.form_factor == crate::block_flow::FormFactor::Desktop;
                for (deco_idx, deco) in body_text.layout.decorations().iter().enumerate() {
                    let chip_rect = FlowRect::new(
                        rect.x + body_text.x + f32::from(deco.bounds.origin.x),
                        rect.y + body_text.y + f32::from(deco.bounds.origin.y),
                        f32::from(deco.bounds.size.width),
                        f32::from(deco.bounds.size.height),
                    );
                    if !viewport.intersects(&chip_rect) {
                        continue;
                    }
                    match &deco.kind {
                        DecorationKind::LatexChip(latex) if !scene.page_readonly => {
                            let event = OverlayEvent::OpenEquationEditor {
                                target: EquationTarget::Inline {
                                    block_id: block.block_id.clone(),
                                    utf16_offset: deco.source_utf16.start,
                                },
                                initial: latex.clone(),
                            };
                            let hover_bg = palette.hover;
                            let element = place(viewport.to_local(&chip_rect))
                                .id(SharedString::from(format!(
                                    "inline-latex-{}-{}-{deco_idx}",
                                    block.block_id, deco.source_utf16.start
                                )))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(emit(cx, move |_: &ClickEvent| event.clone()));
                            elements.push(element.into_any_element());
                        }
                        DecorationKind::Link(_) if is_desktop => {
                            let element = place(viewport.to_local(&chip_rect))
                                .id(SharedString::from(format!(
                                    "inline-link-hover-{}-{}-{deco_idx}",
                                    block.block_id, deco.source_utf16.start
                                )))
                                .cursor_pointer();
                            elements.push(element.into_any_element());
                        }
                        DecorationKind::ReferenceChip(_) if is_desktop => {
                            let hover_bg = palette.hover;
                            let border_hot = palette.icon;
                            let element = place(viewport.to_local(&chip_rect))
                                .id(SharedString::from(format!(
                                    "inline-ref-hover-{}-{}-{deco_idx}",
                                    block.block_id, deco.source_utf16.start
                                )))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(move |s| {
                                    s.bg(hover_bg).border_b_1().border_color(border_hot)
                                });
                            elements.push(element.into_any_element());
                        }
                        _ => {}
                    }
                }
            }
        }

        self.push_active_drag_layers(scene, viewport, palette, now_ms, &mut elements);

        (paint, elements)
    }
}
