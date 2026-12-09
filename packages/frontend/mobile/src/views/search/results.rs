//! Grouped `Docs`, `In Docs`, `Collections`, `Tags`, and `Create doc` result lists for Mobile `Search`.

use affine_client::{DirectKind, NavTarget, Origin, SearchHit};
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    home_model::HomeDocIcon,
    state::MobileAppState,
    strings::{MobileLocale, auth_settings::AuthSettingsStrings},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, SearchFilterCache,
    a11y_bounds_probe,
    blocks::{BLOCK_ROW_H, render_block_list},
    cache::NavSearchItem,
    highlight::{render_highlighted_line, snippet_window_utf16},
    row_dir,
};

#[derive(Clone, Copy)]
enum NavLeading {
    Collection,
    TagDot,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_search_results(
    state: &mut MobileAppState,
    cache: &SearchFilterCache,
    hits: &[SearchHit],
    block_rows: &[crate::state::BlockRow],
    show_create_doc: bool,
    viewport_h: f32,
    locale: MobileLocale,
    auth_strings: &'static AuthSettingsStrings,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let avail_h = (viewport_h - 64.0 - 32.0 - 46.0 - 12.0).max(60.0);
    let docs_h = if hits.is_empty() {
        0.0
    } else {
        let rows_h: f32 = hits.iter().map(doc_hit_row_height).sum();
        26.0 + rows_h + 14.0
    };
    let blocks_h = if block_rows.is_empty() {
        0.0
    } else {
        26.0 + (block_rows.len() as f32) * BLOCK_ROW_H + 14.0
    };
    let cols_h = if cache.matched_collections.is_empty() {
        0.0
    } else {
        26.0 + (cache.matched_collections.len() as f32) * 44.0 + 14.0
    };
    let tags_h = if cache.matched_tags.is_empty() {
        0.0
    } else {
        26.0 + (cache.matched_tags.len() as f32) * 44.0 + 14.0
    };
    let create_h = if show_create_doc { 56.0 } else { 0.0 };
    let content_h = docs_h + blocks_h + cols_h + tags_h + create_h + 8.0;
    let max_scroll = (content_h - avail_h).max(0.0);
    state.search_scroll_y = state.search_scroll_y.clamp(0.0, max_scroll);
    let scroll_y = state.search_scroll_y;
    let in_view = |y_top: f32, height: f32| {
        y_top >= scroll_y - 0.5 && (y_top + height) <= scroll_y + avail_h - 12.0
    };
    let mut cursor_y = 0.0_f32;
    let mut results_col = div().w_full().flex().flex_col().gap(px(12.0));

    if !hits.is_empty() {
        cursor_y += 26.0;
        let list = render_doc_hit_list(
            state,
            hits,
            &mut cursor_y,
            &in_view,
            palette,
            dir,
            a11y_bounds,
            cx,
        );
        results_col = results_col.child(search_section(
            if cache.trimmed_empty {
                crate::state::home_copy(locale).recent
            } else {
                auth_strings.search_group_docs
            },
            palette,
            dir,
            list,
        ));
        cursor_y += 14.0;
    }

    if !block_rows.is_empty() {
        cursor_y += 26.0;
        let count = block_rows.len();
        let list = render_block_list(
            block_rows,
            cursor_y,
            scroll_y,
            avail_h,
            palette,
            dir,
            a11y_bounds,
            cx,
        );
        cursor_y += (count as f32) * BLOCK_ROW_H + 14.0;
        results_col = results_col.child(search_section(
            auth_strings.search_group_blocks,
            palette,
            dir,
            list,
        ));
    }

    if !cache.matched_collections.is_empty() {
        cursor_y += 26.0;
        let count = cache.matched_collections.len();
        let list = render_nav_result_list(
            &cache.matched_collections,
            NavLeading::Collection,
            NavTarget::Collection,
            cursor_y,
            scroll_y,
            avail_h,
            palette,
            dir,
            a11y_bounds,
            cx,
        );
        cursor_y += (count as f32) * 44.0 + 14.0;
        results_col = results_col.child(search_section(
            auth_strings.search_group_collections,
            palette,
            dir,
            list,
        ));
    }

    if !cache.matched_tags.is_empty() {
        cursor_y += 26.0;
        let count = cache.matched_tags.len();
        let list = render_nav_result_list(
            &cache.matched_tags,
            NavLeading::TagDot,
            NavTarget::Tag,
            cursor_y,
            scroll_y,
            avail_h,
            palette,
            dir,
            a11y_bounds,
            cx,
        );
        cursor_y += (count as f32) * 44.0 + 14.0;
        results_col = results_col.child(search_section(
            auth_strings.search_group_tags,
            palette,
            dir,
            list,
        ));
    }

    if show_create_doc {
        results_col = results_col.child(render_create_doc_row(
            state.search_query.trim(),
            in_view(cursor_y, 44.0),
            auth_strings,
            palette,
            dir,
            a11y_bounds,
            cx,
        ));
    }

    div()
        .id("mobile.search.results")
        .snapshot(
            ui::snap_id!("mobile.search.results"),
            Some("mobile.shell.root"),
        )
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .relative()
        .overflow_hidden()
        .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
            let dy: f32 = event.delta.pixel_delta(px(24.0)).y.into();
            if dy.abs() > 0.01 {
                this.state.search_scroll_y =
                    (this.state.search_scroll_y - dy).clamp(0.0, max_scroll);
                cx.notify();
            }
        }))
        .child(div().w_full().mt(px(-scroll_y)).child(results_col))
}

