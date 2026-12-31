//! Version history, read-only snapshots, and restore confirmation.

mod dates;
mod preview;
mod timeline;

pub(crate) use dates::{date_time, short_date_and_clock};

use affine_i18n::Key;
use ui::prelude::FluentBuilder as _;
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView, cloud::view::action_button,
    motion::OverlayTransform,
};

const MODAL_ID: &str = "history-modal";
const MODAL_SNAPSHOT_ID: &str = "desktop.history.modal";
const HEADER_HEIGHT: f32 = 52.0;
const FOOTER_HEIGHT: f32 = 68.0;

pub(crate) fn render_history_modal(
    shell: &DesktopShellView,
    size: (f32, f32),
    direction: ui::Direction,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let history = shell.collab.history.as_ref()?;
    let (vw, vh) = size;
    let width = (vw - 64.0).clamp(0.0, 944.0);
    let height = (vh * 0.8).max(0.0);
    let timeline_width = (width * 0.4).min(240.0);
    let preview_margin = ((width - timeline_width - 240.0) * 0.5).clamp(0.0, 40.0);
    let preview_top = ((height - 260.0) * 0.5).clamp(0.0, 40.0);
    let locale = shell.state.locale();

    let body = if history.selected_idx.is_some() {
        let preview = ui::ViewElement::new(preview::Preview {
            shell: cx.entity(),
            generation: history.generation,
            palette,
            locale,
            size: (
                width - timeline_width - preview_margin * 2.0,
                (height - preview_top - FOOTER_HEIGHT - HEADER_HEIGHT).max(0.0),
            ),
        });
        div()
            .flex()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .bg(palette.bg_surface)
                    .px(px(preview_margin))
                    .pt(px(preview_top))
                    .child(
                        div()
                            .size_full()
                            .rounded(px(8.0))
                            .shadow(crate::theme_shadow(
                                shell.state.theme,
                                "--affine-popover-shadow",
                            ))
                            .overflow_hidden()
                            .child(preview),
                    ),
            )
            .child(timeline::render_timeline(
                shell,
                history,
                timeline_width,
                direction,
                locale,
                palette,
                cx,
            ))
    } else {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .text_size(px(14.0))
            .text_color(palette.text_secondary)
            .child(if history.loading_list {
                Key::DocHistoryLoadingList.t(locale)
            } else {
                Key::DocHistoryEmptyList.t(locale)
            })
    };
    let can_restore = !history.is_busy()
        && shell.can_edit_doc(&history.doc_id)
        && history.selected_snapshot.is_some();
    let footer = div()
        .h(px(FOOTER_HEIGHT))
        .px(px(24.0))
        .gap(px(12.0))
        .flex_shrink(0.0)
        .border_t_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .child(
            action_button(
                "history-back",
                Key::DocHistoryTimelineBack.t(locale),
                palette,
                false,
                history.restoring,
            )
            .snapshot(ui::snap_id!("desktop.history.back"), None)
            .when(!history.restoring, |el| {
                el.on_click(cx.listener(|shell, _, _, cx| shell.close_doc_history(cx)))
            }),
        )
        .child(
            action_button(
                "history-restore",
                if history.restoring {
                    Key::DocHistoryRestoring.t(locale)
                } else {
                    Key::DocHistoryTimelineRestore.t(locale)
                },
                palette,
                true,
                !can_restore,
            )
            .snapshot(ui::snap_id!("desktop.history.restore"), None)
            .when(can_restore, |button| {
                button.on_click(cx.listener(|shell, _, _, cx| {
                    if shell
                        .collab
                        .history
                        .as_ref()
                        .is_some_and(|history| shell.can_edit_doc(&history.doc_id))
                    {
                        shell.request_restore_history(cx);
                    }
                }))
            }),
        );

    let panel = div()
        .id(MODAL_ID)
        .snapshot(
            ui::snap_id!("{MODAL_SNAPSHOT_ID}"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .relative()
        .occlude()
        .w(px(width))
        .h(px(height))
        .rounded(px(12.0))
        .bg(palette.bg_canvas)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-popover-shadow",
        ))
        .text_color(palette.text_primary)
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(body.flex_1().min_h_0().w_full())
        .children(history.error.as_ref().map(|error| {
            div()
                .snapshot(
                    ui::snap_id!("desktop.history.error"),
                    Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
                )
                .snapshot_text(error.clone())
                .px(px(24.0))
                .py(px(8.0))
                .text_size(px(12.0))
                .text_color(palette.danger)
                .child(error.clone())
        }))
        .child(footer)
        .when(history.confirm_restore, |panel| {
            let cancel = cx.listener(|shell, _, _, cx| shell.cancel_restore_history(cx));
            let confirm = cx.listener(|shell, _, _, cx| {
                if shell
                    .collab
                    .history
                    .as_ref()
                    .is_some_and(|history| shell.can_edit_doc(&history.doc_id))
                {
                    shell.confirm_restore_history(cx);
                }
            });
            let mut scrim = div()
                .id("history-confirm-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .bg(palette.scrim);
            if !history.restoring {
                scrim = crate::confirm_modal::backdrop_press(scrim);
            }
            let shell = cx.entity();
            panel.child(
                ui_kit::dismiss_layer(
                    "history-confirm-layer",
                    scrim.flex().items_center().justify_center().child(
                        div()
                            .snapshot(
                                ui::snap_id!("desktop.history.confirm_bar"),
                                Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
                            )
                            .occlude()
                            .w(px((width - 24.0).clamp(0.0, 400.0)))
                            .px(px(26.0))
                            .py(px(20.0))
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .rounded(px(12.0))
                            .bg(palette.bg_canvas)
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(Key::DocHistoryTimelineRestore.t(locale)),
                            )
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .child(Key::DocHistoryRestorePrompt.t(locale)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .child(div().flex_1())
                                    .child(
                                        action_button(
                                            "history-confirm-cancel",
                                            Key::ShellWorkbenchCancel.t(locale),
                                            palette,
                                            false,
                                            history.restoring,
                                        )
                                        .snapshot(
                                            ui::snap_id!("desktop.history.confirm_cancel"),
                                            None,
                                        )
                                        .on_click(cancel),
                                    )
                                    .child(
                                        action_button(
                                            "history-confirm-restore",
                                            Key::DocHistoryConfirmRestore.t(locale),
                                            palette,
                                            true,
                                            !can_restore,
                                        )
                                        .snapshot(
                                            ui::snap_id!("desktop.history.confirm_restore"),
                                            None,
                                        )
                                        .when(can_restore, |button| button.on_click(confirm)),
                                    ),
                            ),
                    ),
                    move |_, app| shell.update(app, |shell, cx| shell.cancel_restore_history(cx)),
                )
                .blocking(true)
                .persistent(history.restoring),
            )
        });

    let mut mask = div()
        .id("history-backdrop")
        .absolute()
        .inset_0()
        .snapshot(
            ui::snap_id!("desktop.history.backdrop"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .occlude()
        .bg(palette.scrim);
    if !history.restoring {
        mask = crate::confirm_modal::backdrop_press(mask);
    }
    let mask = mask.into_any_element();
    let panel = panel.into_any_element();
    let restoring = history.restoring;
    let modal = crate::motion::modal_enter_layer(
        MODAL_ID,
        ui_kit::motion::MODAL_FADE_SCALE,
        move |mask_style, card_style, _, _| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(mask_style.wrap(mask, OverlayTransform::MASK_FADE))
                .child(card_style.wrap(panel, OverlayTransform::MODAL_FADE_SCALE))
                .into_any_element()
        },
    );
    let shell = cx.entity();
    Some(
        ui_kit::dismiss_layer("history-layer", modal, move |_, app| {
            shell.update(app, |shell, cx| shell.close_doc_history(cx));
        })
        .blocking(true)
        .persistent(restoring)
        .into_any_element(),
    )
}
