//! Settings groups and preferences.

use affine_i18n::Key;
use serde::{Deserialize, Serialize};
use serde_json::json;
use ui_tokens::ThemeMode;

use affine_client::PlatformKind;

use crate::ShellPreferencesStore;

use super::MobileSheet;

use ui_i18n::Locale;

pub use playground::EditorFontStyle;

/// Appearance mode preference in Settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThemePreference {
    Light,
    Dark,
    System,
}

impl ThemePreference {
    pub const fn resolve(self, system_dark: bool) -> ThemeMode {
        match self {
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
            Self::System if system_dark => ThemeMode::Dark,
            Self::System => ThemeMode::Light,
        }
    }
}

/// Mobile settings sections (Experimental intentionally omits `enable_editor_rtl`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SettingsGroupId {
    Account,
    Workspace,
    Appearance,
    Language,
    SyncOffline,
    Storage,
    Experimental,
    About,
    FontStyle,
}

/// Honest interaction kind for each mobile Settings row: a read-only value, a preference that
/// cycles in place, or a sheet that the row opens.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SettingRowInteraction {
    Info,
    Cycle,
    Sheet(MobileSheet),
}

impl SettingsGroupId {
    pub const ALL: [Self; 9] = [
        Self::Account,
        Self::Workspace,
        Self::Appearance,
        Self::Language,
        Self::SyncOffline,
        Self::Storage,
        Self::Experimental,
        Self::About,
        Self::FontStyle,
    ];

    pub const fn interaction(self) -> SettingRowInteraction {
        match self {
            Self::Account => SettingRowInteraction::Sheet(MobileSheet::Account),
            Self::Appearance | Self::Language | Self::FontStyle => SettingRowInteraction::Cycle,
            Self::Workspace => SettingRowInteraction::Sheet(MobileSheet::WorkspaceSelector),
            Self::Experimental => SettingRowInteraction::Sheet(MobileSheet::Experimental),
            Self::SyncOffline | Self::Storage | Self::About => SettingRowInteraction::Info,
        }
    }

    /// Stable accessibility and snapshot ID of the row.
    pub fn a11y_id(self) -> String {
        match self {
            Self::SyncOffline => "mobile.settings.group.5".to_string(),
            Self::Storage => "mobile.settings.group.6".to_string(),
            Self::About => "mobile.settings.group.9".to_string(),
            _ => format!("mobile.settings.row.{}", self.a11y_key()),
        }
    }

    pub(crate) fn label(self, locale: Locale) -> &'static str {
        let key = match self {
            Self::Account => Key::MobileShellSettingsGroupsAccount,
            Self::Workspace => Key::MobileShellSettingsGroupsWorkspace,
            Self::Appearance => Key::MobileShellSettingsGroupsAppearance,
            Self::Language => Key::MobileShellSettingsGroupsLanguage,
            Self::SyncOffline => Key::MobileShellSettingsGroupsSyncOffline,
            Self::Storage => Key::MobileShellSettingsGroupsStorage,
            Self::Experimental => Key::MobileShellSettingsGroupsExperimental,
            Self::About => Key::MobileShellSettingsGroupsAbout,
            Self::FontStyle => Key::MobileShellSettingsGroupsFontStyle,
        };
        key.t(locale)
    }

    pub const fn a11y_key(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Workspace => "workspace",
            Self::Appearance => "appearance",
            Self::Language => "language",
            Self::SyncOffline => "sync_offline",
            Self::Storage => "storage",
            Self::Experimental => "experimental",
            Self::About => "about",
            Self::FontStyle => "font_style",
        }
    }
}

pub const EDITOR_VERSION_ROW_ID: &str = "mobile.settings.row.editor_version";

/// Community and legal links shown in `Settings -> Privacy & others`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsOthersLink {
    Discord,
    GitHub,
    Website,
    Privacy,
    Terms,
}

