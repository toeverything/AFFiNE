use std::{rc::Rc, sync::Arc};

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    App, Div, ElementId, InteractiveElement, ParentElement, Pixels, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{Controls, Destination, DocAction, Menu, Popup, button, vertical_scroll};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, STAR_FILLED_SVG,
    STAR_ICON_SVG, TAG_ICON_SVG, TRASH_ICON_SVG,
    doc_store::DocViews,
    split_view::DesktopRoute,
    widgets::menu_item::{MenuRowStyle, menu_row, menu_surface},
};

const ITEM_HEIGHT: Pixels = px(30.0);
const NEW_DOC_MENU_WIDTH: f32 = 272.0;

/// The `BlockCard`s of `CreateNewPagePopup`: a page, an edgeless, and an import.
fn new_doc_cards(
    controls: &Controls,
    palette: DesktopPalette,
    theme: ThemeMode,
    locale: Locale,
    app: &App,
) -> Vec<Stateful<Div>> {
    let tokens = crate::theme_tokens_for(theme);
    let card_bg = crate::theme_color(tokens, "--affine-white-80", tokens.background_primary);
    // Every card writes to the workspace, so a read-only workspace shows them disabled.
    let enabled = !controls.shell.read(app).is_workspace_readonly();
    let card = |id: &'static str, (title, desc): (Key, Key), icon: &'static [u8]| {
        let title = title.t(locale);
        let (text, secondary) = if enabled {
            (palette.text_primary, palette.text_secondary)
        } else {
            (palette.text_muted, palette.text_muted)
        };
        div()
            .id(id)
            .snapshot(
                ui::snap_id!("desktop.explorer.menu.{id}"),
                Some(ui::snap_id!("desktop.explorer.menu")),
            )
            .snapshot_text(title)
            .flex()
            .items_center()
            .gap(px(12.0))
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .bg(card_bg)
            .shadow(crate::theme_shadow(theme, "--affine-shadow-1"))
            .when(enabled, |card| {
                card.tab_stop(true)
                    .cursor_pointer()
                    .hover(move |style| style.bg(palette.hover_color))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .text_color(text)
                    .child(title)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(20.0))
                            .text_color(secondary)
                            .child(desc.t(locale)),
                    ),
            )
            .child(
                svg()
                    .data(icon)
                    .size(px(20.0))
                    .flex_shrink(0.0)
                    .text_color(text),
            )
    };
    let mut cards = vec![
        card(
            "new_page",
            (
                Key::ShellWorkbenchNewDocPage,
                Key::ShellWorkbenchNewDocPageDesc,
            ),
            DOC_ICON_SVG,
        )
        .when(enabled, |card| {
            card.on_click(controls.new_doc(Some(DocMode::Page)))
        }),
        card(
            "new_edgeless",
            (
                Key::ShellWorkbenchNewDocEdgeless,
                Key::ShellWorkbenchNewDocEdgelessDesc,
            ),
            EDGELESS_ICON_SVG,
        )
        .when(enabled, |card| {
            card.on_click(controls.new_doc(Some(DocMode::Edgeless)))
        }),
    ];
    // `CollectionListHeader` of `0.27.5` gives `PageListNewPageButton` no import.
    if !matches!(controls.location.route, DesktopRoute::Collection(_)) {
        let (state, shell) = (controls.state.clone(), controls.shell.clone());
        cards.push(
            card(
                "import",
                (
                    Key::ShellWorkbenchImport,
                    Key::ShellWorkbenchNewDocImportDesc,
                ),
                icons::IMPORT.svg.as_bytes(),
            )
            .when(enabled, |card| {
                card.on_click(move |_, window, app| {
                    app.stop_propagation();
                    state.update(app, |state, cx| {
                        state.popup = None;
                        cx.notify();
                    });
                    shell.update(app, |shell, cx| shell.show_doc_import(window, cx));
                })
            }),
        );
    }
    cards
}

