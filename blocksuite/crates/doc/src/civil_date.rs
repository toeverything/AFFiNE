//! Zero-dependency proleptic Gregorian civil-date arithmetic (Howard Hinnant's algorithms).

/// Returns `true` when `year` is a leap year in the proleptic Gregorian calendar.
#[inline]
pub const fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Returns the number of days in `month` (`1..=12`) of `year`, or `0` for invalid months.
#[inline]
pub const fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Converts a proleptic Gregorian `(year, month, day)` date to days since `1970-01-01`.
#[inline]
pub const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = month as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy as u64;
    era * 146_097 + doe as i64 - 719_468
}

/// Converts days since `1970-01-01` to a proleptic Gregorian `(year, month, day)` triple.
#[inline]
pub const fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + if m <= 2 { 1 } else { 0 }, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leap_years_and_days_in_month_cover_centuries_and_negative_years() {
        assert!(!is_leap_year(1900));
        assert!(is_leap_year(2000));
        assert!(!is_leap_year(2100));
        assert!(is_leap_year(2400));
        assert!(is_leap_year(0));
        assert!(!is_leap_year(-1));
        assert!(is_leap_year(-4));
        assert!(!is_leap_year(-100));
        assert!(is_leap_year(-400));

        assert_eq!(days_in_month(1900, 2), 28);
        assert_eq!(days_in_month(2000, 2), 29);
        assert_eq!(days_in_month(2100, 2), 28);
        assert_eq!(days_in_month(2025, 2), 28);
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 0), 0);
        assert_eq!(days_in_month(2026, 13), 0);
    }

    #[test]
    fn civil_and_days_round_trip_across_epoch_centuries_and_negative_years() {
        let cases = [
            (1970, 1, 1, 0),
            (1969, 12, 31, -1),
            (1900, 2, 28, -25_509),
            (1900, 3, 1, -25_508),
            (2000, 2, 29, 11_016),
            (2000, 3, 1, 11_017),
            (2100, 2, 28, 47_540),
            (2100, 3, 1, 47_541),
            (0, 2, 29, -719_469),
            (-1, 12, 31, -719_529),
            (-400, 2, 29, -865_566),
        ];
        for (y, m, d, expected_days) in cases {
            let days = days_from_civil(y, m, d);
            assert_eq!(days, expected_days, "days_from_civil({y}, {m}, {d})");
            assert_eq!(
                civil_from_days(days),
                (y, m, d),
                "civil_from_days({days}) round-trip"
            );
        }
        // Verify non-leap Feb 29 rolls cleanly to Mar 1 in day count and never panics.
        assert_eq!(
            days_from_civil(1900, 2, 29),
            days_from_civil(1900, 3, 1),
            "non-leap 1900-02-29 maps to 1900-03-01"
        );
        assert_eq!(
            days_from_civil(2100, 2, 29),
            days_from_civil(2100, 3, 1),
            "non-leap 2100-02-29 maps to 2100-03-01"
        );
    }
}
