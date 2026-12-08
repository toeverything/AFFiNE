//! Workspace properties management page for `SettingsModal`.

use std::rc::Rc;

use ui::{
    App, Div, Entity, FontWeight, InteractiveElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::icons::{self, IconDef};

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, description_text, focus_stop, focus_stop_named, section},
    editor_page::{date_format_menu_state, edgeless_dropdown::text_menu},
    i18n::{SettingsStrings, strings_for},
    property_row::small_action_button,
    text_input::keyed_input,
};
use crate::{DesktopFlexExt, DesktopPalette, doc_store::SYSTEM_PROPERTIES};

const ADD_PROPERTY_ID: &str = "desktop.settings.properties.add";
const NEW_NAME_ID: &str = "desktop.settings.properties.new_name";
const CREATE_BTN_ID: &str = "desktop.settings.properties.create";
const CREATE_CANCEL_ID: &str = "desktop.settings.properties.create_cancel";

const KINDS: [(&str, &str, IconDef); 4] = [
    ("text", "Text", icons::TEXT),
    ("number", "Number", icons::NUMBER),
    ("checkbox", "Checkbox", icons::CHECKBOX_CHECKED_LINEAR),
    ("date", "Date", icons::TODAY),
];

pub(super) const VISIBILITY_VALUES: [&str; 3] = ["always-show", "hide-when-empty", "always-hide"];

pub(super) fn can_write_properties(view: &crate::DesktopShellView, workspace: &str) -> bool {
    !view.is_workspace_readonly() && view.state.store.active_workspace().id == workspace
}

#[derive(Clone, Default)]
pub(super) struct PropertiesPageState {
    creating: bool,
    new_kind: &'static str,
    pub(super) renaming_id: Option<String>,
    pub(super) confirm_delete_id: Option<String>,
}

impl PropertiesPageState {
    fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state("desktop.settings.properties.state", app, |_, _| Self {
            creating: false,
            new_kind: "text",
            renaming_id: None,
            confirm_delete_id: None,
        })
    }
}

pub(super) fn kind_meta(kind: &str) -> (&'static str, IconDef) {
    KINDS
        .iter()
        .find(|(k, _, _)| *k == kind)
        .map_or(("Text", icons::TEXT), |(_, label, icon)| (*label, *icon))
}

impl SettingsModal {
    pub(super) fn workspace_properties_sections(
        &self,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let state = self.shell.read(app).state();
        let t = strings_for(&state.display_language);
        let copy = crate::i18n::page_header(&state.display_language);
        let mode = state.theme;
        let workspace = state.store.active_workspace().id.clone();
        let page_state = PropertiesPageState::keyed(window, app);
        let snapshot = page_state.read(app).clone();
        let menu = date_format_menu_state(window, app);

        let (readonly, definitions, custom_props) = self.shell.update(app, |view, _| {
            let readonly = view.is_workspace_readonly();
            let store = &mut view.state.store;
            let definitions = store.workspace_property_definitions();
            let props: Vec<_> = definitions
                .iter()
                .filter(|row| {
                    row.is_deleted != Some(true)
                        && !SYSTEM_PROPERTIES.iter().any(|(id, _, _)| *id == row.id)
                })
                .map(|row| (row.clone(), store.workspace_property_doc_count(&row.id)))
                .collect();
            (readonly, definitions, props)
        });

        let add_bar = self.render_add_property_bar(
            &page_state,
            &snapshot,
            readonly,
            t,
            palette,
            stops,
            window,
            app,
        );

        let system_rows = SYSTEM_PROPERTIES
            .into_iter()
            .filter_map(|(id, _, default)| {
                let (name, icon) = match id {
                    "tags" => (copy.tags, icons::TAG),
                    "docPrimaryMode" => (copy.doc_mode, icons::FILE),
                    "journal" => (copy.journal, icons::TODAY),
                    "template" => (copy.template, icons::TEMPLATE),
                    "createdAt" => (copy.created, icons::HISTORY),
                    "updatedAt" => (copy.updated, icons::DATE_TIME),
                    "pageWidth" => (copy.page_width, icons::PAGE_WIDTH),
                    _ => return None,
                };
                let definition = definitions.iter().find(|row| row.id == id);
                if definition.is_some_and(|row| row.is_deleted == Some(true)) {
                    return None;
                }
                let name = definition
                    .and_then(|row| row.name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| name.to_owned());
                let show =
                    definition.map_or(default, |row| row.show.as_deref().unwrap_or("always-show"));
                let options = std::array::from_fn::<_, 3, _>(|index| {
                    let value = VISIBILITY_VALUES[index];
                    (
                        ui::snap_id!("desktop.settings.properties.system.{id}.{value}"),
                        t.property_visibility[index],
                        value,
                    )
                });
                let current = VISIBILITY_VALUES
                    .iter()
                    .position(|&value| value == show)
                    .unwrap_or(0);
                let show = VISIBILITY_VALUES[current];
                let visibility = t.property_visibility[current];
                let row = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .min_h(px(30.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .min_w_0()
                            .child(
                                svg()
                                    .data(icon.svg.as_bytes())
                                    .size(px(16.0))
                                    .flex_shrink(0.0)
                                    .text_color(palette.text_secondary),
                            )
                            .child(div().min_w_0().truncate().child(name)),
                    );
                let detail = div().flex().items_center().gap(px(8.0)).child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .snapshot(
                            ui::snap_id!("desktop.settings.properties.system.{id}.visibility"),
                            Some(MODAL_ID),
                        )
                        .snapshot_text(visibility)
                        .child(visibility),
                );
                let detail = if readonly {
                    detail
                } else {
                    let shell = self.shell.downgrade();
                    let workspace = workspace.clone();
                    detail.child(text_menu(
                        id,
                        ui::snap_id!("desktop.settings.properties.system.{id}.more"),
                        &options,
                        show,
                        true,
                        mode,
                        palette,
                        &menu,
                        stops,
                        window,
                        app,
                        move |value, app| {
                            let _ = shell.update(app, |view, cx| {
                                if can_write_properties(view, &workspace)
                                    && view.state.store.edit_workspace_custom_property(
                                        id,
                                        None,
                                        Some(value),
                                        false,
                                    )
                                {
                                    view.flush_persistence();
                                    cx.notify();
                                }
                            });
                        },
                    ))
                };
                Some(row.child(detail))
            });
        let system_section = section(
            Some(t.system_properties_section),
            [div().flex().flex_col().children(system_rows)],
            palette,
        );

        let mut custom_rows = Vec::new();
        if custom_props.is_empty() {
            custom_rows.push(description_text(t.no_custom_properties, palette));
        } else {
            for (prop, doc_count) in custom_props {
                custom_rows.push(self.render_custom_property_row(
                    &prop,
                    doc_count,
                    &page_state,
                    &snapshot,
                    readonly,
                    palette,
                    stops,
                    window,
                    app,
                ));
            }
        }
        let custom_section = section(Some(t.custom_properties_section), custom_rows, palette);

        vec![
            div().flex().flex_col().gap(px(12.0)).child(add_bar),
            system_section,
            custom_section,
        ]
    }

