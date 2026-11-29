// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Reading and rendering a [`When`], the date or instant of an item's
//! `from` and `until` (JOY-02E9-C5). Moved from jyn's `due.rs`.
//!
//! Accepts the common forms a personal task manager needs:
//!   - `today`, `yesterday`, `tomorrow`
//!   - weekday names: `fri`, `friday`, `next monday` (next future occurrence)
//!   - relative offsets: `+3d`, `3d`, `+1w`, `2w` (added to today), and
//!     `-3d`, `-1w` (taken from it)
//!   - `YYYY-MM-DD` (ISO 8601 calendar date)
//!   - `YYYY-MM-DD HH:MM` or `YYYY-MM-DDTHH:MM` (date + time-of-day,
//!     read in the person's local time and stored as UTC)
//!   - `MM-DD`      (current year implied)
//!   - `DD.MM`      (German short form, current year implied)
//!   - `DD.MM.YYYY` (German long form)
//!
//! Weekday names always resolve to the next matching day in the future,
//! never today (so `friday` on a Friday means the following Friday); the
//! optional `next ` prefix is accepted as a synonym. The parser returns a
//! structured error for anything it does not recognise so the CLI can
//! surface a useful hint. See JOT-0032-69 (weekdays/offsets) and
//! JYN-000C-B5 (optional time-of-day).
//!
//! Rendering produces short human-readable labels for a list view,
//! with a side-channel severity so the CLI can colorise consistently.

use chrono::{
    DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc,
    Weekday,
};
use serde::{Deserialize, Serialize};

/// A calendar date or an instant: the value of an item's `from` and
/// `until` (JOY-02E9-C5), and of a jyn task's recurrence anchors. Moved
/// here from jyn, where it was `Due`.
/// Mirrors iCalendar's `DUE`/`DTSTART` `VALUE=DATE` vs `VALUE=DATE-TIME`
/// distinction and Microsoft To Do's `dueDateTime`. Storage is UTC for
/// the datetime variant per JOY-01A1-3A; display converts to the
/// configured timezone (else machine local). Serde is untagged so the
/// YAML value alone (a `YYYY-MM-DD` string or an RFC 3339 datetime
/// string with `Z`) selects the variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum When {
    /// A UTC datetime (the time-bearing case; enables sub-day recurrence).
    DateTime(DateTime<Utc>),
    /// A calendar date with no time component (the timezone-independent case).
    Date(NaiveDate),
}

impl When {
    /// The calendar-date component, useful for date-bucket comparisons
    /// (e.g. filtering by today's date independent of time-of-day).
    pub fn date(self) -> NaiveDate {
        match self {
            When::Date(d) => d,
            When::DateTime(dt) => dt.date_naive(),
        }
    }

    /// True if this carries a time-of-day.
    pub fn has_time(self) -> bool {
        matches!(self, When::DateTime(_))
    }

    /// The calendar day this is on, in the zone `tz`: a date is its own
    /// day, an instant is on the local day it falls on.
    pub fn local_date_in<Tz: TimeZone>(self, tz: &Tz) -> NaiveDate {
        match self {
            When::Date(d) => d,
            When::DateTime(dt) => dt.with_timezone(tz).date_naive(),
        }
    }

    /// [`When::local_date_in`] in this machine's zone.
    pub fn local_date(self) -> NaiveDate {
        self.local_date_in(&Local)
    }

    /// The instant this stands for as the `role` of an item, in the zone
    /// `tz`. An instant is itself. A date is the whole local day: as a
    /// `from` its first second, as an `until` its last, 23:59:59 local, so
    /// a job that may run until "1 December" runs through all of it
    /// (JOY-02E9-C5). A date without a time is only ever READ this way;
    /// what a person types is stored as the instant (see [`read_in`]).
    pub fn instant_in<Tz: TimeZone>(self, role: Role, tz: &Tz) -> DateTime<Utc> {
        match self {
            When::DateTime(dt) => dt,
            When::Date(d) => match role {
                Role::From => start_of_day_in(d, tz),
                Role::Until => end_of_day_in(d, tz),
            },
        }
    }

    /// [`When::instant_in`] in this machine's zone.
    pub fn instant(self, role: Role) -> DateTime<Utc> {
        self.instant_in(role, &Local)
    }

