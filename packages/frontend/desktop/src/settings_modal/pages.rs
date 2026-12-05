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
    Editor,
    Shortcuts,
    Preference,
    Properties,
    Storage,
    About,
}

impl Page {
    pub(super) const ALL: [Self; 7] = [
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
        Self::Preference,
        Self::Properties,
        Self::Storage,
        Self::About,
    ];
    pub(super) const GENERAL: [Self; 3] = [Self::Appearance, Self::Editor, Self::Shortcuts];
    pub(super) const WORKSPACE: [Self; 3] = [Self::Preference, Self::Properties, Self::Storage];

    pub(super) fn labels(self) -> (&'static str, &'static str) {
        match self {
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

fn shortcut_groups(
    mac: bool,
    t: &SettingsStrings,
) -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    let _ = t.shortcuts_editor_section;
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
    let mut general = vec![
        ("Cancel", "ESC".to_owned()),
        (t.shortcut_quick_search, format!("{command}K")),
        ("New page", format!("{command}N")),
        ("Expand or collapse sidebar", format!("{command}/")),
        ("Go back", format!("{command}[")),
        ("Go forward", format!("{command}]")),
        ("Copy private link", format!("{command}{shift}C")),
    ];
    if !cfg!(target_arch = "wasm32") {
        general.extend([
            ("New tab", format!("{command}T")),
            ("Close view", format!("{command}W")),
            ("Reopen closed tab", format!("{command}{shift}T")),
            ("Next tab", next_tab),
            ("Previous tab", prev_tab),
            ("Switch to tab 1–8 / last", format!("{command}1–9")),
        ]);
    }
    let redo = if mac {
        format!("{command}{shift}Z")
    } else {
        format!("{command}Y")
    };
    let page = [
        ("Undo", format!("{command}Z")),
        ("Redo", redo.clone()),
        ("Bold", format!("{command}B")),
        ("Italic", format!("{command}I")),
        ("Underline", format!("{command}U")),
        ("Strikethrough", format!("{command}{shift}S")),
        ("Inline code", format!("{command}E")),
        ("Code block", format!("{command}{alt}C")),
        ("Link", format!("{command}K")),
        ("Quick search", format!("{command}K")),
        ("Body text", format!("{command}{block_mod}0")),
        ("Heading 1", format!("{command}{block_mod}1")),
        ("Heading 2", format!("{command}{block_mod}2")),
        ("Heading 3", format!("{command}{block_mod}3")),
        ("Heading 4", format!("{command}{block_mod}4")),
        ("Heading 5", format!("{command}{block_mod}5")),
        ("Heading 6", format!("{command}{block_mod}6")),
        ("Bulleted list", format!("{command}{block_mod}8")),
        ("Numbered list", format!("{command}{block_mod}9")),
        ("Divider", format!("{command}{block_mod}D")),
        ("Increase indent", "Tab".to_owned()),
        ("Reduce indent", format!("{shift}Tab")),
        ("Align left", format!("{command}{shift}L")),
        ("Align center", format!("{command}{shift}E")),
        ("Align right", format!("{command}{shift}R")),
        ("Move block up", format!("{command}{alt}↑")),
        ("Move block down", format!("{command}{alt}↓")),
        ("Switch to Edgeless", format!("{alt}S")),
    ];
    let edgeless = [
        ("Select all", format!("{command}A")),
        ("Undo", format!("{command}Z")),
        ("Redo", redo),
        ("Zoom in", format!("{command}+")),
        ("Zoom out", format!("{command}-")),
        ("Zoom to 100%", format!("{alt}0")),
        ("Zoom to fit", format!("{alt}1")),
        ("Zoom to selection", format!("{alt}2")),
        ("Select", "V".to_owned()),
        ("Text", "T".to_owned()),
        ("Shape", "S".to_owned()),
        ("Connector", "C".to_owned()),
        ("Pen", "P".to_owned()),
        ("Hand", "H".to_owned()),
        ("Note", "N".to_owned()),
        ("Frame", "F".to_owned()),
        ("Bring forward", "]".to_owned()),
        ("Send backward", "[".to_owned()),
        ("Switch to Page", format!("{alt}S")),
        ("Group", format!("{command}G")),
        ("Ungroup", format!("{command}{shift}G")),
    ];
    let markdown = [
        ("Bold", "**Text**".to_owned()),
        ("Italic", "*Text*".to_owned()),
        ("Underline", "~Text~".to_owned()),
        ("Strikethrough", "~~Text~~".to_owned()),
        ("Divider", "***".to_owned()),
        ("Inline code", "`Text`".to_owned()),
        ("Code block", "``` Space".to_owned()),
        ("Heading 1", "# Text".to_owned()),
        ("Heading 2", "## Text".to_owned()),
        ("Heading 3", "### Text".to_owned()),
        ("Heading 4", "#### Text".to_owned()),
        ("Heading 5", "##### Text".to_owned()),
        ("Heading 6", "###### Text".to_owned()),
    ];
    vec![
        (t.editor_general_section, general),
        (t.mode_page, page.into()),
        (t.mode_edgeless, edgeless.into()),
        ("Markdown Syntax", markdown.into()),
    ]
}

fn shortcuts(mac: bool, t: &SettingsStrings, palette: DesktopPalette) -> Vec<Div> {
    let shortcut = |(label, chord): (&'static str, String)| {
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
        assert_eq!(titles, ["General", "Page", "Edgeless", "Markdown Syntax"]);
        assert_eq!(
            non_mac.iter().map(|(title, _)| *title).collect::<Vec<_>>(),
            titles
        );

        let find = |groups: &[(&str, Vec<(&str, String)>)], group: &str, label: &str| {
            groups
                .iter()
                .find(|(g, _)| *g == group)
                .and_then(|(_, rows)| rows.iter().find(|(l, _)| *l == label))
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
        assert_eq!(find(&mac, "Markdown Syntax", "Heading 1"), "# Text");
    }
}