pub(super) fn render_menu(
    popup: &Popup,
    controls: &Controls,
    palette: DesktopPalette,
    (writable, can_split, favorite): (bool, bool, bool),
    tags: &[TagMenuRow],
    order_ids: Rc<Vec<String>>,
    (theme, max_height): (ThemeMode, Pixels),
    app: &ui::App,
) -> Stateful<Div> {
    let language = &controls.shell.read(app).state.display_language;
    let locale = Locale::parse(language);
    let mut menu = menu_surface("desktop.explorer.menu", theme, palette)
        .snapshot(
            ui::snap_id!("desktop.explorer.menu"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .w(px(192.0))
        .text_color(palette.text_primary);
    menu.style().max_size.height = Some(max_height.into());
    let tinted = |id: &'static str,
                  label: &'static str,
                  (icon, icon_color): (&'static [u8], ui::Hsla),
                  enabled: bool| {
        let style = MenuRowStyle::new(30.0, 8.0, 4.0, 8.0, 14.0, 20.0, palette).colors(
            if enabled {
                palette.text_primary
            } else {
                palette.text_muted
            },
            icon_color,
        );
        menu_row(id, id, label, icon, style, enabled, id == "trash", palette)
            .snapshot(
                ui::snap_id!("desktop.explorer.menu.{id}"),
                Some(ui::snap_id!("desktop.explorer.menu")),
            )
            .snapshot_text(label)
            .when(enabled, |row| row.tab_stop(true))
    };
    let item = |id: &'static str, label: &'static str, icon: &'static [u8], enabled: bool| {
        tinted(id, label, (icon, palette.text_secondary), enabled)
    };
    match &popup.menu {
        Menu::Navigation { display, create } => {
            for (id, label, icon, target) in [
                (
                    "nav.docs",
                    Key::ShellWorkbenchDocsHeader,
                    DOC_ICON_SVG,
                    Destination::Docs,
                ),
                (
                    "nav.collections",
                    Key::ShellWorkbenchCollections,
                    crate::COLLECTION_ICON_SVG,
                    Destination::Collections,
                ),
                (
                    "nav.tags",
                    Key::ShellWorkbenchTags,
                    TAG_ICON_SVG,
                    Destination::Tags,
                ),
            ] {
                menu = menu.child(
                    item(id, label.t(locale), icon, true)
                        .on_click(controls.navigate(DesktopRoute::AllDocs, Some(target))),
                );
            }
            if *display {
                menu = menu.child(
                    item(
                        "nav.display",
                        Key::ShellLabelsDisplay.t(locale),
                        icons::SETTINGS.svg.as_bytes(),
                        true,
                    )
                    .on_click(controls.open_menu(Menu::Display, false)),
                );
            }
            if *create {
                menu = menu.child(
                    item(
                        "nav.new_doc",
                        Key::ShellWorkbenchNewDoc.t(locale),
                        crate::PLUS_ICON_SVG,
                        true,
                    )
                    .on_click(controls.open_menu(Menu::NewDoc, false)),
                );
            }
        }
        Menu::Row(id) => {
            let info_label = Key::ShellWorkbenchViewInfo.t(locale);
            let one = || vec![id.clone()];
            let (favorite_label, favorite_icon) = if favorite {
                (
                    Key::ShellWorkbenchRemoveFromFavourites.t(locale),
                    (STAR_FILLED_SVG, palette.accent),
                )
            } else {
                (
                    Key::ShellWorkbenchAddToFavourites.t(locale),
                    (STAR_ICON_SVG, palette.text_secondary),
                )
            };
            menu = menu
                .w(px(240.0))
                .child(
                    tinted("favorite", favorite_label, favorite_icon, writable)
                        .when(writable, |row| {
                            row.on_click(controls.doc_action(one(), DocAction::Favorite))
                        }),
                )
                .child(
                    item("info", info_label, icons::INFORMATION.svg.as_bytes(), true)
                        .on_click(controls.view_info(id.clone())),
                )
                .child(
                    item(
                        "new_tab",
                        Key::ShellWorkbenchOpenInNewTab.t(locale),
                        icons::OPEN_IN_NEW.svg.as_bytes(),
                        true,
                    )
                    .on_click(controls.doc_action(one(), DocAction::NewTab)),
                )
                .when(can_split, |menu| {
                    menu.child(
                        item(
                            "split",
                            Key::ShellWorkbenchOpenInSplitView.t(locale),
                            icons::SPLIT_VIEW.svg.as_bytes(),
                            true,
                        )
                        .on_click(controls.doc_action(one(), DocAction::Split)),
                    )
                })
                .child(
                    item(
                        "duplicate",
                        Key::ShellWorkbenchDuplicate.t(locale),
                        icons::DUPLICATE.svg.as_bytes(),
                        writable,
                    )
                    .when(writable, |row| {
                        row.on_click(controls.doc_action(one(), DocAction::Duplicate))
                    }),
                )
                .child(
                    item(
                        "trash",
                        Key::ShellWorkbenchMoveToTrash.t(locale),
                        TRASH_ICON_SVG,
                        writable,
                    )
                    .when(writable, |row| row.on_click(controls.trash(one(), false))),
                );
        }
        Menu::NewDoc => {
            menu = menu
                .w(px(NEW_DOC_MENU_WIDTH))
                .p(px(8.0))
                .gap(px(8.0))
                .bg({
                    let tokens = crate::theme_tokens_for(theme);
                    crate::theme_color(
                        tokens,
                        "--affine-background-overlay-panel-color",
                        tokens.background_primary,
                    )
                })
                .children(new_doc_cards(controls, palette, theme, locale, app));
        }
        Menu::TagSwitch(current, search) => {
            let empty = tags.is_empty();
            menu.style().max_size.height = Some(max_height.min(px(400.0)).into());
            menu = menu
                .w(px(240.0))
                .p(px(0.0))
                .child(div().px(px(4.0)).pt(px(4.0)).child(search.clone()))
                .child(div().h(px(1.0)).mt(px(2.0)).bg(palette.border))
                .when(empty, |menu| {
                    menu.child(
                        div()
                            .snapshot(
                                ui::snap_id!("desktop.explorer.tag_switch.empty"),
                                Some(ui::snap_id!("desktop.explorer.menu")),
                            )
                            .snapshot_text(Key::ShellLabelsFoundZeroResults.t(locale))
                            .px(px(12.0))
                            .py(px(8.0))
                            .text_size(px(14.0))
                            .text_color(palette.text_secondary)
                            .child(Key::ShellLabelsFoundZeroResults.t(locale)),
                    )
                })
                .child(vertical_scroll(
                    "desktop.explorer.tag_switcher",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .p(px(4.0))
                        .children(tags.iter().map(|(tag, label, color)| {
                            let checked = tag.as_ref() == current;
                            let mut row = div()
                                .id(ElementId::NamedInteger(
                                    SharedString::new_static("explorer-tag-switch"),
                                    ui::hash(&tag),
                                ))
                                .snapshot(
                                    ui::snap_id!("desktop.explorer.tag_switch.{tag}"),
                                    Some(ui::snap_id!("desktop.explorer.menu")),
                                )
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .h(ITEM_HEIGHT)
                                .px(px(4.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .text_size(px(14.0))
                                .hover(move |style| style.bg(palette.hover_color))
                                .child(
                                    div()
                                        .w(px(18.0))
                                        .flex()
                                        .flex_shrink(0.0)
                                        .justify_center()
                                        .child(
                                            div()
                                                .size(px(7.0))
                                                .rounded(px(3.5))
                                                .bg(ui::rgb(*color & 0x00ff_ffff)),
                                        ),
                                )
                                .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                                .when(checked, |row| {
                                    row.child(
                                        svg()
                                            .data(icons::DONE.svg.as_bytes())
                                            .size(px(20.0))
                                            .flex_shrink(0.0)
                                            .text_color(palette.accent),
                                    )
                                });
                            if !checked {
                                let tag = tag.clone();
                                row = row.on_click(controls.navigate_with(
                                    move || DesktopRoute::Tag(tag.to_string()),
                                    None,
                                ));
                            } else {
                                row = row.on_click(controls.change(|state, _| state.popup = None));
                            }
                            row
                        })),
                ));
        }
        Menu::Tag => {
            if tags.is_empty() {
                let no_tags = Key::ShellLabelsNoWorkspaceTags.t(locale);
                let mut row = button("No workspace tags", no_tags, palette, false).h(ITEM_HEIGHT);
                row.style().justify_content = Some(ui::JustifyContent::FlexStart);
                menu = menu.child(row);
            } else {
                menu.style().max_size.height = Some(max_height.min(px(224.0)).into());
                menu = menu.child(vertical_scroll(
                    "desktop.explorer.tag_picker",
                    div()
                        .flex()
                        .flex_col()
                        .children(tags.iter().map(|(tag, label, _)| {
                            let mut row = button(
                                ElementId::NamedInteger(
                                    SharedString::new_static("explorer-tag-option"),
                                    ui::hash(&tag),
                                ),
                                label.clone(),
                                palette,
                                writable,
                            )
                            .h(ITEM_HEIGHT);
                            row.style().justify_content = Some(ui::JustifyContent::FlexStart);
                            row.w_full().when(writable, |button| {
                                let tag = tag.clone();
                                button.on_click(controls.with_selected(
                                    Rc::clone(&order_ids),
                                    move |c, ids| {
                                        c.doc_action(ids, DocAction::Tag(tag.to_string()))
                                    },
                                ))
                            })
                        })),
                ));
            }
        }
        Menu::Display | Menu::AddPinnedCollection => {}
    }
    if !matches!(popup.menu, Menu::Tag | Menu::TagSwitch(..)) {
        menu.style().overflow.y = Some(ui::Overflow::Scroll);
    }
    menu
}

pub(super) fn render_selection_controls(
    selected_count: usize,
    order_ids: Rc<Vec<String>>,
    controls: &Controls,
    palette: DesktopPalette,
    app: &ui::App,
) -> Div {
    let (language, all_selected, any_selected) = (
        &controls.shell.read(app).state.display_language,
        !order_ids.is_empty() && order_ids.len() == selected_count,
        selected_count > 0,
    );
    let locale = Locale::parse(language);
    let sel_all_label = if all_selected {
        Key::ShellWorkbenchClear.t(locale)
    } else {
        Key::ShellWorkbenchSelectAll.t(locale)
    };
    let order = Rc::clone(&order_ids);
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(
            button("desktop.explorer.select_all", sel_all_label, palette, true)
                .snapshot(
                    ui::snap_id!("desktop.explorer.select_all"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .on_click(controls.change(move |state, _| {
                    state.selected.replace(if all_selected {
                        Default::default()
                    } else {
                        order.iter().cloned().collect()
                    });
                })),
        )
        .child(
            super::menu_button(
                "desktop.explorer.add_tag",
                Key::ShellWorkbenchAddTag.t(locale),
                palette,
                any_selected,
            )
            .snapshot(
                ui::snap_id!("desktop.explorer.add_tag"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .when(any_selected, |btn| {
                controls.popup_button(btn, Menu::Tag, app)
            }),
        )
}

type TagMenuRow = (SharedString, SharedString, u32);

#[derive(Default)]
pub(super) struct TagMenuCache {
    source: Option<(Arc<DocViews>, ThemeMode)>,
    rows: Rc<[TagMenuRow]>,
    matches: Option<(ui::EntityId, u64, Rc<[TagMenuRow]>)>,
}

impl TagMenuCache {
    pub(super) fn rows(
        &mut self,
        controls: &Controls,
        menu: &Menu,
        theme: ThemeMode,
        app: &App,
    ) -> Rc<[TagMenuRow]> {
        let search = match menu {
            Menu::TagSwitch(_, search) => Some(search),
            Menu::Tag => None,
            _ => return Rc::default(),
        };
        let views = controls.shell.read(app).state.store.views();
        if self
            .source
            .as_ref()
            .is_none_or(|(source, old_theme)| *old_theme != theme || !Arc::ptr_eq(source, &views))
        {
            let tokens = crate::theme_tokens_for(theme);
            self.rows = views
                .tags
                .iter()
                .map(|tag| {
                    (
                        tag.definition.id.as_str().into(),
                        tag.definition.name.as_str().into(),
                        tag.color(tokens),
                    )
                })
                .collect();
            self.matches = None;
            self.source = Some((views, theme));
        }
        let Some(search) = search else {
            return self.rows.clone();
        };
        let (id, rev) = (search.entity_id(), controls.state.read(app).tag_search_rev);
        if let Some((cached_id, cached_rev, matched)) = &self.matches
            && (*cached_id, *cached_rev) == (id, rev)
        {
            return matched.clone();
        }
        let query = search.read(app);
        let matches: Rc<[TagMenuRow]> = self
            .rows
            .iter()
            .filter(|(_, name, _)| query.matches(name))
            .cloned()
            .collect();
        self.matches = Some((id, rev, matches.clone()));
        matches
    }
}
