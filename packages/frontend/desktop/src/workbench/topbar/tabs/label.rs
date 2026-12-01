//! One app tab: its views with their route icons and titles, and its close button.

use std::{collections::HashMap, ops::Range};

use ui::{
    BoxShadow, Context, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use crate::{
    CLOSE_ICON_SVG, COLLECTION_ICON_SVG, DOC_ICON_SVG, DesktopFlexExt, EDGELESS_ICON_SVG,
    JOURNAL_ICON_SVG, TAG_ICON_SVG, TRASH_ICON_SVG,
    split_view::{DesktopRoute, DocViewMode},
    workbench::page_header::doc_icon::DocFallbackIcon,
};

use super::{
    ControlId, DesktopPalette, DesktopShellView, PIN_SEPARATOR_WIDTH, StripLayout, TAB_HEIGHT,
    TAB_RING, TabFocus, TabStripScroll, app_tab_background, app_tab_border, custom_icon_element,
    menu,
};

const CLOSE_SLOT_WIDTH: f32 = 24.0;

/// Rounds the start and end corners of a part of a tab, as the tab clips its parts.
fn round_ends<E: Styled>(mut element: E, start: bool, end: bool) -> E {
    let radius = Some(px(4.0).into());
    let corners = &mut element.style().corner_radii;
    if start {
        corners.top_left = radius;
        corners.bottom_left = radius;
    }
    if end {
        corners.top_right = radius;
        corners.bottom_right = radius;
    }
    element
}

fn tab_color(mode: ThemeMode, token: &str, fallback: ui::Hsla) -> ui::Hsla {
    crate::theme_tokens_for(mode)
        .color(token)
        .map_or(fallback, crate::rgba_to_hsla)
}

/// The 16px glyph of a view: the icon that the web tab shows for its route.
fn route_icon(shell: &DesktopShellView, route: &DesktopRoute, mode: DocViewMode) -> &'static [u8] {
    match route {
        DesktopRoute::Doc(id) => {
            let date = shell
                .state
                .store
                .get_doc(id)
                .and_then(|entry| entry.meta.journal_date.as_deref());
            match date {
                Some(date) => {
                    DocFallbackIcon::journal(date, Some(&shell.state.today_date)).icon_svg()
                }
                None if mode == DocViewMode::Edgeless => EDGELESS_ICON_SVG,
                None => DOC_ICON_SVG,
            }
        }
        DesktopRoute::AllDocs => icons::ALL_DOCS.svg.as_bytes(),
        DesktopRoute::Journals => JOURNAL_ICON_SVG,
        DesktopRoute::Collection(_) => COLLECTION_ICON_SVG,
        DesktopRoute::Tag(_) => TAG_ICON_SVG,
        DesktopRoute::Trash => TRASH_ICON_SVG,
        DesktopRoute::Contributed(id) => shell
            .contributions
            .nav_item(id)
            .map_or(DOC_ICON_SVG, |item| item.icon.svg.as_bytes()),
    }
}

/// Colors of a view label for `(default, hover, active)`.
struct LabelColors {
    icon: (ui::Hsla, ui::Hsla, ui::Hsla),
    text: (ui::Hsla, ui::Hsla, ui::Hsla),
}

impl LabelColors {
    fn new(mode: ThemeMode, palette: DesktopPalette) -> Self {
        let color = |token, fallback| tab_color(mode, token, fallback);
        let (muted, primary) = (palette.text_muted, palette.text_primary);
        Self {
            icon: (
                color("--affine-v2-tab-iconColor-default", muted),
                color("--affine-v2-tab-iconColor-hover", palette.text_secondary),
                color("--affine-v2-tab-iconColor-active", palette.text_secondary),
            ),
            text: (
                color("--affine-v2-tab-fontColor-default", muted),
                color("--affine-v2-tab-fontColor-hover", primary),
                color("--affine-v2-tab-fontColor-active", primary),
            ),
        }
    }
}

const TAB_GROUP: &str = "desktop-app-tab";
const VIEW_GROUP: &str = "desktop-app-tab-view";

