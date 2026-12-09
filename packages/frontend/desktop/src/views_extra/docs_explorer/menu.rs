use std::{rc::Rc, sync::Arc};

use affine_store::directory::DocMode;
use ui::{
    App, Div, ElementId, InteractiveElement, ParentElement, Pixels, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use super::{Controls, DocAction, Menu, Popup, button, vertical_scroll};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, PEEK_ICON_SVG,
    STAR_FILLED_SVG, STAR_ICON_SVG, TRASH_ICON_SVG, doc_store::DocViews, split_view::DesktopRoute,
};

const ITEM_HEIGHT: Pixels = px(30.0);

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
    let locale = crate::i18n::Locale::parse(language);
    let t = crate::i18n::workbench(language);
    let mut menu = div()
        .id("desktop.explorer.menu")
        .snapshot(
            ui::snap_id!("desktop.explorer.menu"),
            Some("desktop.workbench"),
        )
        .occlude()
        .flex()
        .flex_col()
        .w(px(192.0))
        .p(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .text_color(palette.text_primary)
        .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"));
    menu.style().max_size.height = Some(max_height.into());
    let item = |id: &'static str, label: &'static str, icon: &'static [u8], enabled: bool| {
        let danger = id == "trash";
        let color = if enabled {
            palette.text_primary
        } else {
            palette.text_muted
        };
        div()
            .id(id)
            .snapshot(
                ui::snap_id!("desktop.explorer.menu.{id}"),
                Some("desktop.explorer.menu"),
            )
            .snapshot_text(label)
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .gap(px(8.0))
            .h(ITEM_HEIGHT)
            .px(px(8.0))
            .rounded(px(4.0))
            .text_size(px(14.0))
            .text_color(color)
            .when(danger && enabled, |row| row.group(id))
            .map(|row| {
                if enabled {
                    row.tab_stop(true).cursor_pointer().hover(move |style| {
                        if danger {
                            style.bg(palette.danger_soft).text_color(palette.danger)
                        } else {
                            style.bg(palette.hover_color)
                        }
                    })
                } else {
                    row.opacity(0.55)
                }
            })
            .child(
                svg()
                    .data(icon)
                    .size(px(20.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary)
                    .when(danger && enabled, |icon| {
                        icon.group_hover(id, move |style| style.text_color(palette.danger))
                    }),
            )
            .child(div().min_w_0().truncate().child(label))
    };
    match &popup.menu {
        Menu::Row(id) => {
            let info_label = t.view_info;
            let one = || vec![id.clone()];
            let (favorite_label, favorite_icon) = if favorite {
                (t.remove_from_favourites, STAR_FILLED_SVG)
            } else {
                (t.add_to_favourites, STAR_ICON_SVG)
            };
            menu = menu
                .w(px(240.0))
                .child(
                    item("favorite", favorite_label, favorite_icon, writable)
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
                        t.open_in_new_tab,
                        icons::OPEN_IN_NEW.svg.as_bytes(),
                        true,
                    )
                    .on_click(controls.doc_action(one(), DocAction::NewTab)),
                )
                .when(can_split, |menu| {
                    menu.child(
                        item(
                            "split",
                            t.open_in_split_view,
                            icons::SPLIT_VIEW.svg.as_bytes(),
                            true,
                        )
                        .on_click(controls.doc_action(one(), DocAction::Split)),
                    )
                })
                .child(
                    item(
                        "peek",
                        crate::i18n::open_in_center_peek(locale),
                        PEEK_ICON_SVG,
                        true,
                    )
                    .on_click(controls.doc_action(one(), DocAction::Peek)),
                )
                .child(
                    item(
                        "duplicate",
                        t.duplicate,
                        icons::DUPLICATE.svg.as_bytes(),
                        writable,
                    )
                    .when(writable, |row| {
                        row.on_click(controls.doc_action(one(), DocAction::Duplicate))
                    }),
                )
                .child(
                    item("trash", t.move_to_trash, TRASH_ICON_SVG, writable)
                        .when(writable, |row| row.on_click(controls.trash(one()))),
                );
        }
        Menu::NewDoc => {
            menu = menu
                .child(
                    item("new_page", t.page, DOC_ICON_SVG, true)
                        .on_click(controls.new_doc(Some(DocMode::Page))),
                )
                .child(
                    item("new_edgeless", t.edgeless, EDGELESS_ICON_SVG, true)
                        .on_click(controls.new_doc(Some(DocMode::Edgeless))),
                );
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
                                Some("desktop.explorer.menu"),
                            )
                            .snapshot_text(crate::i18n::found_zero_results(locale))
                            .px(px(12.0))
                            .py(px(8.0))
                            .text_size(px(14.0))
                            .text_color(palette.text_secondary)
                            .child(crate::i18n::found_zero_results(locale)),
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
                                    Some("desktop.explorer.menu"),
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
                let no_tags = crate::i18n::no_workspace_tags(locale);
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

pub(super) fn render_selection_bar(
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
    let (locale, t) = (
        crate::i18n::Locale::parse(language),
        crate::i18n::workbench(language),
    );
    let label = crate::i18n::n_selected(locale, selected_count);
    let sel_all_label = if all_selected { t.clear } else { t.select_all };
    let order = Rc::clone(&order_ids);
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .snapshot(
                    ui::snap_id!("desktop.explorer.selected"),
                    Some("desktop.workbench"),
                )
                .snapshot_text(label.clone())
                .child(label),
        )
        .child(
            button("desktop.explorer.select_all", sel_all_label, palette, true)
                .snapshot(
                    ui::snap_id!("desktop.explorer.select_all"),
                    Some("desktop.workbench"),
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
            super::menu_button("desktop.explorer.add_tag", t.add_tag, palette, any_selected)
                .snapshot(
                    ui::snap_id!("desktop.explorer.add_tag"),
                    Some("desktop.workbench"),
                )
                .when(any_selected, |btn| {
                    controls.popup_button(btn, Menu::Tag, app)
                }),
        )
        .child(
            button(
                "desktop.explorer.trash",
                t.move_to_trash,
                palette,
                any_selected,
            )
            .snapshot(
                ui::snap_id!("desktop.explorer.trash"),
                Some("desktop.workbench"),
            )
            .when(any_selected, |btn| {
                btn.on_click(controls.with_selected(order_ids, |c, ids| c.trash(ids)))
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
