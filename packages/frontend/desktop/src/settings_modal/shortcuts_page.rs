//! Audited keyboard shortcuts reference matching active desktop and editor bindings.

use ui::{Div, ParentElement, SharedString, Styled, div, px};

use super::{controls::section, i18n::SettingsStrings};
use crate::{DesktopFlexExt, DesktopPalette};

#[derive(Clone, Copy)]
pub(super) enum ShortcutLabel {
    Text(fn(&SettingsStrings) -> &'static str),
    Heading(&'static str),
}

impl ShortcutLabel {
    pub(super) fn text(self, strings: &SettingsStrings) -> SharedString {
        match self {
            Self::Text(get) => SharedString::new_static(get(strings)),
            Self::Heading(number) => strings
                .shortcut_heading_template
                .replace("{{number}}", number)
                .into(),
        }
    }
}

pub(super) type Shortcut = (ShortcutLabel, &'static str, &'static str);

macro_rules! shortcut_key {
    ($label:ident, $key:literal) => {
        shortcut_key!($label, $key, $key)
    };
    ($label:ident, $mac:literal, $other:literal) => {
        (ShortcutLabel::Text(|t| t.$label), $mac, $other)
    };
}

static GENERAL_SHORTCUTS: &[Shortcut] = &[
    shortcut_key!(cancel, "ESC"),
    shortcut_key!(shortcut_quick_search, "⌘K", "Ctrl+K"),
    shortcut_key!(shortcut_new_page, "⌘N", "Ctrl+N"),
    shortcut_key!(shortcut_settings, "⌘,", "Ctrl+,"),
    shortcut_key!(shortcut_toggle_sidebar, "⌘/", "Ctrl+/"),
    shortcut_key!(shortcut_go_back, "⌘[", "Ctrl+["),
    shortcut_key!(shortcut_go_forward, "⌘]", "Ctrl+]"),
    shortcut_key!(shortcut_copy_private_link, "⌘⇧C", "Ctrl+Shift+C"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(shortcut_new_tab, "⌘T", "Ctrl+T"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(shortcut_new_window, "⌘⇧N", "Ctrl+Shift+N"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(shortcut_close_view, "⌘W", "Ctrl+W"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(shortcut_reopen_closed_tab, "⌘⇧T", "Ctrl+Shift+T"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(shortcut_next_tab, "⌃Tab / ⌘⌥]", "Ctrl+Tab"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(shortcut_previous_tab, "⌃⇧Tab / ⌘⌥[", "Ctrl+Shift+Tab"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(shortcut_switch_to_tab, "⌘1–9", "Ctrl+1–9"),
];

static PAGE_SHORTCUTS: &[Shortcut] = &[
    shortcut_key!(shortcut_select_all, "⌘A", "Ctrl+A"),
    shortcut_key!(shortcut_undo, "⌘Z", "Ctrl+Z"),
    shortcut_key!(shortcut_redo, "⌘⇧Z", "Ctrl+Y"),
    shortcut_key!(shortcut_find, "⌘F", "Ctrl+F"),
    shortcut_key!(shortcut_replace, "⌘⌥F", "Ctrl+H"),
    shortcut_key!(shortcut_bold, "⌘B", "Ctrl+B"),
    shortcut_key!(shortcut_italic, "⌘I", "Ctrl+I"),
    shortcut_key!(shortcut_underline, "⌘U", "Ctrl+U"),
    shortcut_key!(shortcut_strikethrough, "⌘⇧S", "Ctrl+Shift+S"),
    shortcut_key!(shortcut_inline_code, "⌘E", "Ctrl+E"),
    shortcut_key!(shortcut_code_block, "⌘⌥C", "Ctrl+Alt+C"),
    shortcut_key!(shortcut_link, "⌘K", "Ctrl+K"),
    shortcut_key!(shortcut_body_text, "⌘⌥0", "Ctrl+Shift+0"),
    (ShortcutLabel::Heading("1"), "⌘⌥1", "Ctrl+Shift+1"),
    (ShortcutLabel::Heading("2"), "⌘⌥2", "Ctrl+Shift+2"),
    (ShortcutLabel::Heading("3"), "⌘⌥3", "Ctrl+Shift+3"),
    (ShortcutLabel::Heading("4"), "⌘⌥4", "Ctrl+Shift+4"),
    (ShortcutLabel::Heading("5"), "⌘⌥5", "Ctrl+Shift+5"),
    (ShortcutLabel::Heading("6"), "⌘⌥6", "Ctrl+Shift+6"),
    shortcut_key!(shortcut_bulleted_list, "⌘⌥8", "Ctrl+Shift+8"),
    shortcut_key!(shortcut_numbered_list, "⌘⌥9", "Ctrl+Shift+9"),
    shortcut_key!(shortcut_divider, "⌘⌥D", "Ctrl+Shift+D"),
    shortcut_key!(shortcut_increase_indent, "Tab"),
    shortcut_key!(shortcut_reduce_indent, "⇧Tab", "Shift+Tab"),
    shortcut_key!(shortcut_align_left, "⌘⇧L", "Ctrl+Shift+L"),
    shortcut_key!(shortcut_align_center, "⌘⇧E", "Ctrl+Shift+E"),
    shortcut_key!(shortcut_align_right, "⌘⇧R", "Ctrl+Shift+R"),
    shortcut_key!(shortcut_move_block_up, "⌘⌥↑", "Ctrl+Alt+↑"),
    shortcut_key!(shortcut_move_block_down, "⌘⌥↓", "Ctrl+Alt+↓"),
    shortcut_key!(shortcut_switch_to_edgeless, "⌥S", "Alt+S"),
];

static EDGELESS_SHORTCUTS: &[Shortcut] = &[
    shortcut_key!(shortcut_select_all, "⌘A", "Ctrl+A"),
    shortcut_key!(shortcut_undo, "⌘Z", "Ctrl+Z"),
    shortcut_key!(shortcut_redo, "⌘⇧Z", "Ctrl+Y"),
    shortcut_key!(shortcut_find, "⌘F", "Ctrl+F"),
    shortcut_key!(shortcut_zoom_in, "⌘+", "Ctrl++"),
    shortcut_key!(shortcut_zoom_out, "⌘-", "Ctrl+-"),
    shortcut_key!(shortcut_zoom_100, "⌥0", "Alt+0"),
    shortcut_key!(shortcut_zoom_fit, "⌥1", "Alt+1"),
    shortcut_key!(shortcut_zoom_selection, "⌥2", "Alt+2"),
    shortcut_key!(shortcut_select, "V"),
    shortcut_key!(shortcut_text, "T"),
    shortcut_key!(shortcut_shape, "S"),
    shortcut_key!(shortcut_connector, "C"),
    shortcut_key!(shortcut_pen, "P"),
    shortcut_key!(shortcut_highlighter, "⇧P", "Shift+P"),
    shortcut_key!(shortcut_eraser, "E"),
    shortcut_key!(shortcut_hand, "H"),
    shortcut_key!(shortcut_note, "N"),
    shortcut_key!(shortcut_frame, "F"),
    shortcut_key!(shortcut_bring_forward, "]"),
    shortcut_key!(shortcut_send_backward, "["),
    shortcut_key!(shortcut_switch_to_page, "⌥S", "Alt+S"),
    shortcut_key!(shortcut_group, "⌘G", "Ctrl+G"),
    shortcut_key!(shortcut_ungroup, "⌘⇧G", "Ctrl+Shift+G"),
];

static MARKDOWN_SHORTCUTS: &[Shortcut] = &[
    shortcut_key!(shortcut_bold, "**Text**"),
    shortcut_key!(shortcut_italic, "*Text*"),
    shortcut_key!(shortcut_underline, "~Text~"),
    shortcut_key!(shortcut_strikethrough, "~~Text~~"),
    shortcut_key!(shortcut_divider, "***"),
    shortcut_key!(shortcut_inline_code, "`Text`"),
    shortcut_key!(shortcut_code_block, "``` Space"),
    shortcut_key!(shortcut_inline_equation, "$$Text$$"),
    shortcut_key!(shortcut_quote, "> Space"),
    shortcut_key!(shortcut_bulleted_list, "- Space"),
    shortcut_key!(shortcut_numbered_list, "1. Space"),
    shortcut_key!(shortcut_todo_list, "[] Space"),
    (ShortcutLabel::Heading("1"), "# Text", "# Text"),
    (ShortcutLabel::Heading("2"), "## Text", "## Text"),
    (ShortcutLabel::Heading("3"), "### Text", "### Text"),
    (ShortcutLabel::Heading("4"), "#### Text", "#### Text"),
    (ShortcutLabel::Heading("5"), "##### Text", "##### Text"),
    (ShortcutLabel::Heading("6"), "###### Text", "###### Text"),
];

pub(super) fn shortcut_groups(t: &SettingsStrings) -> [(&'static str, &'static [Shortcut]); 4] {
    [
        (t.editor_general_section, GENERAL_SHORTCUTS),
        (t.mode_page, PAGE_SHORTCUTS),
        (t.mode_edgeless, EDGELESS_SHORTCUTS),
        (t.shortcuts_markdown_section, MARKDOWN_SHORTCUTS),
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
    t: &SettingsStrings,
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
    shortcut_groups(t)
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
                    .child(div().min_w_0().child(label.text(t)))
                    .child(keys)
            });
            section(Some(title), rows, palette)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{chord_keys, shortcut_groups};
    use crate::settings_modal::i18n::strings_for;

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
        let en = strings_for("en");
        let groups = shortcut_groups(en);
        let titles = groups.map(|(title, _)| title);
        assert_eq!(titles, ["General", "Page", "Edgeless", "Markdown syntax"]);

        let find = |mac: bool, group: &str, label: &str| {
            groups
                .iter()
                .find(|(g, _)| *g == group)
                .and_then(|(_, rows)| {
                    rows.iter()
                        .find(|(text, ..)| text.text(en).as_ref() == label)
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
        let zh = strings_for("zh-Hans");
        let zh_groups = shortcut_groups(zh);
        let zh_titles = zh_groups.map(|(title, _)| title);
        assert_eq!(zh_titles, ["通用", "页面", "无界画布", "Markdown 语法"]);
        for ((en_title, en_rows), (zh_title, zh_rows)) in groups.iter().zip(zh_groups.iter()) {
            assert_ne!(zh_title, en_title);
            assert_eq!(zh_rows.len(), en_rows.len());
            for (&(en_label, ..), &(zh_label, ..)) in en_rows.iter().zip(zh_rows.iter()) {
                let en_label = en_label.text(en);
                let zh_label = zh_label.text(zh);
                assert_ne!(
                    zh_label, en_label,
                    "untranslated shortcut label under zh-Hans/{zh_title}: {en_label}"
                );
            }
        }
    }
}
