//! A document card built from cached workspace metadata.

use affine_client::{DirectKind, Origin};
use ui::prelude::FluentBuilder;
use ui::{
    BoxShadow, Context, Direction, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, point, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use super::{A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, row_dir};
use crate::a11y::a11y_bounds_probe_clipped;
use crate::home_model::{CARD_H, CARD_W, HomeDocRow};
use crate::state::WorkspaceData;

#[allow(clippy::too_many_arguments)]
pub(super) fn doc_card(
    doc: &HomeDocRow,
    workspace: &WorkspaceData,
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
    let ws = workspace.scope.workspace_id.clone();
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
            tags = tags.child(tag_pill(
                name.as_str(),
                palette.tag_dot_color(workspace.tag_colors.get(id).map(String::as_str)),
                palette,
                dir,
            ));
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

pub(super) fn workspace_tags<'a>(
    ws: &'a WorkspaceData,
    ids: &'a [String],
) -> impl Iterator<Item = (&'a str, Option<&'a str>)> {
    ids.iter().filter_map(|id| {
        let (_, name) = ws.tags.iter().find(|(tag_id, _)| tag_id == id)?;
        Some((name.as_str(), ws.tag_colors.get(id).map(String::as_str)))
    })
}

pub(super) fn doc_tags_row<'a>(
    mut tags: impl Iterator<Item = (&'a str, Option<&'a str>)>,
    palette: MobilePalette,
    dir: Direction,
) -> Option<ui::Div> {
    let (name, color) = tags.next()?;
    Some(
        row_dir(dir)
            .w_full()
            .gap(px(4.0))
            .flex_shrink(0.0)
            .overflow_hidden()
            .child(tag_pill(name, palette.tag_dot_color(color), palette, dir))
            .children(
                tags.next().map(|(name, color)| {
                    tag_pill(name, palette.tag_dot_color(color), palette, dir)
                }),
            )
            .children(tags.next().map(|_| {
                svg()
                    .data(icons::MORE_HORIZONTAL.svg.as_bytes())
                    .size(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.icon_primary)
            })),
    )
}

pub(super) fn tag_pill(
    name: &str,
    color: ui::Hsla,
    palette: MobilePalette,
    dir: Direction,
) -> ui::Div {
    let border = ui_tokens::tokens::theme(palette.mode)
        .color("--affine-v2-layer-insideBorder-blackBorder")
        .map_or(palette.mobile_border, |color| {
            ui::rgba(color.to_u32()).into()
        });
    let mut pill = row_dir(dir)
        .h(px(20.0))
        .min_w(px(30.0))
        .gap(px(4.0))
        .px(px(8.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(border)
        .overflow_hidden();
    pill.style().max_size.width = Some(ui::relative(1.0).into());
    pill.child(
        div()
            .size(px(8.0))
            .flex_shrink(0.0)
            .rounded(px(4.0))
            .bg(color),
    )
    .child(
        div()
            .min_w(px(0.0))
            .truncate()
            .text_size(px(12.0))
            .text_color(palette.text_primary)
            .align_start_for(dir)
            .child(SharedString::from(name)),
    )
}

#[cfg(test)]
mod tests {
    use ui::{Application, HeadlessPlatform, prelude::*};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{MobileLocale, MobileTab, register_mobile_fonts, seed_showcase_state};

    #[test]
    fn search_and_explorer_doc_cards_use_workspace_tag_names_and_colors() {
        for (mode, locale, width) in [
            (ThemeMode::Light, MobileLocale::En, 390),
            (ThemeMode::Dark, MobileLocale::Ar, 320),
        ] {
            for (tab, row_id) in [
                (MobileTab::Search, "mobile.search.hit.doc-sync".to_string()),
                (
                    MobileTab::Explorer,
                    format!(
                        "mobile.explorer.doc.{}",
                        crate::encode_scoped_doc_target("ws-mobile-rust", "doc-sync")
                    ),
                ),
            ] {
                let mut state = seed_showcase_state(locale, mode, "2026-11-25");
                let ws = state.active_workspace_mut();
                ws.tags.iter_mut().find(|(id, _)| id == "sync").unwrap().1 =
                    "Offline replication".into();
                ws.tag_colors.insert("sync".into(), "#3ba46c".into());
                let doc = ws.doc("doc-sync").unwrap();
                assert_eq!(
                    workspace_tags(ws, &doc.tags).next(),
                    Some(("Offline replication", Some("#3ba46c")))
                );
                state.switch_tab(tab, 0.0);
                state.search_query = "Offline".into();
                assert!(state.search_hits().iter().any(|hit| {
                    hit.doc_id == "doc-sync" && hit.matched_tags.iter().any(|tag| tag == "sync")
                }));

                let platform = HeadlessPlatform::new(width, 844, 1.0);
                let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
                let shell = app.update(|cx| {
                    register_mobile_fonts(cx).unwrap();
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|cx| MobileShellView::new(state, cx))
                    })
                    .unwrap()
                });
                platform.windows()[0].request_frame();
                platform.run_until_parked();
                app.update(|cx| {
                    shell
                        .update(cx, |_, window, _| {
                            let row = window.frame_snapshot().elements[&row_id].bounds;
                            if tab == MobileTab::Search {
                                assert_eq!(row.height, 88.0);
                            }
                            let scale = window.scale_factor();
                            let image = window.render_to_image().unwrap();
                            let green = [0x3b, 0xa4, 0x6c];
                            let pixels = image
                                .enumerate_pixels()
                                .filter(|(x, y, pixel)| {
                                    row.contains_point(*x as f32 / scale, *y as f32 / scale)
                                        && pixel.0[..3].iter().zip(green).all(
                                            |(actual, expected)| actual.abs_diff(expected) <= 2,
                                        )
                                })
                                .count();
                            assert!(pixels >= 12, "{mode:?} {row_id}: {pixels} tag color pixels");
                        })
                        .unwrap();
                });
            }
        }
    }
}
