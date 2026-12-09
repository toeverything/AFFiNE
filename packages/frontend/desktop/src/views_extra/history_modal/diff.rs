use affine_client::history::{HistoryBlockChange, HistoryDiff, HistoryLineChange};
use ui::{Div, FontWeight, InteractiveElement, ParentElement, Styled, div, px};

use super::MODAL_SNAPSHOT_ID;
use crate::{
    DesktopFlexExt as _, DesktopPalette,
    i18n::{Locale, history as history_i18n},
};

const MAX_DIFF_BLOCKS: usize = 100;
const MAX_DIFF_LINES: usize = 200;

pub(super) fn render_history_diff(
    diff: &HistoryDiff,
    locale: Locale,
    palette: DesktopPalette,
) -> Div {
    let copy_text = history_i18n::history_for(locale);
    let mut container = div()
        .snapshot(
            ui::snap_id!("desktop.history.diff_body"),
            Some(MODAL_SNAPSHOT_ID),
        )
        .p(px(20.0))
        .flex()
        .flex_col()
        .gap(px(12.0));

    if diff.before_title != diff.after_title {
        container = container.child(
            div()
                .p(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_surface)
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_secondary)
                        .child(copy_text.title_change),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(palette.danger)
                        .child(format!("- {}", diff.before_title)),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(palette.accent)
                        .child(format!("+ {}", diff.after_title)),
                ),
        );
    }

    if diff.blocks.is_empty() {
        return container.child(
            div()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(copy_text.no_block_changes),
        );
    }

    for (idx, change) in diff.blocks.iter().take(MAX_DIFF_BLOCKS).enumerate() {
        let card = match change {
            HistoryBlockChange::Added(summary) => diff_block_card(
                idx,
                copy_text.added,
                &summary.flavour,
                &summary.id,
                palette.accent,
                palette,
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.accent)
                    .child(format!("+ {}", summary.text)),
            )
            .children(render_changed_props(
                copy_text.properties,
                &summary.properties,
                palette,
            )),
            HistoryBlockChange::Removed(summary) => diff_block_card(
                idx,
                copy_text.removed,
                &summary.flavour,
                &summary.id,
                palette.danger,
                palette,
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.danger)
                    .child(format!("- {}", summary.text)),
            )
            .children(render_changed_props(
                copy_text.properties,
                &summary.properties,
                palette,
            )),
            HistoryBlockChange::Modified {
                before,
                after,
                lines,
            } => {
                let mut card = diff_block_card(
                    idx,
                    copy_text.modified,
                    &after.flavour,
                    &after.id,
                    palette.text_primary,
                    palette,
                );
                for line in lines.iter().take(MAX_DIFF_LINES) {
                    let (prefix, text, color) = match line {
                        HistoryLineChange::Unchanged(t) => {
                            ("  ", t.as_str(), palette.text_secondary)
                        }
                        HistoryLineChange::Removed(t) => ("- ", t.as_str(), palette.danger),
                        HistoryLineChange::Added(t) => ("+ ", t.as_str(), palette.accent),
                    };
                    card = card.child(
                        div()
                            .text_size(px(13.0))
                            .text_color(color)
                            .child(format!("{prefix}{}", text.trim_end_matches('\n'))),
                    );
                }
                if lines.len() > MAX_DIFF_LINES {
                    card = card.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .child(history_i18n::omitted_diff_lines(
                                locale,
                                lines.len() - MAX_DIFF_LINES,
                            )),
                    );
                }
                card = card
                    .children(render_changed_props(
                        copy_text.previous_properties,
                        &before.properties,
                        palette,
                    ))
                    .children(render_changed_props(
                        copy_text.restored_properties,
                        &after.properties,
                        palette,
                    ));
                card
            }
        };
        container = container.child(card);
    }

    if diff.blocks.len() > MAX_DIFF_BLOCKS {
        container = container.child(
            div()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(history_i18n::omitted_diff_blocks(
                    locale,
                    MAX_DIFF_BLOCKS,
                    diff.blocks.len() - MAX_DIFF_BLOCKS,
                )),
        );
    }

    container
}

fn diff_block_card(
    idx: usize,
    badge: &'static str,
    flavour: &str,
    block_id: &str,
    badge_color: ui::Hsla,
    palette: DesktopPalette,
) -> Div {
    div()
        .snapshot(
            ui::snap_id!("desktop.history.diff.block.{idx}"),
            Some(MODAL_SNAPSHOT_ID),
        )
        .p(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_surface)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(badge_color)
                        .child(badge),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_secondary)
                        .child(format!("{flavour} ({block_id})")),
                ),
        )
}

fn render_changed_props(
    label: &'static str,
    props: &std::collections::BTreeMap<String, serde_json::Value>,
    palette: DesktopPalette,
) -> Option<Div> {
    if props.is_empty() {
        return None;
    }
    let mut box_el = div().pt(px(4.0)).flex().flex_col().gap(px(2.0)).child(
        div()
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_secondary)
            .child(label),
    );
    for (key, value) in props {
        box_el = box_el.child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_secondary)
                .child(format!("{key}: {value}")),
        );
    }
    Some(box_el)
}
