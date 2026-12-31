//! `History` sheet: the version timeline, a read-only preview of the selected version, its
//! block changes against the live page (text lines and properties), and the restore.

use affine_client::{HistoryBlockChange, HistoryBlockSummary, HistoryLineChange};
use affine_i18n::Key;
use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot},
    schema::ParagraphType,
};
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div,
    px,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;

use crate::state::{HistoryPanel, HistoryTab, MobileAppState, RestoreStep};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    collab_widgets::{
        ButtonKind, Segment, badge, button, card, cell, column, message_line, note, segmented,
        tappable,
    },
    format_local_ms, row_dir,
};

const HISTORY: &str = "mobile.sheet.history";
/// Blocks that the preview and the change list show at most.
const MAX_ROWS: usize = 40;

pub(super) fn render_history_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let Some(panel) = &state.collab.history else {
        return column().into_any_element();
    };
    let mut body = column();
    if !panel.loaded && panel.message.is_none() {
        body = body.child(note(Key::MobileCollabReaderLoading.t(locale), palette, dir));
    } else if panel.entries.is_empty() && panel.loaded {
        body = body.child(note(Key::MobileCollabHistoryEmpty.t(locale), palette, dir));
    } else {
        body = body.child(timeline(
            panel,
            state.utc_offset_minutes,
            accepts_input,
            state.collab.is_busy(),
            palette,
            dir,
            locale,
            a11y_bounds,
            cx,
        ));
    }
    if panel.selected.is_some() {
        body = body.child(version_view(
            panel,
            accepts_input,
            state.collab.is_busy(),
            state.can_restore_history(),
            palette,
            dir,
            locale,
            a11y_bounds,
            cx,
        ));
    } else if panel.loaded && !panel.entries.is_empty() {
        body = body.child(note(Key::MobileCollabHistorySelect.t(locale), palette, dir));
    }
    if let Some(message) = &panel.message {
        body = body.child(message_line(
            "mobile.sheet.history.message",
            message,
            palette,
            dir,
            a11y_bounds,
        ));
    }
    body.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn timeline(
    panel: &HistoryPanel,
    utc_offset_minutes: i32,
    accepts_input: bool,
    busy: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut list = card(palette);
    for (idx, entry) in panel.entries.iter().enumerate() {
        let selected = panel.selected == Some(idx);
        let timestamp = SharedString::from(format_local_ms(entry.timestamp_ms, utc_offset_minutes));
        let mut row =
            row_dir(dir)
                .w_full()
                .h(px(52.0))
                .ps(px(14.0), dir)
                .pe(px(14.0), dir)
                .gap(px(10.0))
                .justify_between()
                .child(
                    div()
                        .flex_shrink(0.0)
                        .text_size(px(14.0))
                        .text_color(if selected {
                            palette.accent
                        } else {
                            palette.text_primary
                        })
                        .snapshot(ui::snap_id!("{HISTORY}.entry.{idx}.time"), None)
                        .snapshot_text(timestamp.as_str())
                        .child(timestamp),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(entry.editor_name.clone().unwrap_or_else(|| {
                            Key::MobileCollabUnknownEditor.t(locale).to_string()
                        })),
                );
        if selected {
            row = row.bg(palette.accent_soft);
        }
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        list = list.child(tappable(
            row,
            format!("{HISTORY}.entry.{idx}"),
            accepts_input && !selected,
            a11y_bounds,
            cx,
        ));
    }
    if panel.has_more {
        list = list.child(tappable(
            div()
                .w_full()
                .h(px(44.0))
                .border_t(px(1.0))
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.0))
                .text_color(palette.accent)
                .child(Key::MobileCollabLoadMore.t(locale)),
            format!("{HISTORY}.load_more"),
            accepts_input && !busy,
            a11y_bounds,
            cx,
        ));
    }
    list
}

