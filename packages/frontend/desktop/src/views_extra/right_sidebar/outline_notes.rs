//! The note cards of the outline panel while `Visibility and sort` is on.

use affine_i18n::Key;
use blocksuite_playground_doc::read::{BlockContent, BlockNode, NoteDisplayMode};
use ui::{
    ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use crate::{DesktopPalette, workbench::page_footer::expand_rich_text_plain};

/// `OutlineNoteCard` while sorting: the note number, or `InvisibleIcon` for an Edgeless-only
/// note, a dashed rule, the display mode, and the first text of the note.
pub(super) fn note_card(
    note_id: &str,
    number: Option<usize>,
    mode: NoteDisplayMode,
    excerpt: String,
    locale: Locale,
    palette: DesktopPalette,
) -> impl IntoElement {
    let mode_label = match mode {
        NoteDisplayMode::Both => Key::DocPageHeaderOutlineDisplayBoth,
        NoteDisplayMode::DocOnly => Key::DocPageHeaderPage,
        NoteDisplayMode::EdgelessOnly => Key::DocPageHeaderEdgeless,
    }
    .t(locale);
    let content_color = if number.is_some() {
        palette.text_primary
    } else {
        palette.text_muted
    };
    let marker = match number {
        Some(number) => div()
            .text_size(px(14.0))
            .line_height(px(14.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.accent)
            .child(number.to_string()),
        None => div().child(
            svg()
                .data(icons::INVISIBLE.svg.as_bytes())
                .size(px(20.0))
                .text_color(palette.text_muted),
        ),
    };
    div()
        .id(ElementId::NamedInteger(
            SharedString::new_static("inspector-outline-note"),
            ui::hash(&note_id),
        ))
        .snapshot(
            ui::snap_id!("desktop.inspector.outline.note.{note_id}"),
            Some(ui::snap_id!("desktop.inspector")),
        )
        .snapshot_text(excerpt.clone())
        .flex()
        .flex_col()
        .rounded(px(4.0))
        .hover(move |s| s.bg(palette.hover_overlay))
        .child(
            div()
                .min_h(px(28.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(marker)
                .child(div().flex_1().h(px(1.0)).bg(palette.border))
                .child(
                    div()
                        .flex()
                        .gap(px(4.0))
                        .text_size(px(12.0))
                        .line_height(px(20.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_secondary)
                        .child(Key::DocPageHeaderOutlineShowIn.t(locale))
                        .child(div().text_color(palette.text_primary).child(mode_label)),
                ),
        )
        .when(!excerpt.is_empty(), |card| {
            card.child(
                div()
                    .px(px(8.0))
                    .pb(px(4.0))
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .text_color(content_color)
                    .truncate()
                    .child(excerpt),
            )
        })
}

pub(super) fn note_preview_excerpt(
    store: &crate::doc_store::DesktopDocStore,
    note: &BlockNode,
    locale: Locale,
) -> String {
    for child in &note.children {
        let text = match &child.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                expand_rich_text_plain(store, text, locale)
            }
            BlockContent::Code { text, .. } => text.lines().next().unwrap_or_default().to_owned(),
            BlockContent::Database(db) => expand_rich_text_plain(store, &db.title, locale),
            _ => String::new(),
        };
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return trimmed.chars().take(120).collect();
        }
    }
    String::new()
}
