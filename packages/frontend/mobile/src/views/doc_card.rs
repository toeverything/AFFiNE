//! A document card built from cached workspace metadata.

use affine_client::{DirectKind, Origin};
use ui::prelude::FluentBuilder;
use ui::{
    BoxShadow, Context, Direction, InteractiveElement, ParentElement, StatefulInteractiveElement,
    Styled, div, point, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::{ThemeMode, icons};

use super::{A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, row_dir};
use crate::a11y::a11y_bounds_probe_clipped;
use crate::home_model::{CARD_H, CARD_W, HomeDocRow};

#[allow(clippy::too_many_arguments)]
pub(super) fn doc_card(
    doc: &HomeDocRow,
    workspace_id: &str,
    mode: ThemeMode,
    visible: bool,
    writable: bool,
    palette: MobilePalette,
    dir: Direction,
    bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let card_id = format!("mobile.home.doc.{}", doc.id);
    let favorite_id = format!("mobile.home.star.{}", doc.id);
    let doc_id = doc.id.clone();
    let ws = workspace_id.to_string();
    let star_icon = if doc.is_favorite {
        icons::FAVORITED
    } else {
        icons::FAVORITE
    };
    let favorite = div()
        .id(favorite_id.clone())
        .when(visible, |el| {
            el.snapshot(favorite_id.clone(), Some("mobile.home.scroll"))
        })
        .relative()
        .size(px(32.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            let now = this.now_ms(cx);
            if this.state.can_write_doc(&ws, &doc_id) {
                this.toggle_favorite_action(&ws, &doc_id, now);
            }
            cx.notify();
        }))
        .child(a11y_bounds_probe_clipped(favorite_id, bounds.clone()))
        .child(
            svg()
                .data(star_icon.svg.as_bytes())
                .size(px(18.0))
                .text_color(if doc.is_favorite {
                    palette.accent
                } else {
                    palette.icon_primary
                }),
        );

    let mut card = div()
        .id(card_id.clone())
        .when(visible, |el| {
            el.snapshot(card_id.clone(), Some("mobile.home.scroll"))
        })
        .relative()
        .w(px(CARD_W))
        .h(px(CARD_H))
        .flex_shrink(0.0)
        .p(px(16.0))
        .rounded(px(12.0))
        .border(px(0.5))
        .border_color(palette.mobile_border)
        .shadow(
            [BoxShadow {
                color: ui::black().opacity(0.05),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(3.0),
                spread_radius: px(0.0),
                inset: false,
            }]
            .into_iter()
            .collect(),
        )
        .bg(palette.bg_surface)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .overflow_hidden()
        .on_click(cx.listener({
            let doc_id = doc.id.clone();
            move |this, _, _, cx| {
                this.state
                    .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
                cx.notify();
            }
        }))
        .child(a11y_bounds_probe_clipped(card_id, bounds.clone()))
        .child(
            row_dir(dir)
                .gap(px(8.0))
                .flex_shrink(0.0)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .align_start_for(dir)
                        .font_weight(ui::FontWeight::SEMIBOLD)
                        .text_size(px(16.0))
                        .child(doc.title.clone()),
                )
                .children(writable.then_some(favorite)),
        )
        .child(
            div()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .line_clamp(if doc.tags.is_empty() { 7 } else { 4 })
                .text_ellipsis()
                .child(doc.body_preview.clone()),
        );
    if !doc.tags.is_empty() {
        let mut tags = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .items_start()
            .flex_shrink(0.0);
        for (id, name) in &doc.tags {
            let mut pill = row_dir(dir)
                .h(px(20.0))
                .gap(px(4.0))
                .px(px(8.0))
                .rounded(px(10.0))
                .bg(palette.bg_pill);
            pill.style().max_size.width = Some(ui::relative(1.0).into());
            tags = tags.child(
                pill.child(
                    div()
                        .size(px(8.0))
                        .flex_shrink(0.0)
                        .rounded(px(4.0))
                        .bg(tag_marker(id, mode, palette)),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(12.0))
                        .child(name.clone()),
                ),
            );
        }
        if doc.has_more_tags {
            tags = tags
                .relative()
                .child(
                    svg()
                        .data(icons::MORE_HORIZONTAL.svg.as_bytes())
                        .size(px(14.0))
                        .absolute()
                        .bottom(px(3.0))
                        .inset_e(px(0.0), dir)
                        .text_color(palette.icon_primary),
                )
                .pe(px(17.0), dir);
        }
        card = card.child(tags);
    }
    card
}

fn tag_marker(id: &str, mode: ThemeMode, palette: MobilePalette) -> ui::Hsla {
    const COLORS: [&str; 6] = [
        "--affine-v2-chip-tag-blue",
        "--affine-v2-chip-tag-green",
        "--affine-v2-chip-tag-orange",
        "--affine-v2-chip-tag-purple",
        "--affine-v2-chip-tag-teal",
        "--affine-v2-chip-tag-red",
    ];
    let hash = id.bytes().fold(0_usize, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(usize::from(byte))
    });
    ui_tokens::tokens::theme(mode)
        .color(COLORS[hash % COLORS.len()])
        .map_or(palette.accent, |color| ui::rgba(color.to_u32()).into())
}