#[allow(clippy::too_many_arguments)]
pub(super) fn render_tab_range(
    shell: &DesktopShellView,
    layout: &StripLayout,
    range: Range<usize>,
    focus: &HashMap<u64, TabFocus>,
    menu_state: &Entity<TabStripScroll>,
    drag_tab_id: Option<u64>,
    scroll_x: f32,
    palette: DesktopPalette,
    window: &Window,
    cx: &mut Context<DesktopShellView>,
) -> Vec<ui::AnyElement> {
    let split = &shell.state.split;
    let pane = &split.panes[0];
    let can_close = pane.tabs.len() > 1;
    let theme = shell.state.theme;
    let default_background = app_tab_background(theme, false);
    let active_background = app_tab_background(theme, true);
    let active_border = app_tab_border(theme);
    let divider = tab_color(theme, "--affine-v2-tab-divider-divider", palette.border);
    let colors = LabelColors::new(theme, palette);
    let mut labels = Vec::with_capacity(range.len() + 1);
    if let Some(x) = layout.separator() {
        labels.push(
            div()
                .absolute()
                .top(px(TAB_RING + (TAB_HEIGHT - 16.0) / 2.0))
                .left(px(TAB_RING + x - scroll_x))
                .w(px(PIN_SEPARATOR_WIDTH))
                .h(px(16.0))
                .bg(divider)
                .into_any_element(),
        );
    }
    for idx in range {
        let tab = &pane.tabs[idx];
        let tab_id = tab.id;
        let Some(focus) = focus.get(&tab_id) else {
            continue;
        };
        let tab_active = idx == pane.active_tab;
        let split_views = split.app_tab_split_panes(tab_id);
        let views = std::iter::once((&tab.route, tab.mode)).chain(
            split_views
                .iter()
                .map(|view| (view.active_route(), view.active_mode())),
        );
        let view_count = split_views.len() + 1;
        let active_view = tab_active.then_some(split.active_pane);
        let mut title = Some(ui::snap_id!(
            "{}",
            views
                .clone()
                .map(|(route, _)| shell.route_title(route))
                .collect::<Vec<_>>()
                .join(" | ")
        ));
        let (x, width) = layout.span(idx);
        let closable = can_close && !tab.pinned;
        let mut label = div()
            .track_focus(&focus.scope)
            .group(TAB_GROUP)
            .absolute()
            .top(px(TAB_RING))
            .left(px(TAB_RING + x - scroll_x))
            .flex()
            .items_center()
            .w(px(width))
            .h(px(TAB_HEIGHT))
            .rounded(px(4.0))
            .bg(default_background)
            .when(drag_tab_id == Some(tab_id), |label| label.opacity(0.6))
            .when(tab_active, |label| {
                let ring =
                    BoxShadow::new(px(0.0), px(0.0), active_border).spread_radius(px(TAB_RING));
                label.shadow([ring].into_iter().collect())
            });
        for (view, (route, mode)) in views.enumerate() {
            if view > 0 {
                label = label.child(div().w(px(1.0)).h_full().flex_shrink(0.0).bg(divider));
            }
            let active = active_view == Some(view);
            let pick = |(default, _, current): (ui::Hsla, ui::Hsla, ui::Hsla)| {
                if active { current } else { default }
            };
            let (icon_hover, text_hover) = (colors.icon.1, colors.text.1);
            // The runtime identity follows the tab, the snapshot ID its position.
            let id = if view == 0 {
                ControlId::new(
                    ("desktop.app_tabs.tab", tab_id),
                    ui::snap_id!("desktop.app_tabs.tab.{idx}"),
                )
            } else {
                ControlId::new(
                    ElementId::NamedInteger(
                        SharedString::new_static("desktop.app_tabs.view"),
                        (tab_id << 2) | view as u64,
                    ),
                    ui::snap_id!("desktop.app_tabs.tab.{idx}.view.{view}"),
                )
            };
            let target = (tab_id, (!tab.pinned || view_count > 1).then_some(view));
            let ControlId { element, snapshot } = id;
            let mut view_button = div()
                .id(element)
                .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench.topbar")))
                .flex()
                .items_center()
                .tab_index(0)
                .focus_visible(move |style| style.bg(palette.bg_active))
                .on_mouse_down(MouseButton::Left, {
                    let state = menu_state.clone();
                    cx.listener(move |shell, event: &ui::MouseDownEvent, window, cx| {
                        // The press fixes the pane, the tab, and its document for the drag.
                        let pane = shell.state.split.panes[0].id;
                        state.update(cx, |stored, _| {
                            stored.suppressed_click_tab = None;
                            let x = event.position.x.into();
                            stored.drag = Some(super::drag::TabDrag::new(tab_id, x, pane));
                        });
                        shell.begin_tab_drag(pane, tab_id, event.position, window);
                    })
                })
                .on_click(cx.listener({
                    let state = menu_state.clone();
                    move |shell, event: &ui::ClickEvent, window, cx| {
                        if matches!(event, ui::ClickEvent::Mouse(_))
                            && state.update(cx, |stored, _| stored.take_suppressed_click(tab_id))
                        {
                            return;
                        }
                        shell.sync_editors(cx);
                        if shell.state.split.activate_app_tab_view(tab_id, view) {
                            window.focus(&shell.focus_handle, cx);
                            cx.notify();
                        }
                    }
                }))
                .on_mouse_down(MouseButton::Middle, {
                    let state = menu_state.clone();
                    move |_, _, app| {
                        state.update(app, |stored, _| stored.middle_down = Some(target));
                    }
                })
                .on_mouse_up_out(MouseButton::Middle, {
                    let state = menu_state.clone();
                    move |_, _, app| {
                        state.update(app, |stored, _| {
                            stored.middle_down.take_if(|pressed| *pressed == target);
                        });
                    }
                })
                .on_mouse_up(MouseButton::Middle, {
                    let state = menu_state.clone();
                    cx.listener(move |shell, _, window, cx| {
                        let pressed = state.update(cx, |stored, _| {
                            stored.middle_down.take_if(|pressed| *pressed == target)
                        });
                        if pressed.is_some() {
                            shell.sync_editors(cx);
                            if shell.state.split.close_app_tab(tab_id) {
                                window.focus(&shell.focus_handle, cx);
                                cx.notify();
                            }
                        }
                    })
                })
                .group(VIEW_GROUP)
                .on_mouse_down(
                    MouseButton::Right,
                    menu::open_listener(tab_id, view, menu_state.clone()),
                )
                .flex_1()
                .min_w(px(if tab.pinned { 32.0 } else { 48.0 }))
                .h(px(TAB_HEIGHT))
                .px(px(8.0))
                .gap(px(4.0))
                .when(active, |button| button.bg(active_background))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pick(colors.text))
                .when(!active, |button| {
                    button.hover(move |style| style.text_color(text_hover))
                })
                .child(match route {
                    DesktopRoute::Doc(id) => shell
                        .state
                        .store
                        .doc_icon(id)
                        .as_ref()
                        .and_then(|custom| {
                            custom_icon_element(
                                custom,
                                16.0,
                                14.0,
                                pick(colors.icon),
                                shell.state.theme,
                            )
                        })
                        .unwrap_or_else(|| {
                            svg()
                                .data(route_icon(shell, route, mode))
                                .size(px(16.0))
                                .flex_shrink(0.0)
                                .text_color(pick(colors.icon))
                                .when(!active, |icon| {
                                    icon.group_hover(VIEW_GROUP, move |style| {
                                        style.text_color(icon_hover)
                                    })
                                })
                                .into_any_element()
                        }),
                    _ => svg()
                        .data(route_icon(shell, route, mode))
                        .size(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(pick(colors.icon))
                        .when(!active, |icon| {
                            icon.group_hover(VIEW_GROUP, move |style| style.text_color(icon_hover))
                        })
                        .into_any_element(),
                })
                // A pinned tab shows only the icon of each view.
                .when(tab.pinned, |button| button.justify_center())
                .when(!tab.pinned, |button| {
                    button.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(shell.route_title(route)),
                    )
                });
            if view == 0 {
                view_button = view_button
                    .track_focus(&focus.title)
                    .snapshot_focused(focus.title.is_focused(window));
                if let Some(title) = title.take() {
                    view_button = view_button.snapshot_text(title);
                }
            } else if let Some(handle) = focus.views.get(view - 1) {
                view_button = view_button
                    .track_focus(handle)
                    .snapshot_focused(handle.is_focused(window));
            }
            label = label.child(round_ends(
                view_button,
                view == 0,
                view + 1 == view_count && !closable,
            ));
        }
        if let Some(close) = focus.close.as_ref().filter(|_| closable) {
            let last_active = active_view == Some(view_count - 1);
            label = label.child(close_tab_slot(
                tab_id,
                idx,
                close,
                tab_active,
                close.is_focused(window),
                if last_active {
                    active_background
                } else {
                    default_background
                },
                colors.icon,
                palette,
                cx,
            ));
        }
        labels.push(label.into_any_element());
    }
    labels
}

