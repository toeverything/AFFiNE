//! User-configurable editor settings persisted across sessions.

use std::collections::HashSet;

use affine_store::directory::DocMode;
use blocksuite_editor::{block_flow::civil_from_days, edgeless::EdgelessDefaults};
use ui_tokens::ThemeMode;

use super::{DesktopAppState, parse_day};
use crate::i18n::Locale;

/// Default color scheme written on new documents, matching Web `0.27.5` `edgelessDefaultTheme`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EdgelessDefaultTheme {
    /// Lock new documents to the current application color mode at creation time (`specified`).
    #[default]
    Specified,
    Dark,
    Light,
    /// Store `"system"` on new documents so they follow the active color mode (`auto`).
    Auto,
}

impl EdgelessDefaultTheme {
    pub const ALL: [Self; 4] = [Self::Specified, Self::Dark, Self::Light, Self::Auto];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Specified => "specified",
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Auto => "auto",
        }
    }

    pub fn from_str(raw: &str) -> Option<Self> {
        match raw {
            "specified" => Some(Self::Specified),
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    /// Map this setting to the `edgelessColorTheme` document property written on document
    /// creation, matching `EditorSettingDocCreateMiddleware.afterCreate` in Web `0.27.5`.
    pub const fn to_doc_property_value(self, app_theme: ThemeMode) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Specified => match app_theme {
                ThemeMode::Dark => "dark",
                ThemeMode::Light => "light",
            },
            Self::Auto => "system",
        }
    }
}

/// Resolve the rendered Edgeless canvas theme from a document's `edgelessColorTheme` property
/// (`"dark"`, `"light"`, or `"system"` / absent following `app_theme`), matching
/// `view-extensions/theme/theme.ts` in Web `0.27.5`.
pub fn resolve_doc_edgeless_theme(doc_theme: Option<&str>, app_theme: ThemeMode) -> ThemeMode {
    match doc_theme {
        Some("dark") => ThemeMode::Dark,
        Some("light") => ThemeMode::Light,
        _ => app_theme,
    }
}

/// Web-only preference for opening AFFiNE links (`localStorage['global-state:open-link-mode']`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenLinkMode {
    #[default]
    AlwaysAsk,
    OpenInWeb,
    OpenInDesktopApp,
}

impl OpenLinkMode {
    pub const ALL: [Self; 3] = [Self::AlwaysAsk, Self::OpenInWeb, Self::OpenInDesktopApp];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AlwaysAsk => "always-ask",
            Self::OpenInWeb => "open-in-web",
            Self::OpenInDesktopApp => "open-in-desktop-app",
        }
    }

    pub fn from_str(raw: &str) -> Option<Self> {
        match raw {
            "always-ask" => Some(Self::AlwaysAsk),
            "open-in-web" => Some(Self::OpenInWeb),
            "open-in-desktop-app" => Some(Self::OpenInDesktopApp),
            _ => None,
        }
    }
}

/// Date format option used when auto-titling new docs with the current date.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NewDocDateTitleFormat {
    #[default]
    DayMonthYear,
    MonthDayYear,
    YearMonthDay,
    Journal,
}

impl NewDocDateTitleFormat {
    pub const ALL: [Self; 4] = [
        Self::DayMonthYear,
        Self::MonthDayYear,
        Self::YearMonthDay,
        Self::Journal,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DayMonthYear => "DD-MM-YYYY",
            Self::MonthDayYear => "MM-DD-YYYY",
            Self::YearMonthDay => "YYYY-MM-DD",
            Self::Journal => "journal",
        }
    }

    pub fn from_str(raw: &str) -> Option<Self> {
        match raw {
            "DD-MM-YYYY" => Some(Self::DayMonthYear),
            "MM-DD-YYYY" => Some(Self::MonthDayYear),
            "YYYY-MM-DD" => Some(Self::YearMonthDay),
            "journal" => Some(Self::Journal),
            _ => None,
        }
    }
}