    /// The same value as the instant it stands for ([`When::instant_in`]).
    pub fn resolved_in<Tz: TimeZone>(self, role: Role, tz: &Tz) -> When {
        When::DateTime(self.instant_in(role, tz))
    }

    /// How a value is shown, in the zone `tz`: a date alone when it is
    /// the whole day (an `until` at the last second of its local day, a
    /// `from` at the first second of its local day, a date without a
    /// time), otherwise the local day and time.
    pub fn label_in<Tz: TimeZone>(self, role: Role, tz: &Tz) -> String {
        match self {
            When::Date(d) => d.to_string(),
            When::DateTime(dt) => {
                let local = dt.with_timezone(tz).naive_local();
                let whole_day_edge = match role {
                    Role::From => local.time() == NaiveTime::MIN,
                    Role::Until => local.time() == last_second(),
                };
                if whole_day_edge {
                    local.date().to_string()
                } else {
                    local.format("%Y-%m-%d %H:%M").to_string()
                }
            }
        }
    }

    /// [`When::label_in`] in this machine's zone.
    pub fn label(self, role: Role) -> String {
        self.label_in(role, &Local)
    }
}

/// Which end of an item's time a [`When`] is: a calendar day means its
/// start for a `from` and its end for an `until`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    From,
    Until,
}

fn last_second() -> NaiveTime {
    NaiveTime::from_hms_opt(23, 59, 59).expect("a valid time")
}

/// A local wall-clock time as an instant. A time that does not exist (a
/// clock moved over it) takes the next one that does, and one that exists
/// twice takes the first (`earliest`) or the last (`latest`).
fn local_to_utc<Tz: TimeZone>(naive: NaiveDateTime, tz: &Tz, earliest: bool) -> DateTime<Utc> {
    let mut at = naive;
    for _ in 0..4 {
        let found = if earliest {
            tz.from_local_datetime(&at).earliest()
        } else {
            tz.from_local_datetime(&at).latest()
        };
        if let Some(dt) = found {
            return dt.with_timezone(&Utc);
        }
        at += Duration::hours(1);
    }
    Utc.from_utc_datetime(&naive)
}

/// The first second of the local day `day`, as an instant.
pub fn start_of_day_in<Tz: TimeZone>(day: NaiveDate, tz: &Tz) -> DateTime<Utc> {
    local_to_utc(day.and_time(NaiveTime::MIN), tz, true)
}

/// The last second (23:59:59) of the local day `day`, as an instant.
pub fn end_of_day_in<Tz: TimeZone>(day: NaiveDate, tz: &Tz) -> DateTime<Utc> {
    local_to_utc(day.and_time(last_second()), tz, false)
}

/// What a person types as the `role` of an item, read in the zone `tz`
/// against the local day `today`: the words and dates of
/// [`parse_when_in`], and a day (typed or a word) resolved to the instant
/// that ends or starts that local day. This is the value to store.
pub fn read_in<Tz: TimeZone>(
    input: &str,
    role: Role,
    today: NaiveDate,
    tz: &Tz,
) -> Result<When, ParseWhenError> {
    Ok(parse_when_in(input, today, tz)?.resolved_in(role, tz))
}

/// [`read_in`] in this machine's zone and on its local day.
pub fn read(input: &str, role: Role) -> Result<When, ParseWhenError> {
    read_in(input, role, today(), &Local)
}

impl From<NaiveDate> for When {
    fn from(d: NaiveDate) -> Self {
        When::Date(d)
    }
}

impl From<DateTime<Utc>> for When {
    fn from(dt: DateTime<Utc>) -> Self {
        When::DateTime(dt)
    }
}

impl std::fmt::Display for When {
    /// Stable string form used in occurrence addressing (`#1@DATE` /
    /// `#1@DATETIME`) and basic output. Date variants render as
    /// `YYYY-MM-DD`; DateTime variants render as `YYYY-MM-DDTHH:MM` in
    /// UTC for now (a display-tz helper in joy-core will localise later
    /// per JOY-01A1-3A).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            When::Date(d) => write!(f, "{d}"),
            When::DateTime(dt) => write!(f, "{}", dt.format("%Y-%m-%dT%H:%M")),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("cannot read the date '{input}': expected 'today', 'yesterday', 'tomorrow', a weekday (e.g. 'fri', 'next monday'), an offset (e.g. '+3d', '2w', '-3d'), YYYY-MM-DD, MM-DD, DD.MM, DD.MM.YYYY, or an RFC 3339 instant")]