/// The close button of an unpinned tab. Its glyph shows on the active tab, under the pointer,
/// and with keyboard focus.
#[allow(clippy::too_many_arguments)]
fn close_tab_slot(
    tab_id: u64,
    index: usize,
    focus: &FocusHandle,
    active: bool,
    focused: bool,
    background: ui::Hsla,
    (icon, ..): (ui::Hsla, ui::Hsla, ui::Hsla),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let hover_overlay = palette.hover_overlay;
    round_ends(div(), false, true)
        .w(px(CLOSE_SLOT_WIDTH))
        .h_full()
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .bg(background)
        .child(
            div()
                .id(("close-tab", tab_id))
                .snapshot(
                    ui::snap_id!("desktop.pane.0.tab.{index}.close"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .w(px(16.0))
                .h(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(2.0))
                .cursor_pointer()
                .tab_index(0)
                .track_focus(focus)
                .snapshot_focused(focused)
                .hover(move |style| style.bg(hover_overlay))
                .focus_visible(move |style| style.bg(palette.bg_active))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    cx.stop_propagation();
                    shell.sync_editors(cx);
                    if shell.state.split.close_app_tab(tab_id) {
                        window.focus(&shell.focus_handle, cx);
                        cx.notify();
                    }
                }))
                .child(
                    svg()
                        .data(CLOSE_ICON_SVG)
                        .size(px(16.0))
                        .text_color(icon)
                        .when(!active && !focused, |glyph| {
                            glyph
                                .invisible()
                                .group_hover(TAB_GROUP, |style| style.visible())
                        }),
                ),
        )
}
