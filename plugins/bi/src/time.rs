// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Local time, the steps of an axis and the windows a report looks back.
//! Moments are Unix seconds, spans include their start and exclude their end.

use chrono::{DateTime, Datelike, Days, Months, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};

pub const HOUR: i64 = 3600;
pub const DAY: i64 = 24 * HOUR;

/// From this distance on a day is written with its year.
const YEAR_SHOWN_FROM: i64 = 300 * DAY;

/// The current moment and the zone of whoever reads the report. `offset`
/// answers the seconds east of UTC at a moment.
pub struct Clock<'a> {
    pub now: i64,
    pub offset: &'a dyn Fn(i64) -> i32,
}

impl Clock<'_> {
    pub fn local(&self, at: i64) -> NaiveDateTime {
        DateTime::from_timestamp(at + i64::from((self.offset)(at)), 0)
            .unwrap_or_default()
            .naive_utc()
    }

    pub fn moment(&self, local: NaiveDateTime) -> i64 {
        let wall = local.and_utc().timestamp();
        let near = wall - i64::from((self.offset)(wall));
        wall - i64::from((self.offset)(near))
    }

    /// The length of a span as a wall clock shows it: a day is 24 hours, also
    /// where the clock changes.
    pub fn length(&self, from: i64, to: i64) -> i64 {
        (self.local(to) - self.local(from)).num_seconds()
    }

    /// The moment the day after `date` begins.
    pub fn end_of(&self, date: NaiveDate) -> i64 {
        self.moment((date + Days::new(1)).and_time(NaiveTime::MIN))
    }

    /// `5 Oct`, with the year when it is far from now.
    pub fn day(&self, at: i64) -> String {
        let far = (at - self.now).abs() >= YEAR_SHOWN_FROM;
        let format = if far { "%-d %b %Y" } else { "%-d %b" };
        self.local(at).format(format).to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Hour,
    FourHours,
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl Step {
    /// The step of an axis this many seconds long.
    pub fn of(length: i64) -> Step {
        match length {
            l if l <= 12 * HOUR => Step::Hour,
            l if l <= 2 * DAY => Step::FourHours,
            l if l <= 14 * DAY => Step::Day,
            l if l <= 93 * DAY => Step::Week,
            l if l <= 731 * DAY => Step::Month,
            l if l <= 4 * 366 * DAY => Step::Quarter,
            _ => Step::Year,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Step::Hour => "hour",
            Step::FourHours => "4 hours",
            Step::Day => "day",
            Step::Week => "week",
            Step::Month => "month",
            Step::Quarter => "quarter",
            Step::Year => "year",
        }
    }

    pub fn is_shorter_than_a_day(self) -> bool {
        matches!(self, Step::Hour | Step::FourHours)
    }

    /// The average length in seconds.
    pub fn length(self) -> f64 {
        let day = DAY as f64;
        match self {
            Step::Hour => HOUR as f64,
            Step::FourHours => 4.0 * HOUR as f64,
            Step::Day => day,
            Step::Week => 7.0 * day,
            Step::Month => 365.25 / 12.0 * day,
            Step::Quarter => 365.25 / 4.0 * day,
            Step::Year => 365.25 * day,
        }
    }

    /// The start of the step a moment lies in. Weeks start on Monday.
    pub fn floor(self, clock: &Clock, at: i64) -> i64 {
        let local = clock.local(at);
        let day = local.date();
        let into_the_hour = local.and_utc().timestamp().rem_euclid(HOUR);
        let first = |month: u32| NaiveDate::from_ymd_opt(day.year(), month, 1).unwrap_or(day);
        let start = match self {
            Step::Hour => return at - into_the_hour,
            Step::FourHours => {
                let into = local.and_utc().timestamp().rem_euclid(4 * HOUR);
                return clock.moment(local - TimeDelta::seconds(into)).min(at);
            }
            Step::Day => day,
            Step::Week => day - Days::new(u64::from(day.weekday().num_days_from_monday())),
            Step::Month => first(day.month()),
            Step::Quarter => first(day.month0() / 3 * 3 + 1),
            Step::Year => first(1),
        };
        clock.moment(start.and_time(NaiveTime::MIN))
    }

    /// The start of the step after the one that starts at `start`.
    pub fn next(self, clock: &Clock, start: i64) -> i64 {
        let local = clock.local(start);
        let next = match self {
            Step::Hour => return start + HOUR,
            Step::FourHours => local + TimeDelta::hours(4),
            Step::Day => local + Days::new(1),
            Step::Week => local + Days::new(7),
            Step::Month => local + Months::new(1),
            Step::Quarter => local + Months::new(3),
            Step::Year => local + Months::new(12),
        };
        clock.moment(next).max(start + HOUR)
    }

    /// The steps of a span, the first and the last cut to it.
    pub fn split(self, clock: &Clock, from: i64, to: i64) -> Vec<(i64, i64)> {
        let mut steps = Vec::new();
        let mut start = self.floor(clock, from);
        while start < to {
            let next = self.next(clock, start);
            if next > from {
                steps.push((start.max(from), next.min(to)));
            }
            start = next;
        }
        steps
    }

    /// The label on the axis of the step that starts at `start`.
    pub fn label(self, clock: &Clock, start: i64) -> String {
        let local = clock.local(start);
        match self {
            Step::FourHours
                if local.time() < NaiveTime::from_hms_opt(4, 0, 0).unwrap_or_default() =>
            {
                clock.day(start)
            }
            Step::Hour | Step::FourHours => local.format("%H:%M").to_string(),
            Step::Day | Step::Week => clock.day(start),
            Step::Month | Step::Quarter => local.format("%b %y").to_string(),
            Step::Year => local.format("%Y").to_string(),
        }
    }

    /// The step that starts at `start` inside a sentence: `in the week of 16 Nov`.
    pub fn phrase(self, clock: &Clock, start: i64) -> String {
        let local = clock.local(start);
        let day = clock.day(start);
        match self {
            Step::Hour => format!("in the hour from {} on {day}", local.format("%H:%M")),
            Step::FourHours => format!("in the 4 hours from {} on {day}", local.format("%H:%M")),
            Step::Day => format!("on {day}"),
            Step::Week => format!("in the week of {day}"),
            Step::Month => format!("in {}", local.format("%b %Y")),
            Step::Quarter => format!("in the quarter from {}", local.format("%b %Y")),
            Step::Year => format!("in {}", local.format("%Y")),
        }
    }
}

/// A window that ends now, and the equally long one before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub before: i64,
    pub from: i64,
    pub to: i64,
    /// In seconds of the wall clock.
    pub length: i64,
    /// What follows "the last": `30 days`, `day`.
    pub words: String,
    /// The same with its number always there: `30 days`, `1 day`.
    pub span: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Hour,
    Day,
    Week,
    Month,
}

