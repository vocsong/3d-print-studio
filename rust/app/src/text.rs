//! Turns numbers and times into words.

use std::{
    ops::Range,
    time::{SystemTime, UNIX_EPOCH},
};
use studio_core::day;

/// How long ago a saved time such as `2026-12-23T08:15:30.123Z` was.
pub fn ago(saved: &str) -> String {
    ago_from(saved, now())
}

/// How long ago a time in seconds since 1970 was.
pub fn ago_seconds(then: f64) -> String {
    since(then as i64, now(), &day(then as i64))
}

/// After how many days nobody misses a sliced file. Slicing again only takes a moment.
pub const OLD_WORK: i64 = 30;

/// Today's date, such as `2026-12-23`.
pub fn today() -> String {
    days_ago(0)
}

/// The date of that many days ago.
pub fn days_ago(days: i64) -> String {
    day(now() - days * 86_400)
}

/// When this month began, in seconds since 1970.
pub fn month_began() -> f64 {
    began(&today()[..7], "-01T00:00:00")
}

pub fn year_began() -> f64 {
    began(&today()[..4], "-01-01T00:00:00")
}

fn began(date: &str, rest: &str) -> f64 {
    seconds(&format!("{date}{rest}")).unwrap_or(0) as f64
}

/// In Singapore dollars. Very small amounts aren't nothing.
pub fn money(amount: f64) -> String {
    if amount > 0.0 && amount < 0.005 {
        "less than SGD 0.01".to_owned()
    } else {
        format!("SGD {amount:.2}")
    }
}

/// In seconds since 1970.
pub fn now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |time| time.as_secs() as i64)
}

/// Such as `1 file` or `1,234 files`.
pub fn plural(number: usize, what: &str) -> String {
    let ending = if number == 1 { "" } else { "s" };
    format!("{} {what}{ending}", count(number))
}

fn ago_from(saved: &str, now: i64) -> String {
    let day = saved.split('T').next().unwrap_or(saved);
    let Some(then) = seconds(saved) else {
        return day.to_owned();
    };
    since(then, now, day)
}

fn since(then: i64, now: i64, day: &str) -> String {
    let count = |number: i64, unit: &str| {
        let plural = if number == 1 { "" } else { "s" };
        format!("{number} {unit}{plural} ago")
    };
    // The clock may have been moved back since.
    match (now - then).max(0) {
        0..60 => "just now".to_owned(),
        age @ 60..3600 => count(age / 60, "minute"),
        age @ 3600..86_400 => count(age / 3600, "hour"),
        age @ 86_400..2_592_000 => count(age / 86_400, "day"),
        _ => format!("on {day}"),
    }
}

/// Seconds since 1970.
fn seconds(saved: &str) -> Option<i64> {
    let number = |range: Range<usize>| saved.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    // Counts years from March, so a leap day comes last.
    let year = if month <= 2 { year - 1 } else { year };
    let days_before_month = (153 * ((month + 9) % 12) + 2) / 5;
    let days = 365 * year + year / 4 - year / 100 + year / 400 + days_before_month + day - 719_469;
    Some(((days * 24 + hour) * 60 + minute) * 60 + second)
}

pub fn file_size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} bytes"),
        1024..1_048_576 => format!("{:.0} KB", bytes as f64 / 1024.0),
        1_048_576..1_073_741_824 => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
        _ => format!("{:.1} GB", bytes as f64 / 1_073_741_824.0),
    }
}

