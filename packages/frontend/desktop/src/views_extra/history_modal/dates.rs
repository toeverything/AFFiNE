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
        let mut hour = self.hour;
        match style.hours {
            11 => hour %= 12,
            12 => hour = (hour + 11) % 12 + 1,
            24 if hour == 0 => hour = 24,
            _ => {}
        }
        let hour = localized_number(hour, style.pad_hour, style.zero);
        let minute = localized_number(self.minute, true, style.zero);
        if self.hour < 12 {
            affine_i18n::doc_history_dates_time_am(locale, &hour, &minute)
        } else {
            affine_i18n::doc_history_dates_time_pm(locale, &hour, &minute)
        }
    }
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
            Locale::Ja | Locale::Es | Locale::EsAr | Locale::EsCl | Locale::Ca => (23, false, '0'),
            Locale::Fa => (23, false, '\u{06f0}'),
            Locale::ZhHans
            | Locale::De
            | Locale::Fr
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
    use super::{day_label, local_time};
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
}
