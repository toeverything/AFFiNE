use std::rc::Rc;

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    AnyElement, App, BoxShadow, Div, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, hsla,
    prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{
    Controls, DocAction, DocRowKey, ExplorerState, PageWidth,
    cache::{CachedExplorerOrder, CachedRowDisplay},
    doc_identity,
    grouping::{GROUP_HEADER_PREFIX, render_group_header},
    max_width, selection_icon,
};
use crate::{
    DesktopFlexExt, DesktopPalette, SPLIT_ICON_SVG, STAR_FILLED_SVG, STAR_ICON_SVG, TRASH_ICON_SVG,
    dnd::{DragOrigin, DragSource},
    doc_store::{DesktopDocMeta, DisplayPreference, ExplorerPropertySnapshot},
    theme_color, theme_tokens_for,
    workbench::page_header::doc_icon::DocFallbackIcon,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn doc_row(
    key: &DocRowKey,
    (grid, writable, can_split): (bool, bool, bool),
    cached: &CachedExplorerOrder,
    prefs: &DisplayPreference,
    locale: Locale,
    palette: DesktopPalette,
    controls: &Controls,
    app: &App,
) -> AnyElement {
    let state = controls.state.read(app);
    let selecting = state.selecting && writable;

    if let Some(group_key) = key.id.strip_prefix(GROUP_HEADER_PREFIX) {
        let Some(group) = cached.group_by_key(group_key) else {
            return div().into_any_element();
        };
        let collapsed = state.collapsed_groups.contains(group_key);
        return render_group_header(
            group,
            collapsed,
            (selecting, writable),
            &state.selected,
            palette,
            controls,
        );
    }

    doc_card(
        &key.id,
        key.group.first().map(String::as_str),
        (grid, writable, can_split),
        cached,
        prefs,
        locale,
        palette,
        controls,
        app,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn doc_card(
    doc_id: &str,
    group: Option<&str>,
    (grid, writable, can_split): (bool, bool, bool),
    cached: &CachedExplorerOrder,
    prefs: &DisplayPreference,
    locale: Locale,
    palette: DesktopPalette,
    controls: &Controls,
    app: &App,
) -> AnyElement {
    let shell = controls.shell.read(app);
    let store = &shell.state.store;
    let theme = shell.state.theme;
    let state = controls.state.read(app);
    let selecting = state.selecting && writable;
    let Some(entry) = store.get_doc(doc_id) else {
        return div().into_any_element();
    };
    let doc = &entry.meta;
    doc_item(
        doc,
        group,
        &cached.row_display(doc, store, theme, locale),
        (grid, writable, can_split),
        (selecting, state.selected.contains(&doc.id)),
        prefs,
        (&cached.props, locale),
        (palette, theme),
        (controls, &cached.order_ids, app),
    )
}

pub(in crate::views_extra) fn doc_icon(doc: &DesktopDocMeta, today: &str) -> &'static [u8] {
    DocFallbackIcon::from_doc(doc, today).icon_svg()
}

pub(super) fn doc_title(doc: &DesktopDocMeta, untitled: &'static str) -> SharedString {
    if doc.title.trim().is_empty() {
        SharedString::new_static(untitled)
    } else {
        SharedString::from(&doc.title)
    }
}

pub(super) fn empty(label: &'static str, palette: DesktopPalette) -> Div {
    div()
        .flex()
        .justify_center()
        .py(px(64.0))
        .text_color(palette.text_muted)
        .child(label)
}

#[allow(clippy::too_many_arguments)]
fn doc_item(
    doc: &DesktopDocMeta,
    doc_group: Option<&str>,
    display: &CachedRowDisplay,
    (grid, writable, can_split): (bool, bool, bool),
    (selecting, selected): (bool, bool),
    prefs: &DisplayPreference,
    (props, locale): (&ExplorerPropertySnapshot, Locale),
    (palette, theme): (DesktopPalette, ThemeMode),
    (controls, order, app): (&Controls, &Rc<Vec<String>>, &App),
) -> AnyElement {
    let id = &display.doc_id;
    let identity = doc_identity(id);
    let group = "desktop-explorer-row";
    let state = &controls.shell.read(app).state;
    let icon = doc_icon(doc, &state.today_date);
    let custom_icon = state.store.doc_icon(id);
    let base = div()
        .id(("DesktopExplorerRow", identity))
        .snapshot(
            ui::snap_id!("desktop.list.doc.{id}"),
            Some("desktop.workbench"),
        )
        .when_some(doc_group, |row, key| {
            row.snapshot_surface(ui::snap_id!("group.{key}"))
        })
        .group(group)
        .min_w_0()
        .cursor_pointer();
    let mut base = base.on_click(controls.row_click(id.clone(), order.clone(), writable));
    if writable && !selecting {
        let shell = controls.shell.clone();
        let id = id.clone();
        base = base.on_mouse_down(MouseButton::Left, move |event, window, app| {
            let source = DragSource::doc(id.as_str(), DragOrigin::List);
            shell.update(app, |shell, _| {
                shell.begin_drag(source, event.position, window)
            });
        });
    }
    base.interactivity()
        .on_aux_click(controls.row_aux_click(id.clone()));

    let hover_only = |mut element: ui::Stateful<Div>| {
        element.style().visibility = Some(ui::Visibility::Hidden);
        element.group_hover(group, |mut style| {
            style.visibility = Some(ui::Visibility::Visible);
            style
        })
    };

    let actions = build_quick_actions(
        doc,
        id,
        identity,
        (writable, can_split, selecting, selected),
        prefs,
        palette,
        controls,
        &hover_only,
        grid,
        app,
    );

    let title = display.title.clone();
    let show_list_body = !grid && prefs.show_doc_preview && !display.summary.is_empty();
    let title_block = if show_list_body {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .truncate()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(display.summary.clone()),
            )
            .into_any_element()
    } else {
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(14.0))
            .font_weight(FontWeight::MEDIUM)
            .child(title)
            .into_any_element()
    };

    let checkbox = || {
        div()
            .flex_shrink(0.0)
            .when(selected, |icon| {
                icon.snapshot(
                    ui::snap_id!("desktop.explorer.selected.{id}"),
                    Some("desktop.workbench"),
                )
            })
            .child(selection_icon(selected, palette))
    };
    let title_row = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .min_w_0()
        .children((selecting && !grid).then(&checkbox))
        .when(prefs.show_doc_icon, |row| {
            row.child(crate::workbench::page_header::doc_icon::doc_icon_or_svg(
                custom_icon.as_ref(),
                icon,
                18.0,
                16.0,
                palette.text_secondary,
                theme,
            ))
        })
        .child(title_block);

    let badges = render_display_badges(doc, prefs, props, &display.tag_chips, locale, palette);
    let inline_dates = render_inline_dates(display, prefs, palette);

    if grid {
        let tokens = theme_tokens_for(theme);
        let card_bg = theme_color(
            tokens,
            "--affine-v2-layer-background-mobile-secondary",
            tokens.background_secondary,
        );
        let (border, hover_border) = if selected {
            let primary = theme_color(
                tokens,
                "--affine-v2-layer-insideBorder-primaryBorder",
                tokens.primary,
            );
            (primary, primary)
        } else {
            (
                theme_color(
                    tokens,
                    "--affine-v2-layer-insideBorder-border",
                    tokens.border,
                ),
                theme_color(tokens, "--affine-v2-pagelist-hoverBorder", tokens.border),
            )
        };
        let shadow =
            BoxShadow::new(px(0.0), px(2.0), hsla(0.0, 0.0, 0.0, 0.05)).blur_radius(px(3.0));
        let hover_shadow =
            BoxShadow::new(px(0.0), px(4.0), hsla(0.0, 0.0, 0.0, 0.10)).blur_radius(px(6.0));
        let mut header_row = title_row;
        for act in actions {
            header_row = header_row.child(act);
        }
        header_row = header_row.children(selecting.then(checkbox));
        base.flex()
            .size_full()
            .flex_col()
            .p(px(16.0))
            .rounded(px(12.0))
            .bg(card_bg)
            .border_1()
            .border_color(border)
            .shadow([shadow].into_iter().collect())
            .hover(move |style| {
                style
                    .border_color(hover_border)
                    .shadow([hover_shadow].into_iter().collect())
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex_col()
                    .gap(px(8.0))
                    .overflow_hidden()
                    .child(header_row)
                    .when(prefs.show_doc_preview, |card| {
                        card.child(
                            div()
                                .flex_1()
                                .min_h(px(20.0))
                                .overflow_hidden()
                                .text_size(px(12.0))
                                .line_height(px(20.0))
                                .text_color(palette.text_muted)
                                .child(display.summary.clone()),
                        )
                    })
                    .when(!prefs.show_doc_preview, |card| card.child(div().flex_1()))
                    .children(badges)
                    .children(inline_dates),
            )
    } else {
        let mut row = base
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .min_h(px(42.0))
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .bg(if selected {
                palette.bg_active
            } else {
                ui::transparent_black()
            })
            .hover(move |style| style.bg(palette.hover_overlay))
            .child(title_row.flex_1().min_w(px(96.0)))
            .children(badges)
            .children(inline_dates);
        for act in actions {
            row = row.child(act);
        }
        row
    }
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn build_quick_actions(
    doc: &DesktopDocMeta,
    id: &SharedString,
    identity: u64,
    (writable, can_split, selecting, selected): (bool, bool, bool, bool),
    prefs: &DisplayPreference,
    palette: DesktopPalette,
    controls: &Controls,
    hover_only: &impl Fn(ui::Stateful<Div>) -> ui::Stateful<Div>,
    grid: bool,
    app: &App,
) -> Vec<AnyElement> {
    let mut actions = Vec::new();

    if prefs.quick_favorite {
        let star = div()
            .id(("DesktopExplorerFavorite", identity))
            .snapshot(
                ui::snap_id!("desktop.explorer.favorite.{id}"),
                Some("desktop.workbench"),
            )
            .size(px(28.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .when(writable, |star| {
                star.cursor_pointer()
                    .hover(move |style| style.bg(palette.hover_overlay))
                    .on_click(controls.doc_one_action(id.clone(), DocAction::Favorite))
            })
            .child(
                svg()
                    .data(if doc.is_favorite {
                        STAR_FILLED_SVG
                    } else {
                        STAR_ICON_SVG
                    })
                    .size(px(18.0))
                    .text_color(if doc.is_favorite {
                        palette.accent
                    } else {
                        palette.text_secondary
                    }),
            );
        actions.push(
            if doc.is_favorite {
                star
            } else {
                hover_only(star)
            }
            .into_any_element(),
        );
    }

    if prefs.quick_split && can_split {
        let btn = div()
            .id(("DesktopExplorerQuickSplit", identity))
            .snapshot(
                ui::snap_id!("desktop.explorer.quick_split.{id}"),
                Some("desktop.workbench"),
            )
            .size(px(28.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .on_click(controls.doc_one_action(id.clone(), DocAction::Split))
            .child(
                svg()
                    .data(SPLIT_ICON_SVG)
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
            );
        actions.push(hover_only(btn).into_any_element());
    }

    if prefs.quick_tab {
        let btn = div()
            .id(("DesktopExplorerQuickTab", identity))
            .snapshot(
                ui::snap_id!("desktop.explorer.quick_tab.{id}"),
                Some("desktop.workbench"),
            )
            .size(px(28.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .on_click(controls.doc_one_action(id.clone(), DocAction::NewTab))
            .child(
                svg()
                    .data(icons::OPEN_IN_NEW.svg.as_bytes())
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
            );
        actions.push(hover_only(btn).into_any_element());
    }

    if prefs.quick_trash && writable {
        let btn = div()
            .id(("DesktopExplorerQuickTrash", identity))
            .snapshot(
                ui::snap_id!("desktop.explorer.quick_trash.{id}"),
                Some("desktop.workbench"),
            )
            .size(px(28.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .on_click(controls.trash_one(id.clone()))
            .child(
                svg()
                    .data(TRASH_ICON_SVG)
                    .size(px(16.0))
                    .text_color(palette.danger),
            );
        actions.push(hover_only(btn).into_any_element());
    }

    if prefs.quick_select && writable && !selecting {
        let state = controls.state.clone();
        let focus = controls.focus.clone();
        let id_sel = id.clone();
        let btn = div()
            .id(("DesktopExplorerQuickSelect", identity))
            .snapshot(
                ui::snap_id!("desktop.explorer.quick_select.{id}"),
                Some("desktop.workbench"),
            )
            .size(px(28.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .on_click(move |_, window, app| {
                app.stop_propagation();
                window.focus(&focus, app);
                state.update(app, |s: &mut ExplorerState, cx| {
                    s.selecting = true;
                    s.toggle(&id_sel);
                    s.popup = None;
                    cx.notify();
                });
            })
            .child(selection_icon(selected, palette));
        actions.push(hover_only(btn).into_any_element());
    }

    if grid && selecting {
        return actions;
    }

    let more = div()
        .id(("DesktopExplorerMenu", identity))
        .snapshot(
            ui::snap_id!("desktop.explorer.doc_menu.{id}"),
            Some("desktop.workbench"),
        )
        .size(px(28.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |style| style.bg(palette.hover_overlay))
        .child(
            svg()
                .data(icons::MORE_VERTICAL.svg.as_bytes())
                .size(px(18.0))
                .text_color(palette.text_secondary),
        );
    let more = controls.popup_button(more, super::Menu::Row(id.clone()), app);
    actions.push(hover_only(more).into_any_element());
    actions
}

fn render_display_badges(
    doc: &DesktopDocMeta,
    prefs: &DisplayPreference,
    props: &ExplorerPropertySnapshot,
    tag_chips: &[(SharedString, u32)],
    locale: Locale,
    palette: DesktopPalette,
) -> Option<Div> {
    let mut wrap = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(4.0))
        .min_w_0();
    let mut count = 0usize;

    let badge_pill = |label: String| {
        max_width(div(), px(140.0))
            .h(px(22.0))
            .px(px(7.0))
            .rounded(px(11.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_canvas)
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(px(11.0))
            .text_color(palette.text_secondary)
            .truncate()
            .child(label)
    };

    if prefs.has_property("system:docPrimaryMode") {
        let label = match doc.default_mode {
            DocMode::Page => Key::ShellWorkbenchPage.t(locale),
            DocMode::Edgeless => Key::ShellWorkbenchEdgeless.t(locale),
        };
        wrap = wrap.child(badge_pill(label.to_owned()));
        count += 1;
    }

    if prefs.has_property("system:pageWidth")
        && let Some(width) = doc.page_width
    {
        let label = match width {
            PageWidth::Standard => Key::ShellWorkbenchStandardWidth.t(locale),
            PageWidth::Full => Key::ShellWorkbenchFullWidth.t(locale),
        };
        wrap = wrap.child(badge_pill(label.to_owned()));
        count += 1;
    }

    if prefs.has_property("system:journal")
        && let Some(ref date) = doc.journal_date
    {
        wrap = wrap.child(badge_pill(date.clone()));
        count += 1;
    }

    for def in &props.custom_defs {
        if !prefs.has_custom_property(&def.id) {
            continue;
        }
        let name = def
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(Key::ShellWorkbenchProperty.t(locale));
        let val = props
            .custom_values
            .get(&doc.id)
            .and_then(|map| map.get(&def.id))
            .map(String::as_str)
            .unwrap_or("");
        if def.property_type == "checkbox" {
            let checked = val == "true";
            let glyph = if checked {
                icons::CHECKBOX_CHECKED_LINEAR
            } else {
                icons::CHECKBOX_UNCHECKED
            };
            wrap = wrap.child(
                max_width(div(), px(140.0))
                    .h(px(22.0))
                    .px(px(7.0))
                    .rounded(px(11.0))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.bg_canvas)
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .child(
                        svg()
                            .data(glyph.svg.as_bytes())
                            .size(px(12.0))
                            .flex_shrink(0.0)
                            .text_color(if checked {
                                palette.accent
                            } else {
                                palette.text_muted
                            }),
                    )
                    .child(div().truncate().child(name.to_owned())),
            );
            count += 1;
        } else if !val.is_empty() {
            wrap = wrap.child(badge_pill(format!("{name}: {val}")));
            count += 1;
        }
    }

    if prefs.has_property("system:tags") {
        for (label, color) in tag_chips {
            wrap = wrap.child(tag_chip(label.clone(), *color, palette));
            count += 1;
        }
    }

    (count > 0).then_some(wrap)
}

fn tag_chip(tag: SharedString, color: u32, palette: DesktopPalette) -> Div {
    let dot = ui::rgb(color & 0x00ff_ffff);
    max_width(div(), ui::relative(1.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(6.0))
        .bg(palette.bg_pill)
        .text_size(px(11.0))
        .text_color(palette.text_secondary)
        .child(
            div()
                .size(px(6.0))
                .flex_shrink(0.0)
                .rounded(px(3.0))
                .bg(dot),
        )
        .child(div().truncate().child(tag))
}

fn render_inline_dates(
    display: &CachedRowDisplay,
    prefs: &DisplayPreference,
    palette: DesktopPalette,
) -> Option<Div> {
    let show_created = prefs.has_property("system:createdAt");
    let show_updated = prefs.has_property("system:updatedAt");
    if !show_created && !show_updated {
        return None;
    }
    let mut row = div()
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .gap(px(8.0))
        .text_size(px(12.0))
        .text_color(palette.text_muted);
    if show_created {
        row = row.child(
            display
                .created_label
                .clone()
                .unwrap_or(SharedString::new_static("Created —")),
        );
    }
    if show_updated {
        row = row.child(display.updated_label.clone());
    }
    Some(row)
}

#[cfg(test)]
mod tests {
    use affine_store::workspace_db::{NavigationEdit, WorkspaceTag};
    use anyhow::{Context as _, Result};
    use ui::{
        AppContext, Application, Background, Bounds, HeadlessPlatform, WindowBounds, WindowOptions,
        point, px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, DesktopRoute, DesktopShellView, register_desktop_fonts};

    #[test]
    fn all_docs_list_and_grid_use_theme_tag_colors_and_keep_literal_rgb() -> Result<()> {
        for (mode, semantic) in [(ThemeMode::Light, 0x4f90ff), (ThemeMode::Dark, 0x4f90ff)] {
            let mut state = DesktopAppState::seed_showcase(mode, "2026-12-02");
            let store = &mut state.store;
            for (id, color) in [
                ("semantic", "var(--affine-tag-blue)"),
                ("literal", "#D04796"),
            ] {
                store
                    .directory
                    .db_mut()
                    .edit_navigation(
                        &NavigationEdit::CreateTag(WorkspaceTag {
                            id: id.into(),
                            name: id.into(),
                            color: color.into(),
                        }),
                        1_764_300_950,
                    )?
                    .context("create the tag")?;
            }
            store.load_navigation();
            let meta = &mut store
                .docs
                .get_mut("doc-sync")
                .context("get the showcase document")?
                .meta;
            meta.tags.extend(["semantic".into(), "literal".into()]);
            // The newest document takes the first grid row, inside the viewport.
            meta.updated_at_ms = 1_900_000_000_000;
            store.touch_meta();
            state.navigate_active_pane(DesktopRoute::AllDocs);

            let platform = HeadlessPlatform::new(1440, 900, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx)?;
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1440.0), px(900.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
            })?;
            let headless = platform
                .windows()
                .into_iter()
                .next()
                .context("get the window")?;

            for grid in [false, true] {
                headless.request_frame();
                let toggle = app.update(|cx| {
                    handle.update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let row = &frame.elements["desktop.list.doc.doc-sync"].bounds;
                        assert!(if grid {
                            row.height >= 148.0
                        } else {
                            row.height < 148.0
                        });
                        for rgb in [semantic, 0xd04796] {
                            let color = Background::from(ui::rgb(rgb));
                            assert!(
                                window.rendered_scene().quads.iter().any(|quad| {
                                    let bounds = quad.bounds;
                                    bounds.size.width.0 == 6.0
                                        && bounds.size.height.0 == 6.0
                                        && bounds.origin.x.0 >= row.x
                                        && bounds.origin.x.0 < row.x + row.width
                                        && bounds.origin.y.0 >= row.y
                                        && bounds.origin.y.0 < row.y + row.height
                                        && quad.background == color
                                }),
                                "{mode:?}, grid={grid}: missing tag dot {rgb:06x}"
                            );
                        }
                        let bounds = &frame.elements["desktop.explorer.grid"].bounds;
                        point(
                            px(bounds.x + bounds.width / 2.0),
                            px(bounds.y + bounds.height / 2.0),
                        )
                    })
                })?;
                if !grid {
                    headless.simulate_click(toggle);
                }
            }
        }
        Ok(())
    }
}
