//! Tag breadcrumb and collection header/empty-state actions for the docs explorer.

use affine_i18n::Key;
use ui::{
    AnyElement, App, AppContext as _, Div, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::{ThemeMode, icons, icons::ARROW_DOWN_SMALL};

use super::{Density, new_doc_button};
use crate::{
    COLLECTION_ICON_SVG, DesktopFlexExt, DesktopPalette,
    doc_store::DesktopDocStore,
    split_view::DesktopRoute,
    views_extra::{
        button,
        docs_explorer::{Controls, Destination, Menu, empty_action_button, text_field::TextField},
        resolve_tag_color,
    },
};

/// `TagListHeader`: `Tags` returns to the tag overview, and the tag chip opens the tag switcher.
pub(crate) fn tag_breadcrumb(
    tag: &str,
    controls: &Controls,
    (palette, theme): (DesktopPalette, ThemeMode),
    store: &DesktopDocStore,
    app: &App,
) -> Div {
    let locale = controls.shell.read(app).state.locale();
    let color = ui::rgb(resolve_tag_color(tag, store, theme) & 0x00ff_ffff);
    let current = tag.to_owned();
    div()
        .flex()
        .items_center()
        .text_size(px(14.0))
        .line_height(px(22.0))
        .text_color(palette.text_secondary)
        .child(
            div()
                .id("desktop.explorer.breadcrumb.tags")
                .snapshot(
                    ui::snap_id!("desktop.explorer.breadcrumb.tags"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .flex()
                .items_center()
                .min_h(px(24.0))
                .block_mouse_except_scroll()
                .cursor_pointer()
                .child(Key::ShellWorkbenchTags.t(locale))
                .on_click(controls.navigate(DesktopRoute::AllDocs, Some(Destination::Tags))),
        )
        .child(div().w(px(4.0)))
        .child(div().mr(px(8.0)).child("/"))
        .child({
            let button = div()
                .id("desktop.explorer.breadcrumb.tag")
                .snapshot(
                    ui::snap_id!("desktop.explorer.breadcrumb.tag"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .snapshot_text(store.tag_label(tag))
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(2.0))
                .px(px(2.0))
                .rounded(px(100.0))
                .border_1()
                .border_color(palette.border)
                .block_mouse_except_scroll()
                .cursor_pointer()
                .child(
                    div()
                        .w(px(18.0))
                        .h(px(16.0))
                        .flex()
                        .flex_shrink(0.0)
                        .items_center()
                        .justify_center()
                        .child(div().size(px(7.0)).rounded(px(3.5)).bg(color)),
                )
                .child(
                    div()
                        .snapshot(
                            ui::snap_id!("desktop.explorer.heading"),
                            Some(ui::snap_id!("desktop.explorer.breadcrumb.tag")),
                        )
                        .snapshot_text(store.tag_label(tag))
                        .min_w_0()
                        .truncate()
                        .text_color(palette.text_primary)
                        .child(store.tag_label(tag)),
                )
                .child(
                    div()
                        .size(px(24.0))
                        .flex()
                        .flex_shrink(0.0)
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .data(ARROW_DOWN_SMALL.svg.as_bytes())
                                .size(px(20.0))
                                .text_color(palette.text_secondary),
                        ),
                );
            let button = if let Some(popup) = controls.state.read(app).popup.as_ref()
                && matches!(&popup.menu, Menu::TagSwitch(tag, _) if tag == &current)
            {
                controls.track_popup_button(button, &popup.menu, app)
            } else {
                button
            };
            button.on_click({
                let controls = controls.clone();
                move |event, window, app| {
                    app.stop_propagation();
                    let explorer = controls.state.clone();
                    let shell = controls.shell.clone();
                    let search = app.new(|cx| {
                        TextField::tag_search(cx.focus_handle(), shell, move |_, app| {
                            explorer.update(app, |state, cx| {
                                state.tag_search_rev = state.tag_search_rev.wrapping_add(1);
                                cx.notify();
                            });
                        })
                    });
                    let focus = search.read(app).focus.clone();
                    controls.state.update(app, |state, cx| {
                        state.open_popup(Menu::TagSwitch(current.clone(), search), event, true);
                        cx.notify();
                    });
                    window.focus(&focus, app);
                }
            })
        })
}

pub(crate) fn collection_header(
    name: ui::SharedString,
    controls: &Controls,
    palette: DesktopPalette,
    writable: bool,
    app: &App,
) -> Div {
    let label = Key::ShellWorkbenchCollections.t(controls.shell.read(app).state.locale());
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(8.0))
                .text_size(px(14.0))
                .text_color(palette.text_secondary)
                .child(
                    div()
                        .id("desktop.explorer.breadcrumb.collections")
                        .snapshot(
                            ui::snap_id!("desktop.explorer.breadcrumb.collections"),
                            Some(ui::snap_id!("desktop.workbench")),
                        )
                        .tab_stop(true)
                        .block_mouse_except_scroll()
                        .cursor_pointer()
                        .snapshot_text(label)
                        .child(label)
                        .on_click(
                            controls
                                .navigate(DesktopRoute::AllDocs, Some(Destination::Collections)),
                        ),
                )
                .child(div().child("/"))
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap(px(4.0))
                        .text_color(palette.text_primary)
                        .child(
                            svg()
                                .data(COLLECTION_ICON_SVG)
                                .size(px(16.0))
                                .flex_shrink(0.0)
                                .text_color(palette.text_secondary),
                        )
                        .child(
                            div()
                                .snapshot(
                                    ui::snap_id!("desktop.explorer.heading"),
                                    Some(ui::snap_id!("desktop.workbench")),
                                )
                                .snapshot_text(name.clone())
                                .min_w_0()
                                .truncate()
                                .child(name),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(16.0))
                .children(collection_edit_action(
                    &controls.location.route,
                    controls,
                    palette,
                    writable,
                    app,
                ))
                .child(new_doc_button(
                    controls,
                    Density::Full,
                    palette,
                    writable,
                    app,
                )),
        )
}

fn open_collection_editor_click(
    controls: &Controls,
    id: &str,
    rules: Option<bool>,
) -> impl Fn(&ui::ClickEvent, &mut ui::Window, &mut ui::App) + 'static {
    let (shell, id) = (controls.shell.clone(), id.to_owned());
    move |_, _, app| {
        app.stop_propagation();
        shell.update(app, |shell, cx| {
            if shell.is_workspace_readonly() {
                return;
            }
            shell.state.open_collection_editor(&id, rules);
            cx.notify();
        });
    }
}

