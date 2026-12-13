use time::format_description::FormatItem;
use time::macros::format_description;
use time::{Date, Duration, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use crate::error::{AppError, Result};

const COMPACT_FORMAT: &[FormatItem<'_>] = format_description!("[hour]:[minute]:[second]");
const FULL_FORMAT: &[FormatItem<'_>] = format_description!("[year]-[month]-[day] [hour]:[minute]");
const MONTH_DAY_COMPACT_FORMAT: &[FormatItem<'_>] =
    format_description!("[month]/[day]-[hour]:[minute]");

pub fn now_utc_timestamp() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

pub fn current_local_offset() -> UtcOffset {
    UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateOnlyDefault {
    EndOfDay,
    StartOfWorkday,
}

impl DateOnlyDefault {
    fn time(self) -> Time {
        match self {
            Self::EndOfDay => Time::from_hms(23, 59, 59).expect("valid eod time"),
            Self::StartOfWorkday => Time::from_hms(9, 0, 0).expect("valid workday time"),
        }
    }
}

/// Parses unix seconds, relative words (`today`, `tomorrow`, `+Nd`), local
/// `HH:MM`, `YYYY-MM-DD`, `YYYY-MM-DD[T ]HH:MM[:SS]`, or RFC3339 (`Z` / `±HH:MM`).
pub fn parse_timestamp_input(
    raw: &str,
    now: i64,
    offset: UtcOffset,
    date_default: DateOnlyDefault,
) -> Result<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidTimestamp(raw.to_string()));
    }
    if let Ok(unix) = trimmed.parse::<i64>() {
        return Ok(unix);
    }

    let local_now = OffsetDateTime::from_unix_timestamp(now)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
        .to_offset(offset);
    let lower = trimmed.to_ascii_lowercase();
    if lower == "now" {
        return Ok(now);
    }
    if lower == "today" {
        return Ok(local_now
            .date()
            .with_time(date_default.time())
            .assume_offset(offset)
            .unix_timestamp());
    }
    if lower == "tomorrow" {
        let next = local_now.date() + Duration::days(1);
        return Ok(next
            .with_time(date_default.time())
            .assume_offset(offset)
            .unix_timestamp());
    }
    if let Some(days_str) = lower.strip_prefix('+').and_then(|s| s.strip_suffix('d'))
        && let Ok(days) = days_str.parse::<i64>()
    {
        let next = local_now.date() + Duration::days(days);
        return Ok(next
            .with_time(date_default.time())
            .assume_offset(offset)
            .unix_timestamp());
    }

    if let Some(time_only) = parse_hms(trimmed) {
        return Ok(local_now
            .date()
            .with_time(time_only)
            .assume_offset(offset)
            .unix_timestamp());
    }

    if let Some(date_only) = parse_ymd(trimmed) {
        return Ok(date_only
            .with_time(date_default.time())
            .assume_offset(offset)
            .unix_timestamp());
    }

    if let Some((date_part, rest)) = trimmed.split_once('T').or_else(|| trimmed.split_once(' '))
        && let Some(date) = parse_ymd(date_part)
        && let Some((time, parsed_offset)) = parse_time_with_optional_offset(rest, offset)
    {
        return Ok(PrimitiveDateTime::new(date, time)
            .assume_offset(parsed_offset)
            .unix_timestamp());
    }

    Err(AppError::InvalidTimestamp(raw.to_string()))
}

fn parse_ymd(value: &str) -> Option<Date> {
    let mut parts = value.split('-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month_num: u8 = parts.next()?.parse().ok()?;
    let day: u8 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let month = Month::try_from(month_num).ok()?;
    Date::from_calendar_date(year, month, day).ok()
}

fn parse_hms(value: &str) -> Option<Time> {
    let main = value.split('.').next()?;
    let mut parts = main.split(':');
    let hour: u8 = parts.next()?.parse().ok()?;
    let minute: u8 = parts.next()?.parse().ok()?;
    let second: u8 = match parts.next() {
        Some(sec) => sec.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Time::from_hms(hour, minute, second).ok()
}

fn parse_time_with_optional_offset(
    value: &str,
    default_offset: UtcOffset,
) -> Option<(Time, UtcOffset)> {
    if let Some(time_part) = value.strip_suffix('Z').or_else(|| value.strip_suffix('z')) {
        return Some((parse_hms(time_part)?, UtcOffset::UTC));
    }
    if let Some(idx) = value.rfind(['+', '-'])
        && idx >= 5
    {
        let time = parse_hms(&value[..idx])?;
        let sign: i8 = if &value[idx..idx + 1] == "-" { -1 } else { 1 };
        let tz = &value[idx + 1..];
        let (h_str, m_str) = tz.split_once(':')?;
        let hours: i8 = h_str.parse().ok()?;
        let minutes: i8 = m_str.parse().ok()?;
        let offset = UtcOffset::from_hms(sign * hours, sign * minutes, 0).ok()?;
        return Some((time, offset));
    }
    Some((parse_hms(value)?, default_offset))
}

pub fn format_compact_local(timestamp: i64) -> String {
    format_with(timestamp, COMPACT_FORMAT)
}

pub fn format_full_local(timestamp: i64) -> String {
    format_with(timestamp, FULL_FORMAT)
}

pub fn format_month_day_local(timestamp: i64) -> String {
    format_with(timestamp, MONTH_DAY_COMPACT_FORMAT)
}

pub fn format_export_local(timestamp: i64) -> String {
    format_full_local(timestamp)
}

fn format_with(timestamp: i64, format: &[FormatItem<'_>]) -> String {
    let offset = current_local_offset();
    OffsetDateTime::from_unix_timestamp(timestamp)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
        .to_offset(offset)
        .format(format)
        .unwrap_or_else(|_| String::from("1970-01-01 00:00"))
}

#[cfg(test)]
mod tests {
    use time::UtcOffset;

    use super::{
        DateOnlyDefault, format_compact_local, format_export_local, format_full_local,
        format_month_day_local, parse_timestamp_input,
    };

    #[test]
    fn formats_timestamps_without_panicking() {
        assert!(!format_compact_local(1_711_275_600).is_empty());
        assert!(!format_full_local(1_711_275_600).is_empty());
        let month_day = format_month_day_local(1_711_275_600);
        assert!(month_day.contains('/'));
        assert!(month_day.contains('-'));
        assert!(month_day.contains(':'));
        assert!(!format_export_local(1_711_275_600).is_empty());
    }

    #[test]
    fn parses_unix_iso_relative_and_time_inputs() {
        let utc = UtcOffset::UTC;
        let plus_one = UtcOffset::from_hms(1, 0, 0).expect("offset");
        // 2026-12-09T12:00:00Z
        let now = 1_796_817_600;
        assert_eq!(
            parse_timestamp_input("1796817600", now, utc, DateOnlyDefault::EndOfDay).unwrap(),
            now
        );
        assert_eq!(
            parse_timestamp_input("2026-12-09T14:30:00Z", now, utc, DateOnlyDefault::EndOfDay)
                .unwrap(),
            now + 2 * 3600 + 1800
        );
        assert_eq!(
            parse_timestamp_input(
                "2026-12-09T15:30:00+01:00",
                now,
                utc,
                DateOnlyDefault::EndOfDay
            )
            .unwrap(),
            now + 2 * 3600 + 1800
        );
        assert_eq!(
            parse_timestamp_input("14:30", now, utc, DateOnlyDefault::StartOfWorkday).unwrap(),
            now + 2 * 3600 + 1800
        );
        assert_eq!(
            parse_timestamp_input("today", now, utc, DateOnlyDefault::EndOfDay).unwrap(),
            now + 11 * 3600 + 59 * 60 + 59
        );
        assert_eq!(
            parse_timestamp_input("tomorrow", now, utc, DateOnlyDefault::EndOfDay).unwrap(),
            now + 35 * 3600 + 59 * 60 + 59
        );
        assert_eq!(
            parse_timestamp_input("+2d", now, plus_one, DateOnlyDefault::StartOfWorkday).unwrap(),
            parse_timestamp_input(
                "2026-12-11T09:00:00+01:00",
                now,
                plus_one,
                DateOnlyDefault::StartOfWorkday
            )
            .unwrap()
        );
        assert!(parse_timestamp_input("not-a-date", now, utc, DateOnlyDefault::EndOfDay).is_err());
    }
}
