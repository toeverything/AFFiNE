//! Custom property row and compact button helpers for `Settings -> Workspace -> Properties`.

use std::rc::Rc;

use ui::{
    App, Div, ElementId, Entity, FontWeight, InteractiveElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::icons::{self, IconDef};

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, focus_stop_named},
    i18n::strings_for,
    properties_page::{PropertiesPageState, VISIBILITY_VALUES, can_write_properties, kind_meta},
    text_input::keyed_input,
};
use crate::{DesktopFlexExt, DesktopPalette};

impl SettingsModal {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_custom_property_row(
        &self,
        prop: &affine_store::workspace_db::DocCustomPropertyInfoRow,
        doc_count: usize,
        page_state: &Entity<PropertiesPageState>,
        snapshot: &PropertiesPageState,
        readonly: bool,
        palette: DesktopPalette,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let id = prop.id.clone();
        let id_hash = ui::hash(&id);
        let state = self.shell.read(app).state();
        let t = strings_for(&state.display_language);
        let workspace = state.store.active_workspace().id.clone();
        let (kind_label, icon) = kind_meta(&prop.property_type);
        let display_name = prop
            .name
            .as_deref()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or("Unnamed")
            .to_owned();
        let current_show = prop.show.as_deref().unwrap_or("always-show");
        let is_renaming = !readonly && snapshot.renaming_id.as_deref() == Some(id.as_str());
        let is_deleting = !readonly && snapshot.confirm_delete_id.as_deref() == Some(id.as_str());

        let mut row = div()
            .id(("settings-prop-item", id_hash))
            .snapshot(
                ui::snap_id!("desktop.settings.properties.item.{id}"),
                Some(MODAL_ID),
            )
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(8.0))
            .rounded(px(8.0))
            .bg(palette.bg_surface);

