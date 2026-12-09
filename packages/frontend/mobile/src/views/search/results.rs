//! Grouped `Docs`, `In Docs`, `Collections`, `Tags`, and `Create doc` result lists for Mobile `Search`.

use std::ops::Range;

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
    doc_tags_row,
    highlight::{render_highlighted_line, snippet_window_utf16},
    row_dir, workspace_tags,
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
    let doc_rows_h: f32 = hits.iter().map(doc_hit_row_height).sum();
    let docs_h = if hits.is_empty() {
        0.0
    } else {
        26.0 + doc_rows_h + 14.0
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
            DocHitWindow {
                rows_h: doc_rows_h,
                scroll_y,
                avail_h,
            },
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

/// The scroll state that selects the mounted document hit rows.
#[derive(Clone, Copy)]
struct DocHitWindow {
    /// The sum of the heights of all hit rows.
    rows_h: f32,
    scroll_y: f32,
    avail_h: f32,
}

/// The hit rows to mount and the heights of the rows above and below them.
struct DocHitMount {
    top_h: f32,
    rows: Range<usize>,
    bottom_h: f32,
}

/// Selects the hit rows that touch the viewport with an overscan of 96 px above and 128 px
/// below. The list starts at `list_start_y` in the coordinates of `window.scroll_y`.
fn doc_hit_mount(hits: &[SearchHit], list_start_y: f32, window: DocHitWindow) -> DocHitMount {
    let mount_top = window.scroll_y - 96.0;
    let mount_bottom = window.scroll_y + window.avail_h + 128.0;
    let mut row_y = list_start_y;
    let mut top_h = 0.0;
    let mut first = hits.len();
    let mut end = hits.len();
    for (idx, hit) in hits.iter().enumerate() {
        if row_y >= mount_bottom {
            end = idx;
            break;
        }
        let row_h = doc_hit_row_height(hit);
        if row_y + row_h <= mount_top {
            top_h += row_h;
        } else if first == hits.len() {
            first = idx;
        }
        row_y += row_h;
    }
    let first = first.min(end);
    DocHitMount {
        top_h,
        rows: first..end,
        bottom_h: list_start_y + window.rows_h - row_y,
    }
}

/// Mounts only the rows that `doc_hit_mount` selects. Spacers of the exact height of the other
/// rows keep the list height, and `cursor_y` moves past all rows.
#[allow(clippy::too_many_arguments)]
fn render_doc_hit_list(
    state: &MobileAppState,
    hits: &[SearchHit],
    window: DocHitWindow,
    cursor_y: &mut f32,
    in_view: &dyn Fn(f32, f32) -> bool,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let list_start_y = *cursor_y;
    let mount = doc_hit_mount(hits, list_start_y, window);
    let mut list = div()
        .w_full()
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    if mount.top_h > 0.0 {
        list = list.child(div().h(px(mount.top_h)).flex_shrink(0.0));
    }

    let mut row_y = list_start_y + mount.top_h;
    for (idx, hit) in hits
        .iter()
        .enumerate()
        .take(mount.rows.end)
        .skip(mount.rows.start)
    {
        let row_h = doc_hit_row_height(hit);
        let doc_id = hit.doc_id.clone();
        let hit_id = ui::SharedString::from(format!("mobile.search.hit.{doc_id}"));
        let doc = state.doc_by_id(&doc_id);
        let body_preview = doc.map_or("", |d| d.body_preview.as_str());
        let doc_icon = doc
            .map_or(HomeDocIcon::Page, |d| {
                HomeDocIcon::from_doc(d, &state.today_date)
            })
            .icon_def();
        let mut row = div()
            .id(hit_id.clone())
            .relative()
            .w_full()
            .h(px(row_h))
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
        if in_view(row_y, row_h) {
            row = row.snapshot(ui::snap_id!("{hit_id}"), Some("mobile.shell.root"));
        }
        row_y += row_h;
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        let (snippet_text, snippet_spans) =
            snippet_window_utf16(body_preview, &hit.body_highlights, 44);
        let title_row =
            row_dir(dir)
                .w_full()
                .line_height(px(19.0))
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
                        &hit.title_highlights,
                        14.0,
                        palette.text_primary,
                        palette.accent,
                        palette.accent_soft,
                        dir,
                    ),
                ));
        row = row
            .child(title_row)
            .child(div().line_height(px(16.0)).child(render_highlighted_line(
                &snippet_text,
                &snippet_spans,
                12.0,
                palette.text_secondary,
                palette.accent,
                palette.accent_soft,
                dir,
            )));
        if !hit.matched_tags.is_empty() {
            let tags = workspace_tags(state.active_workspace(), &hit.matched_tags);
            row = row.children(doc_tags_row(tags, palette, dir));
        }
        list = list.child(row);
    }
    if mount.bottom_h > 0.0 {
        list = list.child(div().h(px(mount.bottom_h)).flex_shrink(0.0));
    }
    *cursor_y = list_start_y + window.rows_h;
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

    fn mixed_hits(count: usize) -> Vec<SearchHit> {
        (0..count)
            .map(|idx| SearchHit {
                doc_id: format!("doc-{idx}"),
                title: format!("Doc {idx}"),
                score: 0.0,
                title_highlights: Vec::new(),
                matched_tags: if idx % 3 == 0 {
                    vec!["tag".into()]
                } else {
                    Vec::new()
                },
                body_highlights: Vec::new(),
                updated_at_ms: 0,
            })
            .collect()
    }

    #[test]
    fn doc_hit_mount_keeps_full_list_geometry_at_top_middle_and_bottom() {
        let hits = mixed_hits(500);
        let heights: Vec<f32> = hits.iter().map(doc_hit_row_height).collect();
        let rows_h: f32 = heights.iter().sum();
        let start_y = 26.0;
        let avail_h = 844.0 - 64.0 - 32.0 - 46.0 - 12.0;
        let max_scroll = start_y + rows_h + 14.0 + 8.0 - avail_h;
        let prefix = |idx: usize| heights[..idx].iter().sum::<f32>();
        for scroll_y in [0.0, (max_scroll / 2.0).round(), max_scroll] {
            let window = DocHitWindow {
                rows_h,
                scroll_y,
                avail_h,
            };
            let mount = doc_hit_mount(&hits, start_y, window);
            let mounted_h: f32 = heights[mount.rows.clone()].iter().sum();
            assert_eq!(mount.top_h, prefix(mount.rows.start), "top at {scroll_y}");
            assert_eq!(
                mount.top_h + mounted_h + mount.bottom_h,
                rows_h,
                "list height at {scroll_y}"
            );
            assert!(
                !mount.rows.is_empty() && mount.rows.len() <= 20,
                "mounted {:?} at {scroll_y}",
                mount.rows
            );
            for (idx, row_h) in heights.iter().enumerate() {
                let row_y = start_y + prefix(idx);
                let touches = row_y + row_h > scroll_y - 96.0 && row_y < scroll_y + avail_h + 128.0;
                assert_eq!(
                    mount.rows.contains(&idx),
                    touches,
                    "row {idx} at {scroll_y}"
                );
                let in_view = row_y >= scroll_y - 0.5 && row_y + row_h <= scroll_y + avail_h - 12.0;
                assert!(!in_view || touches, "visible row {idx} at {scroll_y}");
            }
        }
    }

    #[test]
    fn search_doc_hits_mount_window_and_keep_later_sections_in_place_while_scrolled() {
        let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-09");
        {
            let ws = state.active_workspace_mut();
            ws.tags.push(("tag-virt".into(), "Virt tag".into()));
            let template = ws.docs()[0].clone();
            for idx in 0..24 {
                let mut doc = template.clone();
                doc.id = format!("virt-{idx:02}");
                doc.title = format!("Virt {idx:02}");
                doc.trashed = false;
                doc.tags = if idx % 3 == 0 {
                    vec!["tag-virt".into()]
                } else {
                    Vec::new()
                };
                ws.docs_mut().push(doc);
            }
        }
        state.switch_tab(MobileTab::Search, 0.0);
        state.search_query = "Virt".into();
        let hits = state.search_hits();
        assert_eq!(hits.len(), 20, "the search keeps at most 20 hits");
        assert!(hits.iter().any(|hit| !hit.matched_tags.is_empty()));
        let heights: Vec<f32> = hits.iter().map(doc_hit_row_height).collect();
        let prefix = |idx: usize| heights[..idx].iter().sum::<f32>();
        let hit_ids: Vec<String> = hits
            .iter()
            .map(|hit| format!("mobile.search.hit.{}", hit.doc_id))
            .collect();

        let (vp_w, vp_h) = (320_u32, 568_u32);
        let avail_h = vp_h as f32 - 64.0 - 32.0 - 46.0 - 12.0;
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
        let frame_at = |scroll_y: f32| {
            app.update(|cx| {
                win.update(cx, |shell, _, cx| {
                    shell.state.search_scroll_y = scroll_y;
                    cx.notify();
                })
                .unwrap();
            });
            platform.windows()[0].request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                win.update(cx, |shell, window, _| {
                    (
                        shell.state.search_scroll_y,
                        window.frame_snapshot().clone(),
                        shell.a11y_bounds.borrow().clone(),
                    )
                })
                .unwrap()
            })
        };

        let (_, _, top_bounds) = frame_at(0.0);
        let list_y0 = top_bounds[hit_ids[0].as_str()].y;
        let tag_id = "mobile.search.tag.tag-virt";
        let tag_y0 = top_bounds[tag_id].y;
        let create_y0 = top_bounds["mobile.search.create_doc_btn"].y;
        for requested in [0.0, 600.0, 1.0e6] {
            let (scroll_y, snap, bounds) = frame_at(requested);
            let violations = audit_frame_snapshot(&snap);
            assert!(
                violations.is_empty(),
                "violations at {scroll_y}: {violations:?}"
            );
            let mut mounted = 0;
            for (idx, hit_id) in hit_ids.iter().enumerate() {
                let content_y = 26.0 + prefix(idx);
                let in_view = content_y >= scroll_y - 0.5
                    && content_y + heights[idx] <= scroll_y + avail_h - 12.0;
                assert_eq!(
                    snap.elements.contains_key(hit_id.as_str()),
                    in_view,
                    "snapshot of `{hit_id}` at {scroll_y}"
                );
                if let Some(row) = bounds.get(hit_id.as_str()) {
                    mounted += 1;
                    // The probe measures inside the top divider of every row after the first.
                    let divider = if idx > 0 { 1.0 } else { 0.0 };
                    assert_eq!(
                        row.y,
                        list_y0 + prefix(idx) + divider - scroll_y,
                        "`{hit_id}` y"
                    );
                    assert_eq!(row.height, heights[idx] - divider, "`{hit_id}` height");
                }
            }
            assert!(
                (1..hit_ids.len()).contains(&mounted),
                "mounted {mounted} hit rows at {scroll_y}"
            );
            assert_eq!(bounds[tag_id].y, tag_y0 - scroll_y, "tag row at {scroll_y}");
            assert_eq!(
                bounds["mobile.search.create_doc_btn"].y,
                create_y0 - scroll_y,
                "create row at {scroll_y}"
            );
        }
    }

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
