//! One row of the workspace property manager, its edit menu, its delete confirmation, and the
//! `0.27.5` `Menu` parts that the `Properties` page draws its menus with.

use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    AnyElement, App, Div, Entity, FontWeight, InteractiveElement, KeyDownEvent, MouseButton,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, WeakEntity, Window,
    div, px,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, focus_stop_named},
    properties_page::{
        DeleteProperty, PropertiesPageState, PropertyEntry, PropertyMenu, PropertyMenuKind,
        can_write_properties, cancel_menu, close_menu, kind_icon, menu_key, toggle_menu,
        trigger_probe,
    },
    text_input::keyed_input,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    confirm_modal::{
        ConfirmAction, ConfirmIds, ConfirmKey, ConfirmModal, confirm_key, float_confirm,
    },
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement},
    workbench::DesktopShellView,
};

use super::properties::glyph;
pub(super) use super::properties::{MenuEntry, menu_header, menu_item, menu_panel, menu_separator};

const EDIT_MENU_ID: &str = "desktop.settings.properties.menu.edit";
/// The visibility values of a property with their labels, in the order of the menu.
const VISIBILITY: [(&str, Key); 3] = [
    ("always-show", Key::SettingsWorkspaceVisibilityAlwaysShow),
    (
        "hide-when-empty",
        Key::SettingsWorkspaceVisibilityHideWhenEmpty,
    ),
    ("always-hide", Key::SettingsWorkspaceVisibilityAlwaysHide),
];
/// The built-in property types whose name `0.27.5` does not let a person change.
const FIXED_NAME_KINDS: [&str; 3] = ["tags", "createdAt", "updatedAt"];