fn doc_hit_row_height(hit: &SearchHit) -> f32 {
    if hit.matched_tags.is_empty() {
        64.0
    } else {
        88.0
    }
}

#[allow(clippy::too_many_arguments)]
fn render_doc_hit_list(
    state: &MobileAppState,
    hits: &[SearchHit],
    cursor_y: &mut f32,
    in_view: &dyn Fn(f32, f32) -> bool,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut list = div()
        .w_full()
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();

    for (idx, hit) in hits.iter().enumerate() {
        let doc_id = hit.doc_id.clone();
        let hit_id = ui::SharedString::from(format!("mobile.search.hit.{doc_id}"));
        let doc = state.doc_by_id(&doc_id);
        let body_preview = doc.map_or("", |d| d.body_preview.as_str());
        let doc_icon = match doc.map_or(HomeDocIcon::Page, HomeDocIcon::from_doc) {
            HomeDocIcon::Page => icons::PAGE,
            HomeDocIcon::Edgeless => icons::EDGELESS,
            HomeDocIcon::Today => icons::TODAY,
        };
        let row_h = doc_hit_row_height(hit);
        let mut row = div()
            .id(hit_id.clone())
            .relative()
            .w_full()
            .min_h(px(64.0))
            .flex_shrink(0.0)
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .overflow_hidden()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.state
                    .open_doc(&doc_id, Origin::Direct(DirectKind::Search));
                cx.notify();
            }))
            .child(a11y_bounds_probe(hit_id.clone(), a11y_bounds.clone()));
        if in_view(*cursor_y, row_h) {
            row = row.snapshot(ui::snap_id!("{hit_id}"), Some("mobile.shell.root"));
        }
        *cursor_y += row_h;
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        let title_spans: Vec<(usize, usize)> = hit
            .title_highlights
            .iter()
            .map(|s| (s.start, s.end))
            .collect();
        let body_spans: Vec<(usize, usize)> = hit
            .body_highlights
            .iter()
            .map(|s| (s.start, s.end))
            .collect();
        let (snippet_text, snippet_spans) = snippet_window_utf16(body_preview, &body_spans, 44);
        let title_row =
            row_dir(dir)
                .w_full()
                .gap(px(8.0))
                .overflow_hidden()
                .child(
                    svg()
                        .data(doc_icon.svg.as_bytes())
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(palette.icon_primary),
                )
                .child(div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                    render_highlighted_line(
                        &hit.title,
                        &title_spans,
                        14.0,
                        palette.text_primary,
                        palette.accent,
                        palette.accent_soft,
                        dir,
                    ),
                ));
        row = row.child(title_row).child(render_highlighted_line(
            &snippet_text,
            &snippet_spans,
            12.0,
            palette.text_secondary,
            palette.accent,
            palette.accent_soft,
            dir,
        ));
        if !hit.matched_tags.is_empty() {
            let mut tags_row = row_dir(dir).w_full().gap(px(6.0)).overflow_hidden();
            for tag in hit.matched_tags.iter().take(4) {
                tags_row = tags_row.child(
                    div()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(palette.accent_soft)
                        .text_size(px(11.0))
                        .text_color(palette.accent)
                        .child(format!("#{tag}")),
                );
            }
            row = row.child(tags_row);
        }
        list = list.child(row);
    }
    list
}

