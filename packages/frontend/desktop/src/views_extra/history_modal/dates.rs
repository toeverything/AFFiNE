use crate::i18n::Locale;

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
        let copy = for_locale(locale);
        let mut hour = self.hour;
        match copy.hours {
            11 => hour %= 12,
            12 => hour = (hour + 11) % 12 + 1,
            24 if hour == 0 => hour = 24,
            _ => {}
        }
        let pattern = if self.hour < 12 { copy.am } else { copy.pm };
        let hour = localized_number(hour, copy.pad_hour, copy.zero);
        let minute = localized_number(self.minute, true, copy.zero);
        pattern.replace("{h}", &hour).replace("{m}", &minute)
    }
}

pub(super) fn day_label(day: i64, today: Option<i64>, locale: Locale) -> String {
    let copy = for_locale(locale);
    match today.map(|today| day - today) {
        Some(0) => copy.today.to_owned(),
        Some(-1) => copy.yesterday.to_owned(),
        Some(1) => copy.tomorrow.to_owned(),
        Some(-6..=-2 | 2..=6) => copy.weekdays[(day + 5).rem_euclid(7) as usize].to_owned(),
        _ => {
            let (_, month, date) = blocksuite_editor::block_flow::civil_from_days(day);
            copy.date
                .replace("{m}", copy.months[month as usize - 1])
                .replace("{d}", &localized_number(date, false, copy.zero))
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

pub(super) struct DateCopy {
    pub(super) current: &'static str,
    today: &'static str,
    yesterday: &'static str,
    tomorrow: &'static str,
    weekdays: [&'static str; 7],
    months: [&'static str; 12],
    date: &'static str,
    am: &'static str,
    pm: &'static str,
    hours: u8,
    pad_hour: bool,
    zero: char,
}

// Date patterns and names follow Intl.DateTimeFormat with Gregorian dates.
pub(super) fn for_locale(locale: Locale) -> &'static DateCopy {
    match locale {
        Locale::En => &DateCopy {
            current: "current",
            today: "today",
            yesterday: "yesterday",
            tomorrow: "tomorrow",
            weekdays: [
                "Saturday",
                "Sunday",
                "Monday",
                "Tuesday",
                "Wednesday",
                "Thursday",
                "Friday",
            ],
            months: [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ],
            date: "{m} {d}",
            am: "{h}:{m} AM",
            pm: "{h}:{m} PM",
            hours: 12,
            pad_hour: false,
            zero: '0',
        },
        Locale::ZhHans => &DateCopy {
            current: "当前",
            today: "今天",
            yesterday: "昨天",
            tomorrow: "明天",
            weekdays: [
                "星期六",
                "星期日",
                "星期一",
                "星期二",
                "星期三",
                "星期四",
                "星期五",
            ],
            months: [
                "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
            ],
            date: "{m}月{d}日",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::ZhHant => &DateCopy {
            current: "當前",
            today: "今天",
            yesterday: "昨天",
            tomorrow: "明天",
            weekdays: [
                "星期六",
                "星期日",
                "星期一",
                "星期二",
                "星期三",
                "星期四",
                "星期五",
            ],
            months: [
                "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
            ],
            date: "{m}月{d}日",
            am: "上午{h}:{m}",
            pm: "下午{h}:{m}",
            hours: 12,
            pad_hour: false,
            zero: '0',
        },
        Locale::Ja => &DateCopy {
            current: "現在",
            today: "今日",
            yesterday: "昨日",
            tomorrow: "明日",
            weekdays: [
                "土曜日",
                "日曜日",
                "月曜日",
                "火曜日",
                "水曜日",
                "木曜日",
                "金曜日",
            ],
            months: [
                "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
            ],
            date: "{m}月{d}日",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: false,
            zero: '0',
        },
        Locale::Ko => &DateCopy {
            current: "현재",
            today: "오늘",
            yesterday: "어제",
            tomorrow: "내일",
            weekdays: [
                "토요일",
                "일요일",
                "월요일",
                "화요일",
                "수요일",
                "목요일",
                "금요일",
            ],
            months: [
                "1월", "2월", "3월", "4월", "5월", "6월", "7월", "8월", "9월", "10월", "11월",
                "12월",
            ],
            date: "{m} {d}일",
            am: "오전 {h}:{m}",
            pm: "오후 {h}:{m}",
            hours: 12,
            pad_hour: false,
            zero: '0',
        },
        Locale::De => &DateCopy {
            current: "aktuell",
            today: "heute",
            yesterday: "gestern",
            tomorrow: "morgen",
            weekdays: [
                "Samstag",
                "Sonntag",
                "Montag",
                "Dienstag",
                "Mittwoch",
                "Donnerstag",
                "Freitag",
            ],
            months: [
                "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.",
                "Nov.", "Dez.",
            ],
            date: "{d}. {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::Fr => &DateCopy {
            current: "actuel",
            today: "aujourd'hui",
            yesterday: "hier",
            tomorrow: "demain",
            weekdays: [
                "samedi", "dimanche", "lundi", "mardi", "mercredi", "jeudi", "vendredi",
            ],
            months: [
                "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.",
                "nov.", "déc.",
            ],
            date: "{d} {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::Es => &DateCopy {
            current: "actual",
            today: "hoy",
            yesterday: "ayer",
            tomorrow: "mañana",
            weekdays: [
                "sábado",
                "domingo",
                "lunes",
                "martes",
                "miércoles",
                "jueves",
                "viernes",
            ],
            months: [
                "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sept", "oct", "nov", "dic",
            ],
            date: "{d} {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: false,
            zero: '0',
        },
        Locale::PtBr => &DateCopy {
            current: "atual",
            today: "hoje",
            yesterday: "ontem",
            tomorrow: "amanhã",
            weekdays: [
                "sábado",
                "domingo",
                "segunda-feira",
                "terça-feira",
                "quarta-feira",
                "quinta-feira",
                "sexta-feira",
            ],
            months: [
                "jan.", "fev.", "mar.", "abr.", "mai.", "jun.", "jul.", "ago.", "set.", "out.",
                "nov.", "dez.",
            ],
            date: "{d} de {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::Ru => &DateCopy {
            current: "текущий",
            today: "сегодня",
            yesterday: "вчера",
            tomorrow: "завтра",
            weekdays: [
                "суббота",
                "воскресенье",
                "понедельник",
                "вторник",
                "среда",
                "четверг",
                "пятница",
            ],
            months: [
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
            date: "{d} {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::Pl => &DateCopy {
            current: "bieżący",
            today: "dzisiaj",
            yesterday: "wcz.",
            tomorrow: "jutro",
            weekdays: [
                "sobota",
                "niedziela",
                "poniedziałek",
                "wtorek",
                "środa",
                "czwartek",
                "piątek",
            ],
            months: [
                "sty", "lut", "mar", "kwi", "maj", "cze", "lip", "sie", "wrz", "paź", "lis", "gru",
            ],
            date: "{d} {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::Uk => &DateCopy {
            current: "поточний",
            today: "сьогодні",
            yesterday: "учора",
            tomorrow: "завтра",
            weekdays: [
                "субота",
                "неділя",
                "понеділок",
                "вівторок",
                "середа",
                "четвер",
                "пʼятниця",
            ],
            months: [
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
            date: "{d} {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::It => &DateCopy {
            current: "attuale",
            today: "oggi",
            yesterday: "ieri",
            tomorrow: "domani",
            weekdays: [
                "sabato",
                "domenica",
                "lunedì",
                "martedì",
                "mercoledì",
                "giovedì",
                "venerdì",
            ],
            months: [
                "gen", "feb", "mar", "apr", "mag", "giu", "lug", "ago", "set", "ott", "nov", "dic",
            ],
            date: "{d} {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::Ca => &DateCopy {
            current: "actual",
            today: "avui",
            yesterday: "ahir",
            tomorrow: "demà",
            weekdays: [
                "dissabte",
                "diumenge",
                "dilluns",
                "dimarts",
                "dimecres",
                "dijous",
                "divendres",
            ],
            months: [
                "de gen.", "de febr.", "de març", "d’abr.", "de maig", "de juny", "de jul.",
                "d’ag.", "de set.", "d’oct.", "de nov.", "de des.",
            ],
            date: "{d} {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: false,
            zero: '0',
        },
        Locale::Da => &DateCopy {
            current: "current",
            today: "i dag",
            yesterday: "i går",
            tomorrow: "i morgen",
            weekdays: [
                "lørdag", "søndag", "mandag", "tirsdag", "onsdag", "torsdag", "fredag",
            ],
            months: [
                "jan.", "feb.", "mar.", "apr.", "maj", "jun.", "jul.", "aug.", "sep.", "okt.",
                "nov.", "dec.",
            ],
            date: "{d}. {m}",
            am: "{h}.{m}",
            pm: "{h}.{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::NbNo => &DateCopy {
            current: "nåværende",
            today: "i dag",
            yesterday: "i går",
            tomorrow: "i morgen",
            weekdays: [
                "lørdag", "søndag", "mandag", "tirsdag", "onsdag", "torsdag", "fredag",
            ],
            months: [
                "jan.", "feb.", "mars", "apr.", "mai", "juni", "juli", "aug.", "sep.", "okt.",
                "nov.", "des.",
            ],
            date: "{d}. {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::SvSe => &DateCopy {
            current: "aktuell",
            today: "idag",
            yesterday: "igår",
            tomorrow: "imorgon",
            weekdays: [
                "lördag", "söndag", "måndag", "tisdag", "onsdag", "torsdag", "fredag",
            ],
            months: [
                "jan.", "feb.", "mars", "apr.", "maj", "juni", "juli", "aug.", "sep.", "okt.",
                "nov.", "dec.",
            ],
            date: "{d} {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::Ar => &DateCopy {
            current: "الحالي",
            today: "اليوم",
            yesterday: "أمس",
            tomorrow: "غدًا",
            weekdays: [
                "السبت",
                "الأحد",
                "الاثنين",
                "الثلاثاء",
                "الأربعاء",
                "الخميس",
                "الجمعة",
            ],
            months: [
                "يناير",
                "فبراير",
                "مارس",
                "أبريل",
                "مايو",
                "يونيو",
                "يوليو",
                "أغسطس",
                "سبتمبر",
                "أكتوبر",
                "نوفمبر",
                "ديسمبر",
            ],
            date: "{d} {m}",
            am: "{h}:{m} ص",
            pm: "{h}:{m} م",
            hours: 12,
            pad_hour: false,
            zero: '0',
        },
        Locale::Fa => &DateCopy {
            current: "فعلی",
            today: "امروز",
            yesterday: "دیروز",
            tomorrow: "فردا",
            weekdays: [
                "شنبه",
                "یکشنبه",
                "دوشنبه",
                "سه‌شنبه",
                "چهارشنبه",
                "پنجشنبه",
                "جمعه",
            ],
            months: [
                "ژانویه",
                "فوریه",
                "مارس",
                "آوریل",
                "مه",
                "ژوئن",
                "ژوئیه",
                "اوت",
                "سپتامبر",
                "اکتبر",
                "نوامبر",
                "دسامبر",
            ],
            date: "{d} {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: false,
            zero: '۰',
        },
        Locale::Tr => &DateCopy {
            current: "mevcut",
            today: "Bugün",
            yesterday: "dün",
            tomorrow: "yarın",
            weekdays: [
                "Cumartesi",
                "Pazar",
                "Pazartesi",
                "Salı",
                "Çarşamba",
                "Perşembe",
                "Cuma",
            ],
            months: [
                "Oca", "Şub", "Mar", "Nis", "May", "Haz", "Tem", "Ağu", "Eyl", "Eki", "Kas", "Ara",
            ],
            date: "{d} {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::Hi => &DateCopy {
            current: "current",
            today: "आज",
            yesterday: "बीता कल",
            tomorrow: "आने वाला कल",
            weekdays: [
                "शनिवार",
                "रविवार",
                "सोमवार",
                "मंगलवार",
                "बुधवार",
                "गुरुवार",
                "शुक्रवार",
            ],
            months: [
                "जन॰",
                "फ़र॰",
                "मार्च",
                "अप्रैल",
                "मई",
                "जून",
                "जुल॰",
                "अग॰",
                "सित॰",
                "अक्टू॰",
                "नव॰",
                "दिस॰",
            ],
            date: "{d} {m}",
            am: "{h}:{m} am",
            pm: "{h}:{m} pm",
            hours: 12,
            pad_hour: false,
            zero: '0',
        },
        Locale::Kk => &DateCopy {
            current: "ағымдағы",
            today: "бүгін",
            yesterday: "кеше",
            tomorrow: "ертең",
            weekdays: [
                "сенбі",
                "жексенбі",
                "дүйсенбі",
                "сейсенбі",
                "сәрсенбі",
                "бейсенбі",
                "жұма",
            ],
            months: [
                "қаң.", "ақп.", "нау.", "сәу.", "мам.", "мау.", "шіл.", "там.", "қыр.", "қаз.",
                "қар.", "жел.",
            ],
            date: "{d} {m}",
            am: "{h}:{m}",
            pm: "{h}:{m}",
            hours: 23,
            pad_hour: true,
            zero: '0',
        },
        Locale::Ur => &DateCopy {
            current: "موجودہ",
            today: "آج",
            yesterday: "کل",
            tomorrow: "آئندہ کل",
            weekdays: ["ہفتہ", "اتوار", "پیر", "منگل", "بدھ", "جمعرات", "جمعہ"],
            months: [
                "جنوری",
                "فروری",
                "مارچ",
                "اپریل",
                "مئی",
                "جون",
                "جولائی",
                "اگست",
                "ستمبر",
                "اکتوبر",
                "نومبر",
                "دسمبر",
            ],
            date: "{d} {m}",
            am: "{h}:{m} AM",
            pm: "{h}:{m} PM",
            hours: 12,
            pad_hour: false,
            zero: '0',
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{day_label, local_time};
    use crate::i18n::Locale;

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