impl SettingsModal {
    /// One `0.27.5` `PropertyItem`: `[icon] [name] … [visibility] [⋯]`. The row and its `⋯`
    /// button open the edit menu of the property.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_property_row(
        &self,
        entry: &PropertyEntry,
        page: &Entity<PropertiesPageState>,
        workspace_id: &str,
        readonly: bool,
        locale: Locale,
        palette: DesktopPalette,
        mode: ThemeMode,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Stateful<Div> {
        let id = entry.id.clone();
        let id_hash = ui::hash(&id);
        let shell = self.shell.downgrade();
        let menu = PropertyMenu {
            workspace_id: workspace_id.to_owned(),
            kind: PropertyMenuKind::Edit(id.clone()),
        };
        let more_key = ("desktop.settings.properties.more", id_hash);
        let stop = focus_stop_named(more_key.into(), stops, window, app);
        let focused = stop.handle.is_focused(window);
        let keyboard = window.last_input_was_keyboard();
        let is_open = page.read(app).menu.as_ref() == Some(&menu);
        let entries = Rc::new(edit_entries(
            entry,
            page,
            &shell,
            readonly,
            locale,
            stop.handle.clone(),
            workspace_id,
        ));
        let visibility =
            crate::locale_format::property_visibility_label(locale, entry.show.as_deref());

        let (key_page, key_shell, key_stop, key_entries, key_menu) = (
            page.clone(),
            shell.clone(),
            stop.clone(),
            entries.clone(),
            menu.clone(),
        );
        let (click_page, click_shell, click_handle, click_entries, click_menu) = (
            page.clone(),
            shell.clone(),
            stop.handle.clone(),
            entries.clone(),
            menu.clone(),
        );
        let click = move |window: &mut Window, app: &mut App| {
            toggle_menu(
                &click_page,
                &click_shell,
                click_menu.clone(),
                click_handle.clone(),
                false,
                &click_entries,
                window,
                app,
            );
        };
        let click_more = click.clone();
        let mut more = div()
            .id(more_key)
            .snapshot(
                ui::snap_id!("desktop.settings.properties.item.{id}.more"),
                Some(MODAL_ID),
            )
            .snapshot_focused(focused)
            .track_focus(&stop.handle)
            .relative()
            .size(px(24.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .border_1()
            .border_color(if focused && keyboard {
                palette.accent
            } else {
                ui::transparent_black()
            })
            .hover(move |s| s.bg(palette.hover_color))
            .cursor_pointer()
            .on_click(move |_, window, app| {
                app.stop_propagation();
                click_more(window, app);
            })
            .on_key_down(move |event: &KeyDownEvent, window, app| {
                if menu_key(
                    &key_page,
                    &key_shell,
                    &key_menu,
                    &key_stop,
                    &key_entries,
                    event,
                    window,
                    app,
                ) {
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(stop.probe())
            .child(glyph(icons::MORE_HORIZONTAL, 20.0, palette.text_secondary));

        let mut row = div()
            .id(("desktop.settings.properties.item", id_hash))
            .snapshot(
                ui::snap_id!("desktop.settings.properties.item.{id}"),
                Some(MODAL_ID),
            )
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .line_height(px(22.0))
            .text_color(palette.text_secondary)
            .cursor_pointer()
            .hover(move |s| s.bg(palette.hover_overlay))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(glyph(entry.glyph(), 16.0, palette.text_secondary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.0))
                    .text_color(palette.text_primary)
                    .child(entry.display_name(locale)),
            )
            .child(
                div()
                    .flex_shrink(0.0)
                    .text_size(px(12.0))
                    .snapshot(
                        ui::snap_id!("desktop.settings.properties.item.{id}.visibility"),
                        Some(MODAL_ID),
                    )
                    .snapshot_text(visibility)
                    .child(visibility),
            );
        if is_open {
            let trigger = page.read(app).trigger.clone();
            more = more.child(trigger_probe(trigger.clone()));
            let panel = self.render_edit_menu(
                entry,
                page,
                &entries,
                workspace_id,
                readonly,
                locale,
                palette,
                mode,
                stops,
                window,
                app,
            );
            let (dismiss_page, dismiss_shell) = (page.clone(), shell.clone());
            row = row.child(
                AnchoredOverlay::for_trigger(trigger, OverlayPlacement::End, panel)
                    .priority(10)
                    .on_dismiss(move |window, app| {
                        close_menu(&dismiss_page, &dismiss_shell, window, app);
                    }),
            );
        } else {
            row = row.on_click(move |_, window, app| click(window, app));
        }
        row.child(more)
    }

    /// The `0.27.5` `EditWorkspacePropertyMenuItems`: the name, the type, the three visibility
    /// items, and `Delete property`.
    #[allow(clippy::too_many_arguments)]
    fn render_edit_menu(
        &self,
        entry: &PropertyEntry,
        page: &Entity<PropertiesPageState>,
        entries: &[MenuEntry],
        workspace_id: &str,
        readonly: bool,
        locale: Locale,
        palette: DesktopPalette,
        mode: ThemeMode,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Stateful<Div> {
        let id = &entry.id;
        let name = entry.display_name(locale);
        let shell = self.shell.downgrade();
        let tokens = crate::theme_tokens_for(mode);
        let icon_box = div()
            .size(px(32.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .border_1()
            .border_color(palette.border)
            .bg(crate::theme_color(
                tokens,
                "--affine-background-secondary-color",
                tokens.background_overlay_panel,
            ))
            .child(glyph(entry.glyph(), 20.0, palette.text_secondary));
        // A built-in property without a stored row keeps its type name: the store renames only
        // stored rows.
        let renameable =
            !readonly && entry.stored && !FIXED_NAME_KINDS.contains(&entry.kind.as_str());
        let name_row = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_w(px(260.0))
            .py(px(8.0))
            .text_color(palette.text_secondary)
            .font_weight(FontWeight::MEDIUM)
            .child(icon_box);
        let name_row = if renameable {
            let (submit_shell, submit_page, submit_id) = (shell.clone(), page.clone(), id.clone());
            let (cancel_page, cancel_shell) = (page.clone(), shell.clone());
            let workspace_id = workspace_id.to_owned();
            let field = keyed_input(
                ("desktop.settings.properties.name", ui::hash(id)),
                ui::snap_id!("desktop.settings.properties.menu.name"),
                &name,
                Key::SettingsWorkspaceUnnamed.t(locale),
                false,
                palette,
                None,
                Some(Rc::new(move |value: String, _, app| {
                    let value = value.trim();
                    if value.is_empty() {
                        return;
                    }
                    let _ = submit_shell.update(app, |view, cx| {
                        if can_write_properties(view, &workspace_id)
                            && view.state.store.edit_workspace_custom_property(
                                &submit_id,
                                Some(value),
                                None,
                                false,
                            )
                        {
                            view.flush_persistence();
                            cx.notify();
                        }
                    });
                    submit_page.update(app, |state, _| {
                        if let Some((_, shown)) = &mut state.name_field {
                            *shown = value.to_owned();
                        }
                    });
                })),
                Some(Rc::new(move |window, app| {
                    cancel_menu(&cancel_page, &cancel_shell, window, app);
                })),
                stops,
                window,
                app,
            );
            page.update(app, |state, _| {
                if state.name_field.is_none() {
                    state.name_field = Some((field.clone(), name.clone()));
                }
            });
            name_row.child(div().flex_1().min_w_0().child(field))
        } else {
            name_row.child(
                div()
                    .snapshot(
                        ui::snap_id!("desktop.settings.properties.menu.name"),
                        Some(MODAL_ID),
                    )
                    .snapshot_text(name.clone())
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.0))
                    .text_color(palette.text_primary)
                    .child(name),
            )
        };
        let kind_name = crate::locale_format::property_kind_name(locale, &entry.kind)
            .unwrap_or(Key::SettingsWorkspaceUnnamed.t(locale));
        let type_row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .min_w(px(260.0))
            .px(px(4.0))
            .py(px(8.0))
            .text_size(px(14.0))
            .child(Key::SettingsWorkspacePropertyType.t(locale))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_color(palette.text_secondary)
                    .snapshot(
                        ui::snap_id!("desktop.settings.properties.menu.type"),
                        Some(MODAL_ID),
                    )
                    .snapshot_text(kind_name)
                    .child(glyph(kind_icon(&entry.kind), 16.0, palette.text_secondary))
                    .child(kind_name),
            );
        let highlight = page.read(app).highlight;
        let item = |index: usize| {
            menu_item(
                &entries[index],
                highlight == Some(index),
                page,
                &shell,
                mode,
                palette,
            )
        };
        menu_panel(EDIT_MENU_ID, mode, palette)
            .child(name_row)
            .child(type_row)
            .child(menu_separator(palette))
            .child(item(0))
            .child(item(1))
            .child(item(2))
            .child(menu_separator(palette))
            .child(item(3))
    }

    /// The `0.27.5` confirmation of `Delete property`.
    pub(super) fn render_delete_property_confirm(
        &self,
        page: &Entity<PropertiesPageState>,
        locale: Locale,
        palette: DesktopPalette,
        mode: ThemeMode,
        window: &mut Window,
        app: &mut App,
    ) -> Option<Div> {
        let (id, name, workspace_id, needs_focus, buttons, layer_focus) = {
            let state = page.read(app);
            let target = state.delete.as_ref()?;
            (
                target.id.clone(),
                target.name.clone(),
                target.workspace_id.clone(),
                state.delete_needs_focus.take(),
                state.delete_buttons.clone(),
                state.delete_focus.clone(),
            )
        };
        let writable = can_write_properties(self.shell.read(app), &workspace_id);
        buttons.settle(writable, window, app);
        if needs_focus {
            window.focus(buttons.initial(writable), app);
        } else if ![
            &layer_focus,
            &buttons.close,
            &buttons.cancel,
            &buttons.confirm,
        ]
        .iter()
        .any(|handle| handle.is_focused(window))
        {
            // The focus left the confirmation, as `Tab` in the settings dialog moves it.
            page.update(app, |state, _| state.delete = None);
            return None;
        }
        let dismiss_page = page.downgrade();
        let dismiss: ConfirmAction = Rc::new(move |window, app| {
            if let Some(page) = dismiss_page.upgrade() {
                close_delete(&page, true, window, app);
            }
        });
        let (accept_page, accept_shell) = (page.downgrade(), self.shell.downgrade());
        let accept_id = id.clone();
        let accept: ConfirmAction = Rc::new(move |window, app| {
            let _ = accept_shell.update(app, |view, cx| {
                if can_write_properties(view, &workspace_id)
                    && view
                        .state
                        .store
                        .edit_workspace_custom_property(&accept_id, None, None, true)
                {
                    view.flush_persistence();
                    cx.notify();
                }
            });
            if let Some(page) = accept_page.upgrade() {
                close_delete(&page, false, window, app);
            }
        });
        let (key_dismiss, key_accept, key_buttons) =
            (dismiss.clone(), accept.clone(), buttons.clone());
        let keys = move |event: &KeyDownEvent, window: &mut Window, app: &mut App| match confirm_key(
            &key_buttons,
            writable,
            event,
            window,
            app,
        ) {
            Some(ConfirmKey::Dismiss) => key_dismiss(window, app),
            Some(ConfirmKey::Confirm) => key_accept(window, app),
            None => {}
        };
        let language = self.shell.read(app).state().display_language.clone();
        let viewport = window.viewport_size();
        let state = page.read(app);
        let card = ConfirmModal {
            ids: ConfirmIds {
                dialog: "desktop.settings.properties.delete",
                close: "desktop.settings.properties.delete.close",
                cancel: "desktop.settings.properties.delete.cancel",
                confirm: "desktop.settings.properties.delete.confirm",
                close_icon: ui::snap_id!("desktop.settings.properties.delete.close.icon"),
                title: ui::snap_id!("desktop.settings.properties.delete.title"),
                body: ui::snap_id!("desktop.settings.properties.delete.body"),
                description: ui::snap_id!("desktop.settings.properties.delete.description"),
            },
            title: Key::SettingsWorkspaceDeleteProperty.t(locale).into(),
            description: affine_i18n::settings_workspace_delete_property_desc(locale, &name).into(),
            confirm_label: Key::SettingsWorkspaceConfirm.t(locale),
            language: &language,
            writable,
            focus: &state.delete_buttons,
            scroll: &state.delete_scroll,
            entity: self.shell.entity_id(),
            viewport: (viewport.width.into(), viewport.height.into()),
            theme: mode,
            palette,
            dismiss: dismiss.clone(),
            confirm: accept,
        }
        .render(Some(window));
        let layer = div()
            .id("desktop.settings.properties.delete.layer")
            .track_focus(&layer_focus)
            .capture_key_down(keys);
        let overlay: AnyElement = float_confirm(
            layer,
            "desktop.settings.properties.delete.backdrop",
            card,
            (palette, viewport),
            &dismiss,
        );
        Some(div().child(overlay))
    }
}

/// Closes the delete confirmation and, when it was dismissed, focuses the `⋯` button that
/// opened it.
pub(super) fn close_delete(
    page: &Entity<PropertiesPageState>,
    refocus: bool,
    window: &mut Window,
    app: &mut App,
) {
    let opener = page.update(app, |state, cx| {
        cx.notify();
        state.delete.take().map(|target| target.opener)
    });
    if refocus && let Some(opener) = opener {
        window.focus(&opener, app);
    }
}

/// The items of the edit menu of `entry`: the three visibility items and `Delete property`.
fn edit_entries(
    entry: &PropertyEntry,
    page: &Entity<PropertiesPageState>,
    shell: &WeakEntity<DesktopShellView>,
    readonly: bool,
    locale: Locale,
    opener: ui::FocusHandle,
    workspace_id: &str,
) -> Vec<MenuEntry> {
    let current = VISIBILITY
        .iter()
        .position(|(mode, _)| Some(*mode) == entry.show.as_deref())
        .unwrap_or(0);
    let mut entries: Vec<MenuEntry> = VISIBILITY
        .into_iter()
        .enumerate()
        .map(|(index, (mode, label))| {
            let (shell, id) = (shell.clone(), entry.id.clone());
            let workspace_id = workspace_id.to_owned();
            MenuEntry {
                id: SharedString::new_static(mode),
                snap: ui::snap_id!("desktop.settings.properties.menu.visibility.{mode}"),
                icon: Some(if index == 0 {
                    icons::VIEW
                } else {
                    icons::INVISIBLE
                }),
                label: label.t(locale).into(),
                suffix: None,
                selected: index == current,
                danger: false,
                enabled: !readonly,
                keep_open: true,
                action: Rc::new(move |_, app| {
                    let _ = shell.update(app, |view, cx| {
                        if can_write_properties(view, &workspace_id)
                            && view.state.store.edit_workspace_custom_property(
                                &id,
                                None,
                                Some(mode),
                                false,
                            )
                        {
                            view.flush_persistence();
                            cx.notify();
                        }
                    });
                }),
            }
        })
        .collect();
    let (page, shell) = (page.clone(), shell.clone());
    let (id, name) = (entry.id.clone(), entry.display_name(locale));
    let workspace_id = workspace_id.to_owned();
    entries.push(MenuEntry {
        id: SharedString::new_static("delete"),
        snap: ui::snap_id!("desktop.settings.properties.menu.delete"),
        icon: Some(icons::DELETE),
        label: Key::SettingsWorkspaceDeleteProperty.t(locale).into(),
        suffix: None,
        selected: false,
        danger: true,
        enabled: !readonly,
        keep_open: false,
        action: Rc::new(move |_, app| {
            if shell
                .upgrade()
                .is_none_or(|view| !can_write_properties(view.read(app), &workspace_id))
            {
                return;
            }
            page.update(app, |state, cx| {
                state.delete = Some(DeleteProperty {
                    workspace_id: workspace_id.clone(),
                    id: id.clone(),
                    name: name.clone(),
                    opener: opener.clone(),
                });
                state.delete_needs_focus.set(true);
                state.delete_scroll = Default::default();
                cx.notify();
            });
        }),
    });
    entries
}
