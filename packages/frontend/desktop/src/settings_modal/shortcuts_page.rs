//! Audited keyboard shortcuts reference matching active desktop and editor bindings.

use affine_i18n::Key;
use ui::{Div, ParentElement, SharedString, Styled, div, px};
use ui_i18n::Locale;

use super::controls::list_section;
use crate::{DesktopFlexExt, DesktopPalette};

#[derive(Clone, Copy)]
pub(super) enum ShortcutLabel {
    Text(Key),
    Heading(&'static str),
}

impl ShortcutLabel {
    pub(super) fn text(self, locale: Locale) -> SharedString {
        match self {
            Self::Text(key) => SharedString::new_static(key.t(locale)),
            Self::Heading(number) => {
                affine_i18n::settings_general_shortcut_heading_template(locale, &number).into()
            }
        }
    }
}

pub(super) type Shortcut = (ShortcutLabel, &'static str, &'static str);

macro_rules! shortcut_key {
    ($label:ident, $key:literal) => {
        shortcut_key!($label, $key, $key)
    };
    ($label:ident, $mac:literal, $other:literal) => {
        (ShortcutLabel::Text(Key::$label), $mac, $other)
    };
}

static GENERAL_SHORTCUTS: &[Shortcut] = &[
    shortcut_key!(SettingsGeneralCancel, "ESC"),
    shortcut_key!(SettingsGeneralShortcutQuickSearch, "⌘K", "Ctrl+K"),
    shortcut_key!(SettingsGeneralShortcutNewPage, "⌘N", "Ctrl+N"),
    shortcut_key!(SettingsGeneralShortcutSettings, "⌘,", "Ctrl+,"),
    shortcut_key!(SettingsGeneralShortcutToggleSidebar, "⌘/", "Ctrl+/"),
    shortcut_key!(SettingsGeneralShortcutGoBack, "⌘[", "Ctrl+["),
    shortcut_key!(SettingsGeneralShortcutGoForward, "⌘]", "Ctrl+]"),
    shortcut_key!(
        SettingsGeneralShortcutCopyPrivateLink,
        "⌘⇧C",
        "Ctrl+Shift+C"
    ),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(SettingsGeneralShortcutNewTab, "⌘T", "Ctrl+T"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(SettingsGeneralShortcutNewWindow, "⌘⇧N", "Ctrl+Shift+N"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(SettingsGeneralShortcutCloseView, "⌘W", "Ctrl+W"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(
        SettingsGeneralShortcutReopenClosedTab,
        "⌘⇧T",
        "Ctrl+Shift+T"
    ),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(SettingsGeneralShortcutNextTab, "⌃Tab / ⌘⌥]", "Ctrl+Tab"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(
        SettingsGeneralShortcutPreviousTab,
        "⌃⇧Tab / ⌘⌥[",
        "Ctrl+Shift+Tab"
    ),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(SettingsGeneralShortcutSwitchToTab, "⌘1–9", "Ctrl+1–9"),
];

static PAGE_SHORTCUTS: &[Shortcut] = &[
    shortcut_key!(SettingsGeneralShortcutSelectAll, "⌘A", "Ctrl+A"),
    shortcut_key!(SettingsGeneralShortcutUndo, "⌘Z", "Ctrl+Z"),
    shortcut_key!(SettingsGeneralShortcutRedo, "⌘⇧Z", "Ctrl+Y"),
    shortcut_key!(SettingsGeneralShortcutFind, "⌘F", "Ctrl+F"),
    shortcut_key!(SettingsGeneralShortcutReplace, "⌘⌥F", "Ctrl+H"),
    shortcut_key!(SettingsGeneralShortcutBold, "⌘B", "Ctrl+B"),
    shortcut_key!(SettingsGeneralShortcutItalic, "⌘I", "Ctrl+I"),
    shortcut_key!(SettingsGeneralShortcutUnderline, "⌘U", "Ctrl+U"),
    shortcut_key!(SettingsGeneralShortcutStrikethrough, "⌘⇧S", "Ctrl+Shift+S"),
    shortcut_key!(SettingsGeneralShortcutInlineCode, "⌘E", "Ctrl+E"),
    shortcut_key!(SettingsGeneralShortcutCodeBlock, "⌘⌥C", "Ctrl+Alt+C"),
    shortcut_key!(SettingsGeneralShortcutLink, "⌘K", "Ctrl+K"),
    shortcut_key!(SettingsGeneralShortcutBodyText, "⌘⌥0", "Ctrl+Shift+0"),
    (ShortcutLabel::Heading("1"), "⌘⌥1", "Ctrl+Shift+1"),
    (ShortcutLabel::Heading("2"), "⌘⌥2", "Ctrl+Shift+2"),
    (ShortcutLabel::Heading("3"), "⌘⌥3", "Ctrl+Shift+3"),
    (ShortcutLabel::Heading("4"), "⌘⌥4", "Ctrl+Shift+4"),
    (ShortcutLabel::Heading("5"), "⌘⌥5", "Ctrl+Shift+5"),
    (ShortcutLabel::Heading("6"), "⌘⌥6", "Ctrl+Shift+6"),
    shortcut_key!(SettingsGeneralShortcutBulletedList, "⌘⌥8", "Ctrl+Shift+8"),
    shortcut_key!(SettingsGeneralShortcutNumberedList, "⌘⌥9", "Ctrl+Shift+9"),
    shortcut_key!(SettingsGeneralShortcutDivider, "⌘⌥D", "Ctrl+Shift+D"),
    shortcut_key!(SettingsGeneralShortcutIncreaseIndent, "Tab"),
    shortcut_key!(SettingsGeneralShortcutReduceIndent, "⇧Tab", "Shift+Tab"),
    shortcut_key!(SettingsGeneralShortcutAlignLeft, "⌘⇧L", "Ctrl+Shift+L"),
    shortcut_key!(SettingsGeneralShortcutAlignCenter, "⌘⇧E", "Ctrl+Shift+E"),
    shortcut_key!(SettingsGeneralShortcutAlignRight, "⌘⇧R", "Ctrl+Shift+R"),
    shortcut_key!(SettingsGeneralShortcutMoveBlockUp, "⌘⌥↑", "Ctrl+Alt+↑"),
    shortcut_key!(SettingsGeneralShortcutMoveBlockDown, "⌘⌥↓", "Ctrl+Alt+↓"),
    shortcut_key!(SettingsGeneralShortcutSwitchToEdgeless, "⌥S", "Alt+S"),
];

static EDGELESS_SHORTCUTS: &[Shortcut] = &[
    shortcut_key!(SettingsGeneralShortcutSelectAll, "⌘A", "Ctrl+A"),
    shortcut_key!(SettingsGeneralShortcutUndo, "⌘Z", "Ctrl+Z"),
    shortcut_key!(SettingsGeneralShortcutRedo, "⌘⇧Z", "Ctrl+Y"),
    shortcut_key!(SettingsGeneralShortcutFind, "⌘F", "Ctrl+F"),
    shortcut_key!(SettingsGeneralShortcutZoomIn, "⌘+", "Ctrl++"),
    shortcut_key!(SettingsGeneralShortcutZoomOut, "⌘-", "Ctrl+-"),
    shortcut_key!(SettingsGeneralShortcutZoom100, "⌥0", "Alt+0"),
    shortcut_key!(SettingsGeneralShortcutZoomFit, "⌥1", "Alt+1"),
    shortcut_key!(SettingsGeneralShortcutZoomSelection, "⌥2", "Alt+2"),
    shortcut_key!(SettingsGeneralShortcutSelect, "V"),
    shortcut_key!(SettingsGeneralShortcutText, "T"),
    shortcut_key!(SettingsGeneralShortcutShape, "S"),
    shortcut_key!(SettingsGeneralShortcutConnector, "C"),
    shortcut_key!(SettingsGeneralShortcutPen, "P"),
    shortcut_key!(SettingsGeneralShortcutHighlighter, "⇧P", "Shift+P"),
    shortcut_key!(SettingsGeneralShortcutEraser, "E"),
    shortcut_key!(SettingsGeneralShortcutHand, "H"),
    shortcut_key!(SettingsGeneralShortcutNote, "N"),
    shortcut_key!(SettingsGeneralShortcutFrame, "F"),
    shortcut_key!(SettingsGeneralShortcutBringForward, "]"),
    shortcut_key!(SettingsGeneralShortcutSendBackward, "["),
    shortcut_key!(SettingsGeneralShortcutSwitchToPage, "⌥S", "Alt+S"),
    shortcut_key!(SettingsGeneralShortcutGroup, "⌘G", "Ctrl+G"),
    shortcut_key!(SettingsGeneralShortcutUngroup, "⌘⇧G", "Ctrl+Shift+G"),
];

static MARKDOWN_SHORTCUTS: &[Shortcut] = &[
    shortcut_key!(SettingsGeneralShortcutBold, "**Text**"),
    shortcut_key!(SettingsGeneralShortcutItalic, "*Text*"),
    shortcut_key!(SettingsGeneralShortcutUnderline, "~Text~"),
    shortcut_key!(SettingsGeneralShortcutStrikethrough, "~~Text~~"),
    shortcut_key!(SettingsGeneralShortcutDivider, "***"),
    shortcut_key!(SettingsGeneralShortcutInlineCode, "`Text`"),
    shortcut_key!(SettingsGeneralShortcutCodeBlock, "``` Space"),
    shortcut_key!(SettingsGeneralShortcutInlineEquation, "$$Text$$"),
    shortcut_key!(SettingsGeneralShortcutQuote, "> Space"),
    shortcut_key!(SettingsGeneralShortcutBulletedList, "- Space"),
    shortcut_key!(SettingsGeneralShortcutNumberedList, "1. Space"),
    shortcut_key!(SettingsGeneralShortcutTodoList, "[] Space"),
    (ShortcutLabel::Heading("1"), "# Text", "# Text"),
    (ShortcutLabel::Heading("2"), "## Text", "## Text"),
    (ShortcutLabel::Heading("3"), "### Text", "### Text"),
    (ShortcutLabel::Heading("4"), "#### Text", "#### Text"),
    (ShortcutLabel::Heading("5"), "##### Text", "##### Text"),
    (ShortcutLabel::Heading("6"), "###### Text", "###### Text"),
];

pub(super) fn shortcut_groups(locale: Locale) -> [(&'static str, &'static [Shortcut]); 4] {
    [
        (
            Key::SettingsGeneralEditorGeneralSection.t(locale),
            GENERAL_SHORTCUTS,
        ),
        (Key::SettingsGeneralModePage.t(locale), PAGE_SHORTCUTS),
        (
            Key::SettingsGeneralModeEdgeless.t(locale),
            EDGELESS_SHORTCUTS,
        ),
        (
            Key::SettingsGeneralShortcutsMarkdownSection.t(locale),
            MARKDOWN_SHORTCUTS,
        ),
    ]
}

fn chord_keys(mut chord: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if chord.is_empty() {
            return None;
        }
        for modifier in ["⌘", "⌥", "⌃", "⇧", "Ctrl+", "Alt+", "Shift+"] {
            if let Some(rest) = chord.strip_prefix(modifier) {
                chord = rest;
                return Some(modifier.trim_end_matches('+'));
            }
        }
        Some(std::mem::take(&mut chord))
    })
}

pub(super) fn shortcuts(
    mac: bool,
    locale: Locale,
    palette: DesktopPalette,
    mode: ui_tokens::ThemeMode,
) -> Vec<Div> {
    let bg = crate::rgba_to_hsla(crate::theme_tokens_for(mode).background_tertiary);
    let keycap = |label: &str| {
        div()
            .min_w(px(24.0))
            .h(px(20.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .px(px(6.0))
            .bg(bg)
            .text_size(px(12.0))
            .line_height(px(20.0))
            .child(SharedString::from(label.to_owned()))
    };
    shortcut_groups(locale)
        .into_iter()
        .map(|(title, rows)| {
            let rows = rows.iter().map(|&(label, mac_chord, other_chord)| {
                let chord = if mac { mac_chord } else { other_chord };
                let mut keys = div().flex().items_center().gap(px(2.0)).flex_shrink(0.0);
                for (index, alternative) in chord.split(" / ").enumerate() {
                    if index > 0 {
                        keys = keys.child(div().px(px(3.0)).child("/"));
                    }
                    keys = keys.children(
                        chord_keys(alternative)
                            .flat_map(str::split_whitespace)
                            .map(keycap),
                    );
                }
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .min_h(px(32.0))
                    .gap(px(8.0))
                    .child(div().min_w_0().child(label.text(locale)))
                    .child(keys)
            });
            list_section(Some(title), rows, palette)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ui_i18n::Locale;

    use super::{chord_keys, shortcut_groups};

    #[test]
    fn keycaps_keep_named_keys_and_literal_punctuation_together() {
        for (chord, expected) in [
            ("⌘⌥F", &["⌘", "⌥", "F"][..]),
            ("⌃⇧Tab", &["⌃", "⇧", "Tab"][..]),
            ("Ctrl++", &["Ctrl", "+"][..]),
            ("Ctrl+/", &["Ctrl", "/"][..]),
            ("⌘1–9", &["⌘", "1–9"][..]),
        ] {
            assert_eq!(chord_keys(chord).collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn shortcuts_table_covers_four_groups_with_platform_modifiers() {
        let locale = Locale::En;
        let groups = shortcut_groups(locale);
        let titles = groups.map(|(title, _)| title);
        assert_eq!(titles, ["General", "Page", "Edgeless", "Markdown syntax"]);

        let find = |mac: bool, group: &str, label: &str| {
            groups
                .iter()
                .find(|(g, _)| *g == group)
                .and_then(|(_, rows)| {
                    rows.iter()
                        .find(|(text, ..)| text.text(locale).as_ref() == label)
                })
                .map(|&(_, mac_chord, other_chord)| if mac { mac_chord } else { other_chord })
                .unwrap_or_else(|| panic!("missing {group}/{label}"))
        };
        assert_eq!(find(true, "General", "Settings"), "⌘,");
        assert_eq!(find(false, "General", "Settings"), "Ctrl+,");
        assert_eq!(find(true, "General", "New doc"), "⌘N");
        assert_eq!(find(false, "General", "New doc"), "Ctrl+N");
        assert_eq!(find(true, "General", "Copy private link"), "⌘⇧C");
        assert_eq!(find(false, "General", "Copy private link"), "Ctrl+Shift+C");
        #[cfg(not(target_arch = "wasm32"))]
        {
            assert_eq!(find(true, "General", "New window"), "⌘⇧N");
            assert_eq!(find(false, "General", "New window"), "Ctrl+Shift+N");
        }
        assert_eq!(find(true, "General", "New tab"), "⌘T");
        assert_eq!(find(false, "General", "New tab"), "Ctrl+T");
        assert_eq!(find(true, "General", "Next tab"), "⌃Tab / ⌘⌥]");
        assert_eq!(find(false, "General", "Next tab"), "Ctrl+Tab");
        assert_eq!(find(true, "Page", "Select all"), "⌘A");
        assert_eq!(find(false, "Page", "Select all"), "Ctrl+A");
        assert_eq!(find(true, "Page", "Find"), "⌘F");
        assert_eq!(find(false, "Page", "Find"), "Ctrl+F");
        assert_eq!(find(true, "Page", "Replace"), "⌘⌥F");
        assert_eq!(find(false, "Page", "Replace"), "Ctrl+H");
        assert_eq!(find(true, "Page", "Redo"), "⌘⇧Z");
        assert_eq!(find(false, "Page", "Redo"), "Ctrl+Y");
        assert_eq!(find(true, "Page", "Heading 1"), "⌘⌥1");
        assert_eq!(find(false, "Page", "Heading 1"), "Ctrl+Shift+1");
        assert_eq!(find(true, "Page", "Divider"), "⌘⌥D");
        assert_eq!(find(false, "Page", "Divider"), "Ctrl+Shift+D");
        assert_eq!(find(true, "Edgeless", "Redo"), "⌘⇧Z");
        assert_eq!(find(false, "Edgeless", "Redo"), "Ctrl+Y");
        assert_eq!(find(true, "Edgeless", "Find"), "⌘F");
        assert_eq!(find(true, "Edgeless", "Highlighter"), "⇧P");
        assert_eq!(find(false, "Edgeless", "Highlighter"), "Shift+P");
        assert_eq!(find(true, "Edgeless", "Eraser"), "E");
        assert_eq!(find(true, "Markdown syntax", "Heading 1"), "# Text");
        assert_eq!(find(true, "Markdown syntax", "Quote"), "> Space");
        assert_eq!(find(true, "Markdown syntax", "Bulleted list"), "- Space");
        assert_eq!(find(true, "Markdown syntax", "Numbered list"), "1. Space");
        assert_eq!(find(true, "Markdown syntax", "To-do list"), "[] Space");
        assert_eq!(find(true, "Markdown syntax", "Inline equation"), "$$Text$$");

        // Check each group title and shortcut label in zh-Hans.
        let zh = Locale::ZhHans;
        let zh_groups = shortcut_groups(zh);
        let zh_titles = zh_groups.map(|(title, _)| title);
        assert_eq!(zh_titles, ["通用", "页面", "无界画布", "Markdown 语法"]);
        for ((en_title, en_rows), (zh_title, zh_rows)) in groups.iter().zip(zh_groups.iter()) {
            assert_ne!(zh_title, en_title);
            assert_eq!(zh_rows.len(), en_rows.len());
            for (&(en_label, ..), &(zh_label, ..)) in en_rows.iter().zip(zh_rows.iter()) {
                let en_label = en_label.text(locale);
                let zh_label = zh_label.text(zh);
                assert_ne!(
                    zh_label, en_label,
                    "untranslated shortcut label under zh-Hans/{zh_title}: {en_label}"
                );
            }
        }
    }
}
