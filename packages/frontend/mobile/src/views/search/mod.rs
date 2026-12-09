//! Mobile `Search` tab screen with top-bar `Cancel` return button, UTF-16 highlight span
//! rendering (with Arabic cursive ligature protection), grouped `Docs` / `In Docs` (block hits
//! from the host's block search) / `Collections` / `Tags` results, and quick `"Create doc"`
//! action when no exact title matches.

mod blocks;
mod cache;
mod highlight;
mod results;

use ui::{
    Context, Direction, ElementInputHandler, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, Window, canvas, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    state::{BackOutcome, MobileAppState, MobileBackCoordinator, MobileTab, SEARCH_TEXT_SIZE},
    strings::{MobileStrings, auth_settings::AuthSettingsStrings},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    doc_card::{doc_tags_row, workspace_tags},
    field_text::{FieldText, LineText, field_text},
    row_dir, utf16_to_byte,
};

use self::{
    blocks::query_search_blocks,
    results::{render_create_doc_row, render_search_results},
};

pub(in crate::views) use self::cache::SearchFilterCache;
pub(crate) use self::cache::search_nav_matches;

#[allow(clippy::too_many_arguments)]
pub(in crate::views) fn render_search(
    state: &mut MobileAppState,
    cache: &mut SearchFilterCache,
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
    query_search_blocks(state, cx);
    let hits = state.search_route_hits();
    let block_rows = state.search_block_rows(strings.untitled_doc);
    cache.resolve(state, &hits);
    let show_create_doc =
        !cache.trimmed_empty && !cache.has_exact_title_hit && !state.active_workspace_read_only();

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
        .snapshot(
            ui::snap_id!("mobile.search.input"),
            Some("mobile.shell.root"),
        )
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
                .snapshot(
                    ui::snap_id!("mobile.search.clear_btn"),
                    Some("mobile.shell.root"),
                )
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
        .snapshot(
            ui::snap_id!("mobile.search.cancel_btn"),
            Some("mobile.shell.root"),
        )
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

    let any_results = !hits.is_empty()
        || !block_rows.is_empty()
        || !cache.matched_collections.is_empty()
        || !cache.matched_tags.is_empty();

    if any_results {
        root = root.child(render_search_results(
            state,
            cache,
            &hits,
            &block_rows,
            show_create_doc,
            viewport_h,
            locale,
            auth_strings,
            palette,
            dir,
            a11y_bounds,
            cx,
        ));
    } else if !cache.trimmed_empty {
        let mut empty = div()
            .id("mobile.search.empty_state")
            .snapshot(
                ui::snap_id!("mobile.search.empty_state"),
                Some("mobile.shell.root"),
            )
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
                state.search_query.trim(),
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
