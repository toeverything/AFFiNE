//! Locale formats that the text catalog cannot hold: dates, labels that pick or join catalog
//! texts, the English messages of shared rows that map to catalog texts, and the ordered text
//! keys of fixed lists.

use std::borrow::Cow;

use affine_client::remote::NotificationKind;
use affine_i18n::Key;
use playground::EditorFontStyle;
use ui_i18n::Locale;

use crate::{
    ThemePreference,
    doc_store::PageWidth,
    quick_search::{DocCommand, DocExport, QuickCommandId},
    split_view::DocViewMode,
};

/// Month names of the calendar header, from January.
pub const CALENDAR_MONTHS: [Key; 12] = [
    Key::ShellCalendarMonthsJanuary,
    Key::ShellCalendarMonthsFebruary,
    Key::ShellCalendarMonthsMarch,
    Key::ShellCalendarMonthsApril,
    Key::ShellCalendarMonthsMay,
    Key::ShellCalendarMonthsJune,
    Key::ShellCalendarMonthsJuly,
    Key::ShellCalendarMonthsAugust,
    Key::ShellCalendarMonthsSeptember,
    Key::ShellCalendarMonthsOctober,
    Key::ShellCalendarMonthsNovember,
    Key::ShellCalendarMonthsDecember,
];

/// Month names inside a full date (`shell.calendar.date`), from January.
pub const CALENDAR_DATE_MONTHS: [Key; 12] = [
    Key::ShellCalendarDateMonthsJanuary,
    Key::ShellCalendarDateMonthsFebruary,
    Key::ShellCalendarDateMonthsMarch,
    Key::ShellCalendarDateMonthsApril,
    Key::ShellCalendarDateMonthsMay,
    Key::ShellCalendarDateMonthsJune,
    Key::ShellCalendarDateMonthsJuly,
    Key::ShellCalendarDateMonthsAugust,
    Key::ShellCalendarDateMonthsSeptember,
    Key::ShellCalendarDateMonthsOctober,
    Key::ShellCalendarDateMonthsNovember,
    Key::ShellCalendarDateMonthsDecember,
];

/// Short weekday names of the journal week date picker, from Sunday.
pub const CALENDAR_WEEK_PICKER_WEEKDAYS: [Key; 7] = [
    Key::ShellCalendarWeekPickerWeekdaysSun,
    Key::ShellCalendarWeekPickerWeekdaysMon,
    Key::ShellCalendarWeekPickerWeekdaysTue,
    Key::ShellCalendarWeekPickerWeekdaysWed,
    Key::ShellCalendarWeekPickerWeekdaysThu,
    Key::ShellCalendarWeekPickerWeekdaysFri,
    Key::ShellCalendarWeekPickerWeekdaysSat,
];

/// Short weekday names of the calendar grid, from Sunday.
pub const CALENDAR_WEEKDAYS: [Key; 7] = [
    Key::ShellCalendarWeekdaysSun,
    Key::ShellCalendarWeekdaysMon,
    Key::ShellCalendarWeekdaysTue,
    Key::ShellCalendarWeekdaysWed,
    Key::ShellCalendarWeekdaysThu,
    Key::ShellCalendarWeekdaysFri,
    Key::ShellCalendarWeekdaysSat,
];

/// One-letter weekday names, from Sunday.
pub const CALENDAR_NARROW_WEEKDAYS: [Key; 7] = [
    Key::ShellCalendarNarrowWeekdaysSun,
    Key::ShellCalendarNarrowWeekdaysMon,
    Key::ShellCalendarNarrowWeekdaysTue,
    Key::ShellCalendarNarrowWeekdaysWed,
    Key::ShellCalendarNarrowWeekdaysThu,
    Key::ShellCalendarNarrowWeekdaysFri,
    Key::ShellCalendarNarrowWeekdaysSat,
];

/// Full weekday names, from Sunday.
pub const CALENDAR_LONG_WEEKDAYS: [Key; 7] = [
    Key::ShellCalendarLongWeekdaysSun,
    Key::ShellCalendarLongWeekdaysMon,
    Key::ShellCalendarLongWeekdaysTue,
    Key::ShellCalendarLongWeekdaysWed,
    Key::ShellCalendarLongWeekdaysThu,
    Key::ShellCalendarLongWeekdaysFri,
    Key::ShellCalendarLongWeekdaysSat,
];

