//! Settings category pages rendered inside `SettingsModal`.

use std::rc::Rc;

use ui::{
    App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};
use ui_tokens::icons;

#[cfg(not(target_arch = "wasm32"))]
use super::i18n::{BackupStrings, backup_strings};
use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, control_row, control_section, description_text, picker, section},
    i18n::{BillingStrings, SettingsStrings, billing_strings, strings_for},
};
use crate::{DesktopPalette, state::ThemePreference};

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
    pub(super) const ALL: [Self; 7] = [
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
        Self::Preference,
        Self::Properties,
        Self::Storage,
        Self::About,
    ];
    pub(super) const ALL_CLOUD: [Self; 8] = [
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

    pub(super) fn nav_label(
        self,
        t: &SettingsStrings,
        b: &BillingStrings,
        #[cfg(not(target_arch = "wasm32"))] bk: &BackupStrings,
    ) -> &'static str {
        match self {
            Self::Account => t.account[0],
            Self::Appearance => t.nav_appearance,
            Self::Editor => t.nav_editor,
            Self::Shortcuts => t.nav_shortcuts,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Backup => bk.nav_backup,
            Self::Notifications => t.cloud.nav_notifications,
            Self::Preference => t.nav_preference,
            Self::Properties => t.nav_properties,
            Self::Members => t.nav_members,
            Self::Storage => t.nav_storage,
            Self::Billing | Self::WorkspaceBilling => b.nav_billing,
            Self::License => b.nav_license,
            Self::About => t.nav_about,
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
            Self::Billing | Self::WorkspaceBilling | Self::License => &icons::FILE,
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
            Page::Editor => (
                t.editor_title,
                t.editor_desc,
                self.editor_sections(t, stacked, stops, window, app),
            ),
            Page::Shortcuts => (
                t.shortcuts_title,
                t.shortcuts_desc,
                super::shortcuts_page::shortcuts(app.platform_info().is_mac(), t, palette),
            ),
            #[cfg(not(target_arch = "wasm32"))]
            Page::Backup => {
                let bk = backup_strings(&self.shell.read(app).state().display_language);
                (
                    bk.title,
                    bk.subtitle,
                    self.backup_sections(stops, window, app),
                )
            }
            Page::Notifications => (
                t.cloud.nav_notifications,
                t.cloud.notifications_desc,
                self.notification_sections(t, stacked, stops, window, app),
            ),
            Page::Preference => (
                t.preference_title,
                t.preference_desc,
                self.preference_sections(stacked, stops, window, app),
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
                self.storage_description(t, app),
                self.workspace_storage_sections(stacked, stops, window, app),
            ),
            Page::Billing | Page::WorkspaceBilling | Page::License => {
                let b = billing_strings(&self.shell.read(app).state().display_language);
                let (title, description) = match page {
                    Page::Billing => (b.nav_billing, b.account_desc),
                    Page::WorkspaceBilling => (b.nav_billing, b.workspace_desc),
                    _ => (b.nav_license, b.license_desc),
                };
                (
                    title,
                    description,
                    self.billing_sections(page, b, stops, window, app),
                )
            }
            Page::About => (
                t.about_title,
                t.about_desc,
                self.about_sections(t, stops, window, app),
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
        let header = div().flex().flex_col().gap(px(4.0)).child(title).child(
            description_text(description, palette)
                .snapshot(ui::snap_id!("{}.description", page.id()), Some(MODAL_ID))
                .snapshot_text(description),
        );
        let section_gap = if page == Page::About { 12.0 } else { 24.0 };
        let mut content = content
            .text_size(px(14.0))
            .line_height(px(22.0))
            .flex()
            .flex_col()
            .gap(px(section_gap));
        if page == Page::Preference {
            content = content.pb(px(32.0));
        }
        content.child(header).children(sections)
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
                let b = backup_strings(&self.shell.read(app).state().display_language);
                let msg = b.archive_failed.replace(
                    "{reason}",
                    &super::i18n::BackupStrings::sanitize_error(&reason),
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

    fn storage_description(&self, t: &SettingsStrings, app: &App) -> &'static str {
        #[cfg(not(target_arch = "wasm32"))]
        if super::storage_page::can_export_backup(self.shell.read(app)) {
            return t.storage_desc;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (t.storage_desc, app);
        "View storage for the current workspace."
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
            (
                "settings-theme-light",
                ui::snap_id!("desktop.settings.theme.light"),
                t.theme_light,
                Light,
            ),
            (
                "settings-theme-dark",
                ui::snap_id!("desktop.settings.theme.dark"),
                t.theme_dark,
                Dark,
            ),
            (
                "settings-theme-system",
                ui::snap_id!("desktop.settings.theme.system"),
                t.theme_system,
                System,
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
        let show_linked = super::template_picker::toggle_switch_snap(
            "settings-appearance-show-linked-doc",
            ui::snap_id!("desktop.settings.appearance.show_linked_doc"),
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
    fn preference_bottom_padding_is_scoped_and_leaves_other_long_pages_unchanged() {
        let app = Session::new(1280, 800, ThemeMode::Light);
        let scroll_bottom = |app: &Session| {
            let position = app.bounds("desktop.settings.scroll").center();
            app.window
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position,
                    delta: ui::ScrollDelta::Pixels(ui::point(px(0.0), px(-4000.0))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            app.shell(|_, _, cx| cx.notify());
            app.window.request_frame();
        };

        app.click(Page::About.id());
        app.shell(|_, _, cx| cx.notify());
        app.window.request_frame();
        let scroll = app.bounds("desktop.settings.scroll");
        let about_terms_bottom = app.bounds("desktop.settings.about.terms").bottom();
        assert!(
            about_terms_bottom <= scroll.bottom(),
            "About page should fit within viewport without extra Preference padding: terms={about_terms_bottom:?}, scroll={:?}",
            scroll.bottom()
        );

        app.click(Page::Preference.id());
        app.shell(|_, _, cx| cx.notify());
        app.window.request_frame();
        scroll_bottom(&app);
        let delete_row = app.bounds("desktop.settings.preference.delete_workspace");
        let pref_gap = scroll.bottom() - delete_row.bottom();
        assert!(
            pref_gap >= px(54.0),
            "Preference page should include scoped 32px bottom padding (~56px), got {pref_gap:?}"
        );
    }
}