#[allow(clippy::too_many_arguments)]
fn version_view(
    panel: &HistoryPanel,
    accepts_input: bool,
    busy: bool,
    can_restore: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut view = column().child(segmented(
        vec![
            Segment {
                id: format!("{HISTORY}.tab.preview"),
                label: Key::MobileCollabHistoryPreview.t(locale),
                selected: panel.tab == HistoryTab::Preview,
            },
            Segment {
                id: format!("{HISTORY}.tab.changes"),
                label: Key::MobileCollabHistoryChanges.t(locale),
                selected: panel.tab == HistoryTab::Changes,
            },
        ],
        accepts_input,
        palette,
        dir,
        a11y_bounds,
        cx,
    ));
    let Some(snapshot) = panel.preview.current() else {
        return view.child(note(Key::MobileCollabReaderLoading.t(locale), palette, dir));
    };
    view = match panel.tab {
        HistoryTab::Preview => view.child(preview_card(snapshot, palette, dir, locale)),
        HistoryTab::Changes => view.child(changes_card(panel, palette, dir, locale)),
    };
    match panel.restore {
        RestoreStep::Idle => view.child(button(
            format!("{HISTORY}.restore_btn"),
            Key::MobileCollabHistoryRestore.t(locale),
            ButtonKind::Primary,
            busy || !can_restore,
            accepts_input,
            palette,
            a11y_bounds,
            cx,
        )),
        RestoreStep::Confirm | RestoreStep::Restoring => {
            let restoring = panel.restore == RestoreStep::Restoring;
            view.child(note(
                Key::MobileCollabHistoryRestoreConfirm.t(locale),
                palette,
                dir,
            ))
            .child(
                row_dir(dir)
                    .w_full()
                    .gap(px(8.0))
                    .child(cell(button(
                        format!("{HISTORY}.restore_cancel"),
                        Key::MobileShellCancelLabel.t(locale),
                        ButtonKind::Secondary,
                        restoring || busy,
                        accepts_input,
                        palette,
                        a11y_bounds,
                        cx,
                    )))
                    .child(cell(button(
                        format!("{HISTORY}.restore_confirm"),
                        Key::MobileCollabHistoryRestore.t(locale),
                        ButtonKind::Primary,
                        restoring || busy || !can_restore,
                        accepts_input,
                        palette,
                        a11y_bounds,
                        cx,
                    ))),
            )
        }
    }
}

/// Text and size of a block in the read-only preview.
fn preview_line(block: &BlockNode) -> Option<(&str, f32, bool)> {
    match &block.content {
        BlockContent::Paragraph { kind, text, .. } => {
            let (size, bold) = match kind {
                ParagraphType::H1 => (20.0, true),
                ParagraphType::H2 => (18.0, true),
                ParagraphType::H3 | ParagraphType::H4 | ParagraphType::H5 | ParagraphType::H6 => {
                    (16.0, true)
                }
                ParagraphType::Text | ParagraphType::Quote => (14.0, false),
            };
            Some((text.plain.as_str(), size, bold))
        }
        BlockContent::List { text, .. } | BlockContent::Callout { text, .. } => {
            Some((text.plain.as_str(), 14.0, false))
        }
        BlockContent::Code { text, .. } => Some((text.as_str(), 13.0, false)),
        _ => None,
    }
}

fn preview_card(
    snapshot: &PageSnapshot,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
) -> ui::Div {
    let title = if snapshot.title().trim().is_empty() {
        Key::MobileShellUntitledDoc.t(locale)
    } else {
        snapshot.title()
    };
    let mut card = card(palette).p(px(14.0)).gap(px(8.0)).child(
        div()
            .w_full()
            .text_size(px(20.0))
            .font_weight(ui::FontWeight::BOLD)
            .text_color(palette.text_primary)
            .align_start_for(dir)
            .child(title.to_string()),
    );
    let lines = snapshot
        .root
        .iter()
        .flat_map(|root| root.walk())
        .filter_map(preview_line)
        .filter(|(text, _, _)| !text.trim().is_empty())
        .take(MAX_ROWS);
    for (text, size, bold) in lines {
        let mut line = div()
            .w_full()
            .text_size(px(size))
            .text_color(palette.text_primary)
            .align_start_for(dir)
            .child(text.to_string());
        if bold {
            line = line.font_weight(ui::FontWeight::SEMIBOLD);
        }
        card = card.child(line);
    }
    card
}

