use blocksuite_editor::overlays::{RecentIconKind, RecentIcons};
use ui::App;
use ui_tokens::icons;

use crate::doc_store::{EXPLORER_EMOJI_CATALOG, ExplorerIconData, matching_explorer_emoji};

pub(super) const COLORS: [&str; 9] = [
    "var(--affine-v2-block-callout-icon-red)",
    "var(--affine-v2-block-callout-icon-orange)",
    "var(--affine-v2-block-callout-icon-yellow)",
    "var(--affine-v2-block-callout-icon-green)",
    "var(--affine-v2-block-callout-icon-teal)",
    "var(--affine-v2-block-callout-icon-blue)",
    "var(--affine-v2-block-callout-icon-purple)",
    "var(--affine-v2-block-callout-icon-magenta)",
    "var(--affine-v2-block-callout-icon-grey)",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tab {
    Emoji,
    Icons,
}

pub(super) const HANDS: [&str; 6] = ["👋", "👋🏻", "👋🏼", "👋🏽", "👋🏾", "👋🏿"];

#[derive(Clone)]
pub(super) enum Entry {
    Emoji(usize, ui::SharedString),
    Icon(&'static icons::IconDef),
}

impl Entry {
    pub(super) fn data(&self, color: &str) -> ExplorerIconData {
        match self {
            Self::Emoji(_, emoji) => ExplorerIconData::emoji(emoji.as_ref()),
            Self::Icon(icon) => ExplorerIconData::AffineIcon {
                name: icon_name(icon).to_owned(),
                color: color.to_owned(),
            },
        }
    }

    pub(super) fn is_current(&self, current: Option<&ExplorerIconData>) -> bool {
        match (self, current) {
            (Self::Emoji(_, glyph), Some(ExplorerIconData::Emoji(value))) => {
                glyph.as_ref() == value
            }
            (Self::Icon(icon), Some(ExplorerIconData::AffineIcon { name, .. })) => {
                icon_name(icon) == name
            }
            _ => false,
        }
    }
}

fn icon_name(icon: &icons::IconDef) -> &'static str {
    icon.name.strip_suffix("Icon").unwrap_or(icon.name)
}

pub(super) fn color_index(color: &str) -> Option<usize> {
    fn bare(value: &str) -> Option<&str> {
        value.strip_prefix("var(").and_then(|s| s.strip_suffix(')'))
    }
    let normalized = bare(color).unwrap_or(color).trim();
    COLORS
        .iter()
        .position(|&value| bare(value) == Some(normalized))
}

pub(super) fn skin_index(glyph: &str) -> usize {
    glyph
        .chars()
        .find_map(|c| matches!(c, '🏻'..='🏿').then(|| (c as u32 - '🏻' as u32 + 1) as usize))
        .unwrap_or(0)
}

fn emoji_with_skin(glyph: &'static str, skin: usize) -> ui::SharedString {
    if skin == 0 || !matches!(glyph, "👋" | "👍" | "👏" | "🙌" | "🤝" | "💪") {
        return glyph.into();
    }
    let tone = char::from_u32('🏻' as u32 + skin as u32 - 1).unwrap_or('🏻');
    format!("{glyph}{tone}").into()
}

pub(super) fn entries(tab: Tab, query: &str, skin: usize) -> Vec<Entry> {
    match tab {
        Tab::Emoji => {
            let query = query.trim().to_ascii_lowercase();
            let mut entries: Vec<_> = matching_explorer_emoji(&query)
                .map(|(index, emoji)| Entry::Emoji(index, emoji_with_skin(emoji, skin)))
                .collect();
            if query == HANDS[skin]
                || query
                    .split_whitespace()
                    .all(|term| "👋 wave hand hello goodbye".contains(term))
            {
                entries.push(Entry::Emoji(
                    EXPLORER_EMOJI_CATALOG.len(),
                    HANDS[skin].into(),
                ));
            }
            entries
        }
        Tab::Icons => icons::matching_panel_icons(query)
            .map(|(_, icon)| Entry::Icon(icon))
            .collect(),
    }
}

pub(super) fn recent_entries(tab: Tab, app: &mut App) -> Vec<Entry> {
    match tab {
        Tab::Emoji => RecentIcons::entries(app, RecentIconKind::Emoji)
            .iter()
            .enumerate()
            .map(|(index, glyph)| Entry::Emoji(index, glyph.clone().into()))
            .collect(),
        Tab::Icons => RecentIcons::entries(app, RecentIconKind::Icon)
            .iter()
            .filter_map(|name| icons::icon_by_name(&format!("{name}Icon")))
            .map(Entry::Icon)
            .collect(),
    }
}
