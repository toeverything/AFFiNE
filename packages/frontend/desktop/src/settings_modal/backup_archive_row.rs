use ui::{
    Div, ElementId, Entity, FontWeight, InteractiveElement, ParentElement, Stateful, Styled, div,
    px, svg,
};
use ui_tokens::{
    ThemeMode,
    icons::{self, IconDef},
};

use super::{
    MODAL_ID,
    backup_page::{
        BackupDeletePrompt, BackupPanelState, ButtonUi, PREFIX, display_name, message_row, row,
        start_restore,
    },
    controls::{FocusStop, focus_stop_named},
    i18n::BackupStrings,
    navigation::bind_action,
    property_row::menu_panel,
    workspace_profile::workspace_avatar_for_id,
};
use crate::{
    DesktopFlexExt as _,
    doc_store::ArchivedWorkspace,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds},
    sidebar::popover::measure_trigger,
    workbench::DesktopShellView,
};

pub(super) struct ArchiveRows<'a> {
    pub(super) theme: ThemeMode,
    pub(super) strings: &'static BackupStrings,
    pub(super) import: &'static str,
    pub(super) state: &'a Entity<BackupPanelState>,
    pub(super) prompt: &'a Entity<BackupDeletePrompt>,
    pub(super) shell: &'a Entity<DesktopShellView>,
    pub(super) busy: bool,
}

impl ArchiveRows<'_> {
    pub(super) fn render(
        &self,
        ui: &mut ButtonUi<'_>,
        index: usize,
        item: ArchivedWorkspace,
        formatted_date: String,
        restoring: Option<&str>,
    ) -> Stateful<Div> {
        let palette = ui.palette;
        let title = display_name(&item, self.strings);
        let avatar_id = item
            .original_workspace_id
            .as_deref()
            .unwrap_or(&item.archive_id);
        let avatar =
            workspace_avatar_for_id(avatar_id, &title, None, ui.app).render(32.0, 4.0, palette);
        let date = message_row(
            ui::snap_id!("{PREFIX}.item.{index}.deleted"),
            self.strings.deleted_on.replace("{date}", &formatted_date),
            12.0,
            palette.text_secondary,
        );
        let subtitle = if restoring == Some(item.archive_id.as_str()) {
            self.strings.restoring.to_owned()
        } else {
            item.formatted_size()
        };
        let row_bounds = ui
            .window
            .use_keyed_state(
                ("backup-row-anchor", ui::hash(&item.archive_id)),
                ui.app,
                |_, _| TriggerBounds::default(),
            )
            .read(ui.app)
            .clone();
        let opener_id = ("backup-archive-row", ui::hash(&item.archive_id));
        let stop = (!self.busy)
            .then(|| focus_stop_named(ElementId::from(opener_id), ui.stops, ui.window, ui.app));
        let actions = self.menu(ui, index, &item, row_bounds.clone());
        let more = div()
            .id(("backup-archive-more", index))
            .snapshot(ui::snap_id!("{PREFIX}.item.{index}.more"), Some(MODAL_ID))
            .snapshot_focused(
                stop.as_ref()
                    .is_some_and(|stop| stop.handle.is_focused(ui.window)),
            )
            .relative()
            .size(px(28.0))
            .flex()
            .items_center()
            .justify_center()
            .child(measure_trigger(row_bounds))
            .child(
                svg()
                    .data(icons::MORE_VERTICAL.svg.as_bytes())
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
            );
        let meta = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .min_w_0()
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .child(title.clone()),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(palette.text_secondary)
                    .truncate()
                    .child(subtitle.clone()),
            );
        let row = row(12.0)
            .id(opener_id)
            .snapshot(ui::snap_id!("{PREFIX}.item.{index}"), Some(MODAL_ID))
            .snapshot_text(format!("{title}\n{subtitle}"))
            .justify_between()
            .min_h(px(52.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .child(row(12.0).flex_1().min_w_0().child(avatar).child(meta))
            .child(
                row(8.0)
                    .flex_shrink(0.0)
                    .child(date)
                    .child(more)
                    .children(actions),
            );
        let Some(stop) = stop else {
            return row;
        };
        let focus = stop.handle.clone();
        let menu_state = self.state.clone();
        let id = item.archive_id;
        bind_action(
            row.cursor_pointer()
                .hover(move |style| style.bg(palette.hover_color))
                .focus_visible(move |style| style.bg(palette.hover_color)),
            stop,
            ui.window,
            move |_, app| {
                menu_state.update(app, |state, cx| {
                    let open = state.menu.as_ref().is_some_and(|(open, _)| open == &id);
                    state.menu = (!open).then(|| (id.clone(), focus.clone()));
                    cx.notify();
                });
            },
        )
    }

    fn menu(
        &self,
        ui: &mut ButtonUi<'_>,
        index: usize,
        item: &ArchivedWorkspace,
        bounds: TriggerBounds,
    ) -> Option<AnchoredOverlay> {
        let (_, opener) = self
            .state
            .read(ui.app)
            .menu
            .clone()
            .filter(|(id, _)| !self.busy && id == &item.archive_id)?;
        let state = self.state.clone();
        let shell = self.shell.downgrade();
        let archive = item.clone();
        let strings = self.strings;
        let restore = menu_item(ui, index, "restore", self.import, icons::LOCAL_WORKSPACE);
        let restore = bind_action(restore.0, restore.1, ui.window, move |window, app| {
            BackupPanelState::close_menu(&state, window, app);
            if let Some(shell) = shell.upgrade() {
                start_restore(strings, &archive, &state, &shell, window, app);
            }
        });
        let (state, prompt, archive) = (self.state.clone(), self.prompt.clone(), item.clone());
        let delete = menu_item(ui, index, "delete", strings.delete, icons::DELETE);
        let delete = bind_action(delete.0, delete.1, ui.window, move |window, app| {
            BackupPanelState::close_menu(&state, window, app);
            BackupDeletePrompt::open_with(&prompt, archive.clone(), opener.clone(), window, app);
        });
        let panel = menu_panel("backup-actions-menu", self.theme, ui.palette)
            .child(restore)
            .child(delete);
        let state = self.state.clone();
        Some(
            AnchoredOverlay::for_trigger(bounds, OverlayPlacement::End, panel).on_dismiss(
                move |window, app| {
                    BackupPanelState::close_menu(&state, window, app);
                },
            ),
        )
    }
}

fn menu_item(
    ui: &mut ButtonUi<'_>,
    index: usize,
    action: &'static str,
    label: &'static str,
    icon: IconDef,
) -> (Stateful<Div>, FocusStop) {
    let palette = ui.palette;
    let id = ElementId::from((action, index));
    let stop = focus_stop_named(id.clone(), ui.stops, ui.window, ui.app);
    let danger = action == "delete";
    let color = if danger {
        palette.danger
    } else {
        palette.text_primary
    };
    let item = row(8.0)
        .id(id)
        .snapshot(
            ui::snap_id!("{PREFIX}.item.{index}.{action}"),
            Some(MODAL_ID),
        )
        .snapshot_text(label)
        .rounded(px(4.0))
        .p(px(4.0))
        .cursor_pointer()
        .text_color(color)
        .hover(move |style| style.bg(palette.hover_color))
        .focus_visible(move |style| style.bg(palette.hover_color))
        .child(
            svg()
                .data(icon.svg.as_bytes())
                .size(px(20.0))
                .text_color(color),
        )
        .child(div().flex_1().min_w_0().truncate().child(label));
    (item, stop)
}