        let mut top_line = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0));

        let mut left = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_w_0()
            .flex_1()
            .child(
                svg()
                    .data(icon.svg.as_bytes())
                    .size(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary),
            );

        if is_renaming {
            let rename_snap = ui::snap_id!("desktop.settings.properties.rename.{id}");
            let rename_input = keyed_input(
                ("settings-prop-rename", id_hash),
                rename_snap,
                &display_name,
                "Property name",
                false,
                palette,
                None,
                None,
                None,
                stops,
                window,
                app,
            );
            let save_rename: Rc<dyn Fn(&mut Window, &mut App)> = {
                let workspace = workspace.clone();
                let shell = self.shell.downgrade();
                let page_state = page_state.clone();
                let prop_id = id.clone();
                let input = rename_input.clone();
                Rc::new(move |_, app| {
                    let next = input.read(app).text().trim().to_owned();
                    if !next.is_empty() {
                        let _ = shell.update(app, |view, cx| {
                            if can_write_properties(view, &workspace)
                                && view.state.store.edit_workspace_custom_property(
                                    &prop_id,
                                    Some(&next),
                                    None,
                                    false,
                                )
                            {
                                view.flush_persistence();
                                cx.notify();
                            }
                        });
                    }
                    page_state.update(app, |state, cx| {
                        state.renaming_id = None;
                        cx.notify();
                    });
                })
            };
            let enter_save = save_rename.clone();
            let cancel_state = page_state.clone();
            rename_input.update(app, |field, _| {
                field.sync(
                    &display_name,
                    false,
                    palette,
                    None,
                    Some(Rc::new(move |_, window, app| enter_save(window, app))),
                    Some(Rc::new(move |_, app| {
                        cancel_state.update(app, |state, cx| {
                            state.renaming_id = None;
                            cx.notify();
                        });
                    })),
                    window,
                );
            });
            let save_btn = small_action_button_dyn(
                ("settings-prop-rename-save", id_hash).into(),
                ui::snap_id!("desktop.settings.properties.rename_save.{id}"),
                t.save,
                true,
                palette,
                stops,
                window,
                app,
                save_rename,
            );
            let cancel_btn = small_action_button_dyn(
                ("settings-prop-rename-cancel", id_hash).into(),
                ui::snap_id!("desktop.settings.properties.rename_cancel.{id}"),
                t.cancel,
                false,
                palette,
                stops,
                window,
                app,
                Rc::new({
                    let page_state = page_state.clone();
                    move |_, app| {
                        page_state.update(app, |state, cx| {
                            state.renaming_id = None;
                            cx.notify();
                        });
                    }
                }),
            );
            left = left
                .child(div().w(px(160.0)).min_w_0().child(rename_input))
                .child(save_btn)
                .child(cancel_btn);
        } else {
            left = left
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(display_name.clone()),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .flex_shrink(0.0)
                        .child(kind_label),
                );
        }

        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .flex_shrink(0.0);
        actions.style().max_size.width = Some(ui::relative(1.0).into());
        if !readonly {
            let mut vis_group = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(2.0))
                .p(px(2.0))
                .rounded(px(6.0))
                .bg(palette.bg_elevated)
                .border_1()
                .border_color(palette.border);
            vis_group.style().max_size.width = Some(ui::relative(1.0).into());
            for (vis_idx, (vis_wire, vis_label)) in VISIBILITY_VALUES
                .into_iter()
                .zip(t.property_visibility)
                .enumerate()
            {
                let selected = current_show == vis_wire;
                let vis_id = ElementId::from(("settings-prop-vis", ui::hash(&(id_hash, vis_idx))));
                let vis_snap = ui::snap_id!("desktop.settings.properties.vis.{id}.{vis_wire}");
                let stop = focus_stop_named(vis_id.clone(), stops, window, app);
                let focused = stop.handle.is_focused(window);
                let keyboard = window.last_input_was_keyboard();
                let click_focus = stop.handle.clone();
                let apply_vis = {
                    let workspace = workspace.clone();
                    let shell = self.shell.downgrade();
                    let prop_id = id.clone();
                    Rc::new(move |app: &mut App| {
                        let _ = shell.update(app, |view, cx| {
                            if can_write_properties(view, &workspace)
                                && view.state.store.edit_workspace_custom_property(
                                    &prop_id,
                                    None,
                                    Some(vis_wire),
                                    false,
                                )
                            {
                                view.flush_persistence();
                                cx.notify();
                            }
                        });
                    })
                };
                let click_vis = apply_vis.clone();
                let key_stop = stop.clone();
                vis_group = vis_group.child(
                    div()
                        .id(vis_id)
                        .snapshot(vis_snap, Some(MODAL_ID))
                        .snapshot_text(vis_label)
                        .snapshot_focused(focused)
                        .track_focus(&stop.handle)
                        .relative()
                        .h(px(24.0))
                        .px(px(7.0))
                        .rounded(px(4.0))
                        .bg(if selected {
                            palette.accent_soft
                        } else {
                            ui::transparent_black()
                        })
                        .border_1()
                        .border_color(if focused && keyboard {
                            palette.accent
                        } else {
                            ui::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(palette.hover_color))
                        .text_size(px(11.0))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if selected {
                            palette.accent
                        } else {
                            palette.text_secondary
                        })
                        .on_mouse_down(MouseButton::Left, move |_, window, app| {
                            window.focus(&click_focus, app);
                        })
                        .on_click(move |_, _, app| click_vis(app))
                        .on_key_down(move |event, window, app| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                                && !event.keystroke.modifiers.modified()
                            {
                                key_stop.reveal(window);
                                apply_vis(app);
                                window.prevent_default();
                                app.stop_propagation();
                            }
                        })
                        .child(stop.probe())
                        .child(vis_label),
                );
            }
            actions = actions.child(vis_group);

            if !is_renaming {
                let rename_btn = icon_action_button(
                    ("settings-prop-rename-btn", id_hash).into(),
                    ui::snap_id!("desktop.settings.properties.rename_btn.{id}"),
                    icons::EDIT,
                    palette.text_secondary,
                    palette,
                    stops,
                    window,
                    app,
                    Rc::new({
                        let page_state = page_state.clone();
                        let prop_id = id.clone();
                        move |_, app| {
                            page_state.update(app, |state, cx| {
                                state.renaming_id = Some(prop_id.clone());
                                state.confirm_delete_id = None;
                                cx.notify();
                            });
                        }
                    }),
                );
                actions = actions.child(rename_btn);
            }

            let delete_btn = icon_action_button(
                ("settings-prop-delete-btn", id_hash).into(),
                ui::snap_id!("desktop.settings.properties.delete_btn.{id}"),
                icons::DELETE,
                palette.danger,
                palette,
                stops,
                window,
                app,
                Rc::new({
                    let page_state = page_state.clone();
                    let prop_id = id.clone();
                    move |_, app| {
                        page_state.update(app, |state, cx| {
                            state.confirm_delete_id =
                                if state.confirm_delete_id.as_deref() == Some(prop_id.as_str()) {
                                    None
                                } else {
                                    Some(prop_id.clone())
                                };
                            cx.notify();
                        });
                    }
                }),
            );
            actions = actions.child(delete_btn);
        }

        top_line = top_line.child(left).child(actions);
        row = row.child(top_line);

        if is_deleting {
            let confirm_del = small_action_button_dyn(
                ("settings-prop-delete-confirm", id_hash).into(),
                ui::snap_id!("desktop.settings.properties.delete_confirm.{id}"),
                t.delete,
                true,
                DesktopPalette {
                    accent: palette.danger,
                    ..palette
                },
                stops,
                window,
                app,
                Rc::new({
                    let shell = self.shell.downgrade();
                    let page_state = page_state.clone();
                    let prop_id = id.clone();
                    let workspace = workspace.clone();
                    move |_, app| {
                        let _ = shell.update(app, |view, cx| {
                            if can_write_properties(view, &workspace)
                                && view
                                    .state
                                    .store
                                    .edit_workspace_custom_property(&prop_id, None, None, true)
                            {
                                view.flush_persistence();
                                cx.notify();
                            }
                        });
                        page_state.update(app, |state, cx| {
                            state.confirm_delete_id = None;
                            cx.notify();
                        });
                    }
                }),
            );
            let cancel_del = small_action_button_dyn(
                ("settings-prop-delete-cancel", id_hash).into(),
                ui::snap_id!("desktop.settings.properties.delete_cancel.{id}"),
                t.cancel,
                false,
                palette,
                stops,
                window,
                app,
                Rc::new({
                    let page_state = page_state.clone();
                    move |_, app| {
                        page_state.update(app, |state, cx| {
                            state.confirm_delete_id = None;
                            cx.notify();
                        });
                    }
                }),
            );
            let noun = if doc_count == 1 { "doc" } else { "docs" };
            row = row.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .pt(px(4.0))
                    .border_t_1()
                    .border_color(palette.border)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.danger)
                            .child(format!("Remove \"{display_name}\" ({doc_count} {noun})?")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(cancel_del)
                            .child(confirm_del),
                    ),
            );
        }

        div().child(row)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn small_action_button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    on_press: Rc<dyn Fn(&mut Window, &mut App)>,
) -> Div {
    small_action_button_dyn(
        ElementId::Name(SharedString::new_static(id)),
        ui::snap_id!("{id}"),
        label,
        primary,
        palette,
        stops,
        window,
        app,
        on_press,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn small_action_button_dyn(
    id: ElementId,
    snapshot: ui::SnapshotId,
    label: &'static str,
    primary: bool,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    on_press: Rc<dyn Fn(&mut Window, &mut App)>,
) -> Div {
    let stop = focus_stop_named(id.clone(), stops, window, app);
    let focused = stop.handle.is_focused(window);
    let keyboard = window.last_input_was_keyboard();
    let click_focus = stop.handle.clone();
    let click_cb = on_press.clone();
    let key_stop = stop.clone();
    div().child(
        div()
            .id(id)
            .snapshot(snapshot, Some(MODAL_ID))
            .snapshot_focused(focused)
            .track_focus(&stop.handle)
            .relative()
            .h(px(28.0))
            .px(px(10.0))
            .rounded(px(6.0))
            .bg(if primary {
                palette.accent
            } else {
                palette.bg_elevated
            })
            .border_1()
            .border_color(if focused && keyboard {
                if primary {
                    palette.text_primary
                } else {
                    palette.accent
                }
            } else if primary {
                ui::transparent_black()
            } else {
                palette.border
            })
            .hover(move |s| {
                if primary {
                    s.bg(palette.accent.opacity(0.88))
                } else {
                    s.bg(palette.hover_overlay)
                }
            })
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if primary {
                ui::white()
            } else {
                palette.text_primary
            })
            .on_mouse_down(MouseButton::Left, move |_, window, app| {
                window.focus(&click_focus, app);
            })
            .on_click(move |_, window, app| {
                click_cb(window, app);
            })
            .on_key_down(move |event, window, app| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    key_stop.reveal(window);
                    on_press(window, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(stop.probe())
            .child(label),
    )
}

#[allow(clippy::too_many_arguments)]
fn icon_action_button(
    id: ElementId,
    snapshot: ui::SnapshotId,
    icon: IconDef,
    color: ui::Hsla,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    on_press: Rc<dyn Fn(&mut Window, &mut App)>,
) -> Div {
    let stop = focus_stop_named(id.clone(), stops, window, app);
    let focused = stop.handle.is_focused(window);
    let keyboard = window.last_input_was_keyboard();
    let click_focus = stop.handle.clone();
    let click_cb = on_press.clone();
    let key_stop = stop.clone();
    div().child(
        div()
            .id(id)
            .snapshot(snapshot, Some(MODAL_ID))
            .snapshot_focused(focused)
            .track_focus(&stop.handle)
            .relative()
            .size(px(26.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(if focused && keyboard {
                palette.accent
            } else {
                ui::transparent_black()
            })
            .hover(move |s| s.bg(palette.hover_overlay))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, window, app| {
                window.focus(&click_focus, app);
            })
            .on_click(move |_, window, app| {
                click_cb(window, app);
            })
            .on_key_down(move |event, window, app| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    key_stop.reveal(window);
                    on_press(window, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(stop.probe())
            .child(
                svg()
                    .data(icon.svg.as_bytes())
                    .size(px(14.0))
                    .text_color(color),
            ),
    )
}
