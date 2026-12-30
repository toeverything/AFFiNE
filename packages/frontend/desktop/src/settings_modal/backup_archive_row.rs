use affine_i18n::Key;
use ui::{
    Div, ElementId, Entity, FontWeight, InteractiveElement, ParentElement, Stateful, Styled, div,
    px, svg,
};
use ui_i18n::Locale;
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
    navigation::bind_action,
    property_row::menu_panel,
    workspace_profile::WorkspaceAvatar,
};
use crate::{
    DesktopFlexExt as _,
    doc_store::ArchivedWorkspace,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds},
    sidebar::popover::measure_trigger,
    widgets::menu_item::{apply_menu_row_hover, menu_row_icon},
    workbench::DesktopShellView,
};

pub(super) struct ArchiveRows<'a> {
    pub(super) theme: ThemeMode,
    pub(super) locale: Locale,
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
        let title = display_name(&item, self.locale);
        let avatar = WorkspaceAvatar::new(&title, None).render(32.0, 4.0, palette);
        let (deleted_date, deleted_time) = formatted_date
            .split_once(' ')
            .unwrap_or((&formatted_date, ""));
        let date = message_row(
            ui::snap_id!("{PREFIX}.item.{index}.deleted"),
            affine_i18n::settings_backup_deleted_on(self.locale, &deleted_date, &deleted_time),
            12.0,
            palette.text_secondary,
        );
        let subtitle = if restoring == Some(item.archive_id.as_str()) {
            Key::SettingsBackupRestoring.t(self.locale).to_owned()
        } else {
            item.formatted_size()
        };
        let (more_bounds, row_bounds) = ui
            .window
            .use_keyed_state(
                ("backup-row-anchor", ui::hash(&item.archive_id)),
                ui.app,
                |_, _| (TriggerBounds::default(), TriggerBounds::default()),
            )
            .read(ui.app)
            .clone();
        let opener_id = ("backup-archive-row", ui::hash(&item.archive_id));
        let stop = (!self.busy)
            .then(|| focus_stop_named(ElementId::from(opener_id), ui.stops, ui.window, ui.app));
        let actions = self.menu(ui, index, &item, (more_bounds.clone(), row_bounds.clone()));
        let more = div()
            .id(("backup-archive-more", index))
            .snapshot(
                ui::snap_id!("{PREFIX}.item.{index}.more"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_focused(
                stop.as_ref()
                    .is_some_and(|stop| stop.handle.is_focused(ui.window)),
            )
            .relative()
            .size(px(28.0))
            .flex()
            .items_center()
            .justify_center()
            .child(measure_trigger(more_bounds))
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
            .snapshot(
                ui::snap_id!("{PREFIX}.item.{index}"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_text(ui::snap_id!("{title}\n{subtitle}"))
            .justify_between()
            .min_h(px(52.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .relative()
            .child(measure_trigger(row_bounds))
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
        (more_bounds, row_bounds): (TriggerBounds, TriggerBounds),
    ) -> Option<AnchoredOverlay> {
        let (_, opener) = self
            .state
            .read(ui.app)
            .menu
            .clone()
            .filter(|(id, _)| !self.busy && id == &item.archive_id)?;
        let state = self.state.clone();
        let escape_state = self.state.clone();
        let shell = self.shell.downgrade();
        let archive = item.clone();
        let locale = self.locale;
        let restore = menu_item(ui, index, "restore", self.import, icons::LOCAL_WORKSPACE);
        let restore = bind_action(restore.0, restore.1, ui.window, move |window, app| {
            BackupPanelState::close_menu(&state, window, app);
            if let Some(shell) = shell.upgrade() {
                start_restore(locale, &archive, &state, &shell, window, app);
            }
        });
        let (state, prompt, archive) = (self.state.clone(), self.prompt.clone(), item.clone());
        let delete = menu_item(
            ui,
            index,
            "delete",
            Key::SettingsBackupDelete.t(locale),
            icons::DELETE,
        );
        let delete = bind_action(delete.0, delete.1, ui.window, move |window, app| {
            BackupPanelState::close_menu(&state, window, app);
            BackupDeletePrompt::open_with(&prompt, archive.clone(), opener.clone(), window, app);
        });
        let panel = menu_panel("backup-actions-menu", self.theme, ui.palette)
            .child(restore)
            .child(delete);
        let state = self.state.clone();
        Some(
            AnchoredOverlay::for_trigger(more_bounds, OverlayPlacement::End, panel)
                .ignore_bounds(row_bounds)
                .dismiss_layer("settings-backup-menu-layer", move |window, app| {
                    BackupPanelState::close_menu(&escape_state, window, app);
                })
                .on_dismiss(move |window, app| {
                    BackupPanelState::close_menu(&state, window, app);
                }),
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
    let group = "backup-archive-action";
    let item = apply_menu_row_hover(
        row(8.0)
            .id(id)
            .snapshot(
                ui::snap_id!("{PREFIX}.item.{index}.{action}"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_text(label)
            .rounded(px(4.0))
            .p(px(4.0))
            .cursor_pointer()
            .text_color(palette.text_primary),
        group,
        true,
        danger,
        palette,
    )
    .focus_visible(move |style| style.bg(palette.hover_color))
    .child(menu_row_icon(
        icon.svg.as_bytes(),
        20.0,
        palette.text_secondary,
        group,
        danger,
        palette,
    ))
    .child(div().flex_1().min_w_0().truncate().child(label));
    (item, stop)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use ui::{MouseMoveEvent, PlatformInput, point};
    use ui_tokens::ThemeMode;

    use super::super::{Page, tests::Session};
    use crate::{
        doc_store::{ArchiveFuture, ArchivedWorkspace, RestoredWorkspace, WorkspaceArchivePort},
        palette_for,
    };

    struct Archive;

    impl WorkspaceArchivePort for Archive {
        fn list_archived_workspaces(&self) -> ArchiveFuture<'_, Vec<ArchivedWorkspace>> {
            Box::pin(async {
                Ok(vec![ArchivedWorkspace {
                    archive_id: "archive".into(),
                    original_workspace_id: None,
                    name: "Travel notes".into(),
                    archived_at_ms: 1_796_688_000_000,
                    doc_count: 1,
                    file_size_bytes: 4096,
                }])
            })
        }

        fn restore_archived_workspace<'a>(
            &'a self,
            _: &'a str,
        ) -> ArchiveFuture<'a, RestoredWorkspace> {
            Box::pin(async { unreachable!() })
        }

        fn delete_archived_workspace_permanently<'a>(
            &'a self,
            _: &'a str,
        ) -> ArchiveFuture<'a, ()> {
            Box::pin(async { unreachable!() })
        }
    }

    #[test]
    fn backup_menu_toggles_from_the_whole_row_and_colors_delete_only_on_hover() {
        const ROW: &str = "desktop.settings.backup.item.0";
        const DELETE: &str = "desktop.settings.backup.item.0.delete";
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let ui = Session::new(1280, 800, theme);
            ui.shell(|view, _, cx| {
                view.state.store.set_archive_port(Rc::new(Archive));
                cx.notify();
            });
            ui.window.request_frame();
            ui.click(Page::Backup.id());
            ui.run_until_parked();
            let row = ui.bounds(ROW);
            let left = point(row.origin.x + super::px(24.0), row.center().y);
            let has_delete =
                || ui.shell(|_, window, _| window.frame_snapshot().elements.contains_key(DELETE));
            ui.click_point(left);
            assert!(has_delete());
            ui.click_point(left);
            assert!(!has_delete());
            ui.click_point(left);
            let delete = ui.bounds(DELETE);
            let palette = palette_for(theme);
            let colors = || {
                ui.shell(|_, window, _| {
                    let scene = window.rendered_scene();
                    let inside =
                        |x: f32, y: f32| delete.contains(&point(super::px(x), super::px(y)));
                    let icon = scene
                        .monochrome_sprites
                        .iter()
                        .find(|sprite| {
                            let center = sprite.bounds.center();
                            sprite.bounds.size.width.0 == 20.0 && inside(center.x.0, center.y.0)
                        })
                        .expect("delete icon");
                    let tint = scene.quads.iter().any(|quad| {
                        let center = quad.bounds.center();
                        inside(center.x.0, center.y.0)
                            && quad.background == palette.danger_soft.into()
                    });
                    (icon.color, tint)
                })
            };
            assert_eq!(colors(), (palette.text_secondary, false));
            ui.window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: delete.center(),
                    pressed_button: None,
                    modifiers: Default::default(),
                }));
            ui.run_until_parked();
            assert_eq!(colors(), (palette.danger, true));
        }
    }
}
