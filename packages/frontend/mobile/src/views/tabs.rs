//! Mobile shell `Home` tab screen and bottom 4-TabBar with full
//! `.on_click(cx.listener(...))` bindings, vertical scroll viewport, and RTL alignment.

use affine_client::{DirectKind, Origin};
use ui::{
    Context, Direction, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, svg,
};
use ui_kit::{LogicalStyled, MicroIconKind, evaluate_micro_icon};
use ui_tokens::icons;

use crate::{
    explorer_model::{fully_visible, row_window_overscan},
    home_model::{HomeGeometry, clamp_scroll, home_model},
    state::{MobileAppState, MobileSheet, MobileTab},
    strings::MobileStrings,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

pub(super) fn render_home(
    state: &mut MobileAppState,
    viewport_h: f32,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let ws_name = state.active_workspace().summary.name.clone();
    let model = home_model(state);
    let g = HomeGeometry::new(viewport_h, !model.favorites.is_empty(), model.recent.len());
    let scroll_y = clamp_scroll(state.home_scroll_y, g.max_scroll);
    state.home_scroll_y = scroll_y;

    let header = row_dir(dir)
        .id("mobile.home.header")
        .snapshot("mobile.home.header", Some("mobile.shell.root"))
        .w_full()
        .h(px(56.0))
        .flex_shrink(0.0)
        .justify_between()
        .gap(px(8.0))
        .bg(palette.bg_surface)
        .border_b_1()
        .border_color(palette.border)
        .ps(px(16.0), dir)
        .pe(px(12.0), dir)
        .child(
            row_dir(dir)
                .id("mobile.home.workspace_btn")
                .snapshot("mobile.home.workspace_btn", Some("mobile.shell.root"))
                .relative()
                .flex_1()
                .min_w(px(0.0))
                .h(px(44.0))
                .gap(px(8.0))
                .overflow_hidden()
                .on_click(cx.listener(|this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state.open_sheet_from(
                        MobileSheet::WorkspaceSelector,
                        Some("mobile.home.workspace_btn"),
                        t,
                    );
                    cx.notify();
                }))
                .child(a11y_bounds_probe(
                    "mobile.home.workspace_btn",
                    a11y_bounds.clone(),
                ))
                .child(
                    div()
                        .w(px(28.0))
                        .h(px(28.0))
                        .flex_shrink(0.0)
                        .rounded(px(8.0))
                        .bg(palette.accent)
                        .text_color(ui::white())
                        .text_size(px(13.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child("A"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_size(px(16.0))
                        .text_color(palette.text_primary)
                        .align_start_for(dir)
                        .child(ws_name),
                )
                .child(
                    svg()
                        .data(icons::ARROW_DOWN_SMALL.svg.as_bytes())
                        .w(px(14.0))
                        .h(px(14.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_secondary),
                ),
        )
        .child(
            row_dir(dir)
                .flex_shrink(0.0)
                .gap(px(8.0))
                .child(
                    div()
                        .id("mobile.home.new_doc_btn")
                        .snapshot("mobile.home.new_doc_btn", Some("mobile.shell.root"))
                        .relative()
                        .w(px(44.0))
                        .h(px(44.0))
                        .rounded(px(10.0))
                        .bg(palette.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let t = this.now_ms(cx);
                            this.create_doc_action(None, t);
                            cx.notify();
                        }))
                        .child(a11y_bounds_probe(
                            "mobile.home.new_doc_btn",
                            a11y_bounds.clone(),
                        ))
                        .child(
                            svg()
                                .data(icons::PLUS.svg.as_bytes())
                                .w(px(18.0))
                                .h(px(18.0))
                                .text_color(palette.accent),
                        ),
                )
                .child(
                    div()
                        .id("mobile.home.settings_btn")
                        .snapshot("mobile.home.settings_btn", Some("mobile.shell.root"))
                        .relative()
                        .w(px(44.0))
                        .h(px(44.0))
                        .rounded(px(10.0))
                        .bg(palette.bg_pill)
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.open_settings();
                            cx.notify();
                        }))
                        .child(a11y_bounds_probe(
                            "mobile.home.settings_btn",
                            a11y_bounds.clone(),
                        ))
                        .child(
                            svg()
                                .data(icons::SETTINGS.svg.as_bytes())
                                .w(px(18.0))
                                .h(px(18.0))
                                .text_color(palette.text_secondary),
                        ),
                ),
        );

    let mut fav_row = row_dir(dir)
        .w_full()
        .flex_shrink(0.0)
        .items_stretch()
        .gap(px(10.0));
    for (doc_id, title) in &model.favorites {
        let click_id = doc_id.clone();
        let node_id = format!("mobile.home.fav.{doc_id}");
        fav_row = fav_row.child(
            div()
                .id(node_id.clone())
                .snapshot(node_id.clone(), Some("mobile.shell.root"))
                .relative()
                .flex_1()
                .min_w(px(0.0))
                .h(px(g.fav_card_h))
                .p(px(12.0))
                .rounded(px(12.0))
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border)
                .flex()
                .flex_col()
                .gap(px(5.0))
                .overflow_hidden()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.state
                        .open_doc(&click_id, Origin::Direct(DirectKind::Home));
                    cx.notify();
                }))
                .child(a11y_bounds_probe(node_id, a11y_bounds.clone()))
                .child(
                    svg()
                        .data(icons::FAVORITED.svg.as_bytes())
                        .w(px(14.0))
                        .h(px(14.0))
                        .flex_shrink(0.0)
                        .text_color(palette.accent),
                )
                .child(
                    div()
                        .w_full()
                        .flex_1()
                        .min_h(px(0.0))
                        .text_size(px(13.0))
                        .text_color(palette.text_primary)
                        .align_start_for(dir)
                        .line_clamp(if g.compact { 1 } else { 2 })
                        .text_ellipsis()
                        .child(title.clone()),
                ),
        );
    }

    let window = row_window_overscan(
        g.shown_docs,
        g.row_h,
        g.list_top,
        scroll_y,
        g.avail_h,
        g.overscan_px,
    );
    state
        .active_workspace()
        .derived
        .record_home_mounted_rows(window.visible_range.len());

    let mut recent_list = div()
        .w_full()
        .flex_shrink(0.0)
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();

    if window.leading_spacer > 0.0 {
        recent_list =
            recent_list.child(div().w_full().h(px(window.leading_spacer)).flex_shrink(0.0));
    }
    for idx in window.visible_range.clone() {
        let doc = &model.recent[idx];
        let click_id = doc.id.clone();
        let node_id = format!("mobile.home.doc.{}", doc.id);
        let publish = fully_visible(
            g.list_top + (idx as f32) * g.row_h,
            g.row_h,
            scroll_y,
            g.avail_h,
        );
        let mut row = div()
            .id(node_id.clone())
            .relative()
            .w_full()
            .h(px(g.row_h))
            .flex_shrink(0.0)
            .px(px(14.0))
            .py(px(if g.compact || g.tight_portrait {
                6.0
            } else {
                9.0
            }))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(4.0))
            .overflow_hidden()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.state
                    .open_doc(&click_id, Origin::Direct(DirectKind::Home));
                cx.notify();
            }));
        if publish {
            row = row
                .snapshot(node_id.clone(), Some("mobile.shell.root"))
                .child(a11y_bounds_probe(node_id, a11y_bounds.clone()));
        }
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        row = row.child(
            div()
                .w_full()
                .flex_shrink(0.0)
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .line_clamp(1)
                .text_ellipsis()
                .child(doc.title.clone()),
        );
        if !g.compact {
            row = row.child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(dir)
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(doc.body_preview.clone()),
            );
        }
        recent_list = recent_list.child(row);
    }
    if window.trailing_spacer > 0.0 {
        recent_list = recent_list.child(
            div()
                .w_full()
                .h(px(window.trailing_spacer))
                .flex_shrink(0.0),
        );
    }

    if model.recent.is_empty() {
        recent_list = recent_list.child(
            div()
                .w_full()
                .h(px(64.0))
                .px(px(14.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(strings.empty_list_label),
        );
    }

    let fav_section = (!model.favorites.is_empty() || !model.recent.is_empty()).then(|| {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .w_full()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(dir)
                    .child(strings.favorites),
            )
            .child(fav_row)
    });

    let recent_section = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .w_full()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(strings.recent_docs),
        )
        .child(recent_list);

    let max_scroll = g.max_scroll;
    let inner: ui::AnyElement = if g.compact {
        let mut row = row_dir(dir)
            .w_full()
            .p(px(g.pad))
            .gap(px(10.0))
            .items_start();
        if let Some(fav) = fav_section {
            row = row.child(div().flex_1().min_w(px(0.0)).child(fav));
        }
        row.child(div().flex_1().min_w(px(0.0)).child(recent_section))
            .into_any_element()
    } else {
        let mut col = div().w_full().p(px(g.pad)).flex().flex_col().gap(px(g.gap));
        if let Some(fav) = fav_section {
            col = col.child(fav);
        }
        col.child(recent_section).into_any_element()
    };

    let body = div()
        .id("mobile.home.scroll_viewport")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .relative()
        .overflow_hidden()
        .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
            let dy: f32 = event.delta.pixel_delta(px(24.0)).y.into();
            if dy.abs() > 0.01 {
                this.state.scroll_home_by(-dy, max_scroll);
                cx.notify();
            }
        }))
        .child(div().w_full().mt(px(-scroll_y)).child(inner));

    div()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .child(body)
}