pub struct ParseWhenError {
    input: String,
}

/// The day words are read against: today on this machine, in the zone
/// the person lives in.
pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// Read a date or instant, in the many forms a person says it, against a
/// reference 'today' date.
pub fn parse_when(input: &str, today: NaiveDate) -> Result<When, ParseWhenError> {
    parse_when_in(input, today, &Local)
}

/// [`parse_when`] with the zone given, which is the one a time of day is
/// read in.
pub fn parse_when_in<Tz: TimeZone>(
    input: &str,
    today: NaiveDate,
    tz: &Tz,
) -> Result<When, ParseWhenError> {
    let trimmed = input.trim();
    let lower = trimmed.to_lowercase();
    if lower == "today" {
        return Ok(When::Date(today));
    }
    if lower == "yesterday" {
        return Ok(When::Date(today - Duration::days(1)));
    }
    if lower == "tomorrow" {
        return Ok(When::Date(today + Duration::days(1)));
    }
    if let Some(date) = parse_weekday(&lower, today) {
        return Ok(When::Date(date));
    }
    if let Some(date) = parse_offset(&lower, today) {
        return Ok(When::Date(date));
    }
    // Time-bearing forms (date + HH:MM, with or without 'T') before the
    // bare-date attempts, so a substring like "2026-04-13" does not win
    // over "2026-04-13 14:00".
    if let Some(dt) = parse_datetime(trimmed, input, tz)? {
        return Ok(When::DateTime(dt));
    }

    let year = today.year();
    if let Ok(d) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return Ok(When::Date(d));
    }
    if let Ok(d) = NaiveDate::parse_from_str(trimmed, "%d.%m.%Y") {
        return Ok(When::Date(d));
    }
    if let Ok(d) = NaiveDate::parse_from_str(&format!("{year}-{trimmed}"), "%Y-%m-%d") {
        return Ok(When::Date(d));
    }
    if let Ok(d) = NaiveDate::parse_from_str(&format!("{trimmed}.{year}"), "%d.%m.%Y") {
        return Ok(When::Date(d));
    }
    Err(ParseWhenError {
        input: input.to_string(),
    })
}

/// Try the time-bearing forms (`YYYY-MM-DD HH:MM[:SS]`, `YYYY-MM-DDTHH:MM[:SS]`,
/// RFC 3339 with `Z`). A naive datetime is interpreted in `chrono::Local` and
/// converted to UTC; an ambiguous local time (DST fold/gap) is rejected so the
/// stored value is unambiguous.
fn parse_datetime<Tz: TimeZone>(
    trimmed: &str,
    original: &str,
    tz: &Tz,
) -> Result<Option<DateTime<Utc>>, ParseWhenError> {
    let local_forms = [
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ];
    for fmt in local_forms {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return match tz.from_local_datetime(&ndt).single() {
                Some(local) => Ok(Some(local.with_timezone(&Utc))),
                None => Err(ParseWhenError {
                    input: original.to_string(),
                }),
            };
        }
    }
    // Already-zoned (e.g. `2026-04-13T14:00:00Z` or with an offset).
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(Some(dt.with_timezone(&Utc)));
    }
    Ok(None)
}

/// Map a full or three-letter weekday name to a `chrono::Weekday`.
fn weekday_from_name(s: &str) -> Option<Weekday> {
    Some(match s {
        "monday" | "mon" => Weekday::Mon,
        "tuesday" | "tue" => Weekday::Tue,
        "wednesday" | "wed" => Weekday::Wed,
        "thursday" | "thu" => Weekday::Thu,
        "friday" | "fri" => Weekday::Fri,
        "saturday" | "sat" => Weekday::Sat,
        "sunday" | "sun" => Weekday::Sun,
        _ => return None,
    })
}

