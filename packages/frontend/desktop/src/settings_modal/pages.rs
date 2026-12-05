//! Settings category pages rendered inside `SettingsModal`.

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
    pub(super) const GENERAL: [Self; 4] = [
        Self::Account,
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
    ];
    pub(super) const WORKSPACE: [Self; 3] = [Self::Preference, Self::Properties, Self::Storage];

    pub(super) fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Account => ("Account", "desktop.settings.account"),
            Self::Appearance => ("Appearance", "desktop.settings.appearance"),
            Self::Editor => ("Editor", "desktop.settings.editor"),
            Self::Shortcuts => ("Shortcuts", "desktop.settings.shortcuts"),
            Self::Preference => ("Preference", "desktop.settings.preference"),
            Self::Properties => ("Properties", "desktop.settings.properties"),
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
        vec![section(Some(t.theme_section), [rows], palette)]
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

fn shortcut_groups(mac: bool, t: &SettingsStrings) -> Vec<(&'static str, Vec<(String, String)>)> {
    let (command, shift, alt) = if mac {
        ("⌘", "⇧", "⌥")
    } else {
        ("Ctrl+", "Shift+", "Alt+")
    };
    let block_mod = if mac { alt } else { shift };
    let (next_tab, prev_tab) = if mac {
        ("⌃Tab / ⌘⌥]".to_owned(), "⌃⇧Tab / ⌘⌥[".to_owned())
    } else {
        ("Ctrl+Tab".to_owned(), "Ctrl+Shift+Tab".to_owned())
    };
    let heading = |n: u8| {
        t.shortcut_heading_template
            .replace("{{number}}", &n.to_string())
    };
    let mut general = vec![
        (t.cancel.to_owned(), "ESC".to_owned()),
        (t.shortcut_quick_search.to_owned(), format!("{command}K")),
        (t.shortcut_new_page.to_owned(), format!("{command}N")),
        (t.shortcut_toggle_sidebar.to_owned(), format!("{command}/")),
        (t.shortcut_go_back.to_owned(), format!("{command}[")),
        (t.shortcut_go_forward.to_owned(), format!("{command}]")),
        (
            t.shortcut_copy_private_link.to_owned(),
            format!("{command}{shift}C"),
        ),
    ];
    if !cfg!(target_arch = "wasm32") {
        general.extend([
            (t.shortcut_new_tab.to_owned(), format!("{command}T")),
            (t.shortcut_close_view.to_owned(), format!("{command}W")),
            (
                t.shortcut_reopen_closed_tab.to_owned(),
                format!("{command}{shift}T"),
            ),
            (t.shortcut_next_tab.to_owned(), next_tab),
            (t.shortcut_previous_tab.to_owned(), prev_tab),
            (t.shortcut_switch_to_tab.to_owned(), format!("{command}1–9")),
        ]);
    }
    let redo = if mac {
        format!("{command}{shift}Z")
    } else {
        format!("{command}Y")
    };
    let page = vec![
        (t.shortcut_undo.to_owned(), format!("{command}Z")),
        (t.shortcut_redo.to_owned(), redo.clone()),
        (t.shortcut_bold.to_owned(), format!("{command}B")),
        (t.shortcut_italic.to_owned(), format!("{command}I")),
        (t.shortcut_underline.to_owned(), format!("{command}U")),
        (
            t.shortcut_strikethrough.to_owned(),
            format!("{command}{shift}S"),
        ),
        (t.shortcut_inline_code.to_owned(), format!("{command}E")),
        (t.shortcut_code_block.to_owned(), format!("{command}{alt}C")),
        (t.shortcut_link.to_owned(), format!("{command}K")),
        (t.shortcut_quick_search.to_owned(), format!("{command}K")),
        (
            t.shortcut_body_text.to_owned(),
            format!("{command}{block_mod}0"),
        ),
        (heading(1), format!("{command}{block_mod}1")),
        (heading(2), format!("{command}{block_mod}2")),
        (heading(3), format!("{command}{block_mod}3")),
        (heading(4), format!("{command}{block_mod}4")),
        (heading(5), format!("{command}{block_mod}5")),
        (heading(6), format!("{command}{block_mod}6")),
        (
            t.shortcut_bulleted_list.to_owned(),
            format!("{command}{block_mod}8"),
        ),
        (
            t.shortcut_numbered_list.to_owned(),
            format!("{command}{block_mod}9"),
        ),
        (
            t.shortcut_divider.to_owned(),
            format!("{command}{block_mod}D"),
        ),
        (t.shortcut_increase_indent.to_owned(), "Tab".to_owned()),
        (t.shortcut_reduce_indent.to_owned(), format!("{shift}Tab")),
        (
            t.shortcut_align_left.to_owned(),
            format!("{command}{shift}L"),
        ),
        (
            t.shortcut_align_center.to_owned(),
            format!("{command}{shift}E"),
        ),
        (
            t.shortcut_align_right.to_owned(),
            format!("{command}{shift}R"),
        ),
        (
            t.shortcut_move_block_up.to_owned(),
            format!("{command}{alt}↑"),
        ),
        (
            t.shortcut_move_block_down.to_owned(),
            format!("{command}{alt}↓"),
        ),
        (t.shortcut_switch_to_edgeless.to_owned(), format!("{alt}S")),
    ];
    let edgeless = vec![
        (t.shortcut_select_all.to_owned(), format!("{command}A")),
        (t.shortcut_undo.to_owned(), format!("{command}Z")),
        (t.shortcut_redo.to_owned(), redo),
        (t.shortcut_zoom_in.to_owned(), format!("{command}+")),
        (t.shortcut_zoom_out.to_owned(), format!("{command}-")),
        (t.shortcut_zoom_100.to_owned(), format!("{alt}0")),
        (t.shortcut_zoom_fit.to_owned(), format!("{alt}1")),
        (t.shortcut_zoom_selection.to_owned(), format!("{alt}2")),
        (t.shortcut_select.to_owned(), "V".to_owned()),
        (t.shortcut_text.to_owned(), "T".to_owned()),
        (t.shortcut_shape.to_owned(), "S".to_owned()),
        (t.shortcut_connector.to_owned(), "C".to_owned()),
        (t.shortcut_pen.to_owned(), "P".to_owned()),
        (t.shortcut_hand.to_owned(), "H".to_owned()),
        (t.shortcut_note.to_owned(), "N".to_owned()),
        (t.shortcut_frame.to_owned(), "F".to_owned()),
        (t.shortcut_bring_forward.to_owned(), "]".to_owned()),
        (t.shortcut_send_backward.to_owned(), "[".to_owned()),
        (t.shortcut_switch_to_page.to_owned(), format!("{alt}S")),
        (t.shortcut_group.to_owned(), format!("{command}G")),
        (t.shortcut_ungroup.to_owned(), format!("{command}{shift}G")),
    ];
    let markdown = vec![
        (t.shortcut_bold.to_owned(), "**Text**".to_owned()),
        (t.shortcut_italic.to_owned(), "*Text*".to_owned()),
        (t.shortcut_underline.to_owned(), "~Text~".to_owned()),
        (t.shortcut_strikethrough.to_owned(), "~~Text~~".to_owned()),
        (t.shortcut_divider.to_owned(), "***".to_owned()),
        (t.shortcut_inline_code.to_owned(), "`Text`".to_owned()),
        (t.shortcut_code_block.to_owned(), "``` Space".to_owned()),
        (heading(1), "# Text".to_owned()),
        (heading(2), "## Text".to_owned()),
        (heading(3), "### Text".to_owned()),
        (heading(4), "#### Text".to_owned()),
        (heading(5), "##### Text".to_owned()),
        (heading(6), "###### Text".to_owned()),
    ];
    vec![
        (t.editor_general_section, general),
        (t.mode_page, page),
        (t.mode_edgeless, edgeless),
        (t.shortcuts_markdown_section, markdown),
    ]
}

