//! The `More` menu of `overlay.embed_toolbar`: the block clipboard rows, then `Delete`.

use ui::{AnyElement, Context, prelude::*};

use crate::{block_flow::FlowRect, theme::Palette};

use super::EmbedToolbarAction;
use super::{
    BlockCopyRow, MenuActionVariant, OverlayEvent, OverlayHost, OverlayScene, Overlays,
    POPOVER_EDGE_MARGIN, Placement, TOOLBAR_CHROME_BORDER, TOOLBAR_MENU_ICON, TOOLBAR_MENU_MIN_W,
    TOOLBAR_MENU_PADDING, TOOLBAR_MENU_ROW_H, block_copy_rows, dismiss_submenu_outside, icon,
    menu_horizontal_separator, place_popover, toolbar_dropdown_panel, toolbar_menu_row,
};

impl Overlays {
    /// Build the `More` dropdown under the toolbar at `rect` for `block_id`.
    pub(super) fn render_embed_more_menu<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        rect: FlowRect,
        block_id: &str,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> AnyElement {
        let rows = block_copy_rows(scene);
        let menu_h = (2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER)
            + (rows.len() + 1) as f32 * TOOLBAR_MENU_ROW_H
            + 9.0)
            .round();
        let anchor = self.toolbar_bounds.anchor(
            "embed",
            "embed-tb-more",
            rect,
            TOOLBAR_MENU_MIN_W,
            scene.direction,
        );
        let menu_placed = place_popover(
            anchor,
            (TOOLBAR_MENU_MIN_W, menu_h),
            scene.popover_viewport(),
            Placement::BelowStart,
            4.0,
            POPOVER_EDGE_MARGIN,
        );
        self.embed_submenu_rect = Some(menu_placed.rect);
        let mut panel = toolbar_dropdown_panel(
            "embed-more-menu",
            menu_placed.rect,
            1.0,
            true,
            ui::snap_id!("overlay.embed_toolbar.more_menu"),
            "overlay.embed_toolbar",
            palette,
        );
        for row in rows {
            let (suffix, label, icon_name) = row.label();
            let action = match row {
                BlockCopyRow::Copy => EmbedToolbarAction::Copy,
                BlockCopyRow::CopyAsMarkdown => EmbedToolbarAction::CopyAsMarkdown,
                BlockCopyRow::CopyLinkToBlock => EmbedToolbarAction::CopyLinkToBlock,
                BlockCopyRow::Duplicate => EmbedToolbarAction::Duplicate,
            };
            panel = panel.child(toolbar_menu_row(
                format!("embed-more-{suffix}"),
                ui::snap_id!("overlay.embed_toolbar.more.{suffix}"),
                "overlay.embed_toolbar.more_menu",
                label,
                icon(icon_name, TOOLBAR_MENU_ICON, palette.icon).into_any_element(),
                false,
                MenuActionVariant::Normal,
                true,
                OverlayEvent::EmbedToolbarAction {
                    block_id: block_id.to_owned(),
                    action,
                },
                palette,
                cx,
            ));
        }
        panel = panel.child(menu_horizontal_separator(palette));
        panel = panel.child(toolbar_menu_row(
            "embed-more-delete",
            ui::snap_id!("overlay.embed_toolbar.more.delete"),
            "overlay.embed_toolbar.more_menu",
            "Delete",
            icon("DeleteIcon", TOOLBAR_MENU_ICON, palette.icon).into_any_element(),
            false,
            MenuActionVariant::Destructive,
            true,
            OverlayEvent::EmbedToolbarAction {
                block_id: block_id.to_owned(),
                action: EmbedToolbarAction::Delete,
            },
            palette,
            cx,
        ));
        dismiss_submenu_outside(panel, rect, cx).into_any_element()
    }
}