/// Parse a weekday name into the next matching date strictly after today.
/// Accepts an optional `next ` prefix as a synonym. Returns `None` when
/// the input is not a weekday name.
fn parse_weekday(lower: &str, today: NaiveDate) -> Option<NaiveDate> {
    let name = lower.strip_prefix("next ").unwrap_or(lower).trim();
    let target = weekday_from_name(name)?;
    let today_idx = today.weekday().num_days_from_monday();
    let target_idx = target.num_days_from_monday();
    // 0 means the weekday is today; map it to a week out so a weekday
    // name is always a future date (1..=7), never today.
    let raw = (target_idx + 7 - today_idx) % 7;
    let ahead = if raw == 0 { 7 } else { raw };
    Some(today + Duration::days(ahead as i64))
}

/// Parse a relative offset like `+3d`, `3d`, `+1w`, `2w`, `-3d` or `-1w`
/// into a date `n` days/weeks after today, or before it with a minus
/// sign. The leading `+` is optional. Returns `None` when the input is
/// not a recognised offset.
fn parse_offset(lower: &str, today: NaiveDate) -> Option<NaiveDate> {
    let (sign, body) = match lower.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, lower.strip_prefix('+').unwrap_or(lower)),
    };
    let (num, unit) = body.split_at(body.len().checked_sub(1)?);
    // u32 rejects empty, signed, and non-digit numerators.
    let n = sign * i64::from(num.parse::<u32>().ok()?);
    match unit {
        "d" => Some(today + Duration::days(n)),
        "w" => Some(today + Duration::weeks(n)),
        _ => None,
    }
}

/// How near a date is to 'today'.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    Overdue,
    Today,
    Soon,
    Later,
}

/// Label length mode. `Long` is the default reader-friendly form
/// (`today`, `tomorrow`, `overdue 2d`); `Short` compresses to the
/// terminal-friendly abbreviations matching joy-cli short mode
/// (`tod`, `tmw`, `-2d`). Weekday and month-day renderings are the
/// same in both modes because `%a` and `%b %-d` are already compact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelMode {
    Long,
    Short,
}

