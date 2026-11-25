//! Icon tab bar for the mobile shell.

use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::state::{MobileAppState, MobileRoute, MobileTab, NEW_PAGE_ID, TAB_BAR_HEIGHT};

use super::{A11yBoundsMap, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir};

pub(super) fn render_bottom_tabbar(
    state: &MobileAppState,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let mut bar = row_dir(dir)
        .id("mobile.tabbar")
        .snapshot("mobile.tabbar", Some("mobile.shell.root"))
        .relative()
        .w_full()
        .h(px(TAB_BAR_HEIGHT))
        .flex_shrink(0.0)
        .bg(palette.bg_canvas)
        .border_t(px(0.5))
        .border_color(palette.mobile_border)
        .gap(px(15.5))
        .ps(px(16.0), dir)
        .pe(px(16.0), dir)
        .child(a11y_bounds_probe("app.nav.tabbar", a11y_bounds.clone()));

    let day = match &state.route {
        MobileRoute::Page(id) => state
            .doc_by_id(id)
            .and_then(|doc| doc.journal_date.as_deref()),
        _ => None,
    }
    .unwrap_or(&state.today_date)
    .rsplit('-')
    .next()
    .and_then(|day| day.parse::<u8>().ok())
    .filter(|day| (1..=31).contains(day));

    for (tab, icon) in [
        (Some(MobileTab::Home), icons::HOME),
        (Some(MobileTab::Explorer), icons::ALL_DOCS),
        (Some(MobileTab::Journals), icons::TODAY),
        (None, icons::EDIT),
    ] {
        let id = tab.map_or(NEW_PAGE_ID, MobileTab::id);
        let color = if tab == Some(state.active_tab) {
            palette.button_primary
        } else {
            palette.icon_primary
        };
        let icon = if let Some(day) = day.filter(|_| tab == Some(MobileTab::Journals)) {
            div()
                .relative()
                .size(px(30.0))
                .child(
                    svg()
                        .data(icons::DATE_TIME.svg.as_bytes())
                        .size_full()
                        .text_color(color),
                )
                .child(
                    div()
                        .absolute()
                        .inset_s(px(0.0), dir)
                        .inset_e(px(0.0), dir)
                        .top(px(11.0))
                        .h(px(13.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .font_weight(ui::FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(
                            div()
                                .px(px(1.0))
                                .bg(palette.bg_canvas)
                                .child(day.to_string()),
                        ),
                )
                .into_any_element()
        } else {
            svg()
                .data(icon.svg.as_bytes())
                .size(px(30.0))
                .text_color(color)
                .into_any_element()
        };
        bar = bar.child(
            div()
                .id(id)
                .snapshot(id, Some("mobile.tabbar"))
                .relative()
                .flex_1()
                .h(px(44.0))
                .min_w(px(0.0))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let now = this.now_ms(cx);
                    if tab.is_some_and(|tab| tab != this.state.active_tab) {
                        this.play_haptic(3);
                    }
                    if tab == Some(MobileTab::Journals) {
                        this.open_today_journal(now);
                    } else if let Some(tab) = tab {
                        this.state.switch_tab(tab, now);
                    } else {
                        this.create_doc_action(None, now);
                    }
                    cx.notify();
                }))
                .child(a11y_bounds_probe(id, a11y_bounds.clone()))
                .child(icon),
        );
    }
    bar
}
