//! The `New doc` button of All Docs and the `Tags / <tag>` breadcrumb of a tag page.

use ui::{
    AppContext as _, Div, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled,
    div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::{ThemeMode, icons::ARROW_DOWN_SMALL};

use super::{Controls, Destination, Menu, Popup, text_field::TextField};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::DesktopDocStore,
    split_view::DesktopRoute,
    views_extra::{button, resolve_tag_color},
};

/// `PageListNewPageButton`: the label creates a document of the default mode, and the arrow
/// opens the Page and Edgeless choices.
pub(super) fn new_doc_button(controls: &Controls, palette: DesktopPalette, writable: bool) -> Div {
    let segment = |id: &'static str| {
        div()
            .id(id)
            .snapshot(id, Some("desktop.workbench"))
            .h_full()
            .flex()
            .items_center()
            .when(writable, |segment| {
                segment
                    .cursor_pointer()
                    .hover(move |style| style.bg(palette.hover_overlay))
            })
    };
    let label = segment("desktop.explorer.new_doc")
        .px(px(8.0))
        .text_size(px(12.0))
        .font_weight(ui::FontWeight::MEDIUM)
        .child("New doc")
        .when(writable, |label| label.on_click(controls.new_doc(None)));
    let arrow = segment("desktop.explorer.new_doc.menu")
        .w(px(24.0))
        .justify_center()
        .child(
            svg()
                .data(ARROW_DOWN_SMALL.svg.as_bytes())
                .size(px(16.0))
                .text_color(palette.text_secondary),
        )
        .when(writable, |arrow| {
            arrow.on_click(controls.open_popup(|| Menu::NewDoc))
        });
    div()
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .h(px(28.0))
        .rounded(px(8.0))
        .overflow_hidden()
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .text_color(palette.text_primary)
        .when(!writable, |button| button.opacity(0.55))
        .child(label)
        .child(div().w(px(1.0)).h(px(16.0)).bg(palette.border))
        .child(arrow)
}

/// `TagListHeader`: `Tags` returns to the tag overview, and the tag chip opens the tag switcher.
pub(super) fn tag_breadcrumb(
    tag: &str,
    controls: &Controls,
    (palette, theme): (DesktopPalette, ThemeMode),
    store: &DesktopDocStore,
    menu: Option<ui::Stateful<Div>>,
) -> Div {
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
                    "desktop.explorer.breadcrumb.tags",
                    Some("desktop.workbench"),
                )
                .cursor_pointer()
                .child("Tags")
                .on_click(controls.navigate(DesktopRoute::AllDocs, Some(Destination::Tags))),
        )
        .child(div().w(px(4.0)))
        .child(div().mr(px(8.0)).child("/"))
        .child(
            div()
                .relative()
                .min_w_0()
                .child(
                    div()
                        .id("desktop.explorer.breadcrumb.tag")
                        .snapshot("desktop.explorer.breadcrumb.tag", Some("desktop.workbench"))
                        .snapshot_text(store.tag_label(tag))
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap(px(2.0))
                        .px(px(2.0))
                        .rounded(px(100.0))
                        .border_1()
                        .border_color(palette.border)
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
                                    "desktop.explorer.heading",
                                    Some("desktop.explorer.breadcrumb.tag"),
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
                        )
                        .on_click({
                            let state = controls.state.clone();
                            move |event, window, app| {
                                app.stop_propagation();
                                let explorer = state.clone();
                                let search = app.new(|cx| {
                                    TextField::tag_search(
                                        cx.focus_handle(),
                                        palette,
                                        move |_, app| {
                                            explorer.update(app, |_, cx| cx.notify());
                                        },
                                    )
                                });
                                let focus = search.read(app).focus.clone();
                                state.update(app, |state, cx| {
                                    state.popup = Some(Popup {
                                        menu: Menu::TagSwitch(current.clone(), search),
                                        position: event.position(),
                                    });
                                    cx.notify();
                                });
                                window.focus(&focus, app);
                            }
                        }),
                )
                .children(menu.map(|menu| {
                    // `TagListHeader` opens the switcher 4px below the chip, aligned to its start.
                    div().absolute().top_0().left_0().child(ui::deferred(
                        ui::anchored()
                            .offset(ui::point(px(0.0), px(30.0)))
                            .child(menu),
                    ))
                })),
        )
}

/// `Edit` on the header of a collection (`CollectionListHeader`), or `Add docs` and
/// `Add rules` under an empty collection (`EmptyCollectionDetail`). Each one opens the
/// collection editor.
pub(super) fn collection_actions(
    route: &DesktopRoute,
    controls: &Controls,
    palette: DesktopPalette,
    writable: bool,
    empty: bool,
) -> Option<Div> {
    let DesktopRoute::Collection(id) = route else {
        return None;
    };
    let open = |rules: Option<bool>| {
        let (shell, id) = (controls.shell.clone(), id.clone());
        move |_: &ui::ClickEvent, _: &mut ui::Window, app: &mut ui::App| {
            app.stop_propagation();
            shell.update(app, |shell, cx| {
                shell.state.open_collection_editor(&id, rules);
                cx.notify();
            });
        }
    };
    let action = |id: &'static str, label: &'static str, rules: Option<bool>| {
        button(id, label, palette, writable)
            .snapshot(id, Some("desktop.workbench"))
            .border_1()
            .border_color(palette.border)
            .when(writable, |button| button.on_click(open(rules)))
    };
    let row = div().flex().flex_shrink(0.0).justify_center().gap(px(8.0));
    Some(if empty {
        row.child(action(
            "desktop.explorer.collection.add_docs",
            "Add docs",
            Some(false),
        ))
        .child(action(
            "desktop.explorer.collection.add_rules",
            "Add rules",
            Some(true),
        ))
    } else {
        row.child(action("desktop.explorer.collection.edit", "Edit", None))
    })
}