/// Short weekday names of the date property picker, from Sunday.
pub const PROPERTY_WEEKDAYS: [Key; 7] = [
    Key::DocPropertiesWeekdayShortSun,
    Key::DocPropertiesWeekdayShortMon,
    Key::DocPropertiesWeekdayShortTue,
    Key::DocPropertiesWeekdayShortWed,
    Key::DocPropertiesWeekdayShortThu,
    Key::DocPropertiesWeekdayShortFri,
    Key::DocPropertiesWeekdayShortSat,
];

/// The property types of a workspace that `0.27.5` knows, in the order of the type list.
pub const PROPERTY_KINDS: [(&str, Key); 14] = [
    ("tags", Key::SettingsWorkspacePropertyKindsTags),
    ("text", Key::SettingsWorkspacePropertyKindsText),
    ("number", Key::SettingsWorkspacePropertyKindsNumber),
    ("checkbox", Key::SettingsWorkspacePropertyKindsCheckbox),
    ("date", Key::SettingsWorkspacePropertyKindsDate),
    ("createdBy", Key::SettingsWorkspacePropertyKindsCreatedBy),
    ("updatedBy", Key::SettingsWorkspacePropertyKindsLastEditedBy),
    ("updatedAt", Key::SettingsWorkspacePropertyKindsUpdated),
    ("createdAt", Key::SettingsWorkspacePropertyKindsCreated),
    ("docPrimaryMode", Key::SettingsWorkspacePropertyKindsDocMode),
    ("journal", Key::SettingsWorkspacePropertyKindsJournal),
    (
        "edgelessTheme",
        Key::SettingsWorkspacePropertyKindsEdgelessTheme,
    ),
    ("pageWidth", Key::SettingsWorkspacePropertyKindsPageWidth),
    ("template", Key::SettingsWorkspacePropertyKindsTemplate),
];

/// The weekday label of a journal week date picker cell for `weekday` (`0` = Sunday).
/// Dense pickers (content width under `300 px`) use the narrow one-letter label.
/// Non-Tier-1 locales fall back to `CALENDAR_WEEKDAYS` so widening a pane stays in the same
/// language instead of jumping to English.
pub fn journal_week_weekday_label(locale: Locale, weekday: usize, dense: bool) -> &'static str {
    let labels = if dense {
        CALENDAR_NARROW_WEEKDAYS
    } else if locale.is_tier1() {
        CALENDAR_WEEK_PICKER_WEEKDAYS
    } else {
        CALENDAR_WEEKDAYS
    };
    labels[weekday % 7].t(locale)
}

/// The full date `date` (`YYYY-MM-DD`) in the journal calendar format, or `None` for a date
/// that does not parse.
pub fn calendar_date(locale: Locale, date: &str) -> Option<String> {
    let mut parts = date.splitn(3, '-');
    let year = parts.next()?.parse::<u16>().ok()?;
    let month = parts.next()?.parse::<usize>().ok()?;
    let day = parts.next()?.parse::<u8>().ok()?;
    let month = CALENDAR_DATE_MONTHS.get(month.checked_sub(1)?)?;
    if !(1..=31).contains(&day) {
        return None;
    }
    Some(affine_i18n::shell_calendar_date(
        locale,
        &month.t(locale),
        &day,
        &year,
    ))
}

