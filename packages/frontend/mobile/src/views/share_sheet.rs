//! `Share` sheet: local workspace `Enable AFFiNE Cloud` guidance with multi-mode `Copy link`,
//! and cloud workspace `Publish to web`, view mode selector, and public link card.
//!
//! Aligned with AFFiNE `0.27.5` `share-menu.tsx`: mobile hides the whole-document `Export` tab
//! and focuses on cloud enablement, web publishing, and link copying.

use affine_i18n::Key;
use ui::{
    ClipboardItem, Context, Direction, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use crate::state::{CollabMessage, DocMode, MobileAppState};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    collab_widgets::{ButtonKind, button, card, column, heading, message_line, note, tappable},
    row_dir,
};

/// Builds a deterministic local workspace deep link for `(ws_id, doc_id, mode)`.
/// Default Page mode omits `?mode=page`; Edgeless appends `?mode=edgeless`.
pub(crate) fn format_local_share_url(ws_id: &str, doc_id: &str, mode: DocMode) -> String {
    match mode {
        DocMode::Page => format!("affine://workspace/{ws_id}/{doc_id}"),
        DocMode::Edgeless => format!("affine://workspace/{ws_id}/{doc_id}?mode=edgeless"),
    }
}

pub(super) fn render_share_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    if !state.active_workspace().summary.is_cloud {
        return render_local_share_content(
            state,
            accepts_input,
            palette,
            dir,
            locale,
            a11y_bounds,
            cx,
        );
    }

    let Some(panel) = &state.collab.share else {
        return column()
            .child(note(Key::MobileCollabReaderLoading.t(locale), palette, dir))
            .into_any_element();
    };
    let mut body = column();
    let Some(share) = &panel.share else {
        if panel.message.is_none() {
            body = body.child(note(Key::MobileCollabReaderLoading.t(locale), palette, dir));
        }
        if let Some(message) = &panel.message {
            body = body.child(message_line(
                "mobile.sheet.share.message",
                message,
                palette,
                dir,
                a11y_bounds,
            ));
        }
        return body.into_any_element();
    };
    let can_toggle = if share.public {
        share.can_unpublish
    } else {
        share.can_publish
    };
    let busy = state.collab.is_busy();
    let trigger_icon = if share.public {
        icons::VIEW
    } else {
        icons::LOCK
    };
    let trigger_label = if share.public {
        Key::MobileCollabAccessReadOnly.t(locale)
    } else {
        Key::MobileCollabAccessNoAccess.t(locale)
    };
    let chevron = if panel.access_menu_open {
        icons::ARROW_UP_SMALL
    } else {
        icons::ARROW_DOWN_SMALL
    };
    let trigger_pill = row_dir(dir)
        .h(px(32.0))
        .px(px(10.0))
        .gap(px(6.0))
        .rounded(px(8.0))
        .bg(palette.bg_pill)
        .child(
            svg()
                .data(trigger_icon.svg.as_bytes())
                .w(px(16.0))
                .h(px(16.0))
                .text_color(if !can_toggle || busy {
                    palette.text_muted
                } else {
                    palette.text_primary
                }),
        )
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(if !can_toggle || busy {
                    palette.text_muted
                } else {
                    palette.text_primary
                })
                .child(trigger_label),
        )
        .child(
            svg()
                .data(chevron.svg.as_bytes())
                .w(px(14.0))
                .h(px(14.0))
                .text_color(palette.text_secondary),
        );
    let trigger_target = div()
        .min_h(px(44.0))
        .min_w(px(44.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .child(trigger_pill);
    let access_row = row_dir(dir)
        .w_full()
        .min_h(px(52.0))
        .px(px(14.0))
        .py(px(4.0))
        .gap(px(10.0))
        .justify_between()
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(Key::MobileCollabAnyoneWithLink.t(locale)),
        )
        .child(tappable(
            trigger_target,
            "mobile.sheet.share.access_trigger",
            accepts_input && can_toggle && !busy,
            a11y_bounds,
            cx,
        ));
    body = body
        .child(heading(
            Key::MobileCollabGeneralAccess.t(locale),
            palette,
            dir,
        ))
        .child(card(palette).child(access_row));
    if panel.access_menu_open {
        let mut menu = card(palette);
        for (idx, (id, icon, label, desc, selected, enabled)) in [
            (
                "mobile.sheet.share.access.no_access",
                icons::LOCK,
                Key::MobileCollabAccessNoAccess.t(locale),
                Key::MobileCollabAccessNoAccessDesc.t(locale),
                !share.public,
                share.can_unpublish,
            ),
            (
                "mobile.sheet.share.access.read_only",
                icons::VIEW,
                Key::MobileCollabAccessReadOnly.t(locale),
                Key::MobileCollabAccessReadOnlyDesc.t(locale),
                share.public,
                share.can_publish,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let mut item = row_dir(dir)
                .w_full()
                .min_h(px(54.0))
                .px(px(14.0))
                .py(px(8.0))
                .gap(px(10.0))
                .child(
                    svg()
                        .data(icon.svg.as_bytes())
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_shrink(0.0)
                        .text_color(if enabled {
                            palette.text_primary
                        } else {
                            palette.text_muted
                        }),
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
                                .text_size(px(14.0))
                                .font_weight(ui::FontWeight::MEDIUM)
                                .text_color(if enabled {
                                    palette.text_primary
                                } else {
                                    palette.text_muted
                                })
                                .align_start_for(dir)
                                .child(label),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .align_start_for(dir)
                                .child(desc),
                        ),
                );
            if selected {
                item = item.child(
                    svg()
                        .data(icons::DONE.svg.as_bytes())
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_shrink(0.0)
                        .text_color(palette.accent),
                );
            }
            if idx > 0 {
                item = item.border_t(px(1.0)).border_color(palette.border);
            }
            menu = menu.child(tappable(
                item,
                id,
                accepts_input && enabled && !busy,
                a11y_bounds,
                cx,
            ));
        }
        body = body.child(menu);
    }
    if !can_toggle {
        body = body.child(note(
            Key::MobileCollabPublishNoPermission.t(locale),
            palette,
            dir,
        ));
    }
    body = body
        .child(div().w_full().h(px(1.0)).bg(palette.border))
        .child(button(
            "mobile.sheet.share.copy_link".to_string(),
            Key::MobileCollabCopyLink.t(locale),
            ButtonKind::Primary,
            busy,
            accepts_input,
            palette,
            a11y_bounds,
            cx,
        ));
    if let Some(message) = &panel.message {
        body = body.child(message_line(
            "mobile.sheet.share.message",
            message,
            palette,
            dir,
            a11y_bounds,
        ));
    }
    body.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_local_share_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let ws_id = state.active_workspace_id().to_string();

    let mut enable_btn = div()
        .id("mobile.sheet.share.enable_cloud_btn")
        .snapshot(
            ui::snap_id!("mobile.sheet.share.enable_cloud_btn"),
            Some(ui::snap_id!("mobile.sheet.panel")),
        )
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .px(px(14.0))
        .rounded(px(12.0))
        .bg(palette.button_primary)
        .flex()
        .items_center()
        .justify_center()
        .child(a11y_bounds_probe(
            "mobile.sheet.share.enable_cloud_btn",
            a11y_bounds.clone(),
        ))
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(ui::white())
                .child(Key::MobileAuthLocalEnableCloudTitle.t(locale)),
        );
    if accepts_input {
        let ws_for_enable = ws_id.clone();
        enable_btn = enable_btn.on_click(cx.listener(move |this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.start_enable_cloud_for_workspace(
                &ws_for_enable,
                Some("mobile.sheet.share.enable_cloud_btn"),
                t,
            );
            cx.notify();
        }));
    }

    let cloud_card = card(palette)
        .p(px(14.0))
        .gap(px(12.0))
        .child(
            row_dir(dir)
                .w_full()
                .gap(px(12.0))
                .items_start()
                .child(
                    div()
                        .w(px(36.0))
                        .h(px(36.0))
                        .flex_shrink(0.0)
                        .rounded(px(10.0))
                        .bg(palette.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .data(icons::CLOUD_WORKSPACE.svg.as_bytes())
                                .w(px(18.0))
                                .h(px(18.0))
                                .text_color(palette.accent),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(ui::FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .align_start_for(dir)
                                .child(Key::MobileAuthLocalEnableCloudTitle.t(locale)),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .align_start_for(dir)
                                .child(Key::MobileAuthLocalEnableCloudDesc.t(locale)),
                        ),
                ),
        )
        .child(enable_btn);

    let mut body = column().child(cloud_card);

    let Some(doc_id) = state
        .page_doc_id()
        .filter(|id| !id.trim().is_empty())
        .map(str::to_string)
    else {
        return body.into_any_element();
    };

    let default_mode = state.page_view_mode(&doc_id);
    let selected_mode = state
        .collab
        .resolved_local_share_mode(&ws_id, &doc_id, default_mode);
    let share_url = format_local_share_url(&ws_id, &doc_id, selected_mode);

    let mut mode_track = row_dir(dir)
        .w_full()
        .h(px(36.0))
        .p(px(2.0))
        .rounded(px(10.0))
        .bg(palette.bg_pill);
    for (mode, label, id) in [
        (
            DocMode::Page,
            Key::MobileShellModePage.t(locale),
            "mobile.sheet.share.local_mode.page",
        ),
        (
            DocMode::Edgeless,
            Key::MobileShellModeEdgeless.t(locale),
            "mobile.sheet.share.local_mode.edgeless",
        ),
    ] {
        let selected = selected_mode == mode;
        let mut seg = div()
            .id(id)
            .snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .flex_1()
            .h(px(32.0))
            .rounded(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .child(a11y_bounds_probe(id, a11y_bounds.clone()))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(if selected {
                        ui::FontWeight::MEDIUM
                    } else {
                        ui::FontWeight::NORMAL
                    })
                    .text_color(if selected {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    })
                    .child(label),
            );
        if selected {
            seg = seg.bg(palette.bg_surface);
        }
        if accepts_input {
            let ws_for_mode = ws_id.clone();
            let doc_for_mode = doc_id.clone();
            seg = seg.on_click(cx.listener(move |this, _, _, cx| {
                this.state
                    .collab
                    .set_local_share_mode(&ws_for_mode, &doc_for_mode, mode);
                cx.notify();
            }));
        }
        mode_track = mode_track.child(seg);
    }

    let mut copy_btn = row_dir(dir)
        .id("mobile.sheet.share.copy_local_link_btn")
        .snapshot(
            ui::snap_id!("mobile.sheet.share.copy_local_link_btn"),
            Some(ui::snap_id!("mobile.sheet.panel")),
        )
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .px(px(14.0))
        .gap(px(8.0))
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .justify_center()
        .child(a11y_bounds_probe(
            "mobile.sheet.share.copy_local_link_btn",
            a11y_bounds.clone(),
        ))
        .child(
            svg()
                .data(icons::LINK.svg.as_bytes())
                .w(px(16.0))
                .h(px(16.0))
                .text_color(palette.text_primary),
        )
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child(Key::MobileCollabCopyLink.t(locale)),
        );
    if accepts_input {
        let ws_for_copy = ws_id.clone();
        let doc_for_copy = doc_id.clone();
        copy_btn = copy_btn.on_click(cx.listener(move |this, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(share_url.clone()));
            this.state
                .collab
                .mark_local_share_copied(&ws_for_copy, &doc_for_copy);
            cx.notify();
        }));
    }

    let copy_card = card(palette)
        .p(px(12.0))
        .gap(px(10.0))
        .child(heading(
            Key::MobileAuthLocalLinkModeHeading.t(locale),
            palette,
            dir,
        ))
        .child(mode_track)
        .child(copy_btn);

    body = body.child(copy_card);
    if state.collab.is_local_share_copied(&ws_id, &doc_id) {
        body = body.child(message_line(
            "mobile.sheet.share.local_copied",
            &CollabMessage::info(Key::MobileAuthLocalLinkCopied.t(locale)),
            palette,
            dir,
            a11y_bounds,
        ));
    }
    body.into_any_element()
}
