//! Settings category pages rendered inside `SettingsModal`.

use std::{ops::Range, rc::Rc};

use affine_i18n::Key;
use ui::{
    App, Div, Entity, FontWeight, HighlightStyle, InteractiveElement, InteractiveText,
    ParentElement, SharedString, Stateful, Styled, StyledText, UnderlineStyle, Window, div, px,
    svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{
    MODAL_ID, SettingsModal,
    billing_page::open_external,
    controls::{
        FocusStops, control_row, control_section, focus_stop, picker, section, settings_menu_state,
        settings_text_menu, update_editor_setting,
    },
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    state::{OpenLinkMode, ThemePreference},
};

const FOOTER_ID: &str = "desktop.settings.footer";
const FOOTER_STAR_ID: &str = "desktop.settings.footer.star";
const FOOTER_ISSUES_ID: &str = "desktop.settings.footer.issues";
const GITHUB_URL: &str = "https://github.com/toeverything/AFFiNE";
const GITHUB_ISSUES_URL: &str = "https://github.com/toeverything/AFFiNE/issues/new/choose";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Appearance,
    Account,
    Editor,
    Shortcuts,
    #[cfg(not(target_arch = "wasm32"))]
    Backup,
    Notifications,
    Preference,
    Properties,
    Members,
    Storage,
    /// The account billing of a server that takes payments.
    Billing,
    /// The billing of a team workspace that the account owns.
    WorkspaceBilling,
    /// The license of a self-hosted workspace that the account owns.
    License,
    About,
}

impl Page {
    #[cfg(test)]
    pub(super) const ALL: [Self; 8] = [
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
        Self::About,
        Self::Preference,
        Self::Properties,
        Self::Members,
        Self::Storage,
    ];
    pub(super) const GENERAL: [Self; 3] = [Self::Appearance, Self::Editor, Self::Shortcuts];
    /// The general pages of a signed-in account, in the order of the web `0.27.5` sidebar.
    pub(super) const GENERAL_SIGNED_IN: [Self; 4] = [
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
        Self::Notifications,
    ];
    pub(super) const WORKSPACE: [Self; 4] = [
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
            #[cfg(not(target_arch = "wasm32"))]
            Self::Backup => ("Backup", "desktop.settings.backup"),
            Self::Notifications => ("Notifications", "desktop.settings.notifications"),
            Self::Preference => ("Preference", "desktop.settings.preference"),
            Self::Properties => ("Properties", "desktop.settings.properties"),
            Self::Members => ("Members", "desktop.settings.members"),
            Self::Storage => ("Storage", "desktop.settings.storage"),
            Self::Billing => ("Billing", "desktop.settings.billing"),
            Self::WorkspaceBilling => ("Billing", "desktop.settings.workspace_billing"),
            Self::License => ("License", "desktop.settings.license"),
            Self::About => ("About", "desktop.settings.about"),
        }
    }

    pub(super) fn id(self) -> &'static str {
        self.labels().1
    }

    pub(super) fn runtime_key(self) -> &'static str {
        match self {
            Self::Account => "settings-nav-account",
            Self::Appearance => "settings-nav-appearance",
            Self::Editor => "settings-nav-editor",
            Self::Shortcuts => "settings-nav-shortcuts",
            #[cfg(not(target_arch = "wasm32"))]
            Self::Backup => "settings-nav-backup",
            Self::Notifications => "settings-nav-notifications",
            Self::Preference => "settings-nav-preference",
            Self::Properties => "settings-nav-properties",
            Self::Members => "settings-nav-members",
            Self::Storage => "settings-nav-storage",
            Self::Billing => "settings-nav-billing",
            Self::WorkspaceBilling => "settings-nav-workspace-billing",
            Self::License => "settings-nav-license",
            Self::About => "settings-nav-about",
        }
    }

    pub(super) fn nav_label(self, locale: Locale) -> &'static str {
        match self {
            Self::Account => Key::SettingsGeneralAccountTitle.t(locale),
            Self::Appearance => Key::SettingsGeneralNavAppearance.t(locale),
            Self::Editor => Key::SettingsGeneralNavEditor.t(locale),
            Self::Shortcuts => Key::SettingsGeneralShortcutsTitle.t(locale),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Backup => Key::SettingsBackupNavBackup.t(locale),
            Self::Notifications => Key::SettingsCloudNavNotifications.t(locale),
            Self::Preference => Key::SettingsGeneralNavPreference.t(locale),
            Self::Properties => Key::SettingsGeneralNavProperties.t(locale),
            Self::Members => Key::SettingsGeneralNavMembers.t(locale),
            Self::Storage => Key::SettingsGeneralNavStorage.t(locale),
            Self::Billing | Self::WorkspaceBilling => Key::CloudBillingNavBilling.t(locale),
            Self::License => Key::CloudBillingNavLicense.t(locale),
            Self::About => Key::SettingsGeneralAboutTitle.t(locale),
        }
    }

    #[cfg(test)]
    pub(super) fn title_id(self) -> String {
        format!("{}.title", self.id())
    }

    pub(super) fn icon(self) -> &'static icons::IconDef {
        match self {
            Self::Account => &icons::LOGO_1,
            Self::Appearance => &icons::APPEARANCE,
            Self::Editor => &icons::PEN,
            Self::Shortcuts => &icons::KEYBOARD,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Backup => &icons::FOLDER,
            Self::Notifications => &icons::NOTIFICATION,
            Self::Preference => &icons::SETTINGS,
            Self::Properties => &icons::PROPERTY,
            Self::Members => &icons::COLLABORATION,
            Self::Storage => &icons::SAVE,
            Self::Billing | Self::WorkspaceBilling | Self::License => &icons::PAYMENT,
            Self::About => &icons::INFORMATION,
        }
    }
}

