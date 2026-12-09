//! Gregorian date labels and patterns for the shell locales.

mod rest;

use super::{Locale, LocaleCache, compact_pool, compact_strings};

compact_strings! {
    pub(crate) struct CalendarStrings {
        pub(crate) months: [str; 12],
        pub(crate) date_months: [str; 12],
        pub(crate) weekdays: [str; 7],
        pub(crate) narrow_weekdays: [str; 7],
        pub(crate) long_weekdays: [str; 7],
        pub(crate) date: str,
        pub(crate) month: str,
    }
}

impl CalendarStrings {
    pub(crate) fn format_date(&self, date: &str) -> Option<String> {
        let mut parts = date.splitn(3, '-');
        let year = parts.next()?.parse::<u16>().ok()?;
        let month = parts.next()?.parse::<usize>().ok()?;
        let day = parts.next()?.parse::<u8>().ok()?;
        let month = self.date_months.get(month.checked_sub(1)?)?;
        if !(1..=31).contains(&day) {
            return None;
        }
        Some(
            self.date
                .replace("{year}", &year.to_string())
                .replace("{month}", month)
                .replace("{day}", &day.to_string()),
        )
    }
}

pub(super) fn strings(locale: Locale) -> &'static CalendarStrings {
    static TABLES: LocaleCache<CalendarStrings> = LocaleCache::new();
    TABLES.get(locale, &EN, pool, CalendarStrings::decode)
}

