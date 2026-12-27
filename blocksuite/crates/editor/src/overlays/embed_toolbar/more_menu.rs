//! The `More` menu of `overlay.embed_toolbar`: the block clipboard rows, then `Delete`.

use ui::{AnyElement, Context, prelude::*};

use crate::{block_flow::FlowRect, i18n::Key, theme::Palette};

use super::EmbedToolbarAction;
use super::{
    BlockCopyRow, MENU_ICON_SIZE, MeasuredOverlayRect, MenuActionVariant, OverlayEvent,
    OverlayHost, OverlayScene, Overlays, TOOLBAR_MENU_MIN_W, TriggerKey, block_copy_rows,
    dismiss_submenu_outside, icon, measured_toolbar_dropdown_body, menu_horizontal_separator,
    mount_measured_dropdown, toolbar_menu_icon, toolbar_menu_row,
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
    ) -> Option<AnyElement> {
        let Some(trigger) = self
            .trigger_bounds
            .take(&TriggerKey::ToolbarButton("embed", "embed-tb-more"))
        else {
            self.close_block_submenu();
            return None;
        };
        self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
        let vp = scene.popover_viewport();
        let rows = block_copy_rows(scene);
        let mut panel = measured_toolbar_dropdown_body(
            "embed-more-menu",
            TOOLBAR_MENU_MIN_W,
            vp,
            1.0,
            true,
            ui::snap_id!("overlay.embed_toolbar.more_menu"),
            ui::snap_id!("overlay.embed_toolbar"),
            palette,
        );
        for row in rows {
            let (suffix, label, icon_name) = row.label(scene.locale);
            let action = match row {
                BlockCopyRow::Copy => EmbedToolbarAction::Copy,
                BlockCopyRow::CopyAsMarkdown => EmbedToolbarAction::CopyAsMarkdown,
                BlockCopyRow::CopyLinkToBlock => EmbedToolbarAction::CopyLinkToBlock,
                BlockCopyRow::Duplicate => EmbedToolbarAction::Duplicate,
            };
            panel = panel.child(toolbar_menu_row(
                format!("embed-more-{suffix}"),
                ui::snap_id!("overlay.embed_toolbar.more.{suffix}"),
                ui::snap_id!("overlay.embed_toolbar.more_menu"),
                label,
                icon(icon_name, MENU_ICON_SIZE, palette.icon).into_any_element(),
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
            ui::snap_id!("overlay.embed_toolbar.more_menu"),
            Key::EditorCommonDelete.t(scene.locale),
            toolbar_menu_icon(
                &ui_tokens::icons::DELETE,
                MenuActionVariant::Destructive,
                palette,
            ),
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
        Some(mount_measured_dropdown(
            dismiss_submenu_outside(panel, rect, cx),
            trigger,
            TOOLBAR_MENU_MIN_W,
            vp,
            scene.direction,
            true,
            std::rc::Rc::clone(&self.block_submenu_measure),
        ))
    }
}
