//! Day groups and times of the history timeline. The names and patterns come from the text
//! catalog; the hour cycle and the digits follow `Intl.DateTimeFormat` with Gregorian dates.

use affine_i18n::Key;
use ui_i18n::Locale;

/// Weekday names from Saturday, so that day 0 of the Unix epoch (a Thursday) is index 5.
const WEEKDAYS: [Key; 7] = [
    Key::DocHistoryDatesWeekdaySat,
    Key::DocHistoryDatesWeekdaySun,
    Key::DocHistoryDatesWeekdayMon,
    Key::DocHistoryDatesWeekdayTue,
    Key::DocHistoryDatesWeekdayWed,
    Key::DocHistoryDatesWeekdayThu,
    Key::DocHistoryDatesWeekdayFri,
];

const MONTHS: [Key; 12] = [
    Key::DocHistoryDatesMonthJan,
    Key::DocHistoryDatesMonthFeb,
    Key::DocHistoryDatesMonthMar,
    Key::DocHistoryDatesMonthApr,
    Key::DocHistoryDatesMonthMay,
    Key::DocHistoryDatesMonthJun,
    Key::DocHistoryDatesMonthJul,
    Key::DocHistoryDatesMonthAug,
    Key::DocHistoryDatesMonthSep,
    Key::DocHistoryDatesMonthOct,
    Key::DocHistoryDatesMonthNov,
    Key::DocHistoryDatesMonthDec,
];

pub(super) struct LocalTime {
    pub(super) day: i64,
    hour: u32,
    minute: u32,
}

pub(super) fn local_time(ms: i64, offset: i32) -> LocalTime {
    let minute = ms.div_euclid(60_000) + i64::from(offset);
    let clock = minute.rem_euclid(1440) as u32;
    LocalTime {
        day: minute.div_euclid(1440),
        hour: clock / 60,
        minute: clock % 60,
    }
}

impl LocalTime {
    pub(super) fn clock(&self, locale: Locale) -> String {
        let style = ClockStyle::of(locale);
        let hour = style.hour(self.hour);
        let minute = localized_number(self.minute, true, style.zero);
        if self.hour < 12 {
            affine_i18n::doc_history_dates_time_am(locale, &hour, &minute)
        } else {
            affine_i18n::doc_history_dates_time_pm(locale, &hour, &minute)
        }
    }
}

/// The date and time of `ms` in the local time of `offset`, as `i18nTime` writes it by default:
/// `Intl.DateTimeFormat` with the year, the short month, the day, and the time to the second.
/// Only the Tier-1 locales have these patterns, so the others take the whole `en` format rather
/// than an `en` pattern with their own hour cycle, digits, and month names.
pub(crate) fn date_time(ms: i64, offset: i32, locale: Locale) -> String {
    let locale = if locale.is_tier1() {
        locale
    } else {
        Locale::En
    };
    let local = local_time(ms, offset);
    let (year, month, day) = blocksuite_editor::block_flow::civil_from_days(local.day);
    let style = ClockStyle::of(locale);
    let hour = style.hour(local.hour);
    let minute = localized_number(local.minute, true, style.zero);
    let second = localized_number(ms.div_euclid(1000).rem_euclid(60) as u32, true, style.zero);
    let time = if local.hour < 12 {
        affine_i18n::desktop_qs_time_am(locale, &hour, &minute, &second)
    } else {
        affine_i18n::desktop_qs_time_pm(locale, &hour, &minute, &second)
    };
    let year = u32::try_from(year).map_or_else(
        |_| year.to_string(),
        |year| localized_number(year, false, style.zero),
    );
    affine_i18n::desktop_qs_date_time(
        locale,
        &MONTHS[month as usize - 1].t(locale),
        &localized_number(day, false, style.zero),
        &year,
        &time,
    )
}

/// The short local date and hour:minute clock of `ms` at `offset`, matching JS `i18nTime`
/// `{ absolute: { accuracy: 'day' } }` and `{ absolute: { accuracy: 'minute', noDate: true, noYear: true } }`.
/// Tier-1 locales and community locales with localized backup templates (`es`, `es-AR`, `es-CL`,
/// `ko`, `pt-BR`) use their own date/time patterns; other locales take the whole `en` format.
pub(crate) fn short_date_and_clock(ms: i64, offset: i32, locale: Locale) -> (String, String) {
    let locale = if locale.is_tier1()
        || matches!(
            locale,
            Locale::Es | Locale::EsAr | Locale::EsCl | Locale::Ko | Locale::PtBr
        ) {
        locale
    } else {
        Locale::En
    };
    let local = local_time(ms, offset);
    let (year, month, day) = blocksuite_editor::block_flow::civil_from_days(local.day);
    let zero = ClockStyle::of(locale).zero;
    let year = u32::try_from(year).map_or_else(
        |_| year.to_string(),
        |year| localized_number(year, false, zero),
    );
    let date = affine_i18n::shell_calendar_date(
        locale,
        &MONTHS[month as usize - 1].t(locale),
        &localized_number(day, false, zero),
        &year,
    );
    (date, local.clock(locale))
}