impl SettingsOthersLink {
    pub const ALL: [Self; 5] = [
        Self::Discord,
        Self::GitHub,
        Self::Website,
        Self::Privacy,
        Self::Terms,
    ];

    pub const fn a11y_id(self) -> &'static str {
        match self {
            Self::Discord => "mobile.settings.row.others_discord",
            Self::GitHub => "mobile.settings.row.others_github",
            Self::Website => "mobile.settings.row.others_website",
            Self::Privacy => "mobile.settings.row.others_privacy",
            Self::Terms => "mobile.settings.row.others_terms",
        }
    }

    pub const fn url(self) -> &'static str {
        match self {
            Self::Discord => "https://discord.com/invite/whd5mjYqVw",
            Self::GitHub => "https://github.com/toeverything/AFFiNE",
            Self::Website => "https://affine.pro/",
            Self::Privacy => "https://affine.pro/privacy",
            Self::Terms => "https://affine.pro/terms",
        }
    }

    pub fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Discord => Key::MobileAuthOthersDiscord.t(locale),
            Self::GitHub => Key::MobileAuthOthersGithub.t(locale),
            Self::Website => Key::MobileAuthOthersWebsite.t(locale),
            Self::Privacy => Key::MobileAuthOthersPrivacy.t(locale),
            Self::Terms => Key::MobileAuthOthersTerms.t(locale),
        }
    }

    pub fn from_a11y_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|link| link.a11y_id() == id)
    }
}

/// External links of `Settings -> Plans` (`AFFiNE for teams`) and `Settings -> Support us`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsPromoLink {
    Teams,
    Rate,
    Invite,
}

impl SettingsPromoLink {
    pub const ALL: [Self; 3] = [Self::Teams, Self::Rate, Self::Invite];

    pub const fn a11y_id(self) -> &'static str {
        match self {
            Self::Teams => "mobile.settings.row.plans_teams",
            Self::Rate => "mobile.settings.row.support_rate",
            Self::Invite => "mobile.settings.row.support_invite",
        }
    }

    /// The page that the row opens on `platform`, or `None` where the row does not show.
    /// `Rate AFFiNE` needs the store of an iOS or Android app. The host has no share sheet, so
    /// `Invite a friend` opens the download page.
    pub const fn url(self, platform: PlatformKind) -> Option<&'static str> {
        match (self, platform) {
            (Self::Teams, _) => Some("https://affine.pro/teamhub"),
            (Self::Rate, PlatformKind::Ios) => {
                Some("https://apps.apple.com/app/notes-whiteboard-ai-affine/id6736937980")
            }
            (Self::Rate, PlatformKind::Android) => {
                Some("https://play.google.com/store/apps/details?id=app.affine.pro")
            }
            (Self::Rate, PlatformKind::Web | PlatformKind::Desktop) => None,
            (Self::Invite, _) => Some("https://affine.pro/download"),
        }
    }

    pub fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Teams => Key::MobileAuthPlansTeamsTitle.t(locale),
            Self::Rate => Key::MobileAuthSupportRate.t(locale),
            Self::Invite => Key::MobileAuthSupportInvite.t(locale),
        }
    }

    pub fn from_a11y_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|link| link.a11y_id() == id)
    }
}

/// Experimental features of the `Settings -> Experimental` sheet: the `0.27.5` feature flags
/// that mobile can configure and this shell implements. `enable_editor_rtl` is never one.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ExperimentalFlag {
    /// `enable_mobile_edgeless_editing`: Edgeless mode accepts edits on writable documents.
    MobileEdgelessEditing,
}

impl ExperimentalFlag {
    pub const ALL: [Self; 1] = [Self::MobileEdgelessEditing];