pub(super) static EN: CalendarStrings = CalendarStrings {
    months: [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    date_months: [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ],
    weekdays: ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"],
    narrow_weekdays: ["S", "M", "T", "W", "T", "F", "S"],
    long_weekdays: [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ],
    date: "{month} {day}, {year}",
    month: "{month} {year}",
};

fn pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => compact_pool!(CalendarStrings {
            months: [
                "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
            ],
            date_months: [
                "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
            ],
            weekdays: ["周日", "周一", "周二", "周三", "周四", "周五", "周六"],
            narrow_weekdays: ["日", "一", "二", "三", "四", "五", "六"],
            long_weekdays: [
                "星期日",
                "星期一",
                "星期二",
                "星期三",
                "星期四",
                "星期五",
                "星期六",
            ],
            date: "{year}年{month}月{day}日",
            month: "{year}年{month}月",
        }),
        Locale::ZhHant => compact_pool!(CalendarStrings {
            months: [
                "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
            ],
            date_months: [
                "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
            ],
            weekdays: ["周日", "周一", "周二", "周三", "周四", "周五", "周六"],
            narrow_weekdays: ["日", "一", "二", "三", "四", "五", "六"],
            long_weekdays: [
                "星期日",
                "星期一",
                "星期二",
                "星期三",
                "星期四",
                "星期五",
                "星期六",
            ],
            date: "{year}年{month}月{day}日",
            month: "{year}年{month}月",
        }),
        Locale::Ja => compact_pool!(CalendarStrings {
            months: [
                "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
            ],
            date_months: [
                "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
            ],
            weekdays: ["日", "月", "火", "水", "木", "金", "土"],
            narrow_weekdays: ["日", "月", "火", "水", "木", "金", "土"],
            long_weekdays: [
                "日曜日",
                "月曜日",
                "火曜日",
                "水曜日",
                "木曜日",
                "金曜日",
                "土曜日",
            ],
            date: "{year}年{month}月{day}日",
            month: "{year}年{month}月",
        }),
        Locale::Ko => compact_pool!(CalendarStrings {
            months: [
                "1월", "2월", "3월", "4월", "5월", "6월", "7월", "8월", "9월", "10월", "11월",
                "12월",
            ],
            date_months: [
                "1월", "2월", "3월", "4월", "5월", "6월", "7월", "8월", "9월", "10월", "11월",
                "12월",
            ],
            weekdays: ["일", "월", "화", "수", "목", "금", "토"],
            narrow_weekdays: ["일", "월", "화", "수", "목", "금", "토"],
            long_weekdays: [
                "일요일",
                "월요일",
                "화요일",
                "수요일",
                "목요일",
                "금요일",
                "토요일",
            ],
            date: "{year}년 {month} {day}일",
            month: "{year}년 {month}",
        }),
        Locale::De => compact_pool!(CalendarStrings {
            months: [
                "Januar",
                "Februar",
                "März",
                "April",
                "Mai",
                "Juni",
                "Juli",
                "August",
                "September",
                "Oktober",
                "November",
                "Dezember",
            ],
            date_months: [
                "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.",
                "Nov.", "Dez.",
            ],
            weekdays: ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"],
            narrow_weekdays: ["S", "M", "D", "M", "D", "F", "S"],
            long_weekdays: [
                "Sonntag",
                "Montag",
                "Dienstag",
                "Mittwoch",
                "Donnerstag",
                "Freitag",
                "Samstag",
            ],
            date: "{day}. {month} {year}",
            month: "{month} {year}",
        }),
        Locale::Fr => compact_pool!(CalendarStrings {
            months: [
                "janvier",
                "février",
                "mars",
                "avril",
                "mai",
                "juin",
                "juillet",
                "août",
                "septembre",
                "octobre",
                "novembre",
                "décembre",
            ],
            date_months: [
                "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.",
                "nov.", "déc.",
            ],
            weekdays: ["Di", "Lu", "Ma", "Me", "Je", "Ve", "Sa"],
            narrow_weekdays: ["D", "L", "M", "M", "J", "V", "S"],
            long_weekdays: [
                "dimanche", "lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi",
            ],
            date: "{day} {month} {year}",
            month: "{month} {year}",
        }),
        Locale::Es => compact_pool!(CalendarStrings {
            months: [
                "enero",
                "febrero",
                "marzo",
                "abril",
                "mayo",
                "junio",
                "julio",
                "agosto",
                "septiembre",
                "octubre",
                "noviembre",
                "diciembre",
            ],
            date_months: [
                "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sept", "oct", "nov",
                "dic",
            ],
            weekdays: ["Do", "Lu", "Ma", "Mi", "Ju", "Vi", "Sá"],
            narrow_weekdays: ["D", "L", "M", "X", "J", "V", "S"],
            long_weekdays: [
                "domingo",
                "lunes",
                "martes",
                "miércoles",
                "jueves",
                "viernes",
                "sábado",
            ],
            date: "{day} {month} {year}",
            month: "{month} de {year}",
        }),
        Locale::PtBr => compact_pool!(CalendarStrings {
            months: [
                "janeiro",
                "fevereiro",
                "março",
                "abril",
                "maio",
                "junho",
                "julho",
                "agosto",
                "setembro",
                "outubro",
                "novembro",
                "dezembro",
            ],
            date_months: [
                "jan.", "fev.", "mar.", "abr.", "mai.", "jun.", "jul.", "ago.", "set.", "out.",
                "nov.", "dez.",
            ],
            weekdays: ["Do", "Se", "Te", "Qu", "Qu", "Se", "Sá"],
            narrow_weekdays: ["D", "S", "T", "Q", "Q", "S", "S"],
            long_weekdays: [
                "domingo",
                "segunda-feira",
                "terça-feira",
                "quarta-feira",
                "quinta-feira",
                "sexta-feira",
                "sábado",
            ],
            date: "{day} de {month} de {year}",
            month: "{month} de {year}",
        }),
        Locale::Ru => compact_pool!(CalendarStrings {
            months: [
                "январь",
                "февраль",
                "март",
                "апрель",
                "май",
                "июнь",
                "июль",
                "август",
                "сентябрь",
                "октябрь",
                "ноябрь",
                "декабрь",
            ],
            date_months: [
                "янв.",
                "февр.",
                "мар.",
                "апр.",
                "мая",
                "июн.",
                "июл.",
                "авг.",
                "сент.",
                "окт.",
                "нояб.",
                "дек.",
            ],
            weekdays: ["Вс", "Пн", "Вт", "Ср", "Чт", "Пт", "Сб"],
            narrow_weekdays: ["В", "П", "В", "С", "Ч", "П", "С"],
            long_weekdays: [
                "воскресенье",
                "понедельник",
                "вторник",
                "среда",
                "четверг",
                "пятница",
                "суббота",
            ],
            date: "{day} {month} {year} г.",
            month: "{month} {year} г.",
        }),
        Locale::Pl => compact_pool!(CalendarStrings {
            months: [
                "styczeń",
                "luty",
                "marzec",
                "kwiecień",
                "maj",
                "czerwiec",
                "lipiec",
                "sierpień",
                "wrzesień",
                "październik",
                "listopad",
                "grudzień",
            ],
            date_months: [
                "sty", "lut", "mar", "kwi", "maj", "cze", "lip", "sie", "wrz", "paź", "lis", "gru",
            ],
            weekdays: ["Nd", "Pn", "Wt", "Śr", "Cz", "Pt", "So"],
            narrow_weekdays: ["N", "P", "W", "Ś", "C", "P", "S"],
            long_weekdays: [
                "niedziela",
                "poniedziałek",
                "wtorek",
                "środa",
                "czwartek",
                "piątek",
                "sobota",
            ],
            date: "{day} {month} {year}",
            month: "{month} {year}",
        }),
        Locale::Uk => compact_pool!(CalendarStrings {
            months: [
                "січень",
                "лютий",
                "березень",
                "квітень",
                "травень",
                "червень",
                "липень",
                "серпень",
                "вересень",
                "жовтень",
                "листопад",
                "грудень",
            ],
            date_months: [
                "січ.",
                "лют.",
                "бер.",
                "квіт.",
                "трав.",
                "черв.",
                "лип.",
                "серп.",
                "вер.",
                "жовт.",
                "лист.",
                "груд.",
            ],
            weekdays: ["Нд", "Пн", "Вт", "Ср", "Чт", "Пт", "Сб"],
            narrow_weekdays: ["Н", "П", "В", "С", "Ч", "П", "С"],
            long_weekdays: [
                "неділя",
                "понеділок",
                "вівторок",
                "середа",
                "четвер",
                "пʼятниця",
                "субота",
            ],
            date: "{day} {month} {year} р.",
            month: "{month} {year} р.",
        }),
        Locale::It
        | Locale::Ca
        | Locale::Da
        | Locale::NbNo
        | Locale::SvSe
        | Locale::Ar
        | Locale::Fa
        | Locale::Tr
        | Locale::Hi
        | Locale::Kk
        | Locale::Ur => return rest::pool(locale),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            CalendarStrings::named_texts,
            pool,
            CalendarStrings::decode,
            strings,
            &[],
        );
    }
}