pub(super) fn day_label(day: i64, today: Option<i64>, locale: Locale) -> String {
    match today.map(|today| day - today) {
        Some(0) => Key::DocHistoryDatesToday.t(locale).to_owned(),
        Some(-1) => Key::DocHistoryDatesYesterday.t(locale).to_owned(),
        Some(1) => Key::DocHistoryDatesTomorrow.t(locale).to_owned(),
        Some(-6..=-2 | 2..=6) => WEEKDAYS[(day + 5).rem_euclid(7) as usize]
            .t(locale)
            .to_owned(),
        _ => {
            let (_, month, date) = blocksuite_editor::block_flow::civil_from_days(day);
            let zero = ClockStyle::of(locale).zero;
            affine_i18n::doc_history_dates_date(
                locale,
                &MONTHS[month as usize - 1].t(locale),
                &localized_number(date, false, zero),
            )
        }
    }
}

fn localized_number(value: u32, pad: bool, zero: char) -> String {
    let ascii = if pad {
        format!("{value:02}")
    } else {
        value.to_string()
    };
    if zero == '0' {
        return ascii;
    }
    ascii
        .bytes()
        .map(|digit| char::from_u32(u32::from(zero) + u32::from(digit - b'0')).unwrap_or(zero))
        .collect()
}

/// The hour cycle (`11`, `12`, `23`, or `24`), the hour padding, and the zero digit of a locale.
struct ClockStyle {
    hours: u8,
    pad_hour: bool,
    zero: char,
}

impl ClockStyle {
    fn hour(&self, hour: u32) -> String {
        let shown = match self.hours {
            11 => hour % 12,
            12 => (hour + 11) % 12 + 1,
            24 if hour == 0 => 24,
            _ => hour,
        };
        localized_number(shown, self.pad_hour, self.zero)
    }

    const fn of(locale: Locale) -> Self {
        let (hours, pad_hour, zero) = match locale {
            Locale::En
            | Locale::ZhTw
            | Locale::ZhHk
            | Locale::Ko
            | Locale::Ar
            | Locale::Hi
            | Locale::Ur
            | Locale::Hu => (12, false, '0'),
            Locale::Ja | Locale::Es | Locale::Ca => (23, false, '0'),
            Locale::Fa => (23, false, '\u{06f0}'),
            Locale::ZhHans
            | Locale::De
            | Locale::Fr
            | Locale::EsAr
            | Locale::EsCl
            | Locale::PtBr
            | Locale::Ru
            | Locale::Pl
            | Locale::Uk
            | Locale::It
            | Locale::Da
            | Locale::NbNo
            | Locale::SvSe
            | Locale::Tr
            | Locale::Kk => (23, true, '0'),
        };
        Self {
            hours,
            pad_hour,
            zero,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{date_time, day_label, local_time};
    use ui_i18n::Locale;

    #[test]
    fn history_groups_and_times_follow_local_dates_and_locale() {
        for (ms, offset, locale, day, time) in [
            (0, 0, Locale::En, 0, "12:00 AM"),
            (0, -60, Locale::De, -1, "23:00"),
            (82_800_000, 60, Locale::Fr, 1, "00:00"),
        ] {
            let local = local_time(ms, offset);
            assert_eq!((local.day, local.clock(locale).as_str()), (day, time));
        }
        assert_eq!(day_label(0, Some(0), Locale::En).to_lowercase(), "today");
        assert_eq!(day_label(0, Some(1), Locale::En), "yesterday");
        assert_eq!(day_label(0, Some(2), Locale::En), "Thursday");
        assert_eq!(day_label(0, Some(20), Locale::En), "Jan 1");
    }

    #[test]
    fn date_times_follow_intl_in_tier_one_locales_and_en_elsewhere() {
        // 2026-12-13 03:54:22 UTC.
        let ms = 1_797_134_062_000;
        for (offset, locale, expected) in [
            (0, Locale::En, "Dec 13, 2026, 3:54:22 AM"),
            (720, Locale::En, "Dec 13, 2026, 3:54:22 PM"),
            (0, Locale::Ja, "2026年12月13日 3:54:22"),
            (0, Locale::ZhHans, "2026年12月13日 03:54:22"),
            (0, Locale::ZhTw, "2026年12月13日 上午3:54:22"),
            (0, Locale::ZhHk, "2026年12月13日 上午3:54:22"),
            (0, Locale::Fr, "13 déc. 2026, 03:54:22"),
            (0, Locale::De, "13. Dez. 2026, 03:54:22"),
            (-240, Locale::En, "Dec 12, 2026, 11:54:22 PM"),
        ] {
            assert_eq!(
                date_time(ms, offset, locale),
                expected,
                "{locale:?} {offset}"
            );
        }
        // A 12-hour clock never shows hour 0 or an hour past 12, in any locale.
        for locale in Locale::ALL {
            for offset in [-234, 0, 720] {
                let text = date_time(ms, offset, locale);
                if !locale.is_tier1() {
                    assert_eq!(text, date_time(ms, offset, Locale::En), "{locale:?}");
                }
                if let Some(clock) = text
                    .strip_suffix(" AM")
                    .or_else(|| text.strip_suffix(" PM"))
                {
                    let hour: u32 = clock
                        .rsplit(' ')
                        .next()
                        .and_then(|time| time.split(':').next())
                        .and_then(|hour| hour.parse().ok())
                        .unwrap_or_else(|| panic!("{locale:?}: {text}"));
                    assert!((1..=12).contains(&hour), "{locale:?}: {text}");
                }
            }
        }
    }
}
