//! Dates without time zones. Cameras record the time on their own clock, so a
//! capture time is kept as the seconds that clock showed, counted from 1970.

use std::time::{SystemTime, UNIX_EPOCH};

pub const DAY: i64 = 86_400;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Civil {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// The whole names, of which any beginning from the third letter on is understood.
const MONTH_NAMES: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

impl Civil {
    /// The month that a word in small letters stands for.
    pub fn month_called(word: &str) -> Option<u32> {
        let at = MONTH_NAMES.iter().position(|m| word.len() >= 3 && m.starts_with(word))?;
        Some(at as u32 + 1)
    }

    pub fn date(year: i32, month: u32, day: u32) -> Self {
        Self { year, month, day, hour: 0, minute: 0, second: 0 }
    }

    // The two conversions are the well-known "days from civil" calculation,
    // which counts years from March so that leap days come last.
    pub fn from_seconds(seconds: i64) -> Self {
        let (days, rest) = (seconds.div_euclid(DAY), seconds.rem_euclid(DAY) as u32);
        let shifted = days + 719_468;
        let era = shifted.div_euclid(146_097);
        let of_era = shifted.rem_euclid(146_097);
        let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let day_of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let from_march = (5 * day_of_year + 2) / 153;
        let month = if from_march < 10 { from_march + 3 } else { from_march - 9 } as u32;
        Self {
            year: (year_of_era + era * 400 + i64::from(month <= 2)) as i32,
            month,
            day: (day_of_year - (153 * from_march + 2) / 5 + 1) as u32,
            hour: rest / 3600,
            minute: rest / 60 % 60,
            second: rest % 60,
        }
    }

    pub fn seconds(self) -> i64 {
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let era = year.div_euclid(400);
        let year_of_era = year.rem_euclid(400);
        let from_march = i64::from((self.month + 9) % 12);
        let day_of_year = (153 * from_march + 2) / 5 + i64::from(self.day) - 1;
        let of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        let days = era * 146_097 + of_era - 719_468;
        days * DAY + i64::from(self.hour * 3600 + self.minute * 60 + self.second)
    }

    /// Understands `2026:12:24 10:25:00`, as cameras write it, and the usual
    /// `2026-12-24`, with or without a time. Missing parts are the earliest.
    pub fn parse(text: &str) -> Option<Self> {
        let mut numbers = text.trim().split(|c: char| !c.is_ascii_digit()).map(str::parse::<u32>);
        let mut next = |usual: u32| match numbers.next() {
            None => Some(usual),
            Some(number) => number.ok(),
        };
        let year = next(0)? as i32;
        let civil = Self {
            year,
            month: next(1)?,
            day: next(1)?,
            hour: next(0)?,
            minute: next(0)?,
            second: next(0)?,
        };
        let real = (1800..3000).contains(&year)
            && (1..=12).contains(&civil.month)
            && (1..=31).contains(&civil.day)
            && civil.hour < 24
            && civil.minute < 60
            && civil.second <= 60;
        real.then_some(civil)
    }

    /// Such as `2026-12-24`, which sorts by itself.
    pub fn day_text(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// Such as `24 Dec`.
    pub fn short_day(&self) -> String {
        format!("{} {}", self.day, MONTHS[(self.month as usize - 1).min(11)])
    }

    /// Such as `24 Dec 2026`.
    pub fn day_name(&self) -> String {
        format!("{} {}", self.day, self.month_name())
    }

    /// Such as `Dec 2026`.
    pub fn month_name(&self) -> String {
        format!("{} {}", MONTHS[(self.month as usize - 1).min(11)], self.year)
    }

    /// Such as `24 Dec 2026, 10:25`.
    pub fn read_out(&self) -> String {
        format!("{}, {:02}:{:02}", self.day_name(), self.hour, self.minute)
    }
}

/// Seconds since 1970, for ordering and measuring how long ago something was.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// What a clock on the wall shows, on the same scale as capture times.
pub fn now_here() -> i64 {
    chrono::Local::now().naive_local().and_utc().timestamp()
}

/// Turns a moment into what a clock on the wall showed then.
pub fn here(moment: i64) -> i64 {
    use chrono::{Local, Offset, TimeZone};
    let offset = Local.timestamp_opt(moment, 0).single().map(|t| t.offset().fix());
    moment + offset.map_or(0, |o| i64::from(o.local_minus_utc()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_convert_both_ways() {
        for (text, seconds) in [
            ("1970:01:01 00:00:00", 0),
            ("2000-02-29 12:00:00", 951_825_600),
            ("2026-12-24T10:25:01", 1_798_107_901),
            ("1969:12:31 23:59:59", -1),
        ] {
            let civil = Civil::parse(text).unwrap();
            assert_eq!(civil.seconds(), seconds, "{text}");
            assert_eq!(Civil::from_seconds(seconds), civil, "{text}");
        }
        for day in (-200_000..200_000).step_by(37) {
            assert_eq!(Civil::from_seconds(day * DAY).seconds(), day * DAY);
        }
    }

    #[test]
    fn nonsense_is_not_a_date() {
        // Cameras whose clock was never set write zeros or spaces.
        for text in ["", "0000:00:00 00:00:00", "    :  :     :  :  ", "2026:13:01", "soon"] {
            assert_eq!(Civil::parse(text), None, "{text}");
        }
        assert_eq!(Civil::parse("2026"), Some(Civil::date(2026, 1, 1)));
        assert_eq!(Civil::parse("2026-12-24").unwrap().day_text(), "2026-12-24");
        let evening = Civil { hour: 19, minute: 5, ..Civil::date(2026, 12, 4) };
        assert_eq!(evening.read_out(), "4 Dec 2026, 19:05");
    }

    #[test]
    fn the_wall_clock_is_close_to_the_real_time() {
        assert!((now_here() - now()).abs() <= 15 * 3600);
        assert!((here(now()) - now_here()).abs() <= 1);
    }
}
