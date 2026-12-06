//! Mobile `Search` tab screen with top-bar `Cancel` return button, UTF-16 highlight span
//! rendering (with Arabic cursive ligature protection), grouped `Docs` / `Collections` / `Tags`
//! results, and quick `"Create doc"` action when no exact title matches.

mod highlight;

use affine_client::{DirectKind, NavTarget, Origin};
use ui::{
    Context, Direction, ElementInputHandler, FocusHandle, Hsla, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, Window, canvas, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::{IconDef, icons};

use crate::{
    state::{BackOutcome, MobileAppState, MobileBackCoordinator, MobileTab, SEARCH_TEXT_SIZE},
    strings::{MobileStrings, auth_settings::AuthSettingsStrings},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    field_text::{FieldText, LineText, field_text},
    row_dir, utf16_to_byte,
};

use self::highlight::{render_highlighted_line, snippet_window_utf16};

#[allow(clippy::too_many_arguments)]
pub(in crate::views) fn render_search(
    state: &mut MobileAppState,
    search_focus: FocusHandle,
    is_focused: bool,
    viewport_h: f32,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let locale = state.locale();
    let auth_strings = AuthSettingsStrings::for_locale(locale);
    let hits = state.search_route_hits();
    let trimmed_query = state.search_query.trim().to_string();
    let query_lower = trimmed_query.to_lowercase();

    let matched_collections: Vec<(String, String)> = if query_lower.is_empty() {
        Vec::new()
    } else {
        state
            .active_workspace()
            .collections
            .iter()
            .filter(|c| c.name.to_lowercase().contains(&query_lower))
            .take(20)
            .map(|c| (c.id.clone(), c.name.clone()))
            .collect()
    };
    let matched_tags: Vec<(String, String)> = if query_lower.is_empty() {
        Vec::new()
    } else {
        state
            .active_workspace()
            .tags
            .iter()
            .filter(|(_, name)| name.to_lowercase().contains(&query_lower))
            .take(20)
            .cloned()
            .collect()
    };
    let has_exact_title_hit = !trimmed_query.is_empty()
        && hits
            .iter()
            .any(|h| h.title.trim().to_lowercase() == query_lower);
    let show_create_doc = !trimmed_query.is_empty()
        && !has_exact_title_hit
        && !state.is_active_workspace_write_fenced();

    let search_entity = cx.entity();

    let input_text = field_text(
        FieldText {
            id: "mobile.search.input",
            line: LineText {
                text: &state.search_query,
                selection: state.search_selection.clone(),
                reversed: state.search_reversed,
                preedit: state.search_preedit.clone(),
                focused: is_focused,
                text_size: SEARCH_TEXT_SIZE,
                masked: false,
            },
            placeholder: strings.search_placeholder,
            scroll: state.search_scroll,
            scroll_slot: |state| &mut state.search_scroll,
        },
        palette,
        dir,
        window,
        cx,
    );

    let mut search_bar = row_dir(dir)
        .id("mobile.search.input")
        .snapshot("mobile.search.input", Some("mobile.shell.root"))
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .h(px(46.0))
        .rounded(px(10.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.accent)
        .ps(px(12.0), dir)
        .pe(px(4.0), dir)
        .gap(px(4.0))
        .justify_between()
        .overflow_hidden()
        .on_click(cx.listener(|this, event, window, cx| {
            this.click_field(event, window, cx);
        }))
        .child(a11y_bounds_probe(
            "mobile.search.input",
            a11y_bounds.clone(),
        ))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    window.handle_input(
                        &search_focus,
                        ElementInputHandler::new(bounds, search_entity.clone()),
                        cx,
                    );
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(
            row_dir(dir)
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .gap(px(8.0))
                .child(
                    svg()
                        .data(icons::SEARCH.svg.as_bytes())
                        .mirror_in_rtl(true)
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_muted),
                )
                .child(input_text),
        );

    if !state.search_query.is_empty() {
        search_bar = search_bar.child(
            div()
                .id("mobile.search.clear_btn")
                .snapshot("mobile.search.clear_btn", Some("mobile.shell.root"))
                .relative()
                .w(px(44.0))
                .h(px(44.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.state.search_query.clear();
                    this.state.search_preedit = None;
                    this.state.search_selection = 0..0;
                    cx.notify();
                }))
                .child(a11y_bounds_probe(
                    "mobile.search.clear_btn",
                    a11y_bounds.clone(),
                ))
                .child(
                    svg()
                        .data(icons::CLOSE.svg.as_bytes())
                        .w(px(14.0))
                        .h(px(14.0))
                        .text_color(palette.text_secondary),
                ),
        );
    }

    let cancel_btn = div()
        .id("mobile.search.cancel_btn")
        .snapshot("mobile.search.cancel_btn", Some("mobile.shell.root"))
        .relative()
        .h(px(44.0))
        .min_w(px(44.0))
        .px(px(6.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.search_query.clear();
            this.state.search_preedit = None;
            this.state.search_selection = 0..0;
            if MobileBackCoordinator::handle_back(&mut this.state, t)
                == BackOutcome::YieldToHostExit
            {
                this.state.switch_tab(MobileTab::Home, t);
            }
            cx.notify();
        }))
        .child(a11y_bounds_probe(
            "mobile.search.cancel_btn",
            a11y_bounds.clone(),
        ))
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.accent)
                .child(strings.cancel_label),
        );

    let top_bar = row_dir(dir)
        .w_full()
        .flex_shrink(0.0)
        .gap(px(8.0))
        .child(search_bar)
        .child(cancel_btn);

    let mut root = div()
        .size_full()
        .flex()
        .flex_col()
        .p(px(16.0))
        .gap(px(12.0))
        .overflow_hidden()
        .child(top_bar);

    let any_results =
        !hits.is_empty() || !matched_collections.is_empty() || !matched_tags.is_empty();

    if any_results {
        let avail_h = (viewport_h - 64.0 - 32.0 - 46.0 - 12.0).max(60.0);
        let docs_h = if hits.is_empty() {
            0.0
        } else {
            26.0 + (hits.len() as f32) * 76.0 + 12.0
        };
        let cols_h = if matched_collections.is_empty() {
            0.0
        } else {
            26.0 + (matched_collections.len() as f32) * 44.0 + 12.0
        };
        let tags_h = if matched_tags.is_empty() {
            0.0
        } else {
            26.0 + (matched_tags.len() as f32) * 44.0 + 12.0
        };
        let create_h = if show_create_doc { 56.0 } else { 0.0 };
        let content_h = docs_h + cols_h + tags_h + create_h + 8.0;
        let max_scroll = (content_h - avail_h).max(0.0);
        state.search_scroll_y = state.search_scroll_y.clamp(0.0, max_scroll);
        let scroll_y = state.search_scroll_y;
        let in_view = |y_top: f32, height: f32| {
            y_top >= scroll_y - 0.5 && (y_top + height) <= scroll_y + avail_h - 12.0
        };
        let mut cursor_y = 0.0_f32;

        let mut results_col = div().w_full().flex().flex_col().gap(px(12.0));

        if !hits.is_empty() {
            let mut list = div()
                .w_full()
                .rounded(px(12.0))
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border)
                .flex()
                .flex_col()
                .overflow_hidden();

            cursor_y += 26.0;
            for (idx, hit) in hits.iter().enumerate() {
                let doc_id = hit.doc_id.clone();
                let hit_id = format!("mobile.search.hit.{doc_id}");
                let body_preview = state
                    .doc_by_id(&doc_id)
                    .map(|d| d.body_preview.clone())
                    .unwrap_or_default();
                let row_h = if hit.matched_tags.is_empty() {
                    68.0
                } else {
                    88.0
                };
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
                if in_view(cursor_y, row_h) {
                    row = row.snapshot(hit_id, Some("mobile.shell.root"));
                }
                cursor_y += row_h;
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
                let (snippet_text, snippet_spans) =
                    snippet_window_utf16(&body_preview, &body_spans, 44);
                row = row
                    .child(render_highlighted_line(
                        &hit.title,
                        &title_spans,
                        14.0,
                        palette.text_primary,
                        palette.accent,
                        palette.accent_soft,
                        dir,
                    ))
                    .child(render_highlighted_line(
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
            results_col = results_col.child(search_section(
                if trimmed_query.is_empty() {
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

        if !matched_collections.is_empty() {
            cursor_y += 26.0;
            let count = matched_collections.len();
            let list = render_nav_result_list(
                matched_collections,
                "mobile.search.collection.",
                icons::VIEW_LAYERS,
                palette.text_secondary,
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

        if !matched_tags.is_empty() {
            cursor_y += 26.0;
            let count = matched_tags.len();
            let list = render_nav_result_list(
                matched_tags,
                "mobile.search.tag.",
                icons::TAG,
                palette.accent,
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
                &trimmed_query,
                in_view(cursor_y, 44.0),
                auth_strings,
                palette,
                dir,
                a11y_bounds,
                cx,
            ));
        }

        let scroll_box = div()
            .id("mobile.search.results")
            .snapshot("mobile.search.results", Some("mobile.shell.root"))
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
            .child(div().w_full().mt(px(-scroll_y)).child(results_col));
        root = root.child(scroll_box);
    } else if !trimmed_query.is_empty() {
        let mut empty = div()
            .id("mobile.search.empty_state")
            .snapshot("mobile.search.empty_state", Some("mobile.shell.root"))
            .flex_1()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .child(
                svg()
                    .data(icons::SEARCH.svg.as_bytes())
                    .mirror_in_rtl(true)
                    .w(px(28.0))
                    .h(px(28.0))
                    .text_color(palette.text_muted),
            )
            .child(
                div()
                    .text_size(px(14.0))
                    .text_color(palette.text_secondary)
                    .child(strings.search_no_results),
            );
        if show_create_doc {
            empty = empty.child(render_create_doc_row(
                &trimmed_query,
                true,
                auth_strings,
                palette,
                dir,
                a11y_bounds,
                cx,
            ));
        }
        root = root.child(empty);
    }

    root
}

fn search_section(title: &str, palette: MobilePalette, dir: Direction, card: ui::Div) -> ui::Div {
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
                .child(title.to_string()),
        )
        .child(card)
}

#[allow(clippy::too_many_arguments)]
fn render_nav_result_list(
    items: Vec<(String, String)>,
    id_prefix: &'static str,
    icon: IconDef,
    icon_color: Hsla,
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
    for (idx, (item_id, item_name)) in items.into_iter().enumerate() {
        let row_id = format!("{id_prefix}{item_id}");
        let row_y = start_y + (idx as f32) * 44.0;
        let in_view = row_y >= scroll_y - 0.5 && (row_y + 44.0) <= scroll_y + avail_h - 12.0;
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
                    target_fn(item_id.clone()),
                    Origin::Direct(DirectKind::Search),
                );
                cx.notify();
            }))
            .child(a11y_bounds_probe(row_id.clone(), a11y_bounds.clone()))
            .child(
                svg()
                    .data(icon.svg.as_bytes())
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(icon_color),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(14.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(item_name),
            );
        if in_view {
            row = row.snapshot(row_id, Some("mobile.shell.root"));
        }
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        list = list.child(row);
    }
    list
}

fn render_create_doc_row(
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
        row = row.snapshot("mobile.search.create_doc_btn", Some("mobile.shell.root"));
    }
    row
}