/// `1234567` as `1,234,567`.
pub fn count(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (position, digit) in digits.chars().enumerate() {
        if position > 0 && (digits.len() - position).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// How long a print takes, as people say it.
pub fn duration(seconds: f64) -> String {
    if seconds < 60.0 {
        return "Less than a minute".to_owned();
    }
    let minutes = (seconds / 60.0).round() as u64;
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// A number without zeros at its end.
pub fn plain(number: f64) -> String {
    let text = format!("{number:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// A length in millimetres. What's rounded to zero never gets a minus.
pub fn length(length: f64, decimals: usize) -> String {
    format!("{} mm", fixed(length, decimals))
}

/// A place on the plate.
pub fn place(point: [f64; 3], decimals: usize) -> String {
    point.map(|part| fixed(part, decimals)).join(", ")
}

fn fixed(number: f64, decimals: usize) -> String {
    let text = format!("{number:.decimals$}");
    let zero = text
        .bytes()
        .all(|letter| matches!(letter, b'-' | b'0' | b'.'));
    if zero {
        text.trim_start_matches('-').to_owned()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_is_told_in_dollars() {
        let small = "less than SGD 0.01";
        assert_eq!(
            [0.0, 0.0001, 0.004, 0.006, 1.5].map(money),
            ["SGD 0.00", small, small, "SGD 0.01", "SGD 1.50"]
        );
    }

    #[test]
    fn months_and_years_have_a_beginning() {
        assert_eq!(began("2026-12", "-01T00:00:00"), 1_796_083_200.0);
        assert_eq!(began("2026", "-01-01T00:00:00"), 1_767_225_600.0);
        let now = now() as f64;
        assert!(year_began() <= month_began() && month_began() <= now);
        assert!(now - month_began() < 32.0 * 86_400.0);
    }

    #[test]
    fn times_are_told_in_words() {
        assert_eq!(seconds("1970-01-01T00:00:00.000Z"), Some(0));
        // Checked with Python's datetime.
        assert_eq!(seconds("2024-02-29T23:59:59.999Z"), Some(1_709_251_199));
        assert_eq!(seconds("2026-12-23T08:15:30.123Z"), Some(1_798_013_730));
        let saved = "2026-12-23T08:15:30.123Z";
        for (later, text) in [
            (-100, "just now"),
            (59, "just now"),
            (60, "1 minute ago"),
            (7_199, "1 hour ago"),
            (7_200, "2 hours ago"),
            (86_400 * 29, "29 days ago"),
            (86_400 * 30, "on 2026-12-23"),
        ] {
            assert_eq!(ago_from(saved, 1_798_013_730 + later), text);
        }
        assert_eq!(ago_from("nonsense", 0), "nonsense");
        for saved in ["1970-01-01", "2000-02-29", "2024-12-31", "2026-03-01"] {
            let then = seconds(&format!("{saved}T12:00:00.000Z")).unwrap();
            assert_eq!(day(then), saved);
            assert_eq!(
                since(then, then + 86_400 * 40, &day(then)),
                format!("on {saved}")
            );
        }
    }

    #[test]
    fn print_times_are_said_the_way_people_do() {
        for (seconds, text) in [
            (12.0, "Less than a minute"),
            (60.0, "1 min"),
            (953.97, "16 min"),
            (3599.0, "1 h"),
            (3700.0, "1 h 2 min"),
            (90_000.0, "25 h"),
        ] {
            assert_eq!(duration(seconds), text);
        }
        assert_eq!(
            [0.2, 15.0, 0.42, 0.98, 220.0].map(plain),
            ["0.2", "15", "0.42", "0.98", "220"]
        );
    }

    #[test]
    fn nothing_is_called_minus_zero() {
        assert_eq!(length(-0.001, 2), "0.00 mm");
        assert_eq!(length(-0.006, 2), "-0.01 mm");
        assert_eq!(place([-1e-9, 20.0, -3.456], 2), "0.00, 20.00, -3.46");
    }

    #[test]
    fn numbers_are_easy_to_read() {
        assert_eq!(
            [0, 999, 1000, 1_234_567].map(count),
            ["0", "999", "1,000", "1,234,567"]
        );
        assert_eq!(
            [12, 2048, 5_452_595, 470_534_000_000].map(file_size),
            ["12 bytes", "2 KB", "5.2 MB", "438.2 GB"]
        );
    }
}
