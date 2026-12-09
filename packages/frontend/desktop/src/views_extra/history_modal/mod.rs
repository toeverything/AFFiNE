//! Two-pane document history modal (`Preview | Changes` + timeline + restore confirmation).

mod diff;
mod timeline;

use diff::render_history_diff;

use std::collections::BTreeMap;

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot};
use ui::prelude::FluentBuilder as _;
use ui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, svg,
};

use crate::{
    CLOSE_ICON_SVG, DesktopFlexExt, DesktopPalette, DesktopShellView,
    cloud::{HistoryTab, view::action_button},
    i18n::{Locale, history as history_i18n},
    workbench::backdrop,
};

const MODAL_ID: &str = "history-modal";
const MODAL_SNAPSHOT_ID: &str = "desktop.history.modal";
const MAX_PREVIEW_BLOCKS: usize = 200;

pub(crate) fn render_history_modal(
    shell: &DesktopShellView,
    size: (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let history = shell.collab.history.as_ref()?;
    let (vw, vh) = size;
    let width = (vw - 48.0).clamp(0.0, 980.0);
    let height = (vh - 64.0).clamp(0.0, 680.0);
    let language = &shell.state.display_language;
    let locale = Locale::parse(language);
    let copy_text = history_i18n::history_for(locale);
    let copy = crate::i18n::history_timeline(language);
    let workbench = crate::i18n::workbench_for(locale);
    let comments = crate::i18n::comments_notifications_for(locale);
    let busy = history.is_busy();
    let restoring = history.restoring;

    let close = div()
        .id("history-close")
        .snapshot(
            ui::snap_id!("desktop.history.close"),
            Some(MODAL_SNAPSHOT_ID),
        )
        .snapshot_text(copy_text.close)
        .size(px(30.0))
        .rounded(px(15.0))
        .flex()
        .items_center()
        .justify_center()
        .when(!restoring, |el| {
            el.cursor_pointer()
                .hover(move |style| style.bg(palette.hover_color))
                .on_click(cx.listener(|shell, _, _, cx| shell.close_doc_history(cx)))
        })
        .child(
            svg()
                .data(CLOSE_ICON_SVG)
                .size(px(16.0))
                .text_color(palette.text_secondary),
        );

    let header = div()
        .h(px(52.0))
        .px(px(20.0))
        .flex_shrink(0.0)
        .border_b_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .min_w_0()
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(copy.title),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(palette.text_secondary)
                        .truncate()
                        .child(history.doc_title.clone()),
                ),
        )
        .child(close);

    let zone = &shell.local_zone;
    let mut days = BTreeMap::<_, Vec<_>>::new();
    let mut timeline_items = div().flex().flex_col().gap(px(6.0));
    if history.entries.is_empty() {
        timeline_items = timeline_items.child(
            div()
                .p(px(12.0))
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(if history.loading_list {
                    copy_text.loading_list
                } else {
                    copy_text.empty_list
                }),
        );
    } else {
        for (idx, entry) in history.entries.iter().enumerate() {
            let selected = history.selected_idx == Some(idx);
            let offset = zone.offset_minutes(entry.timestamp_ms);
            let (day, time_label) = timeline::local_time(entry.timestamp_ms, offset);
            let editor = entry
                .editor_name
                .as_deref()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(copy_text.collaborator)
                .to_owned();
            let row = div()
                .id(("history-entry", idx))
                .snapshot(
                    ui::snap_id!("desktop.history.entry.{idx}"),
                    Some(MODAL_SNAPSHOT_ID),
                )
                .snapshot_text(ui::snap_id!("{time_label}\n{editor}"))
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(if selected {
                    palette.accent
                } else {
                    ui::transparent_black()
                })
                .bg(if selected {
                    palette.accent_soft
                } else {
                    ui::transparent_black()
                })
                .flex()
                .flex_col()
                .gap(px(2.0))
                .when(!restoring, |el| {
                    el.cursor_pointer()
                        .hover(move |style| style.bg(palette.hover_color))
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.select_history_entry(idx, cx);
                        }))
                })
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .truncate()
                        .child(time_label),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .truncate()
                        .child(editor),
                );
            days.entry(day).or_default().push(row.into_any_element());
        }
    }
    timeline_items = timeline_items.child(ui::ViewElement::new(timeline::Days {
        generation: history.generation,
        days,
        palette,
    }));
    if history.has_more {
        timeline_items = timeline_items.child(
            action_button(
                "history-load-more",
                if history.loading_list {
                    copy_text.loading
                } else {
                    comments.load_more
                },
                palette,
                false,
                busy,
            )
            .snapshot(ui::snap_id!("desktop.history.load_more"), None)
            .on_click(cx.listener(|shell, _, _, cx| shell.load_more_doc_history(cx))),
        );
    }
    let mut timeline = div()
        .id("history-timeline")
        .snapshot(
            ui::snap_id!("desktop.history.timeline"),
            Some(MODAL_SNAPSHOT_ID),
        )
        .w(px(252.0))
        .h_full()
        .flex_shrink(0.0)
        .p(px(12.0))
        .border_l_1()
        .border_color(palette.border)
        .bg(palette.bg_surface)
        .child(timeline_items);
    timeline.style().overflow.y = Some(ui::Overflow::Scroll);

    // Preview and changes share the document pane.
    let tab_bar = div()
        .px(px(20.0))
        .py(px(10.0))
        .flex_shrink(0.0)
        .border_b_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    action_button(
                        "history-tab-preview",
                        workbench.preview,
                        palette,
                        history.tab == HistoryTab::Preview,
                        false,
                    )
                    .snapshot(ui::snap_id!("desktop.history.tab.preview"), None)
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.set_history_tab(HistoryTab::Preview, cx);
                    })),
                )
                .child(
                    action_button(
                        "history-tab-changes",
                        copy_text.changes,
                        palette,
                        history.tab == HistoryTab::Changes,
                        false,
                    )
                    .snapshot(ui::snap_id!("desktop.history.tab.changes"), None)
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.set_history_tab(HistoryTab::Changes, cx);
                    })),
                ),
        )
        .child(
            div()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .bg(palette.bg_pill)
                .text_size(px(11.0))
                .text_color(palette.text_secondary)
                .child(copy_text.read_only),
        );

    let detail_content = if history.loading_snapshot {
        div()
            .snapshot(
                ui::snap_id!("desktop.history.snapshot_loading"),
                Some(MODAL_SNAPSHOT_ID),
            )
            .p(px(24.0))
            .text_size(px(13.0))
            .text_color(palette.text_secondary)
            .child(copy_text.loading_snapshot)
    } else {
        match history.tab {
            HistoryTab::Preview => match history.preview_session.current() {
                Some(snapshot) => {
                    render_preview_snapshot(snapshot, locale, workbench.untitled, palette)
                }
                None => div()
                    .p(px(24.0))
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(copy_text.select_preview),
            },
            HistoryTab::Changes => match &history.diff {
                Some(diff) => render_history_diff(diff, locale, palette),
                None => div()
                    .p(px(24.0))
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(copy_text.select_changes),
            },
        }
    };

    let mut detail_scroll = div()
        .id("history-content")
        .snapshot(
            ui::snap_id!("desktop.history.content"),
            Some(MODAL_SNAPSHOT_ID),
        )
        .flex_1()
        .min_h_0()
        .w_full()
        .child(detail_content);
    detail_scroll.style().overflow.y = Some(ui::Overflow::Scroll);

    let mut right_pane = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .child(tab_bar)
        .child(detail_scroll);

    if let Some(notice) = &history.notice {
        right_pane = right_pane.child(
            div()
                .id("history-notice")
                .snapshot(
                    ui::snap_id!("desktop.history.notice"),
                    Some(MODAL_SNAPSHOT_ID),
                )
                .snapshot_text(notice.clone())
                .px(px(20.0))
                .py(px(8.0))
                .border_t_1()
                .border_color(palette.border)
                .text_size(px(12.0))
                .text_color(palette.accent)
                .child(notice.clone()),
        );
    }
    if let Some(error) = &history.error {
        right_pane = right_pane.child(
            div()
                .id("history-error")
                .snapshot(
                    ui::snap_id!("desktop.history.error"),
                    Some(MODAL_SNAPSHOT_ID),
                )
                .snapshot_text(error.clone())
                .px(px(20.0))
                .py(px(8.0))
                .border_t_1()
                .border_color(palette.border)
                .text_size(px(12.0))
                .text_color(palette.danger)
                .child(error.clone()),
        );
    }

    let footer = if history.confirm_restore {
        div()
            .snapshot(
                ui::snap_id!("desktop.history.confirm_bar"),
                Some(MODAL_SNAPSHOT_ID),
            )
            .px(px(20.0))
            .py(px(12.0))
            .flex_shrink(0.0)
            .border_t_1()
            .border_color(palette.border)
            .bg(palette.bg_surface)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .child(copy_text.restore_prompt),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        action_button(
                            "history-confirm-cancel",
                            workbench.cancel,
                            palette,
                            false,
                            busy,
                        )
                        .snapshot(ui::snap_id!("desktop.history.confirm_cancel"), None)
                        .on_click(cx.listener(|shell, _, _, cx| shell.cancel_restore_history(cx))),
                    )
                    .child(
                        action_button(
                            "history-confirm-restore",
                            copy_text.confirm_restore,
                            palette,
                            true,
                            busy,
                        )
                        .snapshot(ui::snap_id!("desktop.history.confirm_restore"), None)
                        .on_click(cx.listener(|shell, _, _, cx| {
                            shell.confirm_restore_history(cx);
                        })),
                    ),
            )
    } else {
        let can_restore = !busy && history.selected_snapshot.is_some();
        div()
            .px(px(20.0))
            .py(px(12.0))
            .flex_shrink(0.0)
            .border_t_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                action_button("history-back", copy.back, palette, false, false)
                    .on_click(cx.listener(|shell, _, _, cx| shell.close_doc_history(cx))),
            )
            .child(
                action_button(
                    "history-restore",
                    if restoring {
                        copy_text.restoring
                    } else {
                        copy.restore
                    },
                    palette,
                    true,
                    !can_restore,
                )
                .snapshot(ui::snap_id!("desktop.history.restore"), None)
                .on_click(cx.listener(|shell, _, _, cx| shell.request_restore_history(cx))),
            )
    };

    let body = div()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .flex_row()
        .child(right_pane)
        .child(timeline);

    let panel = div()
        .id(MODAL_ID)
        .snapshot(
            ui::snap_id!("{MODAL_SNAPSHOT_ID}"),
            Some("desktop.shell.root"),
        )
        .occlude()
        .w(px(width))
        .h(px(height))
        .rounded(px(12.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-popover-shadow",
        ))
        .text_color(palette.text_primary)
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(header)
        .child(body)
        .child(footer);

    Some(
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                backdrop(
                    "history-backdrop",
                    palette,
                    cx.listener(|shell, _, _, cx| {
                        if !shell.collab.history.as_ref().is_some_and(|h| h.restoring) {
                            shell.close_doc_history(cx);
                        }
                    }),
                )
                .snapshot(
                    ui::snap_id!("desktop.history.backdrop"),
                    Some("desktop.shell.root"),
                ),
            )
            .child(panel)
            .into_any_element(),
    )
}