/// The title of a new journal for the calendar day `year`-`month`-`day`.
pub fn journal_day_title(locale: Locale, year: i32, month: u8, day: u8) -> String {
    match locale {
        Locale::ZhHans | Locale::ZhTw | Locale::ZhHk | Locale::Ja => {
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

/// The label of a Quick Search command.
pub fn quick_command_label(locale: Locale, cmd: QuickCommandId) -> Cow<'static, str> {
    let key = match cmd {
        QuickCommandId::NewPage => Key::ShellWorkbenchCmdNewPage,
        QuickCommandId::NewEdgeless => Key::ShellWorkbenchCmdNewEdgeless,
        QuickCommandId::NewWorkspace => Key::ShellWorkbenchNewWorkspace,
        QuickCommandId::SetPageWidth(PageWidth::Standard) => {
            Key::ShellWorkbenchCmdPageWidthStandard
        }
        QuickCommandId::SetPageWidth(PageWidth::Full) => Key::ShellWorkbenchCmdPageWidthFull,
        QuickCommandId::ColorMode(ThemePreference::System) => Key::ShellLabelsCmdColorSystem,
        QuickCommandId::ColorMode(ThemePreference::Dark) => Key::ShellLabelsCmdColorDark,
        QuickCommandId::ColorMode(ThemePreference::Light) => Key::ShellLabelsCmdColorLight,
        QuickCommandId::FontStyle(EditorFontStyle::Serif) => Key::DesktopQsCmdFontSerif,
        QuickCommandId::FontStyle(EditorFontStyle::Mono) => Key::DesktopQsCmdFontMono,
        QuickCommandId::FontStyle(_) => Key::DesktopQsCmdFontSans,
        QuickCommandId::DefaultPageWidth(PageWidth::Standard) => {
            Key::DesktopQsCmdDefaultWidthStandard
        }
        QuickCommandId::DefaultPageWidth(PageWidth::Full) => Key::DesktopQsCmdDefaultWidthFull,
        QuickCommandId::DisplayLanguage(language) => {
            return affine_i18n::desktop_qs_cmd_display_language(locale, &language.original_name())
                .into();
        }
        QuickCommandId::FilterDocsByTag => Key::ShellLabelsCmdFilterTag,
        QuickCommandId::OpenTodayJournal => Key::ShellLabelsCmdTodayJournal,
        QuickCommandId::ToggleSidebar => Key::DesktopMenuCollapseSidebar,
        QuickCommandId::WhatsNew => Key::DesktopQsCmdWhatsNew,
        QuickCommandId::ContactUs => Key::SettingsAboutContactTitle,
        QuickCommandId::Doc(command, mode) => doc_command_key(command, mode),
    };
    key.t(locale).into()
}

fn doc_command_key(command: DocCommand, mode: DocViewMode) -> Key {
    let page = mode == DocViewMode::Page;
    match command {
        DocCommand::SwitchMode if page => Key::DesktopQsCmdSwitchToEdgeless,
        DocCommand::SwitchMode => Key::DesktopQsCmdSwitchToPage,
        DocCommand::ViewInfo => Key::ShellWorkbenchViewInfo,
        DocCommand::Favorite(true) => Key::ShellWorkbenchAddToFavourites,
        DocCommand::Favorite(false) => Key::ShellWorkbenchRemoveFromFavourites,
        DocCommand::Convert if page => Key::DesktopQsCmdConvertToEdgeless,
        DocCommand::Convert => Key::DesktopQsCmdConvertToPage,
        DocCommand::Duplicate => Key::ShellWorkbenchDuplicate,
        DocCommand::Export(DocExport::Html) => Key::DocExportExportToHtml,
        DocCommand::Export(DocExport::Png) => Key::DocExportExportToPng,
        DocCommand::Export(DocExport::Markdown) => Key::DocExportExportToMarkdown,
        DocCommand::Export(DocExport::Snapshot) => Key::DocExportExportToSnapshot,
        DocCommand::MoveToTrash => Key::ShellWorkbenchMoveToTrash,
        DocCommand::RestoreFromTrash => Key::DesktopQsCmdRestoreFromTrash,
        DocCommand::History => Key::DesktopQsCmdPageHistory,
    }
}

/// The state label of a Quick Search switch.
pub fn qa_state(locale: Locale, active: bool) -> &'static str {
    if active {
        Key::ShellWorkbenchQsSwitchOn.t(locale)
    } else {
        Key::ShellWorkbenchQsSwitchOff.t(locale)
    }
}

/// The Quick Search row that creates a page or an Edgeless doc titled `query`.
pub fn create_new_doc_as(locale: Locale, query: &str, edgeless: bool) -> String {
    if edgeless {
        affine_i18n::shell_workbench_create_new_edgeless(locale, &query)
    } else {
        affine_i18n::shell_workbench_create_new_page(locale, &query)
    }
}

/// The text of the empty sidebar row `message`, which the sidebar tree writes in English.
pub fn localize_sidebar_empty(locale: Locale, message: &'static str) -> &'static str {
    let key = match message {
        "Empty folder" => Key::ShellWorkbenchEmptyFolder,
        "Empty collection" => Key::ShellWorkbenchEmptyCollection,
        "No docs" => Key::ShellWorkbenchNoDocs,
        "No linked docs" => Key::ShellWorkbenchNoLinkedDocs,
        _ => return message,
    };
    key.t(locale)
}

/// The label of a checkbox filter value.
pub fn bool_label(locale: Locale, value: bool) -> &'static str {
    if value {
        Key::ShellLabelsBoolTrue.t(locale)
    } else {
        Key::ShellLabelsBoolFalse.t(locale)
    }
}

/// The label of a title sort order.
pub fn title_order_label(locale: Locale, ascending: bool) -> &'static str {
    if ascending {
        Key::ShellLabelsTitleAsc.t(locale)
    } else {
        Key::ShellLabelsTitleDesc.t(locale)
    }
}