fn shortcuts(mac: bool, t: &SettingsStrings, palette: DesktopPalette) -> Vec<Div> {
    let shortcut = |(label, chord): (String, String)| {
        div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(8.0))
            .child(div().min_w_0().child(label))
            .child(
                div()
                    .flex_shrink(0.0)
                    .rounded(px(4.0))
                    .px(px(6.0))
                    .bg(palette.bg_pill)
                    .text_size(px(12.0))
                    .child(chord),
            )
    };
    shortcut_groups(mac, t)
        .into_iter()
        .map(|(title, rows)| section(Some(title), rows.into_iter().map(shortcut), palette))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::shortcut_groups;
    use crate::settings_modal::i18n::strings_for;

    #[test]
    fn shortcuts_table_covers_four_groups_with_platform_modifiers() {
        let t = strings_for("en");
        let mac = shortcut_groups(true, t);
        let non_mac = shortcut_groups(false, t);
        let titles: Vec<_> = mac.iter().map(|(title, _)| *title).collect();
        assert_eq!(titles, ["General", "Page", "Edgeless", "Markdown syntax"]);
        assert_eq!(
            non_mac.iter().map(|(title, _)| *title).collect::<Vec<_>>(),
            titles
        );

        let find = |groups: &[(&str, Vec<(String, String)>)], group: &str, label: &str| {
            groups
                .iter()
                .find(|(g, _)| *g == group)
                .and_then(|(_, rows)| rows.iter().find(|(l, _)| l == label))
                .map(|(_, key)| key.clone())
                .unwrap_or_else(|| panic!("missing {group}/{label}"))
        };
        assert_eq!(find(&mac, "General", "Copy private link"), "⌘⇧C");
        assert_eq!(
            find(&non_mac, "General", "Copy private link"),
            "Ctrl+Shift+C"
        );
        assert_eq!(find(&mac, "General", "New tab"), "⌘T");
        assert_eq!(find(&non_mac, "General", "New tab"), "Ctrl+T");
        assert_eq!(find(&mac, "General", "Next tab"), "⌃Tab / ⌘⌥]");
        assert_eq!(find(&non_mac, "General", "Next tab"), "Ctrl+Tab");
        assert_eq!(find(&mac, "Page", "Redo"), "⌘⇧Z");
        assert_eq!(find(&non_mac, "Page", "Redo"), "Ctrl+Y");
        assert_eq!(find(&mac, "Page", "Heading 1"), "⌘⌥1");
        assert_eq!(find(&non_mac, "Page", "Heading 1"), "Ctrl+Shift+1");
        assert_eq!(find(&mac, "Page", "Divider"), "⌘⌥D");
        assert_eq!(find(&non_mac, "Page", "Divider"), "Ctrl+Shift+D");
        assert_eq!(find(&mac, "Edgeless", "Redo"), "⌘⇧Z");
        assert_eq!(find(&non_mac, "Edgeless", "Redo"), "Ctrl+Y");
        assert_eq!(find(&mac, "Markdown syntax", "Heading 1"), "# Text");

        // Ensure zh-Hans translates every group title and shortcut label without English leftovers.
        let zh = shortcut_groups(true, strings_for("zh-Hans"));
        let zh_titles: Vec<_> = zh.iter().map(|(title, _)| *title).collect();
        assert_eq!(zh_titles, ["通用", "页面", "无界画布", "Markdown 语法"]);
        for ((en_title, en_rows), (zh_title, zh_rows)) in mac.iter().zip(zh.iter()) {
            assert_ne!(zh_title, en_title);
            assert_eq!(zh_rows.len(), en_rows.len());
            for ((en_label, _), (zh_label, _)) in en_rows.iter().zip(zh_rows.iter()) {
                assert_ne!(
                    zh_label, en_label,
                    "untranslated shortcut label under zh-Hans/{zh_title}: {en_label}"
                );
            }
        }
    }
}