/// Persisted `General -> Editor` and `Appearance` toggles and Edgeless defaults consumed by the
/// workbench and editor.
#[derive(Clone, Debug, PartialEq)]
pub struct EditorSettings {
    pub auto_title_new_doc: bool,
    pub new_doc_date_title_format: NewDocDateTitleFormat,
    pub code_block_line_numbers: bool,
    pub display_doc_info: bool,
    pub display_add_icon: bool,
    pub ask_new_doc_mode: bool,
    pub display_bi_directional_link: bool,
    pub edgeless_default_theme: EdgelessDefaultTheme,
    pub edgeless_scroll_zoom: bool,
    pub image_antialiasing: bool,
    pub open_link_mode: OpenLinkMode,
    pub edgeless_defaults: EdgelessDefaults,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            auto_title_new_doc: false,
            new_doc_date_title_format: NewDocDateTitleFormat::DayMonthYear,
            code_block_line_numbers: true,
            display_doc_info: true,
            display_add_icon: true,
            ask_new_doc_mode: false,
            display_bi_directional_link: true,
            edgeless_default_theme: EdgelessDefaultTheme::Specified,
            edgeless_scroll_zoom: false,
            image_antialiasing: true,
            open_link_mode: OpenLinkMode::AlwaysAsk,
            edgeless_defaults: EdgelessDefaults::default(),
        }
    }
}

impl EditorSettings {
    /// Format `today_date` (`YYYY-MM-DD`) according to the selected `new_doc_date_title_format`.
    pub fn format_new_doc_date_title(&self, today_date: &str, display_language: &str) -> String {
        let Some(days) = parse_day(today_date) else {
            return String::new();
        };
        let (year, month, day) = civil_from_days(days);
        match self.new_doc_date_title_format {
            NewDocDateTitleFormat::DayMonthYear => format!("{day:02}-{month:02}-{year:04}"),
            NewDocDateTitleFormat::MonthDayYear => format!("{month:02}-{day:02}-{year:04}"),
            NewDocDateTitleFormat::YearMonthDay => format!("{year:04}-{month:02}-{day:02}"),
            NewDocDateTitleFormat::Journal => {
                format_journal_day(year as i32, month as u8, day as u8, display_language)
            }
        }
    }

    /// Resolve a unique title matching Web's `getUniqueNewDocDateTitle` (`<date>`, `<date>(2)`, …).
    pub fn unique_new_doc_date_title<'a>(
        &self,
        today_date: &str,
        display_language: &str,
        existing_titles: impl IntoIterator<Item = &'a str>,
    ) -> String {
        let base = self.format_new_doc_date_title(today_date, display_language);
        if base.is_empty() {
            return String::new();
        }
        let existing: HashSet<&str> = existing_titles.into_iter().collect();
        if !existing.contains(base.as_str()) {
            return base;
        }
        let mut index = 2usize;
        loop {
            let candidate = format!("{base}({index})");
            if !existing.contains(candidate.as_str()) {
                return candidate;
            }
            index += 1;
        }
    }
}

fn format_journal_day(year: i32, month: u8, day: u8, display_language: &str) -> String {
    match Locale::parse(display_language) {
        Locale::ZhHans | Locale::ZhHant | Locale::Ja => {
            format!("{year}年{month}月{day}日")
        }
        Locale::Ko => format!("{year}년 {month}월 {day}일"),
        _ => {
            const MONTHS: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            let month_name = MONTHS
                .get(usize::from(month.saturating_sub(1)))
                .copied()
                .unwrap_or("Jan");
            format!("{month_name} {day}, {year}")
        }
    }
}

impl DesktopAppState {
    pub(crate) fn resolve_new_doc_title(&self, mode: DocMode) -> String {
        if self.editor_settings.auto_title_new_doc {
            let existing = self
                .store
                .docs
                .values()
                .map(|entry| entry.meta.title.as_str());
            let dated = self.editor_settings.unique_new_doc_date_title(
                &self.today_date,
                &self.display_language,
                existing,
            );
            if !dated.is_empty() {
                return dated;
            }
        }
        match mode {
            DocMode::Page => String::new(),
            DocMode::Edgeless => format!("Untitled Board {}", self.store.docs.len() + 1),
        }
    }
}
