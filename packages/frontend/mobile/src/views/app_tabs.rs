//! Icon tab bar for the mobile shell.

use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::{IconDef, icons};

use crate::home_model::HomeDocIcon;
use crate::state::{MobileAppState, MobileRoute, MobileTab, NEW_PAGE_ID, TAB_BAR_HEIGHT};

use super::{A11yBoundsMap, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir};

/// Icon of the Journal tab: the icon of the open journal (yesterday, today, or tomorrow), else
/// today's.
fn journal_tab_icon(state: &MobileAppState) -> IconDef {
    match &state.route {
        MobileRoute::Page(id) => state
            .doc_by_id(id)
            .filter(|doc| doc.journal_date.is_some())
            .map(|doc| HomeDocIcon::from_doc(doc, &state.today_date).icon_def()),
        _ => None,
    }
    .unwrap_or(icons::TODAY)
}

pub(super) fn route_background(route: &MobileRoute, palette: MobilePalette) -> ui::Hsla {
    match route {
        MobileRoute::Journals | MobileRoute::Page(_) => palette.bg_primary,
        MobileRoute::Home | MobileRoute::Explorer | MobileRoute::Search | MobileRoute::Settings => {
            palette.bg_canvas
        }
    }
}

pub(super) fn render_bottom_tabbar(
    state: &MobileAppState,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let mut bar = row_dir(dir)
        .id("mobile.tabbar")
        .snapshot(
            ui::snap_id!("mobile.tabbar"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .relative()
        .w_full()
        .h(px(TAB_BAR_HEIGHT))
        .flex_shrink(0.0)
        .bg(route_background(&state.route, palette))
        .border_t(px(0.5))
        .border_color(palette.mobile_border)
        .gap(px(15.5))
        .ps(px(16.0), dir)
        .pe(px(16.0), dir)
        .child(a11y_bounds_probe("app.nav.tabbar", a11y_bounds.clone()));

    for (tab, icon) in [
        (Some(MobileTab::Home), icons::HOME),
        (Some(MobileTab::Explorer), icons::ALL_DOCS),
        (Some(MobileTab::Journals), journal_tab_icon(state)),
        (None, icons::EDIT),
    ] {
        let id = tab.map_or(NEW_PAGE_ID, MobileTab::id);
        let color = if tab == Some(state.active_tab) {
            palette.button_primary
        } else {
            palette.icon_primary
        };
        let icon = svg()
            .data(icon.svg.as_bytes())
            .size(px(30.0))
            .text_color(color);
        bar = bar.child(
            div()
                .id(id)
                .snapshot(ui::snap_id!("{id}"), Some(ui::snap_id!("mobile.tabbar")))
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

#[cfg(test)]
mod tests {
    use affine_client::{DirectKind, Origin};
    use ui_tokens::{ThemeMode, icons};

    use crate::{Locale, seed_showcase_state};

    #[test]
    fn journal_tab_icon_follows_the_open_journal_date() {
        for (doc, date, icon) in [
            (None, None, icons::TODAY),
            (Some("doc-arch"), None, icons::TODAY),
            (Some("doc-journal"), Some("2026-11-24"), icons::YESTERDAY),
            (Some("doc-journal"), Some("2026-11-25"), icons::TODAY),
            (Some("doc-journal"), Some("2026-11-26"), icons::TOMORROW),
        ] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            if let Some(date) = date {
                let ws = state.active_workspace_mut();
                ws.doc_mut("doc-journal").unwrap().journal_date = Some(date.to_string());
            }
            if let Some(doc) = doc {
                state.open_doc(doc, Origin::Direct(DirectKind::Home));
            }
            assert_eq!(
                super::journal_tab_icon(&state).name,
                icon.name,
                "{doc:?} on {date:?}"
            );
        }
    }

    #[test]
    fn route_background_matches_js_mobile_shell_tabs() {
        use crate::{MobileRoute, views::palette_for};

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = palette_for(mode);
            for route in [MobileRoute::Journals, MobileRoute::Page("doc-arch".into())] {
                assert_eq!(
                    super::route_background(&route, palette),
                    palette.bg_primary,
                    "{mode:?} {route:?}"
                );
            }
            for route in [
                MobileRoute::Home,
                MobileRoute::Explorer,
                MobileRoute::Search,
                MobileRoute::Settings,
            ] {
                assert_eq!(
                    super::route_background(&route, palette),
                    palette.bg_canvas,
                    "{mode:?} {route:?}"
                );
            }
        }
    }
}