/// The label of the system filter operator `method`.
pub fn filter_method_label(locale: Locale, method: &str) -> &'static str {
    let key = match method {
        "is" => Key::ShellWorkbenchIsLabel,
        "is-not" => Key::ShellWorkbenchIsNotLabel,
        "after" => Key::ShellFilterOpAfter,
        "before" => Key::ShellFilterOpBefore,
        "between" => Key::ShellFilterOpBetween,
        "last-3-days" => Key::ShellFilterOpLast3Days,
        "last-7-days" => Key::ShellFilterOpLast7Days,
        "last-15-days" => Key::ShellFilterOpLast15Days,
        "last-30-days" => Key::ShellFilterOpLast30Days,
        "this-week" => Key::ShellFilterOpThisWeek,
        "this-month" => Key::ShellFilterOpThisMonth,
        "this-quarter" => Key::ShellFilterOpThisQuarter,
        "this-year" => Key::ShellFilterOpThisYear,
        "include" | "include-all" => Key::ShellFilterOpContainsAll,
        "include-any-of" => Key::ShellFilterOpContainsOneOf,
        "not-include-all" => Key::ShellFilterOpDoesNotContainAll,
        "not-include-any-of" => Key::ShellFilterOpDoesNotContainOneOf,
        "is-not-empty" => Key::ShellFilterOpIsNotEmpty,
        "is-empty" => Key::ShellFilterOpIsEmpty,
        "match" => Key::ShellFilterOpContains,
        _ => return "unknown",
    };
    key.t(locale)
}

/// The description of the permanent delete of `count` trashed documents.
pub fn permanent_delete_description(locale: Locale, _count: usize) -> String {
    Key::ShellDeleteDocsPermanentSingleDescription
        .t(locale)
        .to_owned()
}

/// The confirmation of an accepted invite (`Joined {name}.` or `Joined workspace`).
pub fn invite_joined(locale: Locale, workspace_name: Option<&str>) -> String {
    match workspace_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        Some(name) => affine_i18n::collab_invite_joined(locale, &name),
        None => Key::CollabSurfacesInviteStatusAccepted.t(locale).to_owned(),
    }
}

/// The title of a notification row.
pub fn notification_kind_title(locale: Locale, kind: &NotificationKind) -> &'static str {
    let key = match kind {
        NotificationKind::Comment => Key::CollabDiscussionKindComment,
        NotificationKind::CommentMention | NotificationKind::Mention => {
            Key::CollabDiscussionKindMention
        }
        NotificationKind::Invitation => Key::CollabDiscussionKindInvitation,
        NotificationKind::InvitationAccepted => Key::CollabDiscussionKindInvitationAccepted,
        NotificationKind::InvitationBlocked => Key::CollabDiscussionKindInvitationBlocked,
        NotificationKind::InvitationRejected => Key::CollabDiscussionKindInvitationRejected,
        NotificationKind::InvitationReviewApproved => Key::CollabDiscussionKindReviewApproved,
        NotificationKind::InvitationReviewDeclined => Key::CollabDiscussionKindReviewDeclined,
        NotificationKind::InvitationReviewRequest => Key::CollabDiscussionKindReviewRequest,
        NotificationKind::Other(_) => Key::CollabDiscussionKindOther,
    };
    key.t(locale)
}

/// The name of property type `kind`, or `None` for a type that `0.27.5` does not know.
pub fn property_kind_name(locale: Locale, kind: &str) -> Option<&'static str> {
    PROPERTY_KINDS
        .iter()
        .find(|(known, _)| *known == kind)
        .map(|(_, key)| key.t(locale))
}

