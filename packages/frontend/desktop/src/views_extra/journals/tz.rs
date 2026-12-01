//! The local time zone that splits journal activity into calendar days, as `dayjs` does in the
//! web panel.

/// The local time zone of the browser.
#[cfg(target_arch = "wasm32")]
pub(crate) struct LocalZone;

#[cfg(target_arch = "wasm32")]
impl LocalZone {
    pub(crate) fn system() -> Self {
        Self
    }

    /// Minutes that the local calendar runs ahead of UTC at `ms`.
    pub(crate) fn offset_minutes(&self, ms: i64) -> i32 {
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64));
        let offset = date.get_timezone_offset();
        if offset.is_finite() {
            -(offset.round() as i32)
        } else {
            0
        }
    }
}

/// A time zone read once from a zone file or a POSIX `TZ` rule.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum LocalZone {
    /// A constant UTC offset in seconds.
    Fixed(i32),
    Tzif(Tzif),
    Posix(PosixRule),
}

#[cfg(not(target_arch = "wasm32"))]
impl LocalZone {
    /// The zone of `TZ`, or of `/etc/localtime` without it.
    pub(crate) fn system() -> Self {
        Self::from_tz(std::env::var("TZ").ok().as_deref())
    }

    /// The zone of a `TZ` value: a zone file name, an absolute zone file path, or a POSIX rule.
    /// Without a value, the zone in `/etc/localtime`. A zone that does not read is UTC.
    pub(crate) fn from_tz(tz: Option<&str>) -> Self {
        let zone = match tz.map(|raw| raw.strip_prefix(':').unwrap_or(raw)) {
            None => std::fs::read("/etc/localtime")
                .ok()
                .and_then(|data| Tzif::parse(&data))
                .map(Self::Tzif),
            Some("" | "UTC" | "GMT" | "Z") => None,
            Some(name) => {
                let files = if name.starts_with('/') {
                    vec![name.to_owned()]
                } else {
                    ["/usr/share/zoneinfo", "/var/db/timezone/zoneinfo"]
                        .map(|dir| format!("{dir}/{name}"))
                        .to_vec()
                };
                files
                    .iter()
                    .find_map(|file| std::fs::read(file).ok())
                    .and_then(|data| Tzif::parse(&data))
                    .map(Self::Tzif)
                    .or_else(|| PosixRule::parse(name).map(Self::Posix))
            }
        };
        zone.unwrap_or(Self::Fixed(0))
    }

    /// Minutes that the zone runs ahead of UTC at `ms`.
    pub(crate) fn offset_minutes(&self, ms: i64) -> i32 {
        let secs = ms.div_euclid(1000);
        let seconds = match self {
            Self::Fixed(offset) => *offset,
            Self::Tzif(tzif) => tzif.offset(secs),
            Self::Posix(rule) => rule.offset(secs),
        };
        seconds / 60
    }
}

