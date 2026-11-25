//! Closed-form animated mobile bottom sheets (`Location & Trail`,
//! `WorkspaceSelector`, `Experimental`, `DocActions` and its `Doc Info`, `Table of contents`,
//! and journal conflict sheets) with closing-transition content retention and input release.

use affine_client::{BreadcrumbAction, ContextState, LocationChoice};
use affine_i18n::Key;
use ui::{
    Context, Direction, FocusHandle, InteractiveElement, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    contributions::ContributedPresentation,
    state::{MobileAppState, MobileRoute, MobileSheet},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_active_sheet(
    state: &mut MobileAppState,
    sheet_kind: MobileSheet,
    contributed_title: Option<&'static str>,
    contributed_view: Option<ui::AnyElement>,
    contributed_presentation: ContributedPresentation,
    overlay_safe: ui_kit::LogicalEdges<ui::Pixels>,
    viewport_h: f32,
    (safe_bottom, ime_bottom): (f32, f32),
    now_ms: f64,
    progress: f32,
    accepts_input: bool,
    text_focus: (&FocusHandle, bool),
    contrib_focus: &FocusHandle,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    if sheet_kind == MobileSheet::Contributed {
        match contributed_presentation {
            ContributedPresentation::FullScreen => {
                return super::sheet_motion::render_fullscreen_overlay(
                    contributed_view,
                    overlay_safe,
                    accepts_input,
                    contrib_focus,
                    palette.bg_canvas,
                    dir,
                    a11y_bounds,
                    cx,
                );
            }
            ContributedPresentation::BottomDock { captures_input } => {
                return super::sheet_motion::render_bottom_dock(
                    contributed_view,
                    progress,
                    accepts_input,
                    captures_input,
                    contrib_focus,
                    a11y_bounds,
                    cx,
                );
            }
            ContributedPresentation::BottomSheet => {}
        }
    }
    let dark = state.resolved_theme() == ui_tokens::ThemeMode::Dark;
    let panel_bg = if dark {
        palette.bg_canvas
    } else {
        palette.bg_elevated
    };
    let palette = if dark {
        MobilePalette {
            bg_canvas: palette.bg_surface,
            ..palette
        }
    } else {
        palette
    };
    let palette = if matches!(
        sheet_kind,
        MobileSheet::DocActions | MobileSheet::Export | MobileSheet::Toc | MobileSheet::DocInfo
    ) {
        let theme = state.resolved_theme();
        MobilePalette {
            accent: ui::rgba(ui_tokens::tokens::theme(theme).link.to_u32()).into(),
            danger: if sheet_kind == MobileSheet::DocActions && theme == ui_tokens::ThemeMode::Light
            {
                palette.danger.blend(palette.text_primary.opacity(0.12))
            } else {
                palette.danger
            },
            ..palette
        }
    } else {
        palette
    };
    let compact = viewport_h < 460.0;

    let mut content = div().w_full().flex().flex_col().gap(px(10.0));

    match sheet_kind {
        MobileSheet::LocationAndTrail => {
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
        }
        MobileSheet::WorkspaceSelector => {
            content = content.child(
                super::workspace_selector::render_workspace_selector_content(
                    state,
                    compact,
                    accepts_input,
                    palette,
                    dir,
                    locale,
                    a11y_bounds,
                    cx,
                ),
            );
        }
        MobileSheet::ExplorerDocActions | MobileSheet::ExplorerMenu => {
            use super::explorer_cards::{docs_menu_actions, menu_actions, render_menu};
            let env = super::explorer_rows::ExplorerEnv {
                palette,
                dir,
                locale,
                a11y_bounds,
            };
            content = content.child(if sheet_kind == MobileSheet::ExplorerMenu {
                render_menu(
                    &docs_menu_actions(locale),
                    MobileShellView::perform_docs_menu_action,
                    env,
                    accepts_input,
                    cx,
                )
            } else {
                render_menu(
                    &menu_actions(state),
                    MobileShellView::perform_explorer_menu_action,
                    env,
                    accepts_input,
                    cx,
                )
            });
        }
        MobileSheet::DocActions => {
            content = content.child(super::sheet_actions::render_doc_actions_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Export => {
            content = content.child(super::native_export::render_sheet(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::ConfirmDeleteDoc | MobileSheet::ConfirmTrashDoc => {
            content = content.child(super::sheet_actions::render_confirm_delete_content(
                state,
                sheet_kind == MobileSheet::ConfirmTrashDoc,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Toc => {
            let toc_viewport = if state.sheet_extent.viewport > 0.0 {
                state.sheet_extent.viewport
            } else {
                viewport_h
            };
            content = content.child(super::toc_sheet::render_toc_content(
                state,
                toc_viewport,
                accepts_input,
                palette,
                dir,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::JournalConflicts => {
            content = content.child(super::journal_conflicts::render_journal_conflicts_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::JournalConflictOps => {
            content = content.child(
                super::journal_conflicts::render_journal_conflict_ops_content(
                    state,
                    accepts_input,
                    palette,
                    dir,
                    locale,
                    a11y_bounds,
                    cx,
                ),
            );
        }
        MobileSheet::Experimental => {
            content = content.child(super::experimental_sheet::render_experimental_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::DocInfo => {
            let horizontal = overlay_safe.inline_start
                + overlay_safe.inline_end
                + px(2.0 * super::sheet_motion::sheet_content_padding(viewport_h));
            let content_width = f32::from(window.viewport_size().width - horizontal);
            content = content.child(super::doc_info_sheet::render_doc_info_content(
                state,
                (viewport_h, content_width),
                accepts_input,
                text_focus,
                palette,
                dir,
                locale,
                a11y_bounds,
                window,
                cx,
            ));
        }
        MobileSheet::JournalActivity => {
            content = content.child(
                super::journal_activity_sheet::render_journal_activity_content(
                    state,
                    viewport_h,
                    accepts_input,
                    palette,
                    dir,
                    locale,
                    a11y_bounds,
                    cx,
                ),
            );
        }
        MobileSheet::SignIn => {
            content = content.child(super::sign_in_sheet::render_sign_in_content(
                state,
                compact,
                now_ms,
                accepts_input,
                text_focus,
                palette,
                dir,
                locale,
                a11y_bounds,
                window,
                cx,
            ));
        }
        MobileSheet::AddServer => {
            content = content.child(super::workspace_selector::render_add_server_content(
                state,
                accepts_input,
                text_focus,
                palette,
                dir,
                locale,
                a11y_bounds,
                window,
                cx,
            ));
        }
        MobileSheet::Account => {
            content = content.child(super::cloud_sheets::render_account_content(
                state,
                compact,
                viewport_h,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::ConfirmSignOut => {
            content = content.child(super::cloud_sheets::render_confirm_sign_out_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::EnableCloud => {
            content = content.child(super::cloud_sheets::render_enable_cloud_content(
                state,
                compact,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Members => {
            content = content.child(super::members_sheet::render_members_content(
                state,
                accepts_input,
                text_focus,
                palette,
                dir,
                locale,
                a11y_bounds,
                window,
                cx,
            ));
        }
        MobileSheet::InviteAccept => {
            content = content.child(super::members_sheet::render_invite_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Share => {
            content = content.child(super::share_sheet::render_share_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::History => {
            content = content.child(super::history_sheet::render_history_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Comments => {
            content = content.child(super::comments_sheet::render_comments_content(
                state,
                accepts_input,
                text_focus,
                palette,
                dir,
                locale,
                a11y_bounds,
                window,
                cx,
            ));
        }
        MobileSheet::Notifications => {
            content = content.child(super::notifications_sheet::render_notifications_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Contributed => {
            if let Some(view) = contributed_view {
                content = content.child(div().w_full().track_focus(contrib_focus).child(view));
            }
        }
        MobileSheet::None => {}
    }

    super::sheet_motion::render_sheet_frame(
        state,
        sheet_kind,
        contributed_title,
        viewport_h,
        overlay_safe.top.into(),
        // A panel sits on the keyboard while it shows, and `Export` also clears the bottom safe
        // area: the larger of the two, as `WindowInsets::effective` takes it.
        if sheet_kind == MobileSheet::Export {
            safe_bottom
        } else {
            0.0
        }
        .max(ime_bottom),
        ime_bottom > 0.0,
        progress,
        accepts_input,
        palette,
        panel_bg,
        dir,
        locale,
        a11y_bounds,
        content,
        cx,
    )
}