pub(super) fn render_bottom_tabbar(
    state: &MobileAppState,
    now_ms: f64,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let mut bar = div()
        .id("mobile.tabbar")
        .snapshot("mobile.tabbar", Some("mobile.shell.root"))
        .relative()
        .w_full()
        .h(px(64.0))
        .flex_shrink(0.0)
        .bg(palette.bg_surface)
        .border_t(px(1.0))
        .border_color(palette.border)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .ps(px(8.0), dir)
        .pe(px(8.0), dir)
        .child(a11y_bounds_probe("app.nav.tabbar", a11y_bounds.clone()));
    bar = if dir.is_rtl() {
        bar.dir_rtl()
    } else {
        bar.dir_ltr()
    };

    for tab in MobileTab::ALL {
        let active = state.active_tab == tab;
        let elapsed = (now_ms - state.tab_anim_start_ms).max(0.0);
        let frame = evaluate_micro_icon(tab.micro_icon(), if active { elapsed } else { 0.0 });
        let label = match tab {
            MobileTab::Home => strings.tab_home,
            MobileTab::Explorer => strings.tab_explorer,
            MobileTab::Journals => strings.tab_journals,
            MobileTab::Search => strings.tab_search,
        };
        let icon_bytes = match tab.micro_icon() {
            MicroIconKind::Home => icons::HOME.svg.as_bytes(),
            MicroIconKind::Explorer => icons::ALL_DOCS.svg.as_bytes(),
            MicroIconKind::Journals => icons::TODAY.svg.as_bytes(),
            MicroIconKind::Search => icons::SEARCH.svg.as_bytes(),
            MicroIconKind::SyncSpinner => icons::SETTINGS.svg.as_bytes(),
        };
        let icon_color = if active {
            Hsla {
                a: palette.accent.a * frame.opacity.clamp(0.2, 1.0),
                ..palette.accent
            }
        } else {
            palette.text_muted
        };
        let label_color = if active {
            palette.accent
        } else {
            palette.text_muted
        };

        let mut tab_el = div()
            .id(tab.id())
            .snapshot(tab.id(), Some("mobile.tabbar"))
            .relative()
            .flex_1()
            .h(px(52.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(3.0))
            .on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.switch_tab(tab, t);
                cx.notify();
            }))
            .child(a11y_bounds_probe(tab.id(), a11y_bounds.clone()))
            .child(
                svg()
                    .data(icon_bytes)
                    .mirror_in_rtl(frame.mirror_in_rtl)
                    .w(px(20.0 * frame.scale))
                    .h(px(20.0 * frame.scale))
                    .text_color(icon_color),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(label_color)
                    .child(label),
            );
        if active {
            tab_el = tab_el.child(
                div()
                    .w(px(6.0))
                    .h(px(2.5))
                    .rounded(px(2.0))
                    .bg(palette.accent),
            );
        }
        bar = bar.child(tab_el);
    }

    bar
}