/// The label of property visibility `show` (`always-show` for a missing or unknown value).
pub fn property_visibility_label(locale: Locale, show: Option<&str>) -> &'static str {
    let key = match show {
        Some("hide-when-empty") => Key::SettingsWorkspaceVisibilityHideWhenEmpty,
        Some("always-hide") => Key::SettingsWorkspaceVisibilityAlwaysHide,
        _ => Key::SettingsWorkspaceVisibilityAlwaysShow,
    };
    key.t(locale)
}

/// The confirmation text of the workspace delete, with the workspace name.
pub fn delete_workspace_confirm_description(locale: Locale, workspace_name: &str) -> String {
    format!(
        "{}{workspace_name}{}",
        Key::SettingsGeneralDeleteWorkspaceConfirmPrefix.t(locale),
        Key::SettingsGeneralDeleteWorkspaceConfirmSuffix.t(locale)
    )
}

/// The parts of `cloud.sign_in.legal_message` around the `<1>...</1>` and `<3>...</3>` links.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegalMessage<'a> {
    pub prefix: &'a str,
    pub terms: &'a str,
    pub middle: &'a str,
    pub privacy: &'a str,
    pub suffix: &'a str,
}

/// Split `template` into prose and the `<1>` and `<3>` link texts without an allocation.
pub fn parse_legal_message(template: &str) -> LegalMessage<'_> {
    let parts = template.split_once("<1>").and_then(|(prefix, rest)| {
        let (terms, rest) = rest.split_once("</1>")?;
        let (middle, rest) = rest.split_once("<3>")?;
        let (privacy, suffix) = rest.split_once("</3>")?;
        Some(LegalMessage {
            prefix,
            terms,
            middle,
            privacy,
            suffix,
        })
    });
    parts.unwrap_or(LegalMessage {
        prefix: template,
        terms: "Terms of Conditions",
        middle: "",
        privacy: "Privacy Policy",
        suffix: "",
    })
}

/// The `<1>...</1>` link text of `cloud.sign_in.code_password_link`.
pub fn extract_password_link_label(template: &str) -> &str {
    template
        .split_once("<1>")
        .and_then(|(_, rest)| rest.split_once("</1>"))
        .map_or(template, |(label, _)| label)
}

/// The sign-in error `error` in `locale`: known client validation messages and internal
/// protocol errors map to catalog texts, and every other error shows as it is.
pub fn localize_sign_in_error(locale: Locale, error: &str) -> String {
    match error {
        "Enter a valid email address." => Key::CloudSignInEmailError.t(locale).to_owned(),
        "Enter a 6-digit code." => Key::CloudSignInCodeInvalid.t(locale).to_owned(),
        _ if is_internal_sign_in_error(error) => Key::CloudSignInSignInFailed.t(locale).to_owned(),
        _ => error.to_owned(),
    }
}

fn is_internal_sign_in_error(error: &str) -> bool {
    error.contains("invalid remote protocol response:")
        || error.starts_with("the system random source failed:")
        || error == "the sign-in step does not accept this action"
}

/// The self-hosted server probe error `error` in `locale`: a local validation error shows as it
/// is, and every remote failure shows `cloud.sign_in.server_error`.
pub fn localize_server_error(locale: Locale, error: &str) -> String {
    if is_local_server_validation_error(error) {
        error.to_owned()
    } else {
        Key::CloudSignInServerError.t(locale).to_owned()
    }
}

fn is_local_server_validation_error(error: &str) -> bool {
    error.starts_with("invalid server URL ")
        || error.contains("must not contain a user name or password")
        || error.contains("must use HTTPS on this platform")
        || error.starts_with("server with ")
        || error.starts_with("the server version is not supported")
        || error == "adding cross-origin self-hosted servers is forbidden on Web hosts"
}

#[cfg(test)]
mod tests {
    use ui_i18n::Locale;

    use super::{
        calendar_date, invite_joined, journal_day_title, journal_week_weekday_label,
        localize_sign_in_error, parse_legal_message, permanent_delete_description,
    };

