//! Home content viewport and inline navigation tree.

use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    home_model::{
        DENSE_AT, HEADER_H, HomeDocIcon, HomeGeometry, HomeRow, HomeRowAction, HomeSection, ROW_H,
        TOP_H, activate_home_row, clamp_scroll, home_model, recent_max_scroll,
    },
    state::MobileAppState,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    home_header::{floating_header, scrolling_header},
    recent_cards::recent_cards,
    row_dir,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_home(
    state: &mut MobileAppState,
    width: f32,
    available_height: f32,
    palette: MobilePalette,
    dir: Direction,
    bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let model = home_model(state);
    let geometry = HomeGeometry::new(
        (available_height - HEADER_H).max(0.0),
        state.home_scroll_y,
        &model,
    );
    state.home_scroll_y = geometry.scroll_y;
    state.home.recent_scroll_x = clamp_scroll(
        state.home.recent_scroll_x,
        recent_max_scroll(model.recent.len(), width),
    );
    let dense = geometry.scroll_y >= DENSE_AT;
    let window = geometry.tree_window(model.rows.len());
    state
        .active_workspace()
        .derived
        .record_home_mounted_rows(window.visible_range.len());
    let mut content = div()
        .relative()
        .top(px(-geometry.scroll_y))
        .w_full()
        .flex()
        .flex_col()
        .flex_shrink(0.0);
    if geometry.visible(0.0, TOP_H) {
        content = content.child(scrolling_header(
            state, dense, geometry, palette, dir, bounds, cx,
        ));
    } else {
        content = content.child(spacer(TOP_H));
    }
    if geometry.tree_top > TOP_H {
        if geometry.visible(TOP_H, geometry.tree_top - TOP_H) {
            content = content.child(recent_cards(
                state, &model, width, geometry, palette, dir, bounds, cx,
            ));
        } else {
            content = content.child(spacer(geometry.tree_top - TOP_H));
        }
    }
    content = content.child(spacer(window.leading_spacer));
    for idx in window.visible_range {
        let visible = geometry.contains(geometry.tree_top + idx as f32 * ROW_H, ROW_H);
        content = content.child(render_row(
            &model.rows[idx],
            width,
            visible,
            palette,
            dir,
            bounds,
            cx,
        ));
    }
    content = content.child(spacer(window.trailing_spacer + 16.0));

    div()
        .id("mobile.home")
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .child(floating_header(state, dense, palette, dir, bounds, cx))
        .child(
            div()
                .id("mobile.home.scroll")
                .snapshot("mobile.home.scroll", Some("mobile.shell.root"))
                .relative()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
                    let delta = event.delta.pixel_delta(px(32.0));
                    let dx: f32 = delta.x.into();
                    let dy: f32 = delta.y.into();
                    if dy.abs() > dx.abs() && !event.modifiers.shift {
                        this.state.home_scroll_y =
                            clamp_scroll(this.state.home_scroll_y - dy, geometry.max_scroll);
                        cx.notify();
                    }
                }))
                .child(content),
        )
}

fn spacer(height: f32) -> ui::Div {
    div().h(px(height)).flex_shrink(0.0)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn section_header(
    section: HomeSection,
    title: &str,
    expanded: bool,
    visible: bool,
    palette: MobilePalette,
    dir: Direction,
    bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let id = section.id();
    row_dir(dir)
        .id(id)
        .when(visible, |el| el.snapshot(id, Some("mobile.home.scroll")))
        .relative()
        .w_full()
        .h(px(ROW_H))
        .flex_shrink(0.0)
        .px(px(16.0))
        .gap(px(8.0))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.state.toggle_home_section(section);
            cx.notify();
        }))
        .child(a11y_bounds_probe(id, bounds.clone()))
        .child(chevron(expanded, palette))
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(15.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .child(title.to_owned()),
        )
}

fn render_row(
    row: &HomeRow,
    width: f32,
    visible: bool,
    palette: MobilePalette,
    dir: Direction,
    bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    if let HomeRowAction::Section(section, expanded) = row.action {
        return section_header(
            section, &row.title, expanded, visible, palette, dir, bounds, cx,
        )
        .into_any_element();
    }
    let id = &row.id;
    let can_activate = !matches!(row.action, HomeRowAction::None);
    let indent = (row.depth as f32 * 20.0).min((width - 120.0).max(0.0));
    let icon = match &row.action {
        HomeRowAction::Folder(_, expanded) => Some(
            row_dir(dir)
                .flex_shrink(0.0)
                .gap(px(6.0))
                .child(chevron(*expanded, palette))
                .child(tree_icon(icons::FOLDER, palette))
                .into_any_element(),
        ),
        HomeRowAction::OpenDoc(_, _, doc_icon) => {
            let icon_def = match doc_icon {
                HomeDocIcon::Page => icons::PAGE,
                HomeDocIcon::Edgeless => icons::EDGELESS,
                HomeDocIcon::Today => icons::TODAY,
            };
            Some(tree_icon(icon_def, palette))
        }
        HomeRowAction::Navigate(affine_client::NavTarget::Folder(_)) => {
            Some(tree_icon(icons::FOLDER, palette))
        }
        HomeRowAction::Tag(_, color) => Some(tag_dot_icon(palette.tag_dot_color(color.as_deref()))),
        HomeRowAction::Navigate(affine_client::NavTarget::Tag(_)) => {
            Some(tag_dot_icon(palette.tag_dot_color(None)))
        }
        HomeRowAction::Navigate(_) => Some(tree_icon(icons::VIEW_LAYERS, palette)),
        _ => None,
    };
    let mut el = row_dir(dir)
        .id(id.clone())
        .when(visible, |el| {
            el.snapshot(id.clone(), Some("mobile.home.scroll"))
        })
        .relative()
        .w_full()
        .h(px(ROW_H))
        .flex_shrink(0.0)
        .ps(px(36.0 + indent), dir)
        .pe(px(16.0), dir)
        .gap(px(8.0));
    if can_activate {
        let action = row.action.clone();
        el = el
            .on_click(cx.listener(move |this, _, _, cx| {
                activate_home_row(&mut this.state, &action);
                cx.notify();
            }))
            .child(a11y_bounds_probe(id.clone(), bounds.clone()));
    }
    el.children(icon)
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .align_start_for(dir)
                .text_size(px(14.0))
                .text_color(if can_activate {
                    palette.text_primary
                } else {
                    palette.text_secondary
                })
                .child(row.title.clone()),
        )
        .into_any_element()
}

fn chevron(expanded: bool, palette: MobilePalette) -> ui::Svg {
    let icon = if expanded {
        icons::ARROW_DOWN_SMALL
    } else {
        icons::ARROW_RIGHT_SMALL
    };
    svg()
        .data(icon.svg.as_bytes())
        .size(px(14.0))
        .flex_shrink(0.0)
        .mirror_in_rtl(!expanded)
        .text_color(palette.icon_primary)
}

fn tree_icon(icon: icons::IconDef, palette: MobilePalette) -> ui::AnyElement {
    svg()
        .data(icon.svg.as_bytes())
        .size(px(16.0))
        .flex_shrink(0.0)
        .text_color(palette.icon_primary)
        .into_any_element()
}

fn tag_dot_icon(color: ui::Hsla) -> ui::AnyElement {
    div()
        .size(px(16.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(8.0)).rounded(px(4.0)).bg(color))
        .into_any_element()
}