impl Window {
    pub fn last(clock: &Clock, count: u32, unit: Unit) -> Window {
        let back = |times: u32| {
            let local = clock.local(clock.now);
            match unit {
                Unit::Hour => clock.now - i64::from(times) * HOUR,
                Unit::Day => clock.moment(local - Days::new(u64::from(times))),
                Unit::Week => clock.moment(local - Days::new(u64::from(times) * 7)),
                Unit::Month => clock.moment(local - Months::new(times)),
            }
        };
        let word = match unit {
            Unit::Hour => "hour",
            Unit::Day => "day",
            Unit::Week => "week",
            Unit::Month => "month",
        };
        let from = back(count);
        Window {
            before: back(2 * count),
            from,
            to: clock.now + 1,
            length: match unit {
                Unit::Hour => clock.now - from,
                _ => clock.length(from, clock.now),
            },
            words: if count == 1 {
                word.to_string()
            } else {
                format!("{count} {word}s")
            },
            span: format!("{count} {word}{}", if count == 1 { "" } else { "s" }),
        }
    }

    /// Reads `48h`, `30d`, `2w` or `3m`, with a number from 1 to 120.
    pub fn parse(clock: &Clock, text: &str) -> Option<Window> {
        let text = text.trim();
        let (count, unit) = [
            ('h', Unit::Hour),
            ('d', Unit::Day),
            ('w', Unit::Week),
            ('m', Unit::Month),
        ]
        .into_iter()
        .find_map(|(letter, unit)| Some((text.strip_suffix(letter)?, unit)))?;
        let count = count
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=120).contains(n))?;
        Some(Window::last(clock, count, unit))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Central Europe: one hour east of UTC, two in summer.
    pub(crate) fn berlin(at: i64) -> i32 {
        let year = DateTime::from_timestamp(at, 0).unwrap().year();
        let change = |month: u32| {
            let last = NaiveDate::from_ymd_opt(year, month, 31).unwrap();
            let sunday = last - Days::new(u64::from(last.weekday().num_days_from_sunday()));
            sunday.and_hms_opt(1, 0, 0).unwrap().and_utc().timestamp()
        };
        if (change(3)..change(10)).contains(&at) {
            7200
        } else {
            3600
        }
    }

    fn utc(text: &str) -> i64 {
        DateTime::parse_from_rfc3339(text).unwrap().timestamp()
    }

    fn clock() -> Clock<'static> {
        Clock {
            now: utc("2026-11-19T08:41:00Z"),
            offset: &berlin,
        }
    }

    #[test]
    fn the_step_follows_the_length() {
        for (length, step) in [
            (12 * HOUR, Step::Hour),
            (12 * HOUR + 1, Step::FourHours),
            (2 * DAY, Step::FourHours),
            (2 * DAY + 1, Step::Day),
            (14 * DAY, Step::Day),
            (14 * DAY + 1, Step::Week),
            (93 * DAY, Step::Week),
            (93 * DAY + 1, Step::Month),
            (731 * DAY, Step::Month),
            (731 * DAY + 1, Step::Quarter),
            (4 * 366 * DAY, Step::Quarter),
            (4 * 366 * DAY + 1, Step::Year),
        ] {
            assert_eq!(Step::of(length), step, "{length}");
        }
    }

    #[test]
    fn steps_start_at_local_midnight_on_both_sides_of_a_clock_change() {
        let clock = clock();
        let steps = Step::Week.split(
            &clock,
            utc("2026-10-18T22:00:00Z"),
            utc("2026-11-03T12:00:00Z"),
        );
        assert_eq!(
            steps,
            [
                (utc("2026-10-18T22:00:00Z"), utc("2026-10-25T23:00:00Z")),
                (utc("2026-10-25T23:00:00Z"), utc("2026-11-01T23:00:00Z")),
                (utc("2026-11-01T23:00:00Z"), utc("2026-11-03T12:00:00Z")),
            ]
        );
    }

    #[test]
    fn four_hour_steps_cover_a_day_with_25_hours() {
        let clock = clock();
        let (from, to) = (utc("2026-10-24T22:00:00Z"), utc("2026-10-25T23:00:00Z"));
        let steps = Step::FourHours.split(&clock, from, to);
        let labels: Vec<_> = steps
            .iter()
            .map(|(start, _)| Step::FourHours.label(&clock, *start))
            .collect();
        assert_eq!(
            labels,
            ["25 Oct", "04:00", "08:00", "12:00", "16:00", "20:00"]
        );
        assert!(steps.windows(2).all(|pair| pair[0].1 == pair[1].0));
        assert_eq!((steps[0].0, steps[5].1), (from, to));
    }

    #[test]
    fn a_window_over_a_clock_change_keeps_its_length() {
        let clock = Clock {
            now: utc("2026-10-28T08:00:00Z"),
            offset: &berlin,
        };
        let window = Window::parse(&clock, "2w").unwrap();
        assert_eq!(window.length, 14 * DAY);
        assert_eq!(window.from, utc("2026-10-14T07:00:00Z"));
        assert_eq!(Step::of(window.length), Step::Day);
    }

    #[test]
    fn months_are_calendar_months() {
        let window = Window::parse(&clock(), "3m").unwrap();
        assert_eq!(window.from, utc("2026-08-19T07:41:00Z"));
        assert_eq!(window.before, utc("2026-05-19T07:41:00Z"));
        assert_eq!(window.words, "3 months");
    }

    #[test]
    fn a_single_unit_reads_without_its_number() {
        let window = Window::parse(&clock(), "1d").unwrap();
        assert_eq!(
            (window.words.as_str(), window.span.as_str()),
            ("day", "1 day")
        );
    }

    #[test]
    fn other_windows_are_refused() {
        for text in ["", "w", "2y", "0d", "121d", "-3d", "2\u{e9}", "d2"] {
            assert_eq!(Window::parse(&clock(), text), None, "{text}");
        }
    }

    #[test]
    fn a_day_far_away_carries_its_year() {
        let clock = clock();
        assert_eq!(clock.day(utc("2027-01-29T12:00:00Z")), "29 Jan");
        assert_eq!(clock.day(utc("2025-09-18T12:00:00Z")), "18 Sep 2025");
    }
}
