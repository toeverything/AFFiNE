use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
};

use blocksuite_editor::{inline_input::utf16_to_byte, match_exact_substring_utf16};
use ui::{
    AnyElement, ElementId, FontWeight, HighlightStyle, IntoElement, ParentElement, Styled,
    StyledText, div, px,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use crate::{
    DOC_ICON_SVG, DesktopAppState, DesktopPalette, EDGELESS_ICON_SVG, JOURNAL_ICON_SVG,
    PLUS_ICON_SVG, SETTINGS_ICON_SVG, SIDEBAR_TOGGLE_SVG, TAG_ICON_SVG,
    doc_store::DesktopDocStore,
    split_view::DocViewMode,
    views_extra::{LocalZone, date_time},
    workbench::page_header::doc_icon::DocFallbackIcon,
};

use super::{DocCommand, QuickCommandId};

const HELP_ICON_SVG: &[u8] = ui_tokens::icons::HELP.svg.as_bytes();
const HISTORY_ICON_SVG: &[u8] = ui_tokens::icons::HISTORY.svg.as_bytes();

pub(super) enum Leading {
    Svg(&'static [u8]),
    TagDot(u32),
}

pub(super) enum RowTrailing {
    Empty,
    Timestamp(String),
    Keycaps(&'static str, bool),
}

impl RowTrailing {
    pub(super) fn into_element(
        self,
        keycap_bg: ui::Hsla,
        palette: DesktopPalette,
    ) -> Option<AnyElement> {
        match self {
            Self::Empty => None,
            Self::Timestamp(text) => (!text.is_empty()).then(|| {
                div()
                    .flex_shrink(0.0)
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .child(text)
                    .into_any_element()
            }),
            Self::Keycaps(shortcut, is_mac) => Some({
                div()
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .text_size(px(12.0))
                    .children(shortcut.split('+').map(|fragment| {
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(4.0))
                            .min_w(px(24.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(keycap_bg)
                            .text_color(palette.text_secondary)
                            .child(keybinding_fragment(fragment, is_mac))
                    }))
                    .into_any_element()
            }),
        }
    }
}

pub(super) fn search_doc_icon(state: &DesktopAppState, id: &str) -> &'static [u8] {
    state.store.get_doc(id).map_or(DOC_ICON_SVG, |entry| {
        DocFallbackIcon::from_doc(&entry.meta, &state.today_date).icon_svg()
    })
}

pub(super) fn keybinding_fragment(fragment: &str, is_mac: bool) -> String {
    match fragment {
        "$mod" => if is_mac { "⌘" } else { "CTRL" }.into(),
        "Alt" => if is_mac { "⌥" } else { "ALT" }.into(),
        "ArrowUp" => "↑".into(),
        "ArrowDown" => "↓".into(),
        "ArrowLeft" => "←".into(),
        "ArrowRight" => "→".into(),
        other => other.strip_prefix("Key").unwrap_or(other).to_uppercase(),
    }
}

pub(super) fn hashed_id(prefix: &'static str, key: impl Hash) -> ElementId {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    ElementId::from((prefix, hasher.finish()))
}

pub(super) fn resolve_tag_dot_color(tag: &str, store: &DesktopDocStore, theme: ThemeMode) -> u32 {
    store.views().tag(tag).map_or_else(
        || {
            store
                .tag_colors
                .get(tag)
                .copied()
                .unwrap_or(DesktopDocStore::FALLBACK_TAG_RGB)
        },
        |visible| DesktopDocStore::resolve_tag_dot_color(&visible.definition.color, theme),
    )
}

/// The update time of a row as `i18nTime` writes it, in the local time of `zone`.
pub(super) fn updated_time(timestamp_ms: i64, zone: &LocalZone, locale: Locale) -> String {
    // Some older local documents store Unix seconds in the millisecond field.
    let timestamp_ms = if (1_000_000_000..=4_102_444_800).contains(&timestamp_ms) {
        timestamp_ms * 1_000
    } else {
        timestamp_ms
    };
    date_time(timestamp_ms, zone.offset_minutes(timestamp_ms), locale)
}

pub(super) fn command_icon(command: QuickCommandId) -> &'static [u8] {
    match command {
        QuickCommandId::NewPage | QuickCommandId::NewEdgeless | QuickCommandId::NewWorkspace => {
            PLUS_ICON_SVG
        }
        QuickCommandId::FilterDocsByTag => TAG_ICON_SVG,
        QuickCommandId::OpenTodayJournal => JOURNAL_ICON_SVG,
        QuickCommandId::ToggleSidebar => SIDEBAR_TOGGLE_SVG,
        QuickCommandId::SetPageWidth(_) => DOC_ICON_SVG,
        QuickCommandId::ColorMode(_)
        | QuickCommandId::FontStyle(_)
        | QuickCommandId::DefaultPageWidth(_)
        | QuickCommandId::DisplayLanguage(_) => SETTINGS_ICON_SVG,
        QuickCommandId::WhatsNew | QuickCommandId::ContactUs => HELP_ICON_SVG,
        QuickCommandId::Doc(DocCommand::History, _) => HISTORY_ICON_SVG,
        // The mode switch shows the mode that it switches to.
        QuickCommandId::Doc(DocCommand::SwitchMode, DocViewMode::Page)
        | QuickCommandId::Doc(_, DocViewMode::Edgeless) => EDGELESS_ICON_SVG,
        QuickCommandId::Doc(_, DocViewMode::Page) => DOC_ICON_SVG,
    }
}

fn match_highlight(palette: DesktopPalette) -> HighlightStyle {
    HighlightStyle {
        font_weight: Some(FontWeight::SEMIBOLD),
        color: Some(palette.accent),
        ..HighlightStyle::default()
    }
}

pub(super) fn highlighted(text: String, query: &str, palette: DesktopPalette) -> StyledText {
    let spans = if query.is_empty() {
        Vec::new()
    } else {
        match_exact_substring_utf16(&text, query).map_or_else(Vec::new, |(_, spans)| spans)
    };
    let style = match_highlight(palette);
    let highlights: Vec<_> = spans
        .into_iter()
        .map(|span| {
            (
                utf16_to_byte(&text, span.start)..utf16_to_byte(&text, span.end),
                style,
            )
        })
        .collect();
    StyledText::new(text).with_highlights(highlights)
}

pub(super) fn highlighted_snippet(
    parts: &[affine_client::search::SnippetPart],
    palette: DesktopPalette,
) -> StyledText {
    let mut text = String::new();
    let mut highlights = Vec::new();
    let style = match_highlight(palette);
    for part in parts {
        let start = text.len();
        text.extend(
            part.text
                .chars()
                .map(|c| if c.is_whitespace() { ' ' } else { c }),
        );
        if part.matched {
            highlights.push((start..text.len(), style));
        }
    }
    StyledText::new(text).with_highlights(highlights)
}