fn render_preview_snapshot(
    snapshot: &PageSnapshot,
    locale: Locale,
    untitled: &'static str,
    palette: DesktopPalette,
) -> Div {
    let copy_text = history_i18n::history_for(locale);
    let title = if snapshot.title().trim().is_empty() {
        untitled.to_owned()
    } else {
        snapshot.title().to_owned()
    };
    let mut container = div()
        .snapshot(
            ui::snap_id!("desktop.history.preview_body"),
            Some(MODAL_SNAPSHOT_ID),
        )
        .p(px(24.0))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .text_size(px(22.0))
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text_primary)
                .child(title),
        );

    let mut count = 0usize;
    let mut omitted = 0usize;
    for root in snapshot.root.iter().chain(&snapshot.detached) {
        for node in root.walk() {
            if let Some(text) = preview_block_text(node) {
                if count < MAX_PREVIEW_BLOCKS {
                    count += 1;
                    container = container.child(
                        div()
                            .text_size(px(14.0))
                            .line_height(px(22.0))
                            .text_color(palette.text_primary)
                            .child(text),
                    );
                } else {
                    omitted += 1;
                }
            }
        }
    }
    if omitted > 0 {
        container = container.child(
            div()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(history_i18n::omitted_preview_blocks(
                    locale,
                    MAX_PREVIEW_BLOCKS,
                    omitted,
                )),
        );
    }
    if count == 0 {
        container = container.child(
            div()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(copy_text.empty_snapshot),
        );
    }
    container
}

fn preview_block_text(block: &BlockNode) -> Option<String> {
    let text = match &block.content {
        BlockContent::Paragraph { text, .. }
        | BlockContent::List { text, .. }
        | BlockContent::Callout { text, .. } => text.plain.as_str(),
        BlockContent::Code { text, .. } => text.as_str(),
        BlockContent::Latex { latex } => latex.as_str(),
        BlockContent::Frame { title, .. } => title.plain.as_str(),
        _ => return None,
    };
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}