    pub const fn key(self) -> &'static str {
        match self {
            Self::MobileEdgelessEditing => "enable_mobile_edgeless_editing",
        }
    }

    pub fn a11y_id(self) -> String {
        format!("mobile.sheet.experimental.{}", self.key())
    }

    pub fn name(self, locale: Locale) -> &'static str {
        match self {
            Self::MobileEdgelessEditing => Key::MobileShellEdgelessEditingName.t(locale),
        }
    }

    pub fn description(self, locale: Locale) -> &'static str {
        match self {
            Self::MobileEdgelessEditing => Key::MobileShellEdgelessEditingDescription.t(locale),
        }
    }
}

/// Full mobile settings model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsState {
    pub account_email: String,
    pub account_plan: String,
    pub theme_preference: ThemePreference,
    pub locale: Locale,
    pub editor_font_style: EditorFontStyle,
    pub enable_mobile_edgeless_editing: bool,
    pub app_version: &'static str,
    pub editor_version: &'static str,
}

const THEME_KEY: &str = "settings.theme";
const LOCALE_KEY: &str = "settings.locale";
const FONT_STYLE_KEY: &str = "settings.editor_font_style";
const EDGELESS_EDITING_KEY: &str = "settings.enable_mobile_edgeless_editing";

#[derive(Clone, Copy)]
pub(crate) struct DevicePreferences {
    theme: ThemePreference,
    locale: Locale,
    font_style: EditorFontStyle,
    edgeless_editing: bool,
}

impl DevicePreferences {
    pub(crate) fn save_changes(self, before: Self, store: &ShellPreferencesStore) {
        store.set_values(
            [
                (self.theme != before.theme).then(|| (THEME_KEY, json!(self.theme))),
                (self.locale != before.locale).then(|| (LOCALE_KEY, json!(self.locale.code()))),
                (self.font_style != before.font_style)
                    .then(|| (FONT_STYLE_KEY, json!(self.font_style.as_key()))),
                (self.edgeless_editing != before.edgeless_editing)
                    .then(|| (EDGELESS_EDITING_KEY, json!(self.edgeless_editing))),
            ]
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.to_owned(), value)),
        );
    }
}

impl SettingsState {
    pub(crate) fn device_preferences(&self) -> DevicePreferences {
        DevicePreferences {
            theme: self.theme_preference,
            locale: self.locale,
            font_style: self.editor_font_style,
            edgeless_editing: self.enable_mobile_edgeless_editing,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn restore_device_preferences(&mut self, store: &ShellPreferencesStore) {
        if let Some(theme) = store
            .value(THEME_KEY)
            .and_then(|value| serde_json::from_value(value).ok())
        {
            self.theme_preference = theme;
        }
        if let Some(locale) = store
            .value(LOCALE_KEY)
            .and_then(|value| Locale::parse_exact(value.as_str()?))
        {
            self.locale = locale;
        }
        if let Some(value) = store.value(FONT_STYLE_KEY)
            && let Some(key) = value.as_str()
        {
            let style = EditorFontStyle::from_key(key);
            if style != EditorFontStyle::Custom && style.as_key() == key {
                self.editor_font_style = style;
            }
        }
        if let Some(editing) = store
            .value(EDGELESS_EDITING_KEY)
            .and_then(|value| value.as_bool())
        {
            self.enable_mobile_edgeless_editing = editing;
        }
    }

    pub const fn flag(&self, flag: ExperimentalFlag) -> bool {
        match flag {
            ExperimentalFlag::MobileEdgelessEditing => self.enable_mobile_edgeless_editing,
        }
    }

    pub fn set_flag(&mut self, flag: ExperimentalFlag, enabled: bool) {
        match flag {
            ExperimentalFlag::MobileEdgelessEditing => {
                self.enable_mobile_edgeless_editing = enabled
            }
        }
    }
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            account_email: String::new(),
            account_plan: "Free".to_string(),
            theme_preference: ThemePreference::Light,
            locale: Locale::En,
            editor_font_style: EditorFontStyle::Sans,
            enable_mobile_edgeless_editing: false,
            app_version: "0.27.5",
            editor_version: "0.27.5",
        }
    }
}
