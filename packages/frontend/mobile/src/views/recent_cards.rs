//! The horizontal Recent section on Home.

use ui::prelude::FluentBuilder;
use ui::{Context, Direction, InteractiveElement, IntoElement, ParentElement, Styled, div, px};
use ui_kit::LogicalStyled;

use crate::{
    home_model::{
        CARD_GAP, CARD_H, CARD_PAD, CARD_W, HomeGeometry, HomeModel, HomeSection, RECENT_HEADER_H,
        TOP_H, clamp_scroll, recent_max_scroll,
    },
    state::MobileAppState,
};

use super::{
    A11yBoundsMap, MobilePalette, MobileShellView, doc_card::doc_card, home_tree::section_header,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn recent_cards(
    state: &MobileAppState,
    model: &HomeModel,
    width: f32,
    geometry: HomeGeometry,
    palette: MobilePalette,
    dir: Direction,
    bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let section = div()
        .w_full()
        .flex_shrink(0.0)
        .flex()
        .flex_col()
        .child(section_header(
            HomeSection::Recent,
            HomeSection::Recent.title(state.locale()),
            model.recent_expanded,
            geometry.contains(TOP_H, RECENT_HEADER_H),
            palette,
            dir,
            bounds,
            cx,
        ));
    if !model.recent_expanded {
        return section.pb(px(32.0));
    }

    let max_scroll = recent_max_scroll(model.recent.len(), width);
    let offset = clamp_scroll(state.home.recent_scroll_x, max_scroll);
    let mut strip = div().absolute().inset_0();
    let card_top = TOP_H + RECENT_HEADER_H + 8.0;
    for (index, doc) in model.recent.iter().enumerate() {
        let start = CARD_PAD + index as f32 * (CARD_W + CARD_GAP) - offset;
        if start + CARD_W <= 0.0 || start >= width {
            continue;
        }
        let visible =
            start >= 0.0 && start + CARD_W <= width && geometry.contains(card_top, CARD_H);
        strip = strip.child(
            doc_card(
                doc,
                state.active_workspace(),
                visible,
                state.can_favorite_doc(state.active_workspace_id(), &doc.id),
                palette,
                dir,
                bounds,
                cx,
            )
            .absolute()
            .top(px(8.0))
            .inset_s(px(start), dir),
        );
    }
    section.pb(px(24.0)).child(
        div()
            .id("mobile.home.recent.viewport")
            .when(
                geometry.contains(TOP_H + RECENT_HEADER_H, CARD_H + 16.0),
                |el| {
                    el.snapshot(
                        ui::snap_id!("mobile.home.recent.viewport"),
                        Some(ui::snap_id!("mobile.home.scroll")),
                    )
                },
            )
            .relative()
            .w_full()
            .h(px(CARD_H + 16.0))
            .overflow_hidden()
            .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(32.0));
                let dx: f32 = delta.x.into();
                let dy: f32 = delta.y.into();
                let dx = if event.modifiers.shift && dx.abs() < dy.abs() {
                    dy
                } else {
                    dx
                };
                if dx.abs() > 0.01 && (event.modifiers.shift || dx.abs() > dy.abs()) {
                    let dx = if dir.is_rtl() { -dx } else { dx };
                    this.state.home.recent_scroll_x =
                        clamp_scroll(this.state.home.recent_scroll_x - dx, max_scroll);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(strip),
    )
}
