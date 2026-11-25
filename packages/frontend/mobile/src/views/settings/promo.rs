//! `Plans` (`AFFiNE for teams`) and `Support us` cards of mobile Settings, as the
//! `PlansGroup` and `SupportGroup` of JS `0.27.5` `mobile/dialogs/setting` show them, without
//! the native paywall row.

use affine_client::{AccessibilityRole, PlatformKind};
use affine_i18n::Key;
use ui::{
    Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    div, px, svg,
};
use ui_kit::{LogicalStyled, bidi_isolate};
use ui_tokens::icons;

use crate::state::SettingsPromoLink;

use super::{
    MobileFlexExt, MobileShellView,
    groups::{GroupRenderCtx, group_card, section_shell, static_row},
    row_dir,
};

/// Height of the emphasized `AFFiNE for teams` row (`planRow`, `min-height: 68px`).
pub(super) const PLANS_ROW_H: f32 = 68.0;

/// Rows of `Support us` on `platform` and their pages: `Rate AFFiNE` only where the app has a
/// store page.
pub(super) fn support_links(
    platform: PlatformKind,
) -> impl Iterator<Item = (SettingsPromoLink, &'static str)> {
    [SettingsPromoLink::Rate, SettingsPromoLink::Invite]
        .into_iter()
        .filter_map(move |link| Some((link, link.url(platform)?)))
}

pub(super) fn render_plans_group(
    platform: PlatformKind,
    gctx: &GroupRenderCtx<'_>,
    y_top: f32,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let palette = gctx.palette;
    let dir = gctx.dir;
    let link = SettingsPromoLink::Teams;
    let id = link.a11y_id();
    let title = link.label(gctx.locale);
    let description = Key::MobileAuthPlansTeamsDescription.t(gctx.locale);
    let url = link.url(platform);
    let mut row = row_dir(dir)
        .id(id)
        .relative()
        .w_full()
        .h(px(PLANS_ROW_H))
        .flex_shrink(0.0)
        .ps(px(14.0), dir)
        .pe(px(12.0), dir)
        .justify_between()
        .gap(px(12.0))
        .overflow_hidden()
        .on_click(cx.listener(move |_, _, _, cx| {
            if let Some(url) = url {
                cx.open_url(url);
            }
        }))
        .child(gctx.a11y_row(
            id,
            AccessibilityRole::Link,
            title,
            Some(description.to_string()),
        ))
        .child(
            row_dir(dir)
                .flex_1()
                .min_w(px(0.0))
                .gap(px(12.0))
                .child(
                    div()
                        .w(px(32.0))
                        .h(px(32.0))
                        .flex_shrink(0.0)
                        .rounded(px(8.0))
                        .bg(palette.bg_pill)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .data(icons::COLLABORATION.svg.as_bytes())
                                .w(px(18.0))
                                .h(px(18.0))
                                .text_color(palette.icon_primary),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(14.0))
                                .font_weight(ui::FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .align_start_for(dir)
                                .child(title),
                        )
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .align_start_for(dir)
                                .child(if dir.is_rtl() {
                                    bidi_isolate(description)
                                } else {
                                    description.to_string()
                                }),
                        ),
                ),
        )
        .child(
            svg()
                .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                .mirror_in_rtl(true)
                .w(px(16.0))
                .h(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.text_muted),
        );
    if gctx.row_in_viewport(y_top + 26.0, PLANS_ROW_H) {
        row = row.snapshot(
            ui::snap_id!("{id}"),
            Some(ui::snap_id!("mobile.shell.root")),
        );
    }
    section_shell(
        Key::MobileAuthSectionPlans.t(gctx.locale),
        gctx,
        group_card(palette).child(row),
    )
}

pub(super) fn render_support_group(
    platform: PlatformKind,
    gctx: &GroupRenderCtx<'_>,
    y_top: f32,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let palette = gctx.palette;
    let row0_y = y_top + 26.0;
    let mut card = group_card(palette);
    for (idx, (link, url)) in support_links(platform).enumerate() {
        let icon = match link {
            SettingsPromoLink::Rate => icons::FAVORITE,
            SettingsPromoLink::Teams | SettingsPromoLink::Invite => icons::SHARE,
        };
        let trailing = svg()
            .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
            .mirror_in_rtl(true)
            .w(px(15.0))
            .h(px(15.0))
            .text_color(palette.text_subtle)
            .into_any_element();
        let label = link.label(gctx.locale);
        let row = static_row(
            link.a11y_id(),
            icon,
            label,
            trailing,
            idx > 0,
            row0_y + (idx as f32) * 44.0,
            gctx,
        )
        .child(gctx.a11y_row(link.a11y_id(), AccessibilityRole::Link, label, None))
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.open_url(url);
        }));
        card = card.child(row);
    }
    section_shell(Key::MobileAuthSectionSupport.t(gctx.locale), gctx, card)
}
