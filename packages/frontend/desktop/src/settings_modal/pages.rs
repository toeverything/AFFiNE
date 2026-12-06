//! Settings category pages rendered inside `SettingsModal`.

use std::rc::Rc;

use affine_store::directory::DocMode;
use playground::EditorFontStyle::{Mono, Sans, Serif};
use ui::{
    App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};
use ui_tokens::icons;

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, control_row, control_section, description_text, picker, section},
    i18n::{SettingsStrings, strings_for},
    new_doc_default_mode,
};
use crate::{DesktopFlexExt, DesktopPalette, state::ThemePreference};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Appearance,
    Account,
    Editor,
    Shortcuts,
    Preference,
    Properties,
    Members,
    Storage,
    About,
}

impl Page {
    pub(super) const ALL: [Self; 8] = [
        Self::Account,
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
        Self::Preference,
        Self::Properties,
        Self::Storage,
        Self::About,
    ];
    pub(super) const ALL_CLOUD: [Self; 9] = [
        Self::Account,
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
        Self::Preference,
        Self::Properties,
        Self::Members,
        Self::Storage,
        Self::About,
    ];
    pub(super) const GENERAL: [Self; 4] = [
        Self::Account,
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
    ];
    pub(super) const WORKSPACE: [Self; 3] = [Self::Preference, Self::Properties, Self::Storage];
    pub(super) const WORKSPACE_CLOUD: [Self; 4] = [
        Self::Preference,
        Self::Properties,
        Self::Members,
        Self::Storage,
    ];

    pub(super) fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Account => ("Account", "desktop.settings.account"),
            Self::Appearance => ("Appearance", "desktop.settings.appearance"),
            Self::Editor => ("Editor", "desktop.settings.editor"),
            Self::Shortcuts => ("Shortcuts", "desktop.settings.shortcuts"),
            Self::Preference => ("Preference", "desktop.settings.preference"),
            Self::Properties => ("Properties", "desktop.settings.properties"),
            Self::Members => ("Members", "desktop.settings.members"),
            Self::Storage => ("Storage", "desktop.settings.storage"),
            Self::About => ("About", "desktop.settings.about"),
        }
    }

    pub(super) fn id(self) -> &'static str {
        self.labels().1
    }

    pub(super) fn nav_label(self, t: &SettingsStrings) -> &'static str {
        match self {
            Self::Account => t.account[0],
            Self::Appearance => t.nav_appearance,
            Self::Editor => t.nav_editor,
            Self::Shortcuts => t.nav_shortcuts,
            Self::Preference => t.nav_preference,
            Self::Properties => t.nav_properties,
            Self::Members => t.nav_members,
            Self::Storage => t.nav_storage,
            Self::About => t.nav_about,
        }
    }

    #[cfg(test)]
    pub(super) fn title_id(self) -> String {
        format!("{}.title", self.id())
    }

    pub(super) fn icon(self) -> &'static icons::IconDef {
        match self {
            Self::Account => &icons::INFORMATION,
            Self::Appearance => &icons::BRUSH,
            Self::Editor => &icons::PEN,
            Self::Shortcuts => &icons::KEYBOARD,
            Self::Preference => &icons::PAGE,
            Self::Properties => &icons::TAG,
            Self::Members => &icons::GROUPING,
            Self::Storage => &icons::ATTACHMENT,
            Self::About => &icons::INFORMATION,
        }
    }
}

