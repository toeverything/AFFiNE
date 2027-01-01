//! Screen-space overlay elements and pointer shields for open `affine:database` popovers.

use blocksuite_editor::{
    block_flow::FlowLayout,
    database::{self, DatabasePrim},
};
use ui::{
    AnyElement, BorderStyle, Context, Window, canvas, div, fill, point, prelude::*, px, quad,
};

use crate::{PlaygroundView, database_authoring::DatabaseDragState};

use super::{DatabaseHoverTargetKind, paint_inline_box_elements};

impl PlaygroundView {
    /// Screen-space overlay elements for any open database popover (`ColumnMenu`, `SelectPicker`,
    /// `ToolbarPanel`) plus live `InlineBoxPaint` inside its text input field.
    pub(crate) fn database_popover_elements(
        &self,
        layout: &FlowLayout,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if self.database_record_sheet.is_some() {
            return Vec::new();
        }
        let mut out = if self.mode == crate::PlaygroundMode::Edgeless {
            self.paint_edgeless_inline_box_elements(window, cx)
        } else {
            Vec::new()
        };
        out.extend(self.record_picker_elements(layout, window, cx));
        out
    }

    pub(crate) fn record_picker_elements(
        &self,
        layout: &FlowLayout,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some((block_id, overlay)) = self.database_popover_overlay(layout, window) else {
            return Vec::new();
        };
        let bounds = overlay.bounds;
        let submenu_bounds = overlay.submenu_bounds;
        let move_to_scroll_limit = overlay.move_to_scroll_limit;
        let hover = match self.database_hover.target.as_ref() {
            Some(
                DatabaseHoverTargetKind::PopoverItem { .. }
                | DatabaseHoverTargetKind::PopoverBackground,
            ) => self
                .database_hover
                .last_pointer
                .and_then(|(x, y)| overlay.target_at(x, y)),
            _ => None,
        };
        let hovered_item = match hover {
            Some(database::PopoverTarget::Item(index)) => overlay.hits.get(index),
            _ => None,
        };
        let hovered_item_rect = hovered_item
            .filter(|hit| {
                !matches!(
                    hit.kind,
                    database::DatabaseAuthoringHitKind::SelectToggleOption { .. }
                        | database::DatabaseAuthoringHitKind::SelectCreateOption { .. }
                        | database::DatabaseAuthoringHitKind::SelectSaveOption { .. }
                        | database::DatabaseAuthoringHitKind::SelectDeleteOption { .. }
                )
            })
            .map(|hit| hit.rect);
        let cursor = match hover {
            Some(database::PopoverTarget::Input) => Some(ui::CursorStyle::IBeam),
            Some(database::PopoverTarget::Background) => Some(ui::CursorStyle::Arrow),
            _ => hovered_item.map(|hit| {
                database::database_authoring_hit_cursor(
                    &hit.kind,
                    self.is_database_block_write_readonly(&block_id),
                )
            }),
        };
        let prims = overlay.prims;
        let overlay_snapshots = overlay.snapshots;
        let palette = self.theme.palette();
        let (dx, dy) = self.view_window_offset();
        let mut out = Vec::new();

        // Over a record peek, a press outside the popover closes only the popover, never the peek.
        if self.database_record_sheet.is_some() {
            out.push(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        ui::MouseButton::Left,
                        cx.listener(|this, _: &ui::MouseDownEvent, window, cx| {
                            if let Some(block) = this
                                .database_record_sheet
                                .as_ref()
                                .map(|s| s.block_id.clone())
                            {
                                this.finish_database_inline_session(
                                    crate::overlays::InlineTargetEnd::CommitPreedit,
                                    Some(cx),
                                );
                                this.flow
                                    .database_state
                                    .authoring_mut(&block)
                                    .dismiss_popovers();
                                this.sync_database_authoring_input(Some(window), cx);
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .into_any_element(),
            );
        }

        // Snapshot anchor + pointer shield so clicks inside the popover (or its open submenu)
        // never fall through to underlying block horizontal scrollbars or page controls.
        for (idx, rect) in [Some(bounds), overlay.submenu_bounds]
            .into_iter()
            .flatten()
            .enumerate()
        {
            let scroll_block = block_id.clone();
            let mut shield = div()
                .absolute()
                .left(px(rect.x - dx))
                .top(px(rect.y - dy))
                .w(px(rect.w))
                .h(px(rect.h))
                .occlude()
                .when_some(cursor, |el, cursor| el.cursor(cursor))
                .on_mouse_move(cx.listener(|this, event: &ui::MouseMoveEvent, window, cx| {
                    let _ = this.database_authoring_mouse_move(event, window, cx);
                }))
                .on_mouse_up(
                    ui::MouseButton::Left,
                    cx.listener(|this, _: &ui::MouseUpEvent, window, cx| {
                        let _ = this.database_authoring_mouse_up(window, cx);
                    }),
                )
                .on_mouse_down(
                    ui::MouseButton::Left,
                    cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                        if this.try_click_database_popover(
                            f32::from(event.position.x),
                            f32::from(event.position.y),
                            window,
                            cx,
                        ) {
                            cx.stop_propagation();
                        }
                    }),
                )
                .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, w, cx| {
                    if move_to_scroll_limit > 0.0 && (idx == 1 || submenu_bounds.is_none()) {
                        let (_, dy) = blocksuite_editor::scroll::wheel_delta(event, rect.h);
                        this.scroll_card_move_submenu(&scroll_block, dy, move_to_scroll_limit, cx);
                    } else {
                        this.try_scroll_database_popover(event, w, cx);
                    }
                    this.refresh_database_hover(w, cx);
                    cx.stop_propagation();
                }));
            if idx == 0 {
                shield = shield.snapshot(ui::snap_id!("overlay.database_popover"), None);
                if self.is_touch_host()
                    && self.database_record_sheet.is_none()
                    && self.has_open_select_popover()
                {
                    // Touch taps send a mouse press. Only the picker on screen can dismiss on that press.
                    shield = shield.on_mouse_down_out(cx.listener(
                        |this, event: &ui::MouseDownEvent, window, cx| {
                            if event.button == ui::MouseButton::Left
                                && this.has_open_select_popover()
                            {
                                this.finish_inline_targets(
                                    crate::overlays::InlineTargetEnd::CommitPreedit,
                                    Some(window),
                                    Some(cx),
                                );
                            }
                        },
                    ));
                }
            }
            out.push(shield.into_any_element());
        }
        let hover_fill_color = palette.hover;
        let group_drop_line = match self.database_drag.as_ref() {
            Some(DatabaseDragState::GroupSettingReorder {
                block_id: drag_bid,
                from_index,
                target_index,
                promoted: true,
                row_rects,
                ..
            }) if drag_bid == &block_id && target_index != from_index => {
                row_rects.iter().find_map(|&(idx, r)| {
                    if idx == *target_index {
                        let y = if target_index < from_index {
                            r.y
                        } else {
                            r.bottom() - 2.0
                        };
                        Some(blocksuite_editor::block_flow::FlowRect::new(
                            r.x, y, r.w, 2.0,
                        ))
                    } else {
                        None
                    }
                })
            }
            _ => None,
        };
        let drop_line_color = palette.brand;
        out.push(
            canvas(
                move |_, _, _| {},
                move |_, _, window, cx| {
                    let origin = point(px(0.0), px(0.0));
                    for (prim_idx, prim) in prims.iter().enumerate() {
                        if prim_idx == 1
                            && let Some(hr) = hovered_item_rect
                            && !submenu_bounds.is_some_and(|r| r.contains(hr.x, hr.y))
                        {
                            window.paint_quad(
                                fill(hr.bounds(origin), hover_fill_color).corner_radii(px(4.0)),
                            );
                        }
                        match prim {
                            DatabasePrim::Quad {
                                rect,
                                fill: bg,
                                border,
                                radius,
                                dashed,
                            } => {
                                let b = rect.bounds(origin);
                                if let Some(border_color) = border {
                                    window.paint_quad(quad(
                                        b,
                                        px(*radius),
                                        bg.unwrap_or(ui::transparent_black()),
                                        px(1.0),
                                        *border_color,
                                        if *dashed {
                                            BorderStyle::Dashed
                                        } else {
                                            BorderStyle::Solid
                                        },
                                    ));
                                } else if let Some(bg) = bg {
                                    window.paint_quad(fill(b, *bg).corner_radii(px(*radius)));
                                }
                                if Some(*rect) == submenu_bounds
                                    && let Some(hr) = hovered_item_rect
                                    && rect.contains(hr.x, hr.y)
                                {
                                    window.paint_quad(
                                        fill(hr.bounds(origin), hover_fill_color)
                                            .corner_radii(px(4.0)),
                                    );
                                }
                            }
                            DatabasePrim::Text { x, y, layout, clip } => {
                                let text_origin = point(px(*x), px(*y));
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
                            DatabasePrim::Rich { x, y, layout, clip } => {
                                let text_origin = point(px(*x), px(*y));
                                match clip {
                                    Some(clip) => window.with_local_paint_mask(
                                        ui::ContentMask {
                                            bounds: clip.bounds(origin),
                                        },
                                        |window| {
                                            layout.paint_at(text_origin, &[], &[], None, window, cx)
                                        },
                                    ),
                                    None => {
                                        layout.paint_at(text_origin, &[], &[], None, window, cx)
                                    }
                                }
                            }
                            DatabasePrim::Icon { rect, icon, color } => {
                                icon.paint(rect.bounds(origin), *color, window, cx);
                            }
                            DatabasePrim::Chevron {
                                rect,
                                collapsed,
                                color,
                            } => {
                                let icon_name = if *collapsed {
                                    "ToggleRightIcon"
                                } else {
                                    "ToggleDownIcon"
                                };
                                let icon = blocksuite_editor::theme::IconPaint::named(icon_name);
                                icon.paint(rect.bounds(origin), *color, window, cx);
                            }
                        }
                    }
                    if let Some(line) = group_drop_line {
                        window.paint_quad(
                            fill(line.bounds(origin), drop_line_color).corner_radii(px(1.0)),
                        );
                    }
                },
            )
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(px(1.0))
            .h(px(1.0))
            .into_any_element(),
        );

        // Live InlineBoxPaint for the popover's text field (ColumnRename / SelectFilter / FilterValue).
        if let Some(input_rect) = overlay.text_input_rect
            && let Some(session) = self.database_input.as_ref()
            && session.target.is_popover_field()
        {
            let (font_size, font_weight) = self.popover_field_font(&session.target);
            let caret_alpha = self.caret_blink_alpha(self.now_ms(cx));
            out.extend(paint_inline_box_elements(
                &session.anchored.input,
                &session.scroll_x,
                &session.laid_cache,
                input_rect.translated(-dx, -dy),
                font_size,
                font_weight,
                &palette,
                caret_alpha,
                None,
                window,
            ));
        }

        if !overlay_snapshots.is_empty() {
            out.extend(ui::harness::snapshot_children(|markers| {
                for node in &overlay_snapshots {
                    let mut el = div()
                        .absolute()
                        .left(px(node.rect.x - dx))
                        .top(px(node.rect.y - dy))
                        .w(px(node.rect.w))
                        .h(px(node.rect.h))
                        .snapshot(
                            ui::snap_id!("overlay.database_popover.{}", node.suffix),
                            Some(ui::snap_id!("overlay.database_popover")),
                        );
                    if let Some(text) = &node.text {
                        el = el.snapshot_text(text.as_str());
                    }
                    if node.focused {
                        el = el.snapshot_focused(true);
                    }
                    markers.push(el.children(node.meta_marker()).into_any_element());
                }
            }));
        }

        out
    }
}