impl SettingsModal {
    pub(super) fn render_page(
        &self,
        page: Page,
        selection: &Entity<Page>,
        stacked: bool,
        min_height: f32,
        stops: &mut FocusStops,
        font_catalog: &Entity<Option<super::editor_page::FontCatalog>>,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let state = self.shell.read(app).state();
        let locale = state.locale();
        let workspace_name = {
            let name = state.store.active_workspace().name.trim();
            if name.is_empty() {
                Key::SettingsWorkspaceUnnamed.t(locale).to_owned()
            } else {
                name.to_owned()
            }
        };
        let (title, description, bold_span, sections): (
            SharedString,
            SharedString,
            Option<Range<usize>>,
            Vec<Div>,
        ) = match page {
            Page::Account => (
                Key::SettingsGeneralAccountTitle.t(locale).into(),
                Key::SettingsGeneralAccountDescription.t(locale).into(),
                None,
                self.account_sections(selection, locale, stops, window, app),
            ),
            Page::Appearance => (
                Key::SettingsGeneralAppearanceTitle.t(locale).into(),
                Key::SettingsGeneralAppearanceDesc.t(locale).into(),
                None,
                self.appearance(locale, stacked, stops, window, app),
            ),
            Page::Editor => (
                Key::SettingsGeneralEditorTitle.t(locale).into(),
                Key::SettingsGeneralEditorDesc.t(locale).into(),
                None,
                self.editor_sections(locale, stacked, stops, font_catalog, window, app),
            ),
            Page::Shortcuts => (
                Key::SettingsGeneralShortcutsTitle.t(locale).into(),
                Key::SettingsGeneralShortcutsDesc.t(locale).into(),
                None,
                super::shortcuts_page::shortcuts(
                    app.platform_info().is_mac(),
                    locale,
                    palette,
                    self.shell.read(app).state().theme,
                ),
            ),
            #[cfg(not(target_arch = "wasm32"))]
            Page::Backup => (
                Key::SettingsBackupTitle.t(locale).into(),
                Key::SettingsBackupSubtitle.t(locale).into(),
                None,
                self.backup_sections(stops, window, app),
            ),
            Page::Notifications => (
                Key::SettingsCloudNavNotifications.t(locale).into(),
                Key::SettingsCloudNotificationsDesc.t(locale).into(),
                None,
                self.notification_sections(locale, stacked, stops, window, app),
            ),
            Page::Preference => (
                affine_i18n::settings_general_preference_title_with_name(locale, &workspace_name)
                    .into(),
                Key::SettingsGeneralPreferenceDesc.t(locale).into(),
                None,
                self.preference_sections(stacked, stops, window, app),
            ),
            Page::Properties => {
                let (plain, bold) = format_properties_desc(locale, &workspace_name);
                (
                    Key::SettingsGeneralPropertiesTitle.t(locale).into(),
                    plain.into(),
                    bold,
                    self.workspace_properties_sections(stops, window, app),
                )
            }
            Page::Members => (
                Key::SettingsWorkspaceMembersTitle.t(locale).into(),
                Key::SettingsWorkspaceMembersDesc.t(locale).into(),
                None,
                self.workspace_members_sections(locale, stops, window, app),
            ),
            Page::Storage => (
                Key::SettingsGeneralStorageTitle.t(locale).into(),
                self.storage_description(locale, app).into(),
                None,
                self.workspace_storage_sections(stacked, stops, window, app),
            ),
            Page::Billing | Page::WorkspaceBilling | Page::License => {
                let (title, description) = match page {
                    Page::Billing => (
                        Key::CloudBillingNavBilling.t(locale),
                        Key::CloudBillingAccountDesc.t(locale),
                    ),
                    Page::WorkspaceBilling => (
                        Key::CloudBillingNavBilling.t(locale),
                        Key::CloudBillingWorkspaceDesc.t(locale),
                    ),
                    _ => (
                        Key::CloudBillingNavLicense.t(locale),
                        Key::CloudBillingLicenseDesc.t(locale),
                    ),
                };
                (
                    title.into(),
                    description.into(),
                    None,
                    self.billing_sections(page, selection, locale, stops, window, app),
                )
            }
            Page::About => (
                Key::SettingsGeneralAboutTitle.t(locale).into(),
                Key::SettingsGeneralAboutDesc.t(locale).into(),
                None,
                self.about_sections(locale, stops, window, app),
            ),
        };
        let mut content = div().w_full().min_h(px(min_height));
        content.style().max_size.width = Some(px(560.0).into());
        let title = div()
            .snapshot(
                ui::snap_id!("{}.title", page.id()),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_text(title.clone())
            .text_size(px(16.0))
            .line_height(px(24.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(title);
        let description_el = div()
            .text_size(px(12.0))
            .line_height(px(20.0))
            .text_color(palette.text_secondary);
        let description_el = if let Some(range) = bold_span {
            let styled = StyledText::new(description.clone()).with_highlights([(
                range,
                HighlightStyle {
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..HighlightStyle::default()
                },
            )]);
            description_el.child(styled)
        } else {
            description_el.child(description.clone())
        };
        // Web `SettingHeader`: a bottom rule `16px` under the description.
        let header = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .pb(px(16.0))
            .border_b_1()
            .border_color(palette.border)
            .child(title)
            .child(
                description_el
                    .snapshot(
                        ui::snap_id!("{}.description", page.id()),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .snapshot_text(description),
            );
        let last = sections.len().saturating_sub(1);
        // The last `SettingWrapper` of a page has no bottom rule.
        let sections = sections.into_iter().enumerate().map(move |(index, group)| {
            if index == last {
                group.border_b(px(0.0)).pb(px(0.0))
            } else {
                group
            }
        });
        content
            .text_size(px(14.0))
            .line_height(px(22.0))
            .flex()
            .flex_col()
            .gap(px(24.0))
            .child(header)
            .children(sections)
    }

    pub(super) fn render_footer(
        &self,
        locale: Locale,
        mode: ThemeMode,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Stateful<Div> {
        let palette = self.palette;
        let tokens = crate::theme_tokens_for(mode);
        let link_color = crate::theme_color(tokens, "--affine-link-color", tokens.link);
        let (plain, star_range, issues_range) =
            parse_footer_suggestion(Key::SettingsGeneralFooterSuggestion.t(locale));
        let star_stop = focus_stop(FOOTER_STAR_ID, stops, window, app);
        let issues_stop = focus_stop(FOOTER_ISSUES_ID, stops, window, app);
        let star_focused = star_stop.handle.is_focused(window);
        let issues_focused = issues_stop.handle.is_focused(window);
        let link_style = HighlightStyle {
            color: Some(link_color),
            ..HighlightStyle::default()
        };
        let focus_style = HighlightStyle {
            color: Some(link_color),
            underline: Some(UnderlineStyle {
                thickness: px(1.5),
                color: Some(palette.accent),
                wavy: false,
            }),
            background_color: Some(palette.accent.opacity(0.12)),
            ..HighlightStyle::default()
        };
        let mut highlights = Vec::with_capacity(2);
        let mut click_ranges = Vec::with_capacity(2);
        let mut click_urls: Vec<&'static str> = Vec::with_capacity(2);
        if let Some(range) = star_range {
            highlights.push((
                range.clone(),
                if star_focused {
                    focus_style
                } else {
                    link_style
                },
            ));
            click_ranges.push(range);
            click_urls.push(GITHUB_URL);
        }
        if let Some(range) = issues_range {
            highlights.push((
                range.clone(),
                if issues_focused {
                    focus_style
                } else {
                    link_style
                },
            ));
            click_ranges.push(range);
            click_urls.push(GITHUB_ISSUES_URL);
        }
        let styled = StyledText::new(plain.clone()).with_highlights(highlights);
        let interactive = InteractiveText::new("desktop.settings.footer.text", styled).on_click(
            click_ranges,
            move |index, _, app| {
                if let Some(url) = click_urls.get(index) {
                    open_external(url, app);
                    app.stop_propagation();
                }
            },
        );
        let key_anchor = |id: &'static str, stop: super::controls::FocusStop, url: &'static str| {
            let reveal_stop = stop.clone();
            div()
                .id(id)
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(px(1.0))
                .track_focus(&stop.handle)
                .on_key_down(move |event, window, app| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        reveal_stop.reveal(window);
                        open_external(url, app);
                        window.prevent_default();
                        app.stop_propagation();
                    }
                })
                .child(stop.probe())
        };
        let mut footer = div()
            .id(FOOTER_ID)
            .snapshot(
                ui::snap_id!("{FOOTER_ID}"),
                Some(ui::snap_id!("desktop.settings.scroll")),
            )
            .snapshot_text(plain)
            .relative()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .text_size(px(12.0))
            .line_height(px(20.0))
            .text_color(palette.text_secondary)
            .child(key_anchor(FOOTER_STAR_ID, star_stop, GITHUB_URL))
            .child(key_anchor(FOOTER_ISSUES_ID, issues_stop, GITHUB_ISSUES_URL))
            .child(
                svg()
                    .data(icons::COMMENT.svg.as_bytes())
                    .size(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.icon_secondary),
            )
            .child(div().min_w_0().child(interactive));
        footer.style().max_size.width = Some(px(560.0).into());
        footer
    }

    fn preference_sections(
        &self,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut sections = self.workspace_preference_sections(stacked, stops, window, app);
            if let Some(reason) = self.shell.read(app).state().store.last_archive_error() {
                let msg = affine_i18n::settings_backup_archive_failed(
                    self.shell.read(app).state().locale(),
                    &super::backup_format::sanitize_error(&reason),
                );
                let banner = section(
                    None,
                    [div()
                        .snapshot(
                            ui::snap_id!("desktop.settings.preference.archive_error"),
                            Some(ui::snap_id!("{MODAL_ID}")),
                        )
                        .snapshot_text(msg.clone())
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(self.palette.danger)
                        .child(msg)],
                    self.palette,
                );
                sections.push(banner);
            }
            sections
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.workspace_preference_sections(stacked, stops, window, app)
        }
    }

    fn storage_description(&self, locale: Locale, app: &App) -> &'static str {
        #[cfg(not(target_arch = "wasm32"))]
        if super::storage_page::can_export_backup(self.shell.read(app)) {
            return Key::SettingsGeneralStorageDesc.t(locale);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = app;
        Key::ShellSurfaceStorageDesc.t(locale)
    }

    fn appearance(
        &self,
        locale: Locale,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        use ThemePreference::{Dark, Light, System};
        let palette = self.palette;
        let mode = self.shell.read(app).state().theme;
        let scheme = [
            (
                "settings-theme-system",
                ui::snap_id!("desktop.settings.theme.system"),
                Key::SettingsGeneralThemeSystem.t(locale),
                System,
                None,
            ),
            (
                "settings-theme-light",
                ui::snap_id!("desktop.settings.theme.light"),
                Key::SettingsGeneralThemeLight.t(locale),
                Light,
                None,
            ),
            (
                "settings-theme-dark",
                ui::snap_id!("desktop.settings.theme.dark"),
                Key::SettingsGeneralThemeDark.t(locale),
                Dark,
                None,
            ),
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
                Key::SettingsGeneralColorScheme.t(locale),
                Key::SettingsGeneralColorSchemeDesc.t(locale),
                scheme,
                stacked,
                palette,
            ))
            .child(control_row(
                Key::SettingsGeneralDisplayLanguage.t(locale),
                Key::SettingsGeneralDisplayLanguageDesc.t(locale),
                super::language::selector(&self.shell, palette, mode, stops, window, app),
                stacked,
                palette,
            ));
        let state = self.shell.read(app).state();
        let image_antialiasing = state.editor_settings.image_antialiasing;
        let is_web = cfg!(target_family = "wasm") || state.web_chrome;
        let open_link_mode = if is_web {
            crate::workbench::editor_prefs::load_open_link_mode_from(state.prefs_path.as_deref())
                .unwrap_or(state.editor_settings.open_link_mode)
        } else {
            state.editor_settings.open_link_mode
        };
        let show_linked = state.sidebar.show_linked_doc_in_sidebar();
        let aa_shell = self.shell.downgrade();
        let image_aa_toggle = super::template_picker::toggle_switch_snap(
            "settings-appearance-image-antialiasing",
            ui::snap_id!("desktop.settings.appearance.image_antialiasing"),
            image_antialiasing,
            false,
            mode,
            stops,
            window,
            app,
            Rc::new(move |enabled, app| {
                update_editor_setting(&aa_shell, app, |state| {
                    state.editor_settings.image_antialiasing = enabled;
                });
            }),
        );
        let shell = self.shell.downgrade();
        let show_linked = super::template_picker::toggle_switch_snap(
            "settings-appearance-show-linked-doc",
            ui::snap_id!("desktop.settings.appearance.show_linked_doc"),
            show_linked,
            false,
            mode,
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
        let mut sections = vec![
            section(
                Some(Key::SettingsGeneralThemeSection.t(locale)),
                [rows],
                palette,
            ),
            control_section(
                Key::SettingsRowImagesSection.t(locale),
                Key::SettingsRowImageAntialiasing.t(locale),
                Key::SettingsRowImageAntialiasingDesc.t(locale),
                image_aa_toggle,
                stacked,
                palette,
            ),
        ];
        if is_web {
            let menu = settings_menu_state(window, app);
            let link_shell = self.shell.downgrade();
            let open_links_menu = settings_text_menu(
                "settings-appearance-open-link-mode",
                ui::snap_id!("desktop.settings.appearance.open_link_mode"),
                &[
                    (
                        ui::snap_id!("desktop.settings.appearance.open_link_mode.always_ask"),
                        Key::SettingsRowOpenInAppAlwaysAsk.t(locale),
                        OpenLinkMode::AlwaysAsk,
                    ),
                    (
                        ui::snap_id!("desktop.settings.appearance.open_link_mode.open_in_web"),
                        Key::SettingsRowOpenInAppOpenInWeb.t(locale),
                        OpenLinkMode::OpenInWeb,
                    ),
                    (
                        ui::snap_id!(
                            "desktop.settings.appearance.open_link_mode.open_in_desktop_app"
                        ),
                        Key::SettingsRowOpenInAppOpenInDesktopApp.t(locale),
                        OpenLinkMode::OpenInDesktopApp,
                    ),
                ],
                open_link_mode,
                false,
                mode,
                palette,
                &menu,
                stops,
                window,
                app,
                move |next_mode, app| {
                    let _ = link_shell.update(app, |view, cx| {
                        view.state.editor_settings.open_link_mode = next_mode;
                        crate::workbench::editor_prefs::save_open_link_mode_to(
                            view.state.prefs_path.as_deref(),
                            next_mode,
                        );
                        cx.notify();
                    });
                },
            );
            sections.push(control_section(
                Key::SettingsRowLinksSection.t(locale),
                Key::SettingsRowOpenInApp.t(locale),
                Key::SettingsRowOpenInAppHint.t(locale),
                open_links_menu,
                stacked,
                palette,
            ));
        }
        sections.push(control_section(
            Key::SettingsGeneralSidebarSection.t(locale),
            Key::SettingsGeneralShowLinkedDoc.t(locale),
            Key::SettingsGeneralShowLinkedDocDesc.t(locale),
            show_linked,
            stacked,
            palette,
        ));
        sections
    }
}

/// The web `0.27.5` build that this shell matches. The web app reports its package version as
/// both the app version and the editor version.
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

fn format_properties_desc(locale: Locale, workspace_name: &str) -> (String, Option<Range<usize>>) {
    let template = affine_i18n::settings_general_properties_desc_with_name(locale, &"{name}");
    if let Some((prefix, suffix)) = template.split_once("<1>{name}</1>") {
        let mut out = String::with_capacity(prefix.len() + workspace_name.len() + suffix.len());
        out.push_str(prefix);
        let start = out.len();
        out.push_str(workspace_name);
        let end = out.len();
        out.push_str(suffix);
        return (out, Some(start..end));
    }
    let raw = affine_i18n::settings_general_properties_desc_with_name(locale, &workspace_name);
    parse_tagged_span(&raw, "<1>", "</1>")
}

fn parse_tagged_span(raw: &str, open: &str, close: &str) -> (String, Option<Range<usize>>) {
    let Some(start) = raw.find(open) else {
        return (raw.to_owned(), None);
    };
    let inner_start = start + open.len();
    let Some(rel_end) = raw[inner_start..].rfind(close) else {
        return (raw.to_owned(), None);
    };
    let inner_end = inner_start + rel_end;
    let mut out = String::with_capacity(raw.len() - open.len() - close.len());
    out.push_str(&raw[..start]);
    out.push_str(&raw[inner_start..inner_end]);
    out.push_str(&raw[inner_end + close.len()..]);
    (out, Some(start..(start + rel_end)))
}

fn parse_footer_suggestion(raw: &str) -> (String, Option<Range<usize>>, Option<Range<usize>>) {
    let (after_first, first) = parse_tagged_span(raw, "<1>", "</1>");
    let (plain, second) = parse_tagged_span(&after_first, "<2>", "</2>");
    let first = match (first, &second) {
        (Some(f), Some(s)) if s.start < f.start => {
            let shift = "<2>".len() + "</2>".len();
            Some((f.start.saturating_sub(shift))..(f.end.saturating_sub(shift)))
        }
        (f, _) => f,
    };
    (plain, first, second)
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui::px;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{cloud::ExternalUrlObserver, settings_modal::tests::Session};

    #[test]
    fn settings_pages_share_bottom_padding_after_scroll() {
        let app = Session::new(1280, 600, ThemeMode::Light);
        for (page, last_row) in [
            (Page::About, "desktop.settings.about.terms"),
            (
                Page::Preference,
                "desktop.settings.preference.delete_workspace",
            ),
        ] {
            app.click(page.id());
            app.shell(|_, _, cx| cx.notify());
            app.window.request_frame();
            app.scroll_page(-4000.0);
            let pane = app.bounds("desktop.settings.scroll");
            let row = app.bounds(last_row);
            let footer = app.bounds(FOOTER_ID);
            assert!(row.top() >= pane.top(), "{last_row}");
            assert!(footer.top() >= row.bottom(), "{last_row}");
            assert!(
                (pane.bottom() - footer.bottom() - px(40.0)).abs() <= px(0.5),
                "{last_row}"
            );
        }
    }

    #[test]
    fn settings_desktop_geometry_thumb_drag_wheel_and_footer() {
        for (width, panel_width, nav_width) in [(800, 700.0, 175.0), (1440, 1280.0, 242.0)] {
            let app = Session::new(width, 900, ThemeMode::Light);
            let panel = app.bounds("desktop.settings.modal");
            let nav = app.bounds("desktop.settings.navigation");
            let pane = app.bounds("desktop.settings.scroll");
            assert_eq!(panel.size, ui::size(px(panel_width), px(765.0)));
            assert_eq!(nav.size.width, px(nav_width));
            assert!(app.bounds(Page::Account.id()).right() <= nav.right() - px(12.0));
            assert_eq!(app.bounds(Page::Shortcuts.id()).size.height, px(30.0));
            assert_eq!(nav.right(), pane.left());

            for (page, last_row) in [
                (Page::Editor, None),
                (Page::Shortcuts, None),
                (Page::Storage, Some("desktop.settings.storage.export_quick")),
                (Page::About, Some("desktop.settings.about.terms")),
                (
                    Page::Preference,
                    Some("desktop.settings.preference.delete_workspace"),
                ),
            ] {
                app.click(page.id());
                app.run_until_parked();
                app.hover(pane.center());
                let thumb = app.bounds("desktop.settings.scroll.thumb");
                assert_eq!(thumb.size.width, px(8.0), "{page:?}");
                assert!(thumb.size.height < pane.size.height, "{page:?}");

                app.drag(
                    thumb.center(),
                    ui::point(thumb.center().x - px(40.0), pane.bottom() + px(10.0)),
                );
                let dragged = app.bounds("desktop.settings.scroll.thumb");
                for delta in [40.0, -40.0] {
                    let before = app.bounds(FOOTER_ID).top();
                    app.window
                        .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                            position: dragged.center(),
                            delta: ui::ScrollDelta::Pixels(ui::point(px(0.0), px(delta))),
                            modifiers: ui::Modifiers::default(),
                            touch_phase: ui::TouchPhase::Moved,
                            source: ui::ScrollSource::Pointer,
                        }));
                    app.window.request_frame();
                    assert!(
                        (app.bounds(FOOTER_ID).top() - before) * delta > px(0.0),
                        "{page:?}: the wheel over the thumb scrolls the page"
                    );
                }
                let footer = app.bounds(FOOTER_ID);
                assert!(
                    (pane.bottom() - footer.bottom() - px(40.0)).abs() <= px(0.5),
                    "{page:?}"
                );
                if let Some(id) = last_row {
                    let row = app.bounds(id);
                    assert!(
                        row.top() >= pane.top() && row.bottom() <= footer.top(),
                        "{id}"
                    );
                }
            }
        }
    }

    #[test]
    fn settings_navigation_thumb_drags_to_the_last_page_beside_its_gutter_in_a_short_window() {
        for direction in [ui::Direction::Ltr, ui::Direction::Rtl] {
            let app = Session::new(800, 480, ThemeMode::Light);
            app.shell(|_, window, cx| {
                window.set_root_layout_direction(direction);
                cx.notify();
            });
            app.run_until_parked();
            let nav = app.bounds("desktop.settings.navigation");
            let viewport = app.bounds("desktop.settings.navigation.scroll");
            assert!(!app.shows("desktop.settings.navigation.scroll.thumb"));
            app.hover(viewport.center());
            let start = app.bounds("desktop.settings.navigation.scroll.thumb");
            assert_eq!(start.top(), viewport.top(), "{direction:?}");
            assert!(start.size.height < viewport.size.height, "{direction:?}");

            app.drag(
                start.center(),
                ui::point(start.center().x, viewport.bottom() + px(10.0)),
            );
            let thumb = app.bounds("desktop.settings.navigation.scroll.thumb");
            let row = app.bounds(Page::WORKSPACE.last().expect("workspace page").id());
            assert!(
                (thumb.bottom() - viewport.bottom()).abs() <= px(0.5),
                "{direction:?}"
            );
            assert!(
                (viewport.bottom() - row.bottom() - px(12.0)).abs() <= px(0.5),
                "{direction:?}"
            );
            let (edge, gutter) = match direction {
                ui::Direction::Ltr => (nav.right() - start.right(), nav.right() - row.right()),
                ui::Direction::Rtl => (start.left() - nav.left(), row.left() - nav.left()),
            };
            assert_eq!((edge, gutter), (px(0.0), px(12.0)), "{direction:?}");
        }
    }

    #[test]
    fn settings_navigation_scrolls_from_the_wheel_over_its_list_but_not_over_its_header() {
        let app = Session::new(800, 480, ThemeMode::Light);
        let nav = app.bounds("desktop.settings.navigation");
        let list = app.bounds("desktop.settings.navigation.scroll");
        let card = app.bounds(Page::Account.id());
        assert!(card.top() > nav.top() + px(46.0) && card.bottom() < list.top());
        app.hover(list.center());
        let thumb = app.bounds("desktop.settings.navigation.scroll.thumb");
        let row = Page::Shortcuts.id();
        let start = app.bounds(row).top();
        for (place, at, moved) in [
            (
                "title",
                ui::point(card.left() + px(20.0), nav.top() + px(33.0)),
                false,
            ),
            ("account card", card.center(), false),
            (
                "gap under the card",
                ui::point(card.center().x, list.top() - px(4.0)),
                false,
            ),
            ("list", list.center(), true),
            ("thumb", thumb.center(), true),
        ] {
            app.wheel(at, -40.0);
            let expected = if moved { start - px(40.0) } else { start };
            assert_eq!(app.bounds(row).top(), expected, "{place}");
            app.wheel(list.center(), 40.0);
            assert_eq!(app.bounds(row).top(), start, "{place}");
        }
    }

    #[test]
    fn settings_navigation_places_about_at_end_of_general_in_wide_and_compact() {
        for (width, height) in [(1280, 800), (600, 680)] {
            let app = Session::new(width, height, ThemeMode::Light);
            let about = app.bounds(Page::About.id());
            let shortcuts = app.bounds(Page::Shortcuts.id());
            let pref = app.bounds(Page::Preference.id());
            if width >= 720 {
                assert!(
                    shortcuts.bottom() <= about.top(),
                    "wide: About after Shortcuts"
                );
                assert!(
                    about.bottom() <= pref.top(),
                    "wide: About before Preference"
                );
            } else {
                let about_after_shortcuts =
                    about.top() > shortcuts.top() || about.left() > shortcuts.left();
                let pref_after_about = pref.top() > about.top() || pref.left() > about.left();
                assert!(about_after_shortcuts, "compact: About after Shortcuts");
                assert!(pref_after_about, "compact: Preference after About");
            }
        }
    }

    #[test]
    fn settings_copy_and_dynamic_workspace_headers_match_web() {
        assert_eq!(Key::SettingsGeneralColorScheme.t(Locale::En), "Colour mode");
        assert_eq!(Key::SettingsGeneralFontStyle.t(Locale::En), "Font style");
        assert_eq!(Key::SettingsGeneralFontSize.t(Locale::En), "Font size");
        assert_eq!(
            Key::SettingsGeneralNewDocDefaultMode.t(Locale::En),
            "New doc default mode"
        );
        assert_eq!(
            Key::SettingsGeneralPreferenceDesc.t(Locale::En),
            "You can view current workspace's information here."
        );

        let app = Session::new(1280, 800, ThemeMode::Light);
        let ws_name = app.shell(|view, _, _| view.state().store.active_workspace().name.clone());

        app.click(Page::Preference.id());
        app.shell(|_, window, _| {
            let snap = window.frame_snapshot();
            assert_eq!(
                snap.elements["desktop.settings.preference.title"]
                    .text
                    .as_deref(),
                Some(format!("{ws_name}'s settings").as_str())
            );
            assert_eq!(
                snap.elements["desktop.settings.preference.description"]
                    .text
                    .as_deref(),
                Some("You can view current workspace's information here.")
            );
            assert!(snap.elements.contains_key(FOOTER_ID));
        });

        app.click(Page::Properties.id());
        app.shell(|_, window, _| {
            let snap = window.frame_snapshot();
            assert_eq!(
                snap.elements["desktop.settings.properties.title"]
                    .text
                    .as_deref(),
                Some("Properties")
            );
            assert_eq!(
                snap.elements["desktop.settings.properties.description"]
                    .text
                    .as_deref(),
                Some(format!("Manage workspace {ws_name} properties").as_str())
            );
            assert!(snap.elements.contains_key(FOOTER_ID));
        });
    }

    #[test]
    fn properties_subtitle_keeps_workspace_name_with_tag_markers_intact() {
        for ws_name in ["A</1>B", "<1>Demo</1>", "Team & Co."] {
            let (plain, bold) = format_properties_desc(Locale::En, ws_name);
            assert_eq!(plain, format!("Manage workspace {ws_name} properties"));
            let range = bold.expect("bold workspace name range");
            assert_eq!(&plain[range], ws_name);
        }
    }

    #[test]
    fn settings_compact_short_page_does_not_overflow_and_keeps_footer_in_view() {
        let app = Session::new(600, 680, ThemeMode::Light);
        app.click(Page::Members.id());
        app.shell(|_, _, cx| cx.notify());
        app.window.request_frame();
        let pane = app.bounds("desktop.settings.scroll");
        let before = app.bounds(FOOTER_ID);
        assert!(
            before.bottom() <= pane.bottom(),
            "compact short page footer {before:?} should fit inside {pane:?}"
        );
        app.scroll_page(-4000.0);
        let after = app.bounds(FOOTER_ID);
        assert_eq!(
            after, before,
            "compact short page should have zero scroll overflow"
        );
    }

    #[test]
    fn settings_footer_renders_all_tier1_locales_and_opens_github_urls_by_click_and_keyboard() {
        for locale in [
            Locale::En,
            Locale::Ja,
            Locale::ZhHans,
            Locale::ZhHk,
            Locale::ZhTw,
            Locale::Fr,
            Locale::De,
        ] {
            let (plain, star, issues) =
                parse_footer_suggestion(Key::SettingsGeneralFooterSuggestion.t(locale));
            assert!(
                !plain.contains("<1>") && !plain.contains("<2>"),
                "{locale:?}"
            );
            let star = star.expect("star link range");
            let issues = issues.expect("issues link range");
            assert!(!plain[star].is_empty(), "{locale:?}");
            assert!(!plain[issues].is_empty(), "{locale:?}");
        }

        // Click test on Appearance page.
        let app = Session::new(1280, 800, ThemeMode::Light);
        let urls: Rc<RefCell<Vec<String>>> = Rc::default();
        let observed = urls.clone();
        app.shell(move |_, _, cx| {
            cx.set_global(ExternalUrlObserver(Box::new(move |url| {
                observed.borrow_mut().push(url.to_owned());
            })));
        });
        app.click(Page::Appearance.id());
        app.scroll_page(-4000.0);
        let footer = app.bounds(FOOTER_ID);
        let y = footer.center().y;
        let mut x = f32::from(footer.left()) + 20.0;
        while x < f32::from(footer.right()) {
            let pt = ui::point(px(x), y);
            app.click_point(pt);
            app.click_point(pt);
            x += 16.0;
        }
        let opened = urls.borrow().clone();
        assert!(
            opened.iter().any(|u| u == GITHUB_URL),
            "expected {GITHUB_URL} in {opened:?}"
        );
        assert!(
            opened.iter().any(|u| u == GITHUB_ISSUES_URL),
            "expected {GITHUB_ISSUES_URL} in {opened:?}"
        );

        // Keyboard Tab reveal + Enter test on a long scrollable page (About on 1280x600).
        let tall = Session::new(1280, 600, ThemeMode::Light);
        let kb_urls: Rc<RefCell<Vec<String>>> = Rc::default();
        let kb_observed = kb_urls.clone();
        tall.shell(move |_, _, cx| {
            cx.set_global(ExternalUrlObserver(Box::new(move |url| {
                kb_observed.borrow_mut().push(url.to_owned());
            })));
        });
        tall.click(Page::About.id());
        tall.shell(|_, _, cx| cx.notify());
        tall.window.request_frame();
        let pane = tall.bounds("desktop.settings.scroll");
        assert!(
            tall.bounds(FOOTER_ID).bottom() > pane.bottom(),
            "footer should start below the scroll viewport on About 1280x600"
        );
        // Tab through the About page controls until the offscreen footer reveals into view.
        let mut revealed = false;
        for _ in 0..40 {
            assert!(tall.press_key("tab"));
            if tall.bounds(FOOTER_ID).bottom() <= pane.bottom() {
                revealed = true;
                break;
            }
        }
        assert!(
            revealed,
            "Tab onto footer star link must reveal footer in scroll viewport"
        );
        assert!(tall.press_key("enter"));
        assert!(tall.press_key("tab"));
        assert!(tall.press_key("enter"));
        assert_eq!(kb_urls.borrow().as_slice(), [GITHUB_URL, GITHUB_ISSUES_URL]);
    }

    #[test]
    fn appearance_image_antialiasing_without_editor_and_open_link_web_only() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);
        let seq = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "affine-appearance-settings-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let prefs_path = dir.join("preferences.json");

        // Start on a non-editor route (`AllDocs`) to verify shell-level sync needs no mounted editor.
        let app = Session::new(1280, 800, ThemeMode::Light);
        app.shell(|view, window, cx| {
            view.state.prefs_path = Some(prefs_path.clone());
            view.state
                .navigate_active_pane(crate::DesktopRoute::AllDocs);
            assert!(view.state.editor_settings.image_antialiasing);
            assert!(window.image_antialiasing());
            assert!(!view.state.web_chrome);
            cx.notify();
        });
        app.window.request_frame();

        // Native desktop shows Image antialiasing and hides Web-only Open AFFiNE links.
        app.shell(|view, window, _| {
            let pane_id = view.state.split.active().id;
            assert!(view.editor_host().pane_entity(pane_id).is_none());
            let snap = window.frame_snapshot();
            assert!(
                snap.elements
                    .contains_key("desktop.settings.appearance.image_antialiasing")
            );
            assert!(
                !snap
                    .elements
                    .contains_key("desktop.settings.appearance.open_link_mode")
            );
        });

        // External banner choice (`open-in-web`) is preserved when saving unrelated settings.
        crate::workbench::editor_prefs::save_open_link_mode_to(
            Some(&prefs_path),
            OpenLinkMode::OpenInWeb,
        );

        // Toggle Image antialiasing off -> persists and updates Window::image_antialiasing()
        // via single-source shell sync even with zero mounted editors, without clobbering
        // persisted open_link_mode.
        app.click("desktop.settings.appearance.image_antialiasing");
        app.window.request_frame();
        app.shell(|view, window, _| {
            assert!(!view.state.editor_settings.image_antialiasing);
            assert!(!window.image_antialiasing());
        });
        let loaded = crate::workbench::editor_prefs::load_editor_settings_from(Some(&prefs_path));
        assert!(!loaded.image_antialiasing);
        assert_eq!(loaded.open_link_mode, OpenLinkMode::OpenInWeb);

        // Web host (`web_chrome = true`) reveals Open AFFiNE links and persists mode selection.
        app.shell(|view, _, cx| {
            view.state.web_chrome = true;
            cx.notify();
        });
        app.window.request_frame();
        app.click("desktop.settings.appearance.open_link_mode");
        app.click("desktop.settings.appearance.open_link_mode.open_in_desktop_app");
        app.window.request_frame();
        app.shell(|view, _, _| {
            assert_eq!(
                view.state.editor_settings.open_link_mode,
                OpenLinkMode::OpenInDesktopApp
            );
        });
        let loaded = crate::workbench::editor_prefs::load_editor_settings_from(Some(&prefs_path));
        assert_eq!(loaded.open_link_mode, OpenLinkMode::OpenInDesktopApp);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