/// `Edit` on the header of a non-empty collection (`CollectionListHeader`).
fn collection_edit_action(
    route: &DesktopRoute,
    controls: &Controls,
    palette: DesktopPalette,
    writable: bool,
    app: &App,
) -> Option<ui::Stateful<Div>> {
    let DesktopRoute::Collection(id) = route else {
        return None;
    };
    let locale = controls.shell.read(app).state.locale();
    Some(
        button(
            "desktop.explorer.collection.edit",
            Key::ShellWorkbenchEdit.t(locale),
            palette,
            writable,
        )
        .snapshot(
            ui::snap_id!("desktop.explorer.collection.edit"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .border_1()
        .border_color(palette.border)
        .when(writable, |button| {
            button
                .block_mouse_except_scroll()
                .on_click(open_collection_editor_click(controls, id, None))
        }),
    )
}

/// `Add docs` and `Add rules` under an empty collection (`EmptyCollectionDetail`). Each one opens
/// the collection editor in its mode.
pub(crate) fn collection_empty_actions(
    route: &DesktopRoute,
    controls: &Controls,
    palette: DesktopPalette,
    theme: ThemeMode,
    writable: bool,
    app: &App,
) -> Vec<AnyElement> {
    let DesktopRoute::Collection(id) = route else {
        return Vec::new();
    };
    let locale = controls.shell.read(app).state.locale();
    let action = |button_id: &'static str,
                  snapshot: ui::SnapshotId,
                  icon: icons::IconDef,
                  label: &'static str,
                  rules: bool| {
        empty_action_button(
            (button_id, snapshot),
            ui::snap_id!("desktop.workbench"),
            icon,
            label,
            palette,
            theme,
            writable,
        )
        .when(writable, |button| {
            button
                .block_mouse_except_scroll()
                .on_click(open_collection_editor_click(controls, id, Some(rules)))
        })
        .into_any_element()
    };
    vec![
        action(
            "desktop.explorer.collection.add_docs",
            ui::snap_id!("desktop.explorer.collection.add_docs"),
            icons::ALL_DOCS,
            Key::ShellWorkbenchAddDocs.t(locale),
            false,
        ),
        action(
            "desktop.explorer.collection.add_rules",
            ui::snap_id!("desktop.explorer.collection.add_rules"),
            icons::FILTER,
            Key::ShellLabelsAddRules.t(locale),
            true,
        ),
    ]
}