    #[test]
    fn calendar_and_journal_dates_follow_the_locale_format() {
        for (locale, date, text) in [
            (Locale::En, "2026-12-08", Some("Dec 8, 2026")),
            (Locale::ZhHans, "2026-12-08", Some("2026年12月8日")),
            (Locale::En, "2026-13-01", None),
            (Locale::En, "2026-12-32", None),
            (Locale::En, "not-a-date", None),
        ] {
            assert_eq!(
                calendar_date(locale, date).as_deref(),
                text,
                "{locale:?} {date}"
            );
        }
        for (locale, text) in [
            (Locale::En, "Dec 8, 2026"),
            (Locale::ZhTw, "2026年12月8日"),
            (Locale::Ko, "2026년 12월 8일"),
        ] {
            assert_eq!(journal_day_title(locale, 2026, 12, 8), text, "{locale:?}");
        }
    }

    #[test]
    fn helper_labels_map_english_messages_and_counts_to_catalog_texts() {
        assert_eq!(
            permanent_delete_description(Locale::En, 1),
            "Once deleted, you can't undo this action. Do you confirm?"
        );
        assert_eq!(
            permanent_delete_description(Locale::En, 2),
            "Once deleted, you can't undo this action. Do you confirm?"
        );
        assert_eq!(invite_joined(Locale::En, Some(" Team ")), "Joined Team.");
        assert_eq!(invite_joined(Locale::En, Some(" ")), "Joined workspace");
        assert_eq!(
            localize_sign_in_error(Locale::ZhHans, "Enter a 6-digit code."),
            "无效的验证码"
        );
        assert_eq!(
            localize_sign_in_error(Locale::En, "the sign-in step does not accept this action"),
            "Unable to sign in"
        );
    }

    #[test]
    fn legal_message_splits_around_both_links() {
        let parsed = parse_legal_message("A <1>terms</1> and <3>privacy</3>.");
        assert_eq!(
            (
                parsed.prefix,
                parsed.terms,
                parsed.middle,
                parsed.privacy,
                parsed.suffix
            ),
            ("A ", "terms", " and ", "privacy", ".")
        );
        assert_eq!(parse_legal_message("plain").prefix, "plain");
    }

    #[test]
    fn journal_week_weekday_labels_cover_tier1_locales_and_fallback() {
        for (locale, expected_short, expected_narrow) in [
            (
                Locale::En,
                ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"],
                ["S", "M", "T", "W", "T", "F", "S"],
            ),
            (
                Locale::Ja,
                ["日", "月", "火", "水", "木", "金", "土"],
                ["日", "月", "火", "水", "木", "金", "土"],
            ),
            (
                Locale::ZhHans,
                ["周日", "周一", "周二", "周三", "周四", "周五", "周六"],
                ["日", "一", "二", "三", "四", "五", "六"],
            ),
            (
                Locale::ZhHk,
                ["週日", "週一", "週二", "週三", "週四", "週五", "週六"],
                ["日", "一", "二", "三", "四", "五", "六"],
            ),
            (
                Locale::ZhTw,
                ["週日", "週一", "週二", "週三", "週四", "週五", "週六"],
                ["日", "一", "二", "三", "四", "五", "六"],
            ),
            (
                Locale::Fr,
                ["Dim", "Lun", "Mar", "Mer", "Jeu", "Ven", "Sam"],
                ["D", "L", "M", "M", "J", "V", "S"],
            ),
            (
                Locale::De,
                ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"],
                ["S", "M", "D", "M", "D", "F", "S"],
            ),
            (
                Locale::Ko,
                ["일", "월", "화", "수", "목", "금", "토"],
                ["일", "월", "화", "수", "목", "금", "토"],
            ),
        ] {
            let short: Vec<_> = (0..7)
                .map(|day| journal_week_weekday_label(locale, day, false))
                .collect();
            let narrow: Vec<_> = (0..7)
                .map(|day| journal_week_weekday_label(locale, day, true))
                .collect();
            assert_eq!(short, expected_short, "{locale:?} short");
            assert_eq!(narrow, expected_narrow, "{locale:?} narrow");
        }
    }