/// The transitions of a TZif zone file (RFC 8536).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Tzif {
    transitions: Vec<i64>,
    /// The local time type that starts at each transition.
    indices: Vec<u8>,
    /// UTC offset in seconds and daylight saving flag of each local time type.
    types: Vec<(i32, bool)>,
    /// The rule after the last transition.
    footer: Option<PosixRule>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Tzif {
    fn parse(data: &[u8]) -> Option<Self> {
        let be32 = |at: usize| -> Option<[u8; 4]> { data.get(at..at + 4)?.try_into().ok() };
        let header = |at: usize| -> Option<[usize; 6]> {
            if data.get(at..at + 4)? != b"TZif" {
                return None;
            }
            let mut counts = [0; 6];
            for (index, count) in counts.iter_mut().enumerate() {
                *count = u32::from_be_bytes(be32(at + 20 + index * 4)?) as usize;
            }
            Some(counts)
        };
        let mut counts = header(0)?;
        let (mut start, mut time_size) = (44, 4);
        if data.get(4).is_some_and(|version| *version >= b'2') {
            // Skip the 32-bit block. The 64-bit block after it has the same layout.
            let [isut, isstd, leap, times, types, chars] = counts;
            let second = 44 + times * 5 + types * 6 + chars + leap * 8 + isstd + isut;
            counts = header(second)?;
            (start, time_size) = (second + 44, 8);
        }
        let [isut, isstd, leap, times, types, chars] = counts;
        let transitions = (0..times)
            .map(|index| {
                let at = start + index * time_size;
                Some(if time_size == 8 {
                    i64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?)
                } else {
                    i64::from(i32::from_be_bytes(be32(at)?))
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let indices_at = start + times * time_size;
        let indices = data.get(indices_at..indices_at + times)?.to_vec();
        let types_at = indices_at + times;
        let types = (0..types)
            .map(|index| {
                let at = types_at + index * 6;
                Some((i32::from_be_bytes(be32(at)?), *data.get(at + 4)? != 0))
            })
            .collect::<Option<Vec<_>>>()?;
        if types.is_empty()
            || indices
                .iter()
                .any(|&index| usize::from(index) >= types.len())
        {
            return None;
        }
        let footer_at = types_at + types.len() * 6 + chars + leap * 12 + isstd + isut;
        let footer = (time_size == 8)
            .then(|| data.get(footer_at..))
            .flatten()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .and_then(|text| text.split('\n').find(|line| !line.is_empty()))
            .and_then(PosixRule::parse);
        Some(Self {
            transitions,
            indices,
            types,
            footer,
        })
    }

    fn offset(&self, secs: i64) -> i32 {
        let passed = self.transitions.partition_point(|&time| time <= secs);
        if passed == 0 {
            // Before the first transition the zone keeps its first standard time.
            return self
                .types
                .iter()
                .find(|(_, dst)| !dst)
                .unwrap_or(&self.types[0])
                .0;
        }
        if passed == self.transitions.len()
            && let Some(footer) = &self.footer
        {
            return footer.offset(secs);
        }
        self.types[usize::from(self.indices[passed - 1])].0
    }
}

/// A POSIX `TZ` rule such as `JST-9` or `EST5EDT,M3.2.0,M11.1.0` (IEEE Std 1003.1).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct PosixRule {
    /// Standard time offset in seconds east of UTC.
    standard: i32,
    daylight: Option<Daylight>,
}

#[cfg(not(target_arch = "wasm32"))]
struct Daylight {
    /// Daylight saving time offset in seconds east of UTC.
    offset: i32,
    /// The date and local time in seconds at which daylight saving time starts and ends.
    start: (DateRule, i32),
    end: (DateRule, i32),
}

#[cfg(not(target_arch = "wasm32"))]
enum DateRule {
    /// `Mm.w.d`: weekday `d` of week `w` (5 is the last) of month `m`.
    Weekday { month: i64, week: i64, weekday: i64 },
    /// `Jn`: day `n` of the year from 1 to 365, where February 29 never counts.
    Julian(i64),
    /// `n`: day `n` of the year from 0 to 365, where February 29 counts.
    Ordinal(i64),
}

#[cfg(not(target_arch = "wasm32"))]
impl PosixRule {
    fn parse(rule: &str) -> Option<Self> {
        let mut rest = rule;
        let name = |rest: &mut &str| -> Option<()> {
            let len = if let Some(quoted) = rest.strip_prefix('<') {
                quoted.find('>')? + 2
            } else {
                rest.find(|c: char| !c.is_ascii_alphabetic())
                    .unwrap_or(rest.len())
            };
            (len >= 3).then(|| *rest = &rest[len..])
        };
        name(&mut rest)?;
        // POSIX offsets count hours west of UTC.
        let standard = -duration(&mut rest)?;
        if rest.is_empty() || name(&mut rest).is_none() {
            return Some(Self {
                standard,
                daylight: None,
            });
        }
        let offset = if rest.starts_with(',') || rest.is_empty() {
            standard + 3600
        } else {
            -duration(&mut rest)?
        };
        let mut rules = rest.strip_prefix(',').unwrap_or_default().split(',');
        let daylight = match (rules.next(), rules.next()) {
            (Some(start), Some(end)) => Some(Daylight {
                offset,
                start: DateRule::parse(start)?,
                end: DateRule::parse(end)?,
            }),
            _ => None,
        };
        Some(Self { standard, daylight })
    }

    fn offset(&self, secs: i64) -> i32 {
        let Some(daylight) = &self.daylight else {
            return self.standard;
        };
        let year = blocksuite_editor::block_flow::civil_from_days(
            (secs + i64::from(self.standard)).div_euclid(86_400),
        )
        .0;
        // A rule time is local: standard time for the start, daylight saving time for the end.
        let at = |(date, time): &(DateRule, i32), offset: i32| {
            date.day(year) * 86_400 + i64::from(*time) - i64::from(offset)
        };
        let (on, off) = (
            at(&daylight.start, self.standard),
            at(&daylight.end, daylight.offset),
        );
        let in_daylight = if on < off {
            (on..off).contains(&secs)
        } else {
            !(off..on).contains(&secs)
        };
        if in_daylight {
            daylight.offset
        } else {
            self.standard
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl DateRule {
    /// A `date[/time]` part of a rule, with its local time in seconds (02:00 by default).
    fn parse(part: &str) -> Option<(Self, i32)> {
        let (date, mut time) = part.split_once('/').unwrap_or((part, "2"));
        let rule = if let Some(fields) = date.strip_prefix('M') {
            let mut fields = fields.split('.').map(|field| field.parse::<i64>().ok());
            let (month, week, weekday) = (fields.next()??, fields.next()??, fields.next()??);
            ((1..=12).contains(&month) && (1..=5).contains(&week) && (0..=6).contains(&weekday))
                .then_some(Self::Weekday {
                    month,
                    week,
                    weekday,
                })?
        } else if let Some(day) = date.strip_prefix('J') {
            Some(day.parse::<i64>().ok()?)
                .filter(|day| (1..=365).contains(day))
                .map(Self::Julian)?
        } else {
            Some(date.parse::<i64>().ok()?)
                .filter(|day| (0..=365).contains(day))
                .map(Self::Ordinal)?
        };
        Some((rule, duration(&mut time)?))
    }

    /// Days from 1970-01-01 to the rule date in `year`.
    fn day(&self, year: i64) -> i64 {
        let january = days_from_civil(year, 1, 1);
        match *self {
            Self::Weekday {
                month,
                week,
                weekday,
            } => {
                let first = days_from_civil(year, month, 1);
                let length = days_from_civil(year + month / 12, month % 12 + 1, 1) - first;
                // 1970-01-01 was a Thursday (weekday 4).
                let mut day = (weekday - (first + 4)).rem_euclid(7) + (week - 1) * 7;
                while day >= length {
                    day -= 7;
                }
                first + day
            }
            Self::Julian(day) => {
                let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
                january + day - 1 + i64::from(leap && day >= 60)
            }
            Self::Ordinal(day) => january + day,
        }
    }
}

/// A signed `hh[:mm[:ss]]` duration in seconds, taken from the start of `rest`.
#[cfg(not(target_arch = "wasm32"))]
fn duration(rest: &mut &str) -> Option<i32> {
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, ':' | '+' | '-')))
        .unwrap_or(rest.len());
    let (text, tail) = rest.split_at(end);
    *rest = tail;
    let (sign, text) = match text.as_bytes().first()? {
        b'-' => (-1, &text[1..]),
        b'+' => (1, &text[1..]),
        _ => (1, text),
    };
    let mut seconds = 0;
    for (part, unit) in text.split(':').zip([3600, 60, 1]) {
        seconds += part.parse::<i32>().ok()? * unit;
    }
    Some(sign * seconds)
}

/// Days from 1970-01-01 to the given proleptic Gregorian date.
#[cfg(not(target_arch = "wasm32"))]
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::LocalZone;

    #[test]
    fn local_zone_follows_zone_files_and_every_posix_date_form_across_daylight_saving() {
        const TOKYO_DEC_5_0030: i64 = 1_796_398_200_000;
        const NEW_YORK: &str = "America/New_York";
        const US_RULE: &str = "EST5EDT,M3.2.0,M11.1.0";
        const SYDNEY: &str = "AEST-10AEDT,M10.1.0,M4.1.0/3";
        // (TZ value, UTC time in ms, minutes ahead of UTC)
        let cases = [
            (Some("Asia/Tokyo"), TOKYO_DEC_5_0030, 540),
            (Some(":Asia/Tokyo"), TOKYO_DEC_5_0030, 540),
            (Some("JST-9"), TOKYO_DEC_5_0030, 540),
            (Some("<+0530>-5:30"), TOKYO_DEC_5_0030, 330),
            (Some("UTC"), TOKYO_DEC_5_0030, 0),
            (Some(""), TOKYO_DEC_5_0030, 0),
            // 2026-01-15 12:00 and 2026-07-15 12:00 UTC.
            (Some(NEW_YORK), 1_768_478_400_000, -300),
            (Some(NEW_YORK), 1_784_116_800_000, -240),
            // One second before and at 2026-03-08 07:00 and 2026-11-01 06:00 UTC.
            (Some(NEW_YORK), 1_772_953_199_000, -300),
            (Some(NEW_YORK), 1_772_953_200_000, -240),
            (Some(NEW_YORK), 1_793_512_799_000, -240),
            (Some(NEW_YORK), 1_793_512_800_000, -300),
            (Some(US_RULE), 1_772_953_199_000, -300),
            (Some(US_RULE), 1_772_953_200_000, -240),
            (Some(US_RULE), 1_793_512_799_000, -240),
            (Some(US_RULE), 1_793_512_800_000, -300),
            (Some(SYDNEY), 1_768_478_400_000, 660),
            (Some(SYDNEY), 1_784_116_800_000, 600),
            // `Jn` and `n` dates: 2026-07-15 04:30 and 2026-07-01 04:30 UTC.
            (Some("EST5EDT,J60/2,J300/2"), 1_784_089_800_000, -240),
            (Some("EST5EDT,J60/2,J305/2"), 1_782_880_200_000, -240),
            (Some("EST5EDT,59/2,300/2"), 1_784_089_800_000, -240),
            (Some("AEST-10AEDT,J278,J95/3"), 1_768_478_400_000, 660),
            (Some("AEST-10AEDT,J278,J95/3"), 1_784_116_800_000, 600),
            // Leap year 2028: J59 is February 28, J60 is March 1, and 0-based 59 is February 29.
            // One second before and at 07:00 UTC on February 28, February 29, and March 1.
            (Some("EST5EDT,J59/2,J300/2"), 1_835_333_999_000, -300),
            (Some("EST5EDT,J59/2,J300/2"), 1_835_334_000_000, -240),
            (Some("EST5EDT,59/2,300/2"), 1_835_420_399_000, -300),
            (Some("EST5EDT,59/2,300/2"), 1_835_420_400_000, -240),
            (Some("EST5EDT,J60/2,J300/2"), 1_835_438_400_000, -300),
            (Some("EST5EDT,J60/2,J300/2"), 1_835_506_799_000, -300),
            (Some("EST5EDT,J60/2,J300/2"), 1_835_506_800_000, -240),
            // Out-of-range days make no daylight saving rule, so the zone is UTC.
            (Some("EST5EDT,J0/2,J300/2"), 1_784_089_800_000, 0),
            (Some("EST5EDT,366/2,300/2"), 1_784_089_800_000, 0),
        ];
        for (tz, ms, minutes) in cases {
            let zone = LocalZone::from_tz(tz);
            assert_eq!(zone.offset_minutes(ms), minutes, "{tz:?} at {ms}");
        }
    }
}
