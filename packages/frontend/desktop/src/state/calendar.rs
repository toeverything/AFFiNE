//! The local date of the shell, which follows the host clock across midnight.

use std::rc::Rc;

use blocksuite_editor::{block_flow::civil_from_days, database::days_from_civil};

use super::DesktopAppState;
use crate::doc_store::stored_ms;

const DAY_MS: i64 = 86_400_000;
const FALLBACK_NOON_UTC_MS: i64 = 1_764_300_800_000;
const MIN_LOGICAL_CLOCK_MS: i64 = 1_764_301_000_000;

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u32) -> Option<u32> {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 => Some(if is_leap_year(year) { 29 } else { 28 }),
        _ => None,
    }
}

/// Days since 1970-01-01 for a strict `YYYY-MM-DD` Gregorian calendar date.
pub(crate) fn parse_day(date: &str) -> Option<i64> {
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if !bytes[..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let year: i32 = date[0..4].parse().ok()?;
    let month: u32 = date[5..7].parse().ok()?;
    let day: u32 = date[8..10].parse().ok()?;
    if year == 0 {
        return None;
    }
    let max_day = days_in_month(year, month)?;
    if day == 0 || day > max_day {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

/// Unix milliseconds for `12:00:00 UTC` on `today_date`, or a fallback timestamp when invalid.
pub(crate) fn day_noon_utc_ms(today_date: &str) -> i64 {
    parse_day(today_date).map_or(FALLBACK_NOON_UTC_MS, |day| day * DAY_MS + DAY_MS / 2)
}

pub(super) fn initial_logical_clock_ms(today_date: &str) -> i64 {
    (day_noon_utc_ms(today_date) + 200_000).max(MIN_LOGICAL_CLOCK_MS)
}

impl DesktopAppState {
    /// Advance the logical clock to at least `now_ms`, normalizing ten-digit Unix seconds.
    pub(crate) fn seed_clock_ms(&mut self, now_ms: i64) {
        if let Some(ms) = stored_ms(now_ms) {
            self.logical_clock_ms = self.logical_clock_ms.max(ms);
        }
    }

    /// Attach the host wall clock and seed the logical clock from its current reading.
    pub(crate) fn set_wall_clock(&mut self, now_ms: Rc<dyn Fn() -> i64>) -> i64 {
        let current = now_ms();
        self.store.wall_clock = Some(now_ms);
        self.seed_clock_ms(current);
        current
    }

    /// Return the next strictly increasing Unix millisecond timestamp for a shell mutation.
    pub(crate) fn next_timestamp_ms(&mut self) -> i64 {
        let next = if let Some(clock) = &self.store.wall_clock {
            stored_ms(clock())
                .unwrap_or(0)
                .max(self.logical_clock_ms + 1)
        } else {
            self.logical_clock_ms + 1_000
        };
        self.logical_clock_ms = next;
        next
    }

    /// Make the local date of `now_ms` the date of today, for the dates that the shell shows
    /// and the date filters. `offset_minutes` gives the minutes that the local time zone runs
    /// ahead of UTC at a time. Answers whether the date changed.
    pub(crate) fn follow_local_date(
        &mut self,
        now_ms: i64,
        offset_minutes: &dyn Fn(i64) -> i32,
    ) -> bool {
        let day = (now_ms + i64::from(offset_minutes(now_ms)) * 60_000).div_euclid(DAY_MS);
        if parse_day(&self.today_date) == Some(day) {
            return false;
        }
        let (year, month, day) = civil_from_days(day);
        let date = format!("{year:04}-{month:02}-{day:02}");
        self.store.use_system_calendar(&date);
        self.today_date = date;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_day_rejects_out_of_range_and_zero_dates_and_handles_leap_years() {
        assert_eq!(parse_day("1970-01-01"), Some(0));
        assert!(parse_day("2024-02-29").is_some());
        assert!(parse_day("2000-02-29").is_some());
        assert!(parse_day("2026-12-31").is_some());

        for invalid in [
            "0000-00-00",
            "0000-01-01",
            "2026-00-01",
            "2026-01-00",
            "2026-13-01",
            "2026-99-99",
            "2026-02-29",
            "2026-02-31",
            "2026-04-31",
            "1900-02-29",
            "+2026-01-01",
            "2026-1-1",
            "2026-01-01T00:00:00Z",
            "",
        ] {
            assert_eq!(parse_day(invalid), None, "must reject `{invalid}`");
        }
    }
}
