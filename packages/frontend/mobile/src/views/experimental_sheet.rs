//! `Settings -> Experimental` sheet body: one row per experimental feature with its name, its
//! description, and a switch, as the `0.27.5` `ExperimentalFeatureList` lists them.

use ui::{
    Context, Direction, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;

use crate::state::{ExperimentalFlag, MobileAppState};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

/// A 44 × 26 pt switch whose knob sits at the inline end when `on`.
pub(super) fn switch(on: bool, palette: MobilePalette, dir: Direction) -> impl IntoElement {
    let track = row_dir(dir)
        .w(px(44.0))
        .h(px(26.0))
        .flex_shrink(0.0)
        .p(px(2.0))
        .rounded(px(13.0))
        .bg(if on { palette.accent } else { palette.bg_pill })
        .border_1()
        .border_color(if on { palette.accent } else { palette.border });
    let track = if on { track.justify_end() } else { track };
    track.child(
        div()
            .w(px(20.0))
            .h(px(20.0))
            .rounded(px(10.0))
            .bg(ui::white())
            .border_1()
            .border_color(Hsla {
                a: 0.08,
                ..palette.text_primary
            }),
    )
}

pub(super) fn render_experimental_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let mut list = div()
        .w_full()
        .rounded(px(22.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    for (idx, flag) in ExperimentalFlag::ALL.into_iter().enumerate() {
        let id = flag.a11y_id();
        let mut row = row_dir(dir)
            .id(id.clone())
            .snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .w_full()
            .min_h(px(64.0))
            .ps(px(14.0), dir)
            .pe(px(14.0), dir)
            .py(px(10.0))
            .gap(px(12.0))
            .justify_between()
            .child(a11y_bounds_probe(id, a11y_bounds.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .text_color(palette.text_primary)
                            .align_start_for(dir)
                            .child(flag.name(locale)),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .align_start_for(dir)
                            .child(flag.description(locale)),
                    ),
            )
            .child(switch(state.settings.flag(flag), palette, dir));
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        if accepts_input {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                this.update_device_preferences(|state| state.toggle_experimental_flag(flag));
                cx.notify();
            }));
        }
        list = list.child(row);
    }
    list.into_any_element()
}
