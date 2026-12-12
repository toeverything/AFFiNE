//! Settings category pages rendered inside `SettingsModal`.

use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    App, Div, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, Window, div, px,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    MODAL_ID, SettingsModal,
    controls::{
        FocusStops, control_row, control_section, description_text, picker, section,
        settings_menu_state, settings_text_menu, update_editor_setting,
    },
};
use crate::{
    DesktopPalette,
    state::{OpenLinkMode, ThemePreference},
};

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
    pub(super) const ALL: [Self; 8] = [
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
        Self::Preference,
        Self::Properties,
        Self::Members,
        Self::Storage,
        Self::About,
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
        stacked: bool,
        stops: &mut FocusStops,
        font_catalog: &Entity<Option<super::editor_page::FontCatalog>>,
        window: &mut Window,
        app: &mut App,
    ) -> impl IntoElement + use<> {
        let palette = self.palette;
        let locale = self.shell.read(app).state().locale();
        let (title, description, sections) = match page {
            Page::Account => (
                Key::SettingsGeneralAccountTitle.t(locale),
                Key::SettingsGeneralAccountDescription.t(locale),
                self.account_sections(locale, stops, window, app),
            ),
            Page::Appearance => (
                Key::SettingsGeneralAppearanceTitle.t(locale),
                Key::SettingsGeneralAppearanceDesc.t(locale),
                self.appearance(locale, stacked, stops, window, app),
            ),
            Page::Editor => (
                Key::SettingsGeneralEditorTitle.t(locale),
                Key::SettingsGeneralEditorDesc.t(locale),
                self.editor_sections(locale, stacked, stops, font_catalog, window, app),
            ),
            Page::Shortcuts => (
                Key::SettingsGeneralShortcutsTitle.t(locale),
                Key::SettingsGeneralShortcutsDesc.t(locale),
                super::shortcuts_page::shortcuts(
                    app.platform_info().is_mac(),
                    locale,
                    palette,
                    self.shell.read(app).state().theme,
                ),
            ),
            #[cfg(not(target_arch = "wasm32"))]
            Page::Backup => (
                Key::SettingsBackupTitle.t(locale),
                Key::SettingsBackupSubtitle.t(locale),
                self.backup_sections(stops, window, app),
            ),
            Page::Notifications => (
                Key::SettingsCloudNavNotifications.t(locale),
                Key::SettingsCloudNotificationsDesc.t(locale),
                self.notification_sections(locale, stacked, stops, window, app),
            ),
            Page::Preference => (
                Key::SettingsGeneralPreferenceTitle.t(locale),
                Key::SettingsGeneralPreferenceDesc.t(locale),
                self.preference_sections(stacked, stops, window, app),
            ),
            Page::Properties => (
                Key::SettingsGeneralPropertiesTitle.t(locale),
                Key::SettingsGeneralPropertiesDesc.t(locale),
                self.workspace_properties_sections(stops, window, app),
            ),
            Page::Members => (
                Key::SettingsWorkspaceMembersTitle.t(locale),
                Key::SettingsWorkspaceMembersDesc.t(locale),
                self.workspace_members_sections(locale, stops, window, app),
            ),
            Page::Storage => (
                Key::SettingsGeneralStorageTitle.t(locale),
                self.storage_description(locale, app),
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
                    title,
                    description,
                    self.billing_sections(page, locale, stops, window, app),
                )
            }
            Page::About => (
                Key::SettingsGeneralAboutTitle.t(locale),
                Key::SettingsGeneralAboutDesc.t(locale),
                self.about_sections(locale, stops, window, app),
            ),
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
                description_text(description, palette)
                    .snapshot(ui::snap_id!("{}.description", page.id()), Some(MODAL_ID))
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
                            Some(MODAL_ID),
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

#[cfg(test)]
mod tests {
    use ui::px;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::settings_modal::tests::Session;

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
            assert!(row.top() >= pane.top(), "{last_row}");
            assert!(
                (pane.bottom() - row.bottom() - px(20.0)).abs() <= px(0.5),
                "{last_row}"
            );
        }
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