fn search_section(
    title: &'static str,
    palette: MobilePalette,
    dir: Direction,
    card: ui::Div,
) -> ui::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .w_full()
                .ps(px(4.0), dir)
                .pe(px(4.0), dir)
                .text_size(px(12.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(title),
        )
        .child(card)
}

#[allow(clippy::too_many_arguments)]
fn render_nav_result_list(
    items: &[NavSearchItem],
    leading: NavLeading,
    target_fn: fn(String) -> NavTarget,
    start_y: f32,
    scroll_y: f32,
    avail_h: f32,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut list = div()
        .w_full()
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    for (idx, item) in items.iter().enumerate() {
        let row_y = start_y + (idx as f32) * 44.0;
        let in_view = row_y >= scroll_y - 0.5 && (row_y + 44.0) <= scroll_y + avail_h - 12.0;
        let item_id = item.id.clone();
        let row_id = item.row_id.clone();
        let leading_el = match leading {
            NavLeading::Collection => div()
                .size(px(32.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(icons::VIEW_LAYERS.svg.as_bytes())
                        .w(px(24.0))
                        .h(px(24.0))
                        .text_color(palette.icon_primary),
                )
                .into_any_element(),
            NavLeading::TagDot => tag_dot_icon(palette.tag_dot_color(item.color.as_deref())),
        };
        let mut row = row_dir(dir)
            .id(row_id.clone())
            .relative()
            .w_full()
            .h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(12.0), dir)
            .pe(px(12.0), dir)
            .gap(px(10.0))
            .overflow_hidden()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.state.navigate_target(
                    target_fn(item_id.to_string()),
                    Origin::Direct(DirectKind::Search),
                );
                cx.notify();
            }))
            .child(a11y_bounds_probe(row_id.clone(), a11y_bounds.clone()))
            .child(leading_el)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(14.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(item.name.clone()),
            )
            .child(
                svg()
                    .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                    .mirror_in_rtl(true)
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary),
            );
        if in_view {
            row = row.snapshot(ui::snap_id!("{row_id}"), Some("mobile.shell.root"));
        }
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        list = list.child(row);
    }
    list
}

pub(super) fn render_create_doc_row(
    query: &str,
    snapshot_visible: bool,
    auth_strings: &'static AuthSettingsStrings,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let title = query.to_string();
    let label = auth_strings.create_doc_query_label(query);
    let mut row = row_dir(dir)
        .id("mobile.search.create_doc_btn")
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .ps(px(12.0), dir)
        .pe(px(12.0), dir)
        .gap(px(8.0))
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .overflow_hidden()
        .on_click(cx.listener(move |this, _, _, cx| {
            let t = this.now_ms(cx);
            if this.create_titled_doc_from_search_action(&title, t) {
                cx.notify();
            }
        }))
        .child(a11y_bounds_probe(
            "mobile.search.create_doc_btn",
            a11y_bounds.clone(),
        ))
        .child(
            svg()
                .data(icons::PLUS.svg.as_bytes())
                .w(px(16.0))
                .h(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.accent),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.accent)
                .align_start_for(dir)
                .child(label),
        );
    if snapshot_visible {
        row = row.snapshot(
            ui::snap_id!("mobile.search.create_doc_btn"),
            Some("mobile.shell.root"),
        );
    }
    row
}