fn changes_card(
    panel: &HistoryPanel,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
) -> ui::Div {
    let Some(diff) = &panel.diff else {
        return card(palette).p(px(14.0)).child(note(
            Key::MobileCollabHistoryOpenPage.t(locale),
            palette,
            dir,
        ));
    };
    let mut list = card(palette);
    if diff.blocks.is_empty() && diff.before_title == diff.after_title {
        return list
            .p(px(14.0))
            .child(note(Key::MobileCollabHistorySame.t(locale), palette, dir));
    }
    if diff.before_title != diff.after_title {
        list = list.child(change_row(
            Key::MobileCollabHistoryModified.t(locale),
            Key::MobileShellPageTitlePlaceholder.t(locale),
            palette.accent,
            palette.accent_soft,
            vec![
                (format!("− {}", diff.before_title), Some(false)),
                (format!("+ {}", diff.after_title), Some(true)),
            ],
            &[],
            palette,
            dir,
            locale,
        ));
    }
    for change in diff.blocks.iter().take(MAX_ROWS) {
        let row = match change {
            HistoryBlockChange::Added(block) => change_row(
                Key::MobileCollabHistoryAdded.t(locale),
                block_kind(block),
                palette.accent,
                palette.accent_soft,
                summary_lines(block, true),
                &[],
                palette,
                dir,
                locale,
            ),
            HistoryBlockChange::Removed(block) => change_row(
                Key::MobileCollabHistoryRemoved.t(locale),
                block_kind(block),
                palette.danger,
                palette.danger_soft,
                summary_lines(block, false),
                &[],
                palette,
                dir,
                locale,
            ),
            HistoryBlockChange::Modified { after, lines, .. } => {
                let lines = lines
                    .iter()
                    .filter_map(|line| match line {
                        HistoryLineChange::Unchanged(_) => None,
                        HistoryLineChange::Added(text) => {
                            Some((format!("+ {}", text.trim_end()), Some(true)))
                        }
                        HistoryLineChange::Removed(text) => {
                            Some((format!("− {}", text.trim_end()), Some(false)))
                        }
                    })
                    .collect();
                change_row(
                    Key::MobileCollabHistoryModified.t(locale),
                    block_kind(after),
                    palette.text_secondary,
                    palette.bg_pill,
                    lines,
                    &property_keys(after),
                    palette,
                    dir,
                    locale,
                )
            }
        };
        list = list.child(row);
    }
    list
}

/// The block flavour without its `affine:` prefix.
fn block_kind(block: &HistoryBlockSummary) -> &str {
    block.flavour.trim_start_matches("affine:")
}

fn summary_lines(block: &HistoryBlockSummary, added: bool) -> Vec<(String, Option<bool>)> {
    let sign = if added { "+" } else { "−" };
    block
        .text
        .lines()
        .take(6)
        .map(|line| (format!("{sign} {line}"), Some(added)))
        .collect()
}

/// Property keys of a block summary without the `prop:` prefix.
fn property_keys(block: &HistoryBlockSummary) -> Vec<String> {
    block
        .properties
        .keys()
        .filter(|key| key.as_str() != "prop:text" && key.as_str() != "prop:title")
        .map(|key| key.trim_start_matches("prop:").to_string())
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn change_row(
    label: &str,
    kind: &str,
    fg: ui::Hsla,
    bg: ui::Hsla,
    lines: Vec<(String, Option<bool>)>,
    properties: &[String],
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
) -> ui::Div {
    let mut row = div()
        .w_full()
        .px(px(14.0))
        .py(px(10.0))
        .border_b(px(1.0))
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            row_dir(dir).gap(px(8.0)).child(badge(label, fg, bg)).child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(kind.to_string()),
            ),
        );
    for (text, added) in lines {
        let color = match added {
            Some(true) => palette.accent,
            Some(false) => palette.danger,
            None => palette.text_secondary,
        };
        row = row.child(
            div()
                .w_full()
                .text_size(px(13.0))
                .text_color(color)
                .align_start_for(dir)
                .child(text),
        );
    }
    if !properties.is_empty() {
        row = row.child(
            div()
                .w_full()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(format!(
                    "{}: {}",
                    Key::MobileCollabHistoryProperties.t(locale),
                    properties.join(", ")
                )),
        );
    }
    row
}
