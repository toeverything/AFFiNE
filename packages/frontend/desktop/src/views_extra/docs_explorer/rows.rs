use std::rc::Rc;

use ui::{
    AnyElement, App, BoxShadow, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, hsla,
    prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled as _;
use ui_tokens::{ThemeMode, icons};

use super::{
    Controls, DocAction, DocRowKey, ExplorerState,
    cache::{CachedExplorerOrder, CachedRowDisplay},
    doc_identity,
    grouping::{GROUP_HEADER_PREFIX, render_group_header},
    row_properties::{render_display_badges, render_inline_properties},
    selection_icon,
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
    (padding_x, width): (f32, f32),
    cached: &CachedExplorerOrder,
    prefs: &DisplayPreference,
    direction: ui::Direction,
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
        let header = render_group_header(
            group,
            collapsed,
            (selecting, writable),
            &state.selected,
            palette,
            controls,
            app,
        );
        return if grid || padding_x <= 0.0 {
            header
        } else {
            div()
                .w_full()
                .px(px(padding_x))
                .child(header)
                .into_any_element()
        };
    }

    doc_card(
        &key.id,
        key.group.first().map(String::as_str),
        (writable, can_split),
        (!grid).then_some((padding_x, width)),
        cached,
        prefs,
        direction,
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
    (writable, can_split): (bool, bool),
    list_geometry: Option<(f32, f32)>,
    cached: &CachedExplorerOrder,
    prefs: &DisplayPreference,
    direction: ui::Direction,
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
        (writable, can_split),
        list_geometry,
        (selecting, state.selected.contains(&doc.id)),
        prefs,
        (&cached.props, &cached.builtin_props, locale),
        direction,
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

const LIST_PADDING: f32 = 8.0;
const LIST_GAP: f32 = 8.0;
const ACTION_SIZE: f32 = 28.0;
const MIN_BRIEF_WIDTH: f32 = 86.0;

#[allow(clippy::too_many_arguments)]
fn doc_item(
    doc: &DesktopDocMeta,
    doc_group: Option<&str>,
    display: &CachedRowDisplay,
    (writable, can_split): (bool, bool),
    list_geometry: Option<(f32, f32)>,
    (selecting, selected): (bool, bool),
    prefs: &DisplayPreference,
    (props, builtin_props, locale): (
        &ExplorerPropertySnapshot,
        &affine_client::domain::BuiltinPropertySnapshot,
        Locale,
    ),
    direction: ui::Direction,
    (palette, theme): (DesktopPalette, ThemeMode),
    (controls, order, app): (&Controls, &Rc<Vec<String>>, &App),
) -> AnyElement {
    let id = &display.doc_id;
    let identity = doc_identity(id);
    let grid = list_geometry.is_none();
    let padding_x = list_geometry.map_or(0.0, |(padding, _)| padding);
    let selection_width = |gap| if selecting { 16.0 + gap } else { 0.0 };
    let compact = list_geometry.is_some_and(|(_, width)| {
        let icon_width = if prefs.show_doc_icon {
            18.0 + LIST_GAP
        } else {
            0.0
        };
        width
            - 2.0 * (padding_x + LIST_PADDING)
            - ACTION_SIZE
            - LIST_GAP
            - selection_width(LIST_GAP)
            - icon_width
            < 32.0
    });
    let (padding_x, row_padding, row_gap) = if compact {
        (padding_x.min(4.0), 4.0, 4.0)
    } else {
        (padding_x, LIST_PADDING, LIST_GAP)
    };
    let row_group = "desktop-explorer-row";
    let state = &controls.shell.read(app).state;
    let icon = doc_icon(doc, &state.today_date);
    let custom_icon = state.store.doc_icon(id);
    let base = div()
        .id(("DesktopExplorerRow", identity))
        .snapshot(
            ui::snap_id!("desktop.list.doc.{id}"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .when(grid, |row| {
            row.when_some(doc_group, |row, key| {
                row.snapshot_surface(ui::snap_id!("group.{key}"))
            })
        })
        .min_w_0()
        .cursor_pointer();
    let click = controls.row_click(id.clone(), order.clone(), writable);
    let can_drag = writable && !selecting;
    let press = {
        let shell = controls.shell.clone();
        let id = id.clone();
        move |event: &ui::MouseDownEvent, window: &mut ui::Window, app: &mut App| {
            if matches!(event.button, MouseButton::Left | MouseButton::Middle) {
                shell.update(app, |shell, _| {
                    shell.keep_focus_for_doc_press(window);
                    if can_drag && event.button == MouseButton::Left {
                        let source = DragSource::doc(id.as_str(), DragOrigin::List);
                        shell.begin_drag(source, event.position, window);
                    }
                });
                app.stop_propagation();
            }
        }
    };
    let mut base = base
        .on_any_mouse_down(press.clone())
        .on_click(click.clone());
    base.interactivity().on_aux_click(click.clone());

    let drag_handle = (can_drag && !grid && !compact).then(|| {
        let handle_group = "desktop-explorer-drag-handle";
        let mut handle = div()
            .id(("DesktopExplorerDragHandle", identity))
            .snapshot(
                ui::snap_id!("desktop.explorer.drag_handle.{id}"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .group(handle_group)
            .absolute()
            .inset_s(px((padding_x - 24.0).max(0.0)), direction)
            .top_0()
            .bottom(px(0.0))
            .w(px(24.0))
            .ps(px((padding_x - 18.0).max(2.0)), direction)
            .flex()
            .items_center()
            .cursor_grab()
            .on_any_mouse_down(press)
            .on_click(click.clone())
            .child(
                div()
                    .rounded(px(8.0))
                    .px(px(2.0))
                    .py(px(5.0))
                    .group_hover(handle_group, |style| style.bg(palette.hover_overlay))
                    .child(
                        svg()
                            .data(icons::DRAG_HANDLE_GRIP.svg.as_bytes())
                            .w(px(10.0))
                            .h(px(22.0))
                            .text_color(palette.icon_secondary),
                    ),
            );
        handle.interactivity().on_aux_click(click);
        handle.style().visibility = Some(ui::Visibility::Hidden);
        handle.group_hover(row_group, |mut style| {
            style.visibility = Some(ui::Visibility::Visible);
            style
        })
    });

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
                    .line_height(px(22.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(12.0))
                    .line_height(px(20.0))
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
                    Some(ui::snap_id!("desktop.workbench")),
                )
            })
            .child(selection_icon(selected, palette))
    };
    let title_row = div()
        .flex()
        .items_center()
        .gap(px(row_gap))
        .min_w_0()
        .children((selecting && !grid).then(&checkbox))
        .when(prefs.show_doc_icon && !compact, |row| {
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

    let content_width =
        list_geometry.map(|(_, width)| (width - 2.0 * (padding_x + row_padding)).max(0.0));
    let badges = content_width
        .is_none_or(|width| width > 750.0)
        .then(|| {
            render_display_badges(
                doc,
                prefs,
                props,
                builtin_props,
                &display.tag_chips,
                locale,
                palette,
                grid,
            )
        })
        .flatten();
    // Each action uses its button width and the gap before it. More always has a slot.
    let action_slot = ACTION_SIZE + row_gap;
    let brief_width = content_width.map_or(0.0, |width| {
        (MIN_BRIEF_WIDTH + selection_width(row_gap)).min((width - action_slot).max(0.0))
    });
    let remaining = content_width.map_or(f32::INFINITY, |width| width - brief_width - action_slot);
    let inline_props = render_inline_properties(display, prefs, grid, palette, theme)
        .filter(|(_, width)| width + row_gap <= remaining);
    let quick_slots = (remaining
        - inline_props
            .as_ref()
            .map_or(0.0, |(_, width)| width + row_gap))
        / action_slot;
    let inline_props = inline_props.map(|(row, _)| row);
    let actions = build_quick_actions(
        doc,
        id,
        identity,
        (writable, can_split, selecting, selected),
        prefs,
        palette,
        controls,
        (grid, quick_slots.max(0.0) as usize),
        app,
    );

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
                    .children(inline_props)
                    .children(badges),
            )
            .into_any_element()
    } else {
        let mut row = base
            .flex()
            .items_center()
            .gap(px(row_gap))
            .h(px(42.0))
            .px(px(row_padding))
            .rounded(px(4.0))
            .bg(if selected {
                palette.bg_active
            } else {
                ui::transparent_black()
            })
            .group_hover(row_group, move |style| style.bg(palette.hover_overlay))
            .child(
                title_row
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(px(140.0))
                    .min_w(px(brief_width))
                    .overflow_hidden()
                    .snapshot(
                        ui::snap_id!("desktop.explorer.brief.{id}"),
                        Some(ui::snap_id!("desktop.workbench")),
                    ),
            )
            .children(badges)
            .children(inline_props);
        for act in actions {
            row = row.child(act);
        }
        div()
            .w_full()
            .px(px(padding_x))
            .relative()
            .group(row_group)
            .when_some(doc_group, |wrap, key| {
                wrap.snapshot_surface(ui::snap_id!("group.{key}"))
            })
            .child(row)
            .children(drag_handle)
            .into_any_element()
    }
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
    (grid, quick_limit): (bool, usize),
    app: &App,
) -> Vec<AnyElement> {
    let mut actions = Vec::new();
    let action_press = {
        let focus = controls.focus.clone();
        move |event: &ui::MouseDownEvent, window: &mut ui::Window, app: &mut App| {
            if matches!(event.button, MouseButton::Left | MouseButton::Middle) {
                window.focus(&focus, app);
                app.stop_propagation();
            }
        }
    };

    if prefs.quick_favorite && actions.len() < quick_limit {
        let star = div()
            .id(("DesktopExplorerFavorite", identity))
            .snapshot(
                ui::snap_id!("desktop.explorer.favorite.{id}"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .size(px(ACTION_SIZE))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .when(writable, |star| {
                star.cursor_pointer()
                    .hover(move |style| style.bg(palette.hover_overlay))
                    .on_any_mouse_down(action_press.clone())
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
        actions.push(star.into_any_element());
    }

    if prefs.quick_trash && writable && actions.len() < quick_limit {
        let btn = div()
            .id(("DesktopExplorerQuickTrash", identity))
            .snapshot(
                ui::snap_id!("desktop.explorer.quick_trash.{id}"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .size(px(ACTION_SIZE))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .on_any_mouse_down(action_press.clone())
            .on_click(controls.trash_one(id.clone()))
            .child(
                svg()
                    .data(TRASH_ICON_SVG)
                    .size(px(16.0))
                    .text_color(palette.danger),
            );
        actions.push(btn.into_any_element());
    }

    if prefs.quick_split && can_split && actions.len() < quick_limit {
        let btn = div()
            .id(("DesktopExplorerQuickSplit", identity))
            .snapshot(
                ui::snap_id!("desktop.explorer.quick_split.{id}"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .size(px(ACTION_SIZE))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .on_any_mouse_down(action_press.clone())
            .on_click(controls.doc_one_action(id.clone(), DocAction::Split))
            .child(
                svg()
                    .data(SPLIT_ICON_SVG)
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
            );
        actions.push(btn.into_any_element());
    }

    if prefs.quick_tab && actions.len() < quick_limit {
        let btn = div()
            .id(("DesktopExplorerQuickTab", identity))
            .snapshot(
                ui::snap_id!("desktop.explorer.quick_tab.{id}"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .size(px(ACTION_SIZE))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .on_any_mouse_down(action_press.clone())
            .on_click(controls.doc_one_action(id.clone(), DocAction::NewTab))
            .child(
                svg()
                    .data(icons::OPEN_IN_NEW.svg.as_bytes())
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
            );
        actions.push(btn.into_any_element());
    }

    if prefs.quick_select && writable && !selecting && actions.len() < quick_limit {
        let state = controls.state.clone();
        let focus = controls.focus.clone();
        let id_sel = id.clone();
        let btn = div()
            .id(("DesktopExplorerQuickSelect", identity))
            .snapshot(
                ui::snap_id!("desktop.explorer.quick_select.{id}"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .size(px(ACTION_SIZE))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .on_any_mouse_down(action_press.clone())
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
        actions.push(btn.into_any_element());
    }

    if grid && selecting {
        return actions;
    }

    let more = div()
        .id(("DesktopExplorerMenu", identity))
        .snapshot(
            ui::snap_id!("desktop.explorer.doc_menu.{id}"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .size(px(ACTION_SIZE))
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
    let more = controls.popup_button(
        more.on_any_mouse_down(action_press),
        super::Menu::Row(id.clone()),
        app,
    );
    actions.push(more.into_any_element());
    actions
}

pub(super) fn wrap_list_scroll(
    list_scroll: impl IntoElement,
    grid: bool,
    padding_x: f32,
) -> AnyElement {
    if grid {
        list_scroll.into_any_element()
    } else {
        div()
            .flex_1()
            .min_h_0()
            .mx(px(-padding_x))
            .flex()
            .flex_col()
            .child(list_scroll)
            .into_any_element()
    }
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
    fn all_docs_rows_align_briefs_dates_badges_and_actions_across_widths() {
        use crate::{
            doc_store::ExplorerRouteScope, views_extra::docs_explorer::tests::ExplorerShell,
        };

        for (width, height) in [(1280, 800), (815, 800), (814, 800), (760, 900), (520, 800)] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            if matches!(width, 814 | 815) {
                state.sidebar.open = false;
            }
            let shell = ExplorerShell::open(width, height, state);
            shell.update(|view, _, cx| {
                let workspace = view.state.store.active_workspace().id.clone();
                view.explorer_prefs.update(cx, |store, _| {
                    let prefs = &mut store
                        .workspace_prefs(&workspace)
                        .route_state(ExplorerRouteScope::AllDocs)
                        .list;
                    prefs.toggle_property("system:edgelessTheme");
                });
                cx.notify();
            });
            shell.window.request_frame();

            shell.update(|_, window, _| {
                let frame = window.frame_snapshot();
                let violations = ui::audit_frame_snapshot(frame);
                assert!(violations.is_empty(), "{width}×{height}: {violations:?}");

                let mut count = 0;
                let mut actions_x = None;
                for more in frame.elements.values() {
                    let Some(doc) = more.local_id().strip_prefix("desktop.explorer.doc_menu.")
                    else {
                        continue;
                    };
                    let surface = &more.id[..more.id.len() - more.local_id().len()];
                    let bounds =
                        |suffix: &str| frame.elements[&format!("{surface}{suffix}")].bounds;
                    let row_id = format!("desktop.list.doc.{doc}");
                    let row = bounds(&row_id);
                    let brief = bounds(&format!("desktop.explorer.brief.{doc}"));
                    let dates = bounds(&format!("desktop.explorer.inline_properties.{doc}"));
                    let star = bounds(&format!("desktop.explorer.favorite.{doc}"));
                    let menu = more.bounds;
                    assert_eq!(row.height, 42.0, "{width}: {doc}");
                    if matches!(width, 814 | 815) {
                        assert_eq!(row.width - 2.0 * super::LIST_PADDING, width as f32 - 64.0);
                    }
                    let badge_id = format!("{surface}{row_id}.badge.edgeless_theme");
                    if matches!(width, 1280 | 815) {
                        let badge = frame.elements[&badge_id].bounds;
                        assert_eq!(badge.center_y(), row.center_y(), "{width}: {doc}");
                        assert!(brief.right() <= badge.x && badge.right() <= dates.x);
                    } else {
                        assert!(!frame.elements.contains_key(&badge_id), "{width}: {doc}");
                    }
                    assert!(dates.width >= 200.0, "{width}: {doc}: {dates:?}");
                    for part in [brief, dates, star, menu] {
                        assert_eq!(part.center_y(), row.center_y(), "{width}: {doc}: {part:?}");
                        assert!(part.width > 0.0 && part.x >= row.x && part.right() <= row.right());
                        assert!(part.y >= row.y && part.bottom() <= row.bottom());
                    }
                    assert!(brief.right() <= dates.x && dates.right() <= star.x);
                    assert!(star.right() <= menu.x);
                    assert_eq!((star.width, star.height), (28.0, 28.0));
                    assert_eq!((menu.width, menu.height), (28.0, 28.0));
                    assert!(menu.right() <= width as f32);
                    assert_eq!(*actions_x.get_or_insert((star.x, menu.x)), (star.x, menu.x));
                    count += 1;
                }
                assert!(count >= 3, "{width}: only {count} document rows");
            });
        }
    }

    #[test]
    fn narrow_side_by_side_docs_keep_title_and_more_action_visible_and_clickable() {
        use crate::{
            DocViewMode, doc_store::ExplorerRouteScope,
            views_extra::docs_explorer::tests::ExplorerShell,
        };

        for (width, height, sidebar, ratio, pane_width, selecting) in [
            (800, 800, None, 0.25, 200.0, false),
            (760, 900, Some(248.0), 0.5, 256.0, false),
            (760, 900, Some(360.0), 0.25, 100.0, false),
            (760, 900, Some(248.0), 0.25, 128.0, true),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.sidebar.open = sidebar.is_some();
            state.sidebar.set_width(sidebar.unwrap_or(248.0));
            let scope = state.current_scope();
            state
                .split
                .open_in_split(scope, DesktopRoute::AllDocs, DocViewMode::Page);
            state.split.focus_pane(0);
            state.split.set_split_ratio(ratio);
            let shell = ExplorerShell::open(width, height, state);
            shell.update(|view, _, cx| {
                let workspace = view.state.store.active_workspace().id.clone();
                view.explorer_prefs.update(cx, |store, _| {
                    let prefs = &mut store
                        .workspace_prefs(&workspace)
                        .route_state(ExplorerRouteScope::AllDocs)
                        .list;
                    prefs.quick_split = true;
                    prefs.quick_tab = true;
                    prefs.quick_trash = true;
                    prefs.quick_select = true;
                });
                cx.notify();
            });
            shell.window.request_frame();
            if selecting {
                let target = shell.update(|_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .values()
                        .find(|e| {
                            e.id.starts_with("pane.0/")
                                && e.local_id() == "desktop.list.doc.doc-arch"
                        })
                        .expect("architecture row in the left pane")
                        .id
                        .clone()
                });
                shell.shift_click(&target);
                assert!(shell.contains("desktop.explorer.selected.doc-arch"));
            }

            let row_key = shell.update(|_, window, _| {
                let frame = window.frame_snapshot();
                let left = frame.elements["desktop.pane.0"].bounds;
                let right = frame.elements["desktop.pane.1"].bounds;
                assert_eq!(left.width, pane_width);
                assert_eq!(left.right(), right.x);
                assert_eq!(right.right(), width as f32);
                let violations: Vec<_> = ui::audit_frame_snapshot(frame)
                    .into_iter()
                    .filter(|violation| {
                        let id = violation.element_id.rsplit('/').next().unwrap_or_default();
                        [
                            "desktop.list.doc.",
                            "desktop.explorer.brief.",
                            "desktop.explorer.inline_properties.",
                            "desktop.explorer.favorite.",
                            "desktop.explorer.doc_menu.",
                            "desktop.explorer.quick_",
                            "desktop.explorer.drag_handle.",
                        ]
                        .iter()
                        .any(|prefix| id.starts_with(prefix))
                    })
                    .collect();
                assert!(violations.is_empty(), "{width}×{height}: {violations:?}");

                let mut row_key = None;
                let mut count = 0;
                for more in frame
                    .elements
                    .values()
                    .filter(|element| element.id.starts_with("pane.0/"))
                {
                    let Some(doc) = more.local_id().strip_prefix("desktop.explorer.doc_menu.")
                    else {
                        continue;
                    };
                    let surface = &more.id[..more.id.len() - more.local_id().len()];
                    let row = &frame.elements[&format!("{surface}desktop.list.doc.{doc}")];
                    let brief = &frame.elements[&format!("{surface}desktop.explorer.brief.{doc}")];
                    let (outer_padding, decorations) = match pane_width {
                        100.0 => (4.0, 0.0),
                        128.0 => (4.0, 16.0 + 4.0),
                        _ => (16.0, 18.0 + 8.0),
                    };
                    assert_eq!(row.bounds.width, pane_width - 2.0 * outer_padding);
                    assert_eq!(row.bounds.height, 42.0);
                    assert!(brief.bounds.width - decorations >= 30.0, "{brief:?}");
                    if pane_width <= 128.0 {
                        assert!(
                            !frame.elements.contains_key(&format!(
                                "{surface}desktop.explorer.drag_handle.{doc}"
                            ))
                        );
                    }
                    assert_eq!((more.bounds.width, more.bounds.height), (28.0, 28.0));
                    assert!(more.bounds.right() <= left.right(), "{more:?}");
                    assert_eq!(more.bounds.center_y(), row.bounds.center_y());
                    assert!(!frame.elements.contains_key(&format!(
                        "{surface}desktop.explorer.inline_properties.{doc}"
                    )));
                    row_key.get_or_insert_with(|| more.id.clone());
                    count += 1;
                }
                assert_eq!(count, 4, "{width}×{height}");
                row_key.expect("a document row menu")
            });
            shell.click(&row_key);
            assert!(
                shell.contains("desktop.explorer.menu.info"),
                "{width}×{height}"
            );
        }
    }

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
            meta.updated_date_ms = Some(1_900_000_000_000);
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

    #[test]
    fn explorer_drag_handle_mirrors_to_inline_start_in_rtl() -> anyhow::Result<()> {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let doc_id = "doc-sync";
        state.navigate_active_pane(DesktopRoute::AllDocs);
        let platform = HeadlessPlatform::new(1440, 900, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let window = app.update(|cx| {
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

        let measure = |dir: ui::Direction| {
            app.update(|cx| {
                window
                    .update(cx, |_, window, cx| {
                        window.set_root_layout_direction(dir);
                        cx.notify();
                    })
                    .unwrap()
            });
            platform.windows()[0].request_frame();
            app.update(|cx| {
                window
                    .update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let row = frame.elements[&format!("desktop.list.doc.{doc_id}")].bounds;
                        let handle = frame.elements
                            [&format!("desktop.explorer.drag_handle.{doc_id}")]
                            .bounds;
                        (row, handle)
                    })
                    .unwrap()
            })
        };

        let (ltr_row, ltr_handle) = measure(ui::Direction::Ltr);
        let (rtl_row, rtl_handle) = measure(ui::Direction::Rtl);
        assert!(
            ltr_handle.x < ltr_row.x + ltr_row.width * 0.25,
            "LTR drag handle should sit at left edge of row: row={ltr_row:?} handle={ltr_handle:?}"
        );
        assert!(
            rtl_handle.right() > rtl_row.x + rtl_row.width * 0.75,
            "RTL drag handle should sit at right edge of row: row={rtl_row:?} handle={rtl_handle:?}"
        );
        Ok(())
    }
}