    #[allow(clippy::too_many_arguments)]
    fn render_add_property_bar(
        &self,
        page_state: &Entity<PropertiesPageState>,
        snapshot: &PropertiesPageState,
        readonly: bool,
        t: &SettingsStrings,
        palette: DesktopPalette,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let mut container = div().flex().flex_col().gap(px(12.0));
        let add_btn = if readonly {
            div()
                .id(ADD_PROPERTY_ID)
                .snapshot(ui::snap_id!("{ADD_PROPERTY_ID}"), Some(MODAL_ID))
                .opacity(0.45)
                .cursor(ui::CursorStyle::Arrow)
        } else {
            let stop = focus_stop(ADD_PROPERTY_ID, stops, window, app);
            let focused = stop.handle.is_focused(window);
            let keyboard = window.last_input_was_keyboard();
            let click_focus = stop.handle.clone();
            let click_state = page_state.clone();
            let key_state = page_state.clone();
            let key_stop = stop.clone();
            div()
                .id(ADD_PROPERTY_ID)
                .snapshot(ui::snap_id!("{ADD_PROPERTY_ID}"), Some(MODAL_ID))
                .snapshot_focused(focused)
                .track_focus(&stop.handle)
                .relative()
                .border_1()
                .border_color(if focused && keyboard {
                    palette.text_primary
                } else {
                    ui::transparent_black()
                })
                .hover(move |s| s.bg(palette.accent.opacity(0.88)))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, app| {
                    window.focus(&click_focus, app);
                })
                .on_click(move |_, _, app| {
                    click_state.update(app, |state, cx| {
                        state.creating = !state.creating;
                        if state.creating {
                            state.new_kind = "text";
                        }
                        cx.notify();
                    });
                })
                .on_key_down(move |event, window, app| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        key_stop.reveal(window);
                        key_state.update(app, |state, cx| {
                            state.creating = !state.creating;
                            if state.creating {
                                state.new_kind = "text";
                            }
                            cx.notify();
                        });
                        window.prevent_default();
                        app.stop_propagation();
                    }
                })
                .child(stop.probe())
        }
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(8.0))
        .bg(palette.accent)
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::white())
        .child(
            svg()
                .data(icons::PLUS.svg.as_bytes())
                .size(px(14.0))
                .text_color(ui::white()),
        )
        .child(t.add_property);

        container = container.child(div().flex().items_center().child(add_btn));

        if !readonly && snapshot.creating {
            let mut kind_pills = div().flex().flex_wrap().items_center().gap(px(6.0));
            for (idx, (kind, label, icon)) in KINDS.iter().copied().enumerate() {
                let selected = snapshot.new_kind == kind;
                let snap_id = ui::snap_id!("desktop.settings.properties.kind.{kind}");
                let stop = focus_stop_named(("settings-prop-kind", idx).into(), stops, window, app);
                let focused = stop.handle.is_focused(window);
                let keyboard = window.last_input_was_keyboard();
                let click_focus = stop.handle.clone();
                let click_state = page_state.clone();
                let key_state = page_state.clone();
                let key_stop = stop.clone();
                kind_pills = kind_pills.child(
                    div()
                        .id(("settings-prop-kind", idx))
                        .snapshot(snap_id, Some(MODAL_ID))
                        .snapshot_focused(focused)
                        .track_focus(&stop.handle)
                        .relative()
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(if selected {
                            palette.accent_soft
                        } else {
                            palette.bg_elevated
                        })
                        .border_1()
                        .border_color(if focused && keyboard {
                            palette.accent
                        } else if selected {
                            palette.accent
                        } else {
                            palette.border
                        })
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .text_color(if selected {
                            palette.accent
                        } else {
                            palette.text_primary
                        })
                        .on_mouse_down(MouseButton::Left, move |_, window, app| {
                            window.focus(&click_focus, app);
                        })
                        .on_click(move |_, _, app| {
                            click_state.update(app, |state, cx| {
                                state.new_kind = kind;
                                cx.notify();
                            });
                        })
                        .on_key_down(move |event, window, app| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                                && !event.keystroke.modifiers.modified()
                            {
                                key_stop.reveal(window);
                                key_state.update(app, |state, cx| {
                                    state.new_kind = kind;
                                    cx.notify();
                                });
                                window.prevent_default();
                                app.stop_propagation();
                            }
                        })
                        .child(stop.probe())
                        .child(svg().data(icon.svg.as_bytes()).size(px(14.0)).text_color(
                            if selected {
                                palette.accent
                            } else {
                                palette.text_secondary
                            },
                        ))
                        .child(label),
                );
            }

            let kind = snapshot.new_kind;
            let name_input = keyed_input(
                NEW_NAME_ID,
                ui::snap_id!("{NEW_NAME_ID}"),
                "",
                t.property_name_placeholder,
                false,
                palette,
                None,
                None,
                Some(Rc::new({
                    let cancel_state = page_state.clone();
                    move |_, app| {
                        cancel_state.update(app, |state, cx| {
                            state.creating = false;
                            cx.notify();
                        });
                    }
                })),
                stops,
                window,
                app,
            );

            let create_action: Rc<dyn Fn(&mut Window, &mut App)> = {
                let workspace = self
                    .shell
                    .read(app)
                    .state()
                    .store
                    .active_workspace()
                    .id
                    .clone();
                let shell = self.shell.downgrade();
                let page_state = page_state.clone();
                let input = name_input.clone();
                Rc::new(move |window, app| {
                    let text = input.read(app).text().trim().to_owned();
                    if text.is_empty() {
                        return;
                    }
                    let created = shell
                        .update(app, |view, cx| {
                            if !can_write_properties(view, &workspace) {
                                return false;
                            }
                            let id = view
                                .state
                                .store
                                .create_workspace_custom_property(&text, kind);
                            if id.is_some() {
                                view.flush_persistence();
                                cx.notify();
                            }
                            id.is_some()
                        })
                        .unwrap_or(false);
                    if created {
                        input.update(app, |field, cx| field.set_text("", window, cx));
                        page_state.update(app, |state, cx| {
                            state.creating = false;
                            cx.notify();
                        });
                    }
                })
            };

            let enter_create = create_action.clone();
            name_input.update(app, |field, _| {
                field.sync(
                    "",
                    false,
                    palette,
                    None,
                    Some(Rc::new(move |_, window, app| {
                        enter_create(window, app);
                    })),
                    Some(Rc::new({
                        let page_state = page_state.clone();
                        move |_, app| {
                            page_state.update(app, |state, cx| {
                                state.creating = false;
                                cx.notify();
                            });
                        }
                    })),
                    window,
                );
            });

            let create_btn = small_action_button(
                CREATE_BTN_ID,
                t.create,
                true,
                palette,
                stops,
                window,
                app,
                create_action,
            );
            let cancel_btn = small_action_button(
                CREATE_CANCEL_ID,
                t.cancel,
                false,
                palette,
                stops,
                window,
                app,
                Rc::new({
                    let page_state = page_state.clone();
                    let input = name_input.clone();
                    move |window, app| {
                        input.update(app, |field, cx| field.set_text("", window, cx));
                        page_state.update(app, |state, cx| {
                            state.creating = false;
                            cx.notify();
                        });
                    }
                }),
            );

            let mut form_row = div().flex().flex_wrap().items_center().gap(px(8.0));
            let mut input_box = div().w(px(220.0)).min_w_0();
            input_box.style().max_size.width = Some(ui::relative(1.0).into());
            form_row = form_row
                .child(input_box.child(name_input))
                .child(create_btn)
                .child(cancel_btn);

            container = container.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .p(px(12.0))
                    .rounded(px(8.0))
                    .bg(palette.bg_surface)
                    .border_1()
                    .border_color(palette.border)
                    .child(kind_pills)
                    .child(form_row),
            );
        }
        container
    }
}
