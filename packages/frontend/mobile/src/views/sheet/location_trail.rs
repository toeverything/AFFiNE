//! `Location & Trail` bottom sheet content.

use affine_client::{BreadcrumbAction, ContextState, LocationChoice};
use affine_i18n::Key;
use ui::{
    Context, Direction, Div, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled,
    div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::state::{MobileAppState, MobileRoute};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn append_location_and_trail_content(
    mut content: Div,
    state: &mut MobileAppState,
    compact: bool,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> Div {
    let derivation = state.derive_breadcrumb();
    let cur_seq = state
        .active_workspace()
        .history
        .current()
        .map(|e| e.seq)
        .unwrap_or(0);
    let cur_doc_id = match &state.route {
        MobileRoute::Page(id) => id.clone(),
        _ => String::new(),
    };

    let trail_steps = if derivation.can_return_to_trail {
        &derivation.recoverable_trail
    } else {
        &derivation.trail
    };

    let mut trail_box = div()
        .w_full()
        .rounded(px(10.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    for (idx, step) in trail_steps.iter().enumerate() {
        let seq = step.seq;
        let is_cur = step.is_current;
        let trail_id = format!("mobile.sheet.trail.{idx}");
        let mut row = row_dir(dir)
            .id(trail_id.clone())
            .snapshot(
                ui::snap_id!("{trail_id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(12.0), dir)
            .pe(px(12.0), dir)
            .justify_between()
            .child(a11y_bounds_probe(trail_id, a11y_bounds.clone()))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(if is_cur {
                        palette.accent
                    } else {
                        palette.text_primary
                    })
                    .child(step.title.clone()),
            );
        if accepts_input {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                if !is_cur {
                    this.state.click_breadcrumb(
                        &BreadcrumbAction::NavigateHistoryAnchor { anchor_seq: seq },
                        t,
                    );
                }
                this.state.close_sheet(t);
                cx.notify();
            }));
        }
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        trail_box = trail_box.child(row);
    }

    // If chain head `d0 != cur` has multi-location ambiguity, expose `owner_doc`'s
    // location picker targeting `owner_seq`.
    let owner_multi = match &derivation.context {
        ContextState::MultiLocation {
            owner_doc_id,
            owner_doc_title,
            owner_seq,
            options,
            ..
        } if *owner_doc_id != cur_doc_id => {
            Some((owner_doc_title.clone(), *owner_seq, options.clone()))
        }
        _ => None,
    };

    let loc_box = if derivation.current_doc_locations.is_empty() {
        div()
            .w_full()
            .p(px(12.0))
            .rounded(px(10.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .text_size(px(13.0))
            .text_color(palette.text_secondary)
            .align_start_for(dir)
            .child(Key::MobileShellNoLocationsLabel.t(locale))
    } else {
        let mut loc_box = div()
            .w_full()
            .rounded(px(10.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .overflow_hidden();
        for (idx, opt) in derivation.current_doc_locations.iter().enumerate() {
            let loc = opt.location.clone();
            // Current-document location picker ALWAYS targets `cur_seq`, never `d0.seq`.
            let loc_id = format!("mobile.sheet.loc.{idx}");
            let mut row = row_dir(dir)
                .id(loc_id.clone())
                .snapshot(
                    ui::snap_id!("{loc_id}"),
                    Some(ui::snap_id!("mobile.sheet.panel")),
                )
                .relative()
                .h(px(46.0))
                .flex_shrink(0.0)
                .ps(px(12.0), dir)
                .pe(px(12.0), dir)
                .justify_between()
                .gap(px(8.0))
                .child(a11y_bounds_probe(loc_id, a11y_bounds.clone()))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(palette.text_primary)
                        .align_start_for(dir)
                        .child(opt.label.clone()),
                )
                .children(opt.selected.then(|| {
                    svg()
                        .data(icons::DONE.svg.as_bytes())
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(palette.accent)
                }));
            if accepts_input {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state.pick_location(
                        cur_seq,
                        Some(LocationChoice::Location(loc.clone())),
                        t,
                    );
                    cx.notify();
                }));
            }
            if idx > 0 {
                row = row.border_t(px(1.0)).border_color(palette.border);
            }
            loc_box = loc_box.child(row);
        }
        loc_box
    };

    let mut trail_col = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .w_full()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(Key::MobileShellCurrentTrailHeading.t(locale)),
        )
        .child(trail_box);

    let mut owner_col_opt = None;
    if let Some((owner_title, owner_seq, owner_opts)) = owner_multi {
        let mut owner_box = div()
            .w_full()
            .rounded(px(10.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .overflow_hidden();
        for (idx, opt) in owner_opts.into_iter().enumerate() {
            let loc = opt.location.clone();
            let owner_id = format!("mobile.sheet.owner_loc.{idx}");
            let mut row = row_dir(dir)
                .id(owner_id.clone())
                .snapshot(
                    ui::snap_id!("{owner_id}"),
                    Some(ui::snap_id!("mobile.sheet.panel")),
                )
                .relative()
                .h(px(44.0))
                .flex_shrink(0.0)
                .ps(px(12.0), dir)
                .pe(px(12.0), dir)
                .justify_between()
                .child(a11y_bounds_probe(owner_id, a11y_bounds.clone()))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(palette.text_primary)
                        .child(opt.label),
                );
            if accepts_input {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state.pick_location(
                        owner_seq,
                        Some(LocationChoice::Location(loc.clone())),
                        t,
                    );
                    cx.notify();
                }));
            }
            if idx > 0 {
                row = row.border_t(px(1.0)).border_color(palette.border);
            }
            owner_box = owner_box.child(row);
        }
        if compact {
            owner_col_opt = Some(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w_full()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .align_start_for(dir)
                            .child(owner_title),
                    )
                    .child(owner_box),
            );
        } else {
            trail_col = trail_col
                .child(
                    div()
                        .w_full()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .align_start_for(dir)
                        .child(owner_title),
                )
                .child(owner_box);
        }
    }

    let mut loc_col = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .w_full()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(Key::MobileShellDocLocationsHeading.t(locale)),
        )
        .child(loc_box);

    if derivation.can_return_to_trail {
        let mut btn = div()
            .id("mobile.sheet.use_trail_btn")
            .snapshot(
                ui::snap_id!("mobile.sheet.use_trail_btn"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .w_full()
            .h(px(44.0))
            .flex_shrink(0.0)
            .rounded(px(10.0))
            .bg(palette.button_primary)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.0))
            .text_color(ui::white())
            .child(a11y_bounds_probe(
                "mobile.sheet.use_trail_btn",
                a11y_bounds.clone(),
            ))
            .child(Key::MobileShellUseTrailAction.t(locale));
        if accepts_input {
            btn = btn.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state
                    .pick_location(cur_seq, Some(LocationChoice::UseTrail), t);
                cx.notify();
            }));
        }
        loc_col = loc_col.child(btn);
    }

    if compact {
        let mut cols = row_dir(dir)
            .w_full()
            .gap(px(10.0))
            .items_start()
            .child(trail_col);
        if let Some(owner_col) = owner_col_opt {
            cols = cols.child(owner_col);
        }
        cols = cols.child(loc_col);
        content = content.child(cols);
    } else {
        content = content.child(trail_col).child(loc_col);
    }
    content
}