/// Render a date as a label. Returns `(label, severity)` so the
/// CLI can apply colors consistently.
///
/// Dates beyond the next-six-days window always include the year so
/// entries from 2026 and 2027 are never mistaken for each other:
/// Long mode uses ISO `YYYY-MM-DD`; Short mode uses `MM-DD` when the
/// year matches today and `YYYY-MM-DD` otherwise.
pub fn render_when(due: NaiveDate, today: NaiveDate, mode: LabelMode) -> (String, Urgency) {
    let delta = (due - today).num_days();
    match (delta, mode) {
        (d, LabelMode::Long) if d < 0 => (format!("overdue {}d", d.abs()), Urgency::Overdue),
        (d, LabelMode::Short) if d < 0 => (format!("-{}d", d.abs()), Urgency::Overdue),
        (0, LabelMode::Long) => ("today".into(), Urgency::Today),
        (0, LabelMode::Short) => ("tod".into(), Urgency::Today),
        (1, LabelMode::Long) => ("tomorrow".into(), Urgency::Soon),
        (1, LabelMode::Short) => ("tmw".into(), Urgency::Soon),
        (d, _) if (2..=6).contains(&d) => (due.format("%a").to_string(), Urgency::Soon),
        (_, LabelMode::Long) => (due.format("%Y-%m-%d").to_string(), Urgency::Later),
        (_, LabelMode::Short) => {
            if due.year() == today.year() {
                (due.format("%m-%d").to_string(), Urgency::Later)
            } else {
                (due.format("%Y-%m-%d").to_string(), Urgency::Later)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yesterday_and_past_offsets_read_against_the_day() {
        let today = d(2026, 4, 14);
        assert_eq!(
            parse_when("yesterday", today).unwrap(),
            When::Date(d(2026, 4, 13))
        );
        assert_eq!(
            parse_when("YESTERDAY", d(2026, 3, 1)).unwrap(),
            When::Date(d(2026, 2, 28))
        );
        assert_eq!(
            parse_when("-3d", today).unwrap(),
            When::Date(d(2026, 4, 11))
        );
        assert_eq!(parse_when("-1w", today).unwrap(), When::Date(d(2026, 4, 7)));
        assert_eq!(parse_when("-0d", today).unwrap(), When::Date(today));
        // The same word read on another day is another date.
        assert_eq!(
            parse_when("-3d", d(2026, 5, 2)).unwrap(),
            When::Date(d(2026, 4, 29))
        );
    }

    #[test]
    fn a_when_is_written_as_a_date_string_or_an_instant_string() {
        let date = When::Date(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        assert_eq!(
            serde_yaml_ng::to_string(&date).unwrap().trim(),
            "2026-12-01"
        );
        let at = When::DateTime(Utc.with_ymd_and_hms(2026, 12, 1, 9, 30, 0).unwrap());
        let text = serde_yaml_ng::to_string(&at).unwrap();
        assert_eq!(serde_yaml_ng::from_str::<When>(&text).unwrap(), at);
        assert_eq!(serde_yaml_ng::from_str::<When>("2026-12-01").unwrap(), date);
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn parses_today_tomorrow_iso() {
        let today = d(2026, 4, 14);
        assert_eq!(parse_when("today", today).unwrap(), When::Date(today));
        assert_eq!(
            parse_when("TOMORROW", today).unwrap(),
            When::Date(d(2026, 4, 15))
        );
        assert_eq!(
            parse_when("2026-12-31", today).unwrap(),
            When::Date(d(2026, 12, 31))
        );
    }

    #[test]
    fn parses_current_year_shortcuts() {
        let today = d(2026, 4, 14);
        assert_eq!(
            parse_when("04-25", today).unwrap(),
            When::Date(d(2026, 4, 25))
        );
        assert_eq!(
            parse_when("25.04", today).unwrap(),
            When::Date(d(2026, 4, 25))
        );
        assert_eq!(
            parse_when("25.04.2027", today).unwrap(),
            When::Date(d(2027, 4, 25))
        );
    }

    #[test]
    fn parses_weekday_names() {
        let today = d(2026, 4, 14); // Tuesday
                                    // Upcoming weekday within the week.
        assert_eq!(
            parse_when("friday", today).unwrap(),
            When::Date(d(2026, 4, 17))
        );
        assert_eq!(
            parse_when("fri", today).unwrap(),
            When::Date(d(2026, 4, 17))
        );
        assert_eq!(
            parse_when("Sunday", today).unwrap(),
            When::Date(d(2026, 4, 19))
        );
        // Today's own weekday resolves to the following week, never today.
        assert_eq!(
            parse_when("tue", today).unwrap(),
            When::Date(d(2026, 4, 21))
        );
        // The optional "next " prefix is accepted as a synonym.
        assert_eq!(
            parse_when("next monday", today).unwrap(),
            When::Date(d(2026, 4, 20))
        );
        assert_eq!(
            parse_when("mon", today).unwrap(),
            When::Date(d(2026, 4, 20))
        );
    }

    #[test]
    fn parses_relative_offsets() {
        let today = d(2026, 4, 14);
        assert_eq!(
            parse_when("+3d", today).unwrap(),
            When::Date(d(2026, 4, 17))
        );
        assert_eq!(parse_when("3d", today).unwrap(), When::Date(d(2026, 4, 17)));
        assert_eq!(
            parse_when("+1w", today).unwrap(),
            When::Date(d(2026, 4, 21))
        );
        assert_eq!(parse_when("2w", today).unwrap(), When::Date(d(2026, 4, 28)));
    }

    #[test]
    fn rejects_unsupported_forms() {
        let today = d(2026, 4, 14);
        assert!(parse_when("someday", today).is_err());
        assert!(parse_when("3", today).is_err()); // offset needs a unit
        assert!(parse_when("+3x", today).is_err()); // unknown unit
        assert!(parse_when("+w", today).is_err()); // missing count
        assert!(parse_when("--3d", today).is_err());
        assert!(parse_when("-d", today).is_err());
        assert!(parse_when("+-3d", today).is_err());
        assert!(parse_when("", today).is_err());
    }

    #[test]
    fn renders_relative_labels_long() {
        let today = d(2026, 4, 14); // Tuesday
        let long = LabelMode::Long;
        assert_eq!(render_when(today, today, long).0, "today");
        assert_eq!(render_when(d(2026, 4, 15), today, long).0, "tomorrow");
        assert_eq!(render_when(d(2026, 4, 17), today, long).0, "Fri");
        assert_eq!(render_when(d(2026, 4, 25), today, long).0, "2026-04-25");
        assert_eq!(render_when(d(2027, 4, 25), today, long).0, "2027-04-25");
        assert_eq!(render_when(d(2026, 4, 13), today, long).0, "overdue 1d");
    }

    #[test]
    fn renders_relative_labels_short() {
        let today = d(2026, 4, 14);
        let short = LabelMode::Short;
        assert_eq!(render_when(today, today, short).0, "tod");
        assert_eq!(render_when(d(2026, 4, 15), today, short).0, "tmw");
        assert_eq!(render_when(d(2026, 4, 17), today, short).0, "Fri");
        assert_eq!(render_when(d(2026, 4, 25), today, short).0, "04-25");
        assert_eq!(render_when(d(2027, 4, 25), today, short).0, "2027-04-25");
        assert_eq!(render_when(d(2026, 4, 13), today, short).0, "-1d");
        assert_eq!(render_when(d(2026, 4, 1), today, short).0, "-13d");
    }

    #[test]
    fn renders_severity_independent_of_mode() {
        let today = d(2026, 4, 14);
        for mode in [LabelMode::Long, LabelMode::Short] {
            assert_eq!(render_when(today, today, mode).1, Urgency::Today);
            assert_eq!(render_when(d(2026, 4, 15), today, mode).1, Urgency::Soon);
            assert_eq!(render_when(d(2026, 4, 13), today, mode).1, Urgency::Overdue);
            assert_eq!(render_when(d(2026, 5, 30), today, mode).1, Urgency::Later);
        }
    }

    // --- local days (JOY-02E9-C5) ---------------------------------------

    use chrono::FixedOffset;

    /// Nine hours east of UTC.
    fn east() -> FixedOffset {
        FixedOffset::east_opt(9 * 3600).unwrap()
    }

    fn zero() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    /// Eight hours west of UTC.
    fn west() -> FixedOffset {
        FixedOffset::west_opt(8 * 3600).unwrap()
    }

    fn utc(y: i32, m: u32, day: u32, h: u32, min: u32, sec: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, day, h, min, sec).unwrap()
    }

    #[test]
    fn a_day_typed_as_until_is_the_end_of_that_local_day() {
        let today = d(2026, 11, 20);
        let read = |tz: &FixedOffset| read_in("2026-12-01", Role::Until, today, tz).unwrap();
        assert_eq!(read(&east()), When::DateTime(utc(2026, 12, 1, 14, 59, 59)));
        assert_eq!(read(&west()), When::DateTime(utc(2026, 12, 2, 7, 59, 59)));
        assert_eq!(read(&zero()), When::DateTime(utc(2026, 12, 1, 23, 59, 59)));
    }

    #[test]
    fn a_day_typed_as_from_is_the_start_of_that_local_day() {
        let today = d(2026, 11, 20);
        let read = |tz: &FixedOffset| read_in("2026-12-01", Role::From, today, tz).unwrap();
        assert_eq!(read(&east()), When::DateTime(utc(2026, 11, 30, 15, 0, 0)));
        assert_eq!(read(&west()), When::DateTime(utc(2026, 12, 1, 8, 0, 0)));
    }

    #[test]
    fn words_are_days_and_follow_the_same_rule() {
        let today = d(2026, 12, 1); // a Tuesday
        for (word, day) in [
            ("today", 1),
            ("tomorrow", 2),
            ("+3d", 4),
            ("fri", 4),
            ("yesterday", 30),
        ] {
            let month = if day == 30 { 11 } else { 12 };
            let until = read_in(word, Role::Until, today, &east()).unwrap();
            assert_eq!(
                until,
                When::DateTime(end_of_day_in(d(2026, month, day), &east())),
                "{word}"
            );
            let from = read_in(word, Role::From, today, &west()).unwrap();
            assert_eq!(
                from,
                When::DateTime(start_of_day_in(d(2026, month, day), &west())),
                "{word}"
            );
        }
    }

    #[test]
    fn an_input_with_a_time_is_that_local_time_stored_in_utc() {
        let today = d(2026, 11, 20);
        assert_eq!(
            read_in("2026-12-01 10:30", Role::Until, today, &east()).unwrap(),
            When::DateTime(utc(2026, 12, 1, 1, 30, 0))
        );
        assert_eq!(
            read_in("2026-12-01T10:30", Role::From, today, &west()).unwrap(),
            When::DateTime(utc(2026, 12, 1, 18, 30, 0))
        );
        // an instant with its own offset is that instant
        assert_eq!(
            read_in("2026-12-01T10:30:00+01:00", Role::Until, today, &west()).unwrap(),
            When::DateTime(utc(2026, 12, 1, 9, 30, 0))
        );
    }

    #[test]
    fn an_old_date_without_a_time_is_read_as_the_whole_local_day() {
        let day = When::Date(d(2026, 12, 1));
        assert_eq!(
            day.instant_in(Role::From, &west()),
            utc(2026, 12, 1, 8, 0, 0)
        );
        assert_eq!(
            day.instant_in(Role::Until, &west()),
            utc(2026, 12, 2, 7, 59, 59)
        );
        assert_eq!(
            day.instant_in(Role::From, &east()),
            utc(2026, 11, 30, 15, 0, 0)
        );
        assert_eq!(
            day.instant_in(Role::Until, &east()),
            utc(2026, 12, 1, 14, 59, 59)
        );
        // an instant is itself, whatever the role
        let at = When::DateTime(utc(2026, 12, 1, 9, 0, 0));
        assert_eq!(
            at.instant_in(Role::Until, &west()),
            utc(2026, 12, 1, 9, 0, 0)
        );
        // its day is the local day it falls on
        assert_eq!(day.local_date_in(&west()), d(2026, 12, 1));
        assert_eq!(at.local_date_in(&east()), d(2026, 12, 1));
        assert_eq!(
            When::DateTime(utc(2026, 12, 1, 23, 30, 0)).local_date_in(&east()),
            d(2026, 12, 2)
        );
        assert_eq!(
            When::DateTime(utc(2026, 12, 1, 3, 0, 0)).local_date_in(&west()),
            d(2026, 11, 30)
        );
    }

    #[test]
    fn a_value_is_shown_in_local_time_and_a_whole_day_as_the_day() {
        let last = When::DateTime(utc(2026, 12, 1, 14, 59, 59)); // 23:59:59 east
        assert_eq!(last.label_in(Role::Until, &east()), "2026-12-01");
        // the same instant elsewhere is no day edge
        assert_eq!(last.label_in(Role::Until, &west()), "2026-12-01 06:59");
        // a from is a day alone only at the first second
        let first = When::DateTime(utc(2026, 11, 30, 15, 0, 0)); // 00:00:00 east
        assert_eq!(first.label_in(Role::From, &east()), "2026-12-01");
        assert_eq!(first.label_in(Role::Until, &east()), "2026-12-01 00:00");
        // a last second is no from, a first second is no until
        assert_eq!(last.label_in(Role::From, &east()), "2026-12-01 23:59");
        // anything else is day and local time
        let mid = When::DateTime(utc(2026, 12, 1, 1, 30, 0));
        assert_eq!(mid.label_in(Role::Until, &east()), "2026-12-01 10:30");
        assert_eq!(mid.label_in(Role::From, &west()), "2026-11-30 17:30");
        // a date without a time is the day
        assert_eq!(
            When::Date(d(2026, 12, 1)).label_in(Role::Until, &west()),
            "2026-12-01"
        );
        // a whole second short of the last is still a time
        let nearly = When::DateTime(utc(2026, 12, 1, 14, 59, 58));
        assert_eq!(nearly.label_in(Role::Until, &east()), "2026-12-01 23:59");
    }

    #[test]
    fn what_is_typed_and_shown_comes_back_the_same_in_any_zone() {
        for tz in [east(), west(), zero()] {
            let until = read_in("2026-12-01", Role::Until, d(2026, 11, 1), &tz).unwrap();
            assert_eq!(until.label_in(Role::Until, &tz), "2026-12-01");
            let from = read_in("2026-12-01", Role::From, d(2026, 11, 1), &tz).unwrap();
            assert_eq!(from.label_in(Role::From, &tz), "2026-12-01");
            let timed = read_in("2026-12-01 10:30", Role::Until, d(2026, 11, 1), &tz).unwrap();
            assert_eq!(timed.label_in(Role::Until, &tz), "2026-12-01 10:30");
        }
    }
}