impl SettingsModal {
    pub(super) fn render_page(
        &self,
        page: Page,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> impl IntoElement + use<> {
        use DocMode::{Edgeless, Page as PageMode};
        let palette = self.palette;
        let t = strings_for(&self.shell.read(app).state().display_language);
        let (title, description, sections) = match page {
            Page::Account => (
                t.account[0],
                t.account[1],
                self.account_sections(t, stops, window, app),
            ),
            Page::Appearance => (
                t.appearance_title,
                t.appearance_desc,
                self.appearance(t, stacked, stops, window, app),
            ),
            Page::Editor => {
                let default_mode = new_doc_default_mode(self.shell.read(app).state());
                let font_style = self.shell.read(app).state().editor_font.style;
                let font_size = self.shell.read(app).state().editor_font.size();
                let full_width = self.shell.read(app).state().full_width_layout();
                (
                    t.editor_title,
                    t.editor_desc,
                    vec![
                        section(
                            Some(t.editor_general_section),
                            [
                                control_row(
                                    t.new_doc_default_mode,
                                    t.new_doc_default_mode_desc,
                                    picker(
                                        &self.shell,
                                        palette,
                                        [
                                            ("desktop.settings.mode.page", t.mode_page, PageMode),
                                            (
                                                "desktop.settings.mode.edgeless",
                                                t.mode_edgeless,
                                                Edgeless,
                                            ),
                                        ],
                                        default_mode,
                                        |state, mode| state.default_doc_mode = mode,
                                        stops,
                                        window,
                                        app,
                                    ),
                                    stacked,
                                    palette,
                                ),
                                control_row(
                                    t.font_style,
                                    t.font_style_desc,
                                    picker(
                                        &self.shell,
                                        palette,
                                        [
                                            ("desktop.settings.font.sans", "Sans", Sans),
                                            ("desktop.settings.font.serif", "Serif", Serif),
                                            ("desktop.settings.font.mono", "Mono", Mono),
                                        ],
                                        font_style,
                                        |state, style| state.editor_font.style = style,
                                        stops,
                                        window,
                                        app,
                                    ),
                                    stacked,
                                    palette,
                                ),
                                control_row(
                                    t.font_size,
                                    t.font_size_desc,
                                    super::font_size::slider(
                                        &self.shell,
                                        font_size,
                                        palette,
                                        stops,
                                        window,
                                        app,
                                    ),
                                    stacked,
                                    palette,
                                ),
                            ],
                            palette,
                        ),
                        control_section(
                            t.page_section,
                            t.default_page_width,
                            t.default_page_width_desc,
                            picker(
                                &self.shell,
                                palette,
                                [
                                    (
                                        "desktop.settings.page_width.standard",
                                        t.page_width_standard,
                                        false,
                                    ),
                                    ("desktop.settings.page_width.full", t.page_width_full, true),
                                ],
                                full_width,
                                crate::DesktopAppState::set_full_width_layout,
                                stops,
                                window,
                                app,
                            ),
                            stacked,
                            palette,
                        ),
                    ],
                )
            }
            Page::Shortcuts => (
                t.shortcuts_title,
                t.shortcuts_desc,
                shortcuts(app.platform_info().is_mac(), t, palette),
            ),
            Page::Preference => (
                t.preference_title,
                t.preference_desc,
                self.workspace_preference_sections(stacked, stops, window, app),
            ),
            Page::Properties => (
                t.properties_title,
                t.properties_desc,
                self.workspace_properties_sections(stops, window, app),
            ),
            Page::Members => (
                "Members",
                "Invite collaborators, manage roles, and control workspace access",
                self.workspace_members_sections(stops, window, app),
            ),
            Page::Storage => (
                t.storage_title,
                t.storage_desc,
                self.workspace_storage_sections(stacked, stops, window, app),
            ),
            Page::About => {
                let rows = [("app", "AFFiNE"), ("editor", t.editor_version)];
                let versions =
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(25.0))
                        .children(rows.into_iter().map(|(id, name)| {
                            setting_row(name, APP_VERSION, palette)
                                .snapshot(
                                    ui::snap_id!("desktop.settings.about.version.{id}"),
                                    Some(MODAL_ID),
                                )
                                .snapshot_text(ui::snap_id!("{name}\n{APP_VERSION}"))
                        }));
                (
                    t.about_title,
                    t.about_desc,
                    vec![section(Some(t.version_section), [versions], palette)],
                )
            }
        };
        let mut content = div().w_full();
        content.style().max_size.width = Some(px(560.0).into());
        let title = div()
            .snapshot(ui::snap_id!("{}.title", page.id()), Some(MODAL_ID))
            .snapshot_text(title)
            .text_size(px(16.0))
            .line_height(px(24.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(title);
        let header = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(title)
            .child(description_text(description, palette));
        content
            .text_size(px(14.0))
            .line_height(px(22.0))
            .flex()
            .flex_col()
            .gap(px(24.0))
            .child(header)
            .children(sections)
    }

    fn appearance(
        &self,
        t: &SettingsStrings,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        use ThemePreference::{Dark, Light, System};
        let palette = self.palette;
        let mode = self.shell.read(app).state().theme;
        let scheme = [
            ("desktop.settings.theme.light", t.theme_light, Light),
            ("desktop.settings.theme.dark", t.theme_dark, Dark),
            ("desktop.settings.theme.system", t.theme_system, System),
        ];
        let scheme = picker(
            &self.shell,
            palette,
            scheme,
            self.pref,
            |state, pref| state.set_theme_preference(pref),
            stops,
            window,
            app,
        );
        let rows = div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(control_row(
                t.color_scheme,
                t.color_scheme_desc,
                scheme,
                stacked,
                palette,
            ))
            .child(control_row(
                t.display_language,
                t.display_language_desc,
                super::language::selector(&self.shell, palette, mode, stops, window, app),
                stacked,
                palette,
            ));
        let show_linked = self
            .shell
            .read(app)
            .state()
            .sidebar
            .show_linked_doc_in_sidebar();
        let shell = self.shell.downgrade();
        let show_linked = super::template_picker::toggle_switch(
            "desktop.settings.appearance.show_linked_doc",
            show_linked,
            false,
            palette,
            stops,
            window,
            app,
            Rc::new(move |show, app| {
                let _ = shell.update(app, |view, cx| {
                    view.state.sidebar.set_show_linked_doc_in_sidebar(show);
                    cx.notify();
                });
            }),
        );
        vec![
            section(Some(t.theme_section), [rows], palette),
            control_section(
                t.sidebar_section,
                t.show_linked_doc,
                t.show_linked_doc_desc,
                show_linked,
                stacked,
                palette,
            ),
        ]
    }
}

/// The web `0.27.5` build that this shell matches. The web app reports its package version as
/// both the app version and the editor version.
const APP_VERSION: &str = "0.27.5";

/// A web `SettingRow` without a control: a 14px semibold name over a 12px secondary description.
pub(super) fn setting_row(
    name: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    palette: DesktopPalette,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(name.into()))
        .child(
            div()
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(palette.text_secondary)
                .child(desc.into()),
        )
}

#[derive(Clone, Copy)]
enum ShortcutLabel {
    Text(fn(&SettingsStrings) -> &'static str),
    Heading(&'static str),
}

impl ShortcutLabel {
    fn text(self, strings: &SettingsStrings) -> SharedString {
        match self {
            Self::Text(get) => SharedString::new_static(get(strings)),
            Self::Heading(number) => strings
                .shortcut_heading_template
                .replace("{{number}}", number)
                .into(),
        }
    }
}

type Shortcut = (ShortcutLabel, &'static str, &'static str);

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
    shortcut_key!(shortcut_toggle_sidebar, "⌘/", "Ctrl+/"),
    shortcut_key!(shortcut_go_back, "⌘[", "Ctrl+["),
    shortcut_key!(shortcut_go_forward, "⌘]", "Ctrl+]"),
    shortcut_key!(shortcut_copy_private_link, "⌘⇧C", "Ctrl+Shift+C"),
    #[cfg(not(target_arch = "wasm32"))]
    shortcut_key!(shortcut_new_tab, "⌘T", "Ctrl+T"),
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
    shortcut_key!(shortcut_undo, "⌘Z", "Ctrl+Z"),
    shortcut_key!(shortcut_redo, "⌘⇧Z", "Ctrl+Y"),
    shortcut_key!(shortcut_bold, "⌘B", "Ctrl+B"),
    shortcut_key!(shortcut_italic, "⌘I", "Ctrl+I"),
    shortcut_key!(shortcut_underline, "⌘U", "Ctrl+U"),
    shortcut_key!(shortcut_strikethrough, "⌘⇧S", "Ctrl+Shift+S"),
    shortcut_key!(shortcut_inline_code, "⌘E", "Ctrl+E"),
    shortcut_key!(shortcut_code_block, "⌘⌥C", "Ctrl+Alt+C"),
    shortcut_key!(shortcut_link, "⌘K", "Ctrl+K"),
    shortcut_key!(shortcut_quick_search, "⌘K", "Ctrl+K"),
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
    (ShortcutLabel::Heading("1"), "# Text", "# Text"),
    (ShortcutLabel::Heading("2"), "## Text", "## Text"),
    (ShortcutLabel::Heading("3"), "### Text", "### Text"),
    (ShortcutLabel::Heading("4"), "#### Text", "#### Text"),
    (ShortcutLabel::Heading("5"), "##### Text", "##### Text"),
    (ShortcutLabel::Heading("6"), "###### Text", "###### Text"),
];

fn shortcut_groups(t: &SettingsStrings) -> [(&'static str, &'static [Shortcut]); 4] {
    [
        (t.editor_general_section, GENERAL_SHORTCUTS),
        (t.mode_page, PAGE_SHORTCUTS),
        (t.mode_edgeless, EDGELESS_SHORTCUTS),
        (t.shortcuts_markdown_section, MARKDOWN_SHORTCUTS),
    ]
}

fn shortcuts(mac: bool, t: &SettingsStrings, palette: DesktopPalette) -> Vec<Div> {
    let shortcut = |&(label, mac_chord, other_chord): &Shortcut| {
        let chord = if mac { mac_chord } else { other_chord };
        div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(8.0))
            .child(div().min_w_0().child(label.text(t)))
            .child(
                div()
                    .flex_shrink(0.0)
                    .rounded(px(4.0))
                    .px(px(6.0))
                    .bg(palette.bg_pill)
                    .text_size(px(12.0))
                    .child(SharedString::new_static(chord)),
            )
    };
    shortcut_groups(t)
        .into_iter()
        .map(|(title, rows)| section(Some(title), rows.iter().map(shortcut), palette))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::shortcut_groups;
    use crate::settings_modal::i18n::strings_for;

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
        assert_eq!(find(true, "General", "Copy private link"), "⌘⇧C");
        assert_eq!(find(false, "General", "Copy private link"), "Ctrl+Shift+C");
        assert_eq!(find(true, "General", "New tab"), "⌘T");
        assert_eq!(find(false, "General", "New tab"), "Ctrl+T");
        assert_eq!(find(true, "General", "Next tab"), "⌃Tab / ⌘⌥]");
        assert_eq!(find(false, "General", "Next tab"), "Ctrl+Tab");
        assert_eq!(find(true, "Page", "Redo"), "⌘⇧Z");
        assert_eq!(find(false, "Page", "Redo"), "Ctrl+Y");
        assert_eq!(find(true, "Page", "Heading 1"), "⌘⌥1");
        assert_eq!(find(false, "Page", "Heading 1"), "Ctrl+Shift+1");
        assert_eq!(find(true, "Page", "Divider"), "⌘⌥D");
        assert_eq!(find(false, "Page", "Divider"), "Ctrl+Shift+D");
        assert_eq!(find(true, "Edgeless", "Redo"), "⌘⇧Z");
        assert_eq!(find(false, "Edgeless", "Redo"), "Ctrl+Y");
        assert_eq!(find(true, "Markdown syntax", "Heading 1"), "# Text");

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