    #[test]
    fn delete_workspace_confirm_description_matches_web_0275_without_parens() {
        let en = super::delete_workspace_confirm_description(Locale::En, "Demo Workspace");
        assert_eq!(
            en,
            "Deleting Demo Workspace cannot be undone, please proceed with caution. All contents will be lost."
        );
        assert!(!en.contains('(') && !en.contains(')'));

        let zh = super::delete_workspace_confirm_description(Locale::ZhHans, "Demo Workspace");
        assert_eq!(
            zh,
            "删除 Demo Workspace 后将无法撤销，该工作区中的所有内容都将丢失。"
        );
        assert!(!zh.contains('(') && !zh.contains(')'));

        let ja = super::delete_workspace_confirm_description(Locale::Ja, "Demo Workspace");
        assert_eq!(
            ja,
            "Demo Workspace を削除すると元に戻せません。このワークスペースのすべての内容が失われます。"
        );
        assert!(!ja.contains('(') && !ja.contains(')'));
    }

    #[test]
    fn community_trash_and_backup_copy_matches_js_0275_without_english_fallback() {
        use affine_i18n::Key;

        for (locale, expected) in [
            (
                Locale::Es,
                "Una vez borrado, no podrás rehacerlo. Confirmas?",
            ),
            (
                Locale::EsAr,
                "Una vez borrado, no podrás rehacerlo. Confirmas?",
            ),
            (
                Locale::EsCl,
                "Una vez borrado, no podrás rehacerlo. Confirmas?",
            ),
            (
                Locale::Ko,
                "삭제하면 이 작업을 취소할 수 없습니다. 확인하시겠습니까?",
            ),
            (
                Locale::PtBr,
                "Uma vez excluído, você não poderá desfazer esta ação. Você confirma?",
            ),
            (
                Locale::Ru,
                "После удаления вы не сможете отменить это действие. Вы уверены?",
            ),
        ] {
            for count in [1, 3] {
                assert_eq!(
                    super::permanent_delete_description(locale, count),
                    expected,
                    "{locale:?} count={count}"
                );
            }
        }

        for (locale, delete_title, warning, deleted_on, restored, storage_title) in [
            (
                Locale::Es,
                "Eliminar Espacio de trabajo",
                "¿Está seguro de que desea eliminar este espacio de trabajo? Esta acción no se puede deshacer. Asegúrese de que ya no los necesita antes de continuar.",
                "Eliminado el 2026-12-01 a las 09:30",
                "Espacio de trabajo habilitado con éxito",
                "Eliminar archivos de bloque",
            ),
            (
                Locale::EsAr,
                "Eliminar Espacio de trabajo",
                "¿Está seguro de que desea eliminar este espacio de trabajo? Esta acción no se puede deshacer. Asegúrese de que ya no los necesita antes de continuar.",
                "Eliminado el 2026-12-01 a las 09:30",
                "Espacio de trabajo habilitado con éxito",
                "Eliminar archivos de bloque",
            ),
            (
                Locale::EsCl,
                "Eliminar Espacio de trabajo",
                "¿Está seguro de que desea eliminar este espacio de trabajo? Esta acción no se puede deshacer. Asegúrese de que ya no los necesita antes de continuar.",
                "Eliminado el 2026-12-01 a las 09:30",
                "Espacio de trabajo habilitado con éxito",
                "Eliminar archivos de bloque",
            ),
            (
                Locale::Ko,
                "워크스페이스 삭제",
                "이 워크스페이스를 삭제하시겠습니까? 이 작업은 취소할 수 없습니다. 진행하기 전에 더 이상 필요하지 않은지 확인하세요.",
                "2026-12-01 09:30에 삭제됨",
                "워크스페이스가 성공적으로 활성화되었습니다",
                "블롭 파일 삭제",
            ),
            (
                Locale::PtBr,
                "Excluir workspace",
                "Tem certeza de que deseja excluir este espaço de trabalho. Esta ação não pode ser desfeita. Certifique-se de que você não precisa mais deles antes de prosseguir.",
                "Excluído em 2026-12-01 às 09:30",
                "Espaço de trabalho ativado com sucesso",
                "Excluir arquivos blob",
            ),
        ] {
            assert_eq!(Key::SettingsBackupDeleteTitle.t(locale), delete_title);
            assert_eq!(Key::SettingsBackupDeleteWarning.t(locale), warning);
            assert_eq!(
                affine_i18n::settings_backup_deleted_on(locale, &"2026-12-01", &"09:30"),
                deleted_on
            );
            assert_eq!(Key::SettingsBackupRestoredNotice.t(locale), restored);
            assert_eq!(Key::SettingsStorageDeleteTitle.t(locale), storage_title);
        }
    }
}