fn tag_dot_icon(color: ui::Hsla) -> ui::AnyElement {
    div()
        .size(px(32.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(10.0)).rounded(px(5.0)).bg(color))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui::{Application, HeadlessPlatform, audit_frame_snapshot, prelude::*};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        MobileLocale, MobileTab, register_mobile_fonts, seed_showcase_state, state::DocMode,
        views::palette_for,
    };

    #[test]
    fn search_tag_items_resolve_distinct_palette_colors_in_light_and_dark_themes() {
        let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-09");
        state.search_query = "".into();
        let hits = state.search_route_hits();
        let mut cache = SearchFilterCache::default();
        cache.resolve(&state, &hits);

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = palette_for(mode);
            let rust = cache
                .matched_tags
                .iter()
                .find(|t| t.id.as_ref() == "rust")
                .expect("rust tag present");
            let sync = cache
                .matched_tags
                .iter()
                .find(|t| t.id.as_ref() == "sync")
                .expect("sync tag present");
            assert_ne!(
                palette.tag_dot_color(rust.color.as_deref()),
                palette.tag_dot_color(sync.color.as_deref()),
                "{mode:?}"
            );
            assert_ne!(
                palette.tag_dot_color(rust.color.as_deref()),
                palette.accent,
                "{mode:?}"
            );
        }
    }

    #[test]
    fn search_grouped_results_render_without_overflow_and_sync_a11y_bounds() {
        for (vp_w, vp_h, locale) in [
            (390_u32, 844_u32, MobileLocale::En),
            (320_u32, 568_u32, MobileLocale::Ar),
        ] {
            let mut state = seed_showcase_state(locale, ThemeMode::Light, "2026-12-09");
            {
                let ws = state.active_workspace_mut();
                ws.doc_mut("doc-sync").unwrap().primary_mode = DocMode::Edgeless;
                ws.doc_mut("doc-arch").unwrap().title = "Core Page".into();
                ws.doc_mut("doc-sync").unwrap().title = "Core Edgeless".into();
                ws.doc_mut("doc-journal").unwrap().title = "Core Journal".into();
                ws.collections[0].name = "Core Collection".into();
                ws.tags[0].1 = "Core Rust".into();
            }
            state.switch_tab(MobileTab::Search, 0.0);
            state.search_query = "Core".into();

            let platform = HeadlessPlatform::new(vp_w, vp_h, 1.0);
            let window_slot = Rc::new(RefCell::new(None));
            let slot = window_slot.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                register_mobile_fonts(cx).unwrap();
                let wh = cx
                    .open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|cx| MobileShellView::new(state, cx))
                    })
                    .unwrap();
                *slot.borrow_mut() = Some(wh);
            });
            let win = window_slot.borrow_mut().take().unwrap();
            platform.windows()[0].request_frame();
            platform.run_until_parked();

            let (snap, a11y, img) = app.update(|cx| {
                win.update(cx, |shell, window, _| {
                    (
                        window.frame_snapshot().clone(),
                        shell.published_a11y_tree().clone(),
                        window.render_to_image().unwrap(),
                    )
                })
                .unwrap()
            });
            let violations = audit_frame_snapshot(&snap);
            assert!(
                violations.is_empty(),
                "frame violations at {vp_w}x{vp_h} {locale:?}: {violations:?}"
            );
            for required in [
                "mobile.search.hit.doc-arch",
                "mobile.search.hit.doc-sync",
                "mobile.search.hit.doc-journal",
                "mobile.search.collection.col-core",
            ] {
                assert!(
                    snap.elements.contains_key(required),
                    "missing snapshot element `{required}` at {vp_w}x{vp_h}"
                );
            }
            let rtl = locale == MobileLocale::Ar;
            let ink_mask = |frame: &ui::RgbaImage,
                            row: ui::harness::SnapshotRect,
                            x_off: f32,
                            y_off: f32,
                            w: u32,
                            h: u32|
             -> Vec<(u32, u32)> {
                let bg_x = if rtl { row.right() - 6.0 } else { row.x + 6.0 };
                let bg = frame.get_pixel(bg_x as u32, (row.y + 20.0) as u32).0;
                let x0 = (row.x + x_off).round() as u32;
                let y0 = (row.y + y_off).round() as u32;
                let mut mask = Vec::new();
                for dy in 0..h {
                    for dx in 0..w {
                        let px = frame.get_pixel(x0 + dx, y0 + dy).0;
                        let diff = [0, 1, 2]
                            .into_iter()
                            .map(|c| px[c].abs_diff(bg[c]))
                            .max()
                            .unwrap_or(0);
                        if diff >= 20 {
                            mask.push((dx, dy));
                        }
                    }
                }
                mask
            };
            let mut doc_masks = Vec::new();
            for doc_hit in [
                "mobile.search.hit.doc-arch",
                "mobile.search.hit.doc-sync",
                "mobile.search.hit.doc-journal",
            ] {
                let row = snap.elements[doc_hit].bounds;
                let lead_x = if rtl { row.width - 29.0 } else { 11.0 };
                let mask = ink_mask(&img, row, lead_x, 11.0, 18, 20);
                assert!(
                    mask.len() >= 20,
                    "expected 16px doc icon pixels in `{doc_hit}` at {vp_w}x{vp_h}; ink={}",
                    mask.len()
                );
                doc_masks.push(mask);
            }
            assert_ne!(doc_masks[0], doc_masks[1]);
            assert_ne!(doc_masks[0], doc_masks[2]);
            assert_ne!(doc_masks[1], doc_masks[2]);

            let col_row = snap.elements["mobile.search.collection.col-core"].bounds;
            let col_lead_x = if rtl { col_row.width - 44.0 } else { 12.0 };
            let col_lead_ink = ink_mask(&img, col_row, col_lead_x, 6.0, 32, 32);
            assert!(
                col_lead_ink.len() >= 35,
                "expected 24px ViewLayersIcon pixels in collection row at {vp_w}x{vp_h}; ink={}",
                col_lead_ink.len()
            );
            let col_arrow_x = if rtl { 12.0 } else { col_row.width - 28.0 };
            let col_arrow_ink = ink_mask(&img, col_row, col_arrow_x, 14.0, 16, 16);
            assert!(
                col_arrow_ink.len() >= 10,
                "expected 16px trailing arrow pixels in collection row at {vp_w}x{vp_h}; ink={}",
                col_arrow_ink.len()
            );

            let doc_y = a11y.nodes["mobile.search.hit.doc-arch"].bounds.y;
            let col_y = a11y.nodes["mobile.search.collection.col-core"].bounds.y;
            let tag_y = a11y.nodes["mobile.search.tag.rust"].bounds.y;
            assert!(doc_y < col_y && col_y < tag_y);

            if vp_h < 600 {
                app.update(|cx| {
                    win.update(cx, |shell, _, cx| {
                        shell.state.search_scroll_y = 120.0;
                        cx.notify();
                    })
                    .unwrap();
                });
                platform.windows()[0].request_frame();
                platform.run_until_parked();
            }
            let (scrolled_snap, scrolled_img) = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    (
                        window.frame_snapshot().clone(),
                        window.render_to_image().unwrap(),
                    )
                })
                .unwrap()
            });
            let scrolled_violations = audit_frame_snapshot(&scrolled_snap);
            assert!(
                scrolled_violations.is_empty(),
                "scrolled violations at {vp_w}x{vp_h} {locale:?}: {scrolled_violations:?}"
            );
            for required in ["mobile.search.tag.rust", "mobile.search.create_doc_btn"] {
                assert!(
                    scrolled_snap.elements.contains_key(required),
                    "missing scrolled snapshot element `{required}` at {vp_w}x{vp_h}"
                );
            }
            let tag_row = scrolled_snap.elements["mobile.search.tag.rust"].bounds;
            let tag_lead_x = if rtl { tag_row.width - 44.0 } else { 12.0 };
            let mut red_dot_pixels = 0usize;
            let tx0 = (tag_row.x + tag_lead_x).round() as u32;
            let ty0 = (tag_row.y + 6.0).round() as u32;
            for dy in 0..32_u32 {
                for dx in 0..32_u32 {
                    let px = scrolled_img.get_pixel(tx0 + dx, ty0 + dy).0;
                    if px[0] > px[1].saturating_add(40) && px[0] > px[2].saturating_add(40) {
                        red_dot_pixels += 1;
                    }
                }
            }
            assert!(
                red_dot_pixels >= 40,
                "expected 10px colored tag dot pixels in tag row at {vp_w}x{vp_h}; red_px={red_dot_pixels}"
            );
            let tag_arrow_x = if rtl { 12.0 } else { tag_row.width - 28.0 };
            let tag_arrow_ink = ink_mask(&scrolled_img, tag_row, tag_arrow_x, 14.0, 16, 16);
            assert!(
                tag_arrow_ink.len() >= 10,
                "expected 16px trailing arrow pixels in tag row at {vp_w}x{vp_h}; ink={}",
                tag_arrow_ink.len()
            );
        }
    }
}
