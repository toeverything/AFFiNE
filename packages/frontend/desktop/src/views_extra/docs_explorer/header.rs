//! The `New doc` button of All Docs and the `Tags / <tag>` breadcrumb of a tag page.

use affine_client::i18n::find_language;
use affine_store::directory::DocMode;
use ui::{
    App, AppContext as _, ClickEvent, Div, InteractiveElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::{ThemeMode, icons::ARROW_DOWN_SMALL};

use super::{Controls, Destination, Menu, text_field::TextField};
use crate::{
    COLLECTION_ICON_SVG, DesktopFlexExt, DesktopPalette,
    doc_store::DesktopDocStore,
    split_view::DesktopRoute,
    views_extra::{button, resolve_tag_color},
};

/// `PageListNewPageButton`: the label creates a document of the default mode, and the arrow
/// opens the Page and Edgeless choices.
pub(super) fn new_doc_button(
    controls: &Controls,
    palette: DesktopPalette,
    writable: bool,
    app: &App,
) -> Div {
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
        .snapshot_text("New doc")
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
            controls.popup_button(arrow, Menu::NewDoc, app)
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
    app: &App,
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
        .child({
            let button = div()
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
                    let search = app.new(|cx| {
                        TextField::tag_search(cx.focus_handle(), palette, move |_, app| {
                            explorer.update(app, |_, cx| cx.notify());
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

// com.affine.collections.header in the Web locale resources.
fn collections_label(language: &str) -> &'static str {
    match find_language(language).map(|locale| locale.code) {
        Some("ar") => "المجموعات",
        Some("ca") => "Col·leccions",
        Some("de") => "Sammlungen",
        Some("es" | "es-AR" | "es-CL") => "Colecciones",
        Some("fa") => "مجموعه‌ها",
        Some("fr") => "Collections",
        Some("it") => "Collezioni",
        Some("ja") => "コレクション",
        Some("kk") => "Топтамалар",
        Some("ko") => "컬렉션",
        Some("nb-NO") => "Samlinger",
        Some("pl") => "Kolekcje",
        Some("pt-BR") => "Coleções",
        Some("ru") => "Коллекции",
        Some("sv-SE") => "Samlingar",
        Some("tr") => "Koleksiyonlar",
        Some("uk") => "Колекції",
        Some("ur") => "مجموعے",
        Some("zh-Hans") => "精选",
        Some("zh-Hant") => "精選",
        _ => "Collections",
    }
}

pub(super) fn collection_header(
    name: ui::SharedString,
    controls: &Controls,
    palette: DesktopPalette,
    writable: bool,
    app: &App,
) -> Div {
    let label = collections_label(&controls.shell.read(app).state.display_language);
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
                            "desktop.explorer.breadcrumb.collections",
                            Some("desktop.workbench"),
                        )
                        .tab_stop(true)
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
                                .snapshot("desktop.explorer.heading", Some("desktop.workbench"))
                                .snapshot_text(name.clone())
                                .min_w_0()
                                .truncate()
                                .child(name),
                        ),
                ),
        )
        .children(collection_actions(
            &controls.location.route,
            controls,
            palette,
            writable,
            false,
        ))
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

impl Controls {
    pub(super) fn new_doc(
        &self,
        mode: Option<DocMode>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |_, _, app| {
            app.stop_propagation();
            this.state.update(app, |state, cx| {
                state.popup = None;
                cx.notify();
            });
            this.shell.update(app, |shell, cx| {
                let Some(index) = this.location.pane_index(shell) else {
                    return;
                };
                shell.sync_editors(cx);
                shell.state.split.focus_pane(index);
                let mode = mode
                    .unwrap_or_else(|| crate::settings_modal::new_doc_default_mode(&shell.state));
                shell.state.create_new_doc(mode);
                cx.notify();
            });
        }
    }
}
