use std::str::FromStr;

use jiff::{SignedDuration, Span, Timestamp, ToSpan, civil::Date, tz::TimeZone};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, de::Error as _};

use super::{
    DateRange, DimensionFilter, ReportError, execution::ReportResult, queries, validate_filters, validate_range,
};
use crate::app::DuckDBConn;
use crate::config::LimitsConfig;

/// A named period or two parsed report boundaries.
#[derive(JsonSchema)]
#[schemars(untagged)]
pub(super) enum ReportRange {
    Preset(DatePreset),
    Bounds(ReportBounds),
}

/// Inclusive start and exclusive end of a report range.
#[derive(Deserialize, JsonSchema)]
pub(super) struct ReportBounds {
    /// Inclusive start.
    #[serde(deserialize_with = "ReportBoundary::deserialize_start")]
    start: ReportBoundary,
    /// Exclusive end.
    #[serde(deserialize_with = "ReportBoundary::deserialize_end")]
    end: ReportBoundary,
}

impl<'de> Deserialize<'de> for ReportRange {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::String(_) => DatePreset::deserialize(value).map(Self::Preset).map_err(D::Error::custom),
            serde_json::Value::Object(_) => {
                ReportBounds::deserialize(value).map(Self::Bounds).map_err(D::Error::custom)
            }
            _ => Err(D::Error::custom("Expected a date preset or an object with start and end")),
        }
    }
}

/// Named periods. Calendar periods use the report timezone.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum DatePreset {
    Today,
    Yesterday,
    /// The preceding seven 24-hour days.
    #[serde(rename = "last_7_days")]
    Last7Days,
    /// The preceding thirty 24-hour days.
    #[serde(rename = "last_30_days")]
    Last30Days,
    /// The preceding ninety 24-hour days.
    #[serde(rename = "last_90_days")]
    Last90Days,
    ThisWeek,
    LastWeek,
    ThisMonth,
    LastMonth,
    ThisYear,
    LastYear,
    /// From the earliest event through now, subject to the range limit. Single-event reports use that event type.
    AllTime,
}

/// Use a date (`YYYY-MM-DD`), an RFC 3339 timestamp with an offset, or a shortcut:
/// `today`, `yesterday`, `now`, `first_event`, `start_of_week`, `start_of_month`, or `start_of_year`.
/// `first_event` is the project's earliest recorded event. Weeks start on Monday.
///
/// Negative offsets count back from midnight today in the report timezone. For example, `-1h`
/// means one hour before midnight, and `-30d`, `-2w`, `-3mo`, and `-1y` use calendar units.
/// You can combine units (`-1y 2mo`) or use a negative ISO 8601 duration (`-P1Y`).
/// Dates and calendar shortcuts resolve to midnight in the report timezone.
#[derive(JsonSchema)]
#[schemars(with = "String")]
pub(super) enum ReportBoundary {
    Timestamp(Timestamp),
    Date(Date),
    Now,
    Today,
    Yesterday,
    StartOfWeek,
    StartOfMonth,
    StartOfYear,
    Offset(Span),
    FirstEvent,
}

impl FromStr for ReportBoundary {
    type Err = jiff::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Ok(match value {
            "now" => Self::Now,
            "today" => Self::Today,
            "yesterday" => Self::Yesterday,
            "start_of_week" => Self::StartOfWeek,
            "start_of_month" => Self::StartOfMonth,
            "start_of_year" => Self::StartOfYear,
            "first_event" => Self::FirstEvent,
            _ if matches!(value.as_bytes(), [_, _, _, _, b'-', _, _, b'-', _, _]) => Self::Date(value.parse()?),
            _ => match value.parse::<Timestamp>() {
                Ok(timestamp) => Self::Timestamp(timestamp),
                Err(error) => match value.parse::<Span>() {
                    Ok(span) if span.is_negative() => Self::Offset(span),
                    _ => return Err(error),
                },
            },
        })
    }
}

/// The clock and timezone shared by all ranges in a report.
pub(super) struct ReportCalendar {
    now: Timestamp,
    timezone: TimeZone,
}

impl ReportCalendar {
    fn midnight(&self, date: Date) -> Result<Timestamp, jiff::Error> {
        Ok(date.to_zoned_datetime(self.timezone.clone())?.timestamp())
    }

    fn rolling_days(&self, days: i64) -> Result<Option<DateRange>, jiff::Error> {
        let start = self.now.checked_sub(SignedDuration::from_hours(days * 24))?;
        Ok(Some(DateRange { start, end: self.now }))
    }
}

impl ReportBoundary {
    fn deserialize_start<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::deserialize(deserializer, "start")
    }

    fn deserialize_end<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::deserialize(deserializer, "end")
    }

    fn deserialize<'de, D: Deserializer<'de>>(deserializer: D, field: &str) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(|_| {
            D::Error::custom(format_args!(
                "Invalid range {field}. Use YYYY-MM-DD, RFC 3339 with a UTC offset or Z, or a shortcut such as today, -30d, or first_event."
            ))
        })
    }

    fn resolve(
        &self,
        calendar: &ReportCalendar,
        first_event: Option<Timestamp>,
    ) -> Result<Option<Timestamp>, jiff::Error> {
        let date = calendar.timezone.to_datetime(calendar.now).date();
        let date = match self {
            Self::Timestamp(timestamp) => return Ok(Some(*timestamp)),
            Self::Now => return Ok(Some(calendar.now)),
            Self::FirstEvent => return Ok(first_event),
            Self::Date(date) => *date,
            Self::Today => date,
            Self::Yesterday => date.checked_sub(1.day())?,
            Self::StartOfWeek => date.checked_sub(date.weekday().to_monday_zero_offset().days())?,
            Self::StartOfMonth => date.first_of_month(),
            Self::StartOfYear => date.first_of_year(),
            Self::Offset(span) => {
                let local = date.at(0, 0, 0, 0).checked_add(*span)?;
                return Ok(Some(local.to_zoned_datetime(calendar.timezone.clone())?.timestamp()));
            }
        };
        Ok(Some(calendar.midnight(date)?))
    }
}

impl DatePreset {
    fn resolve(
        self,
        calendar: &ReportCalendar,
        first_matching_event: Option<Timestamp>,
    ) -> Result<Option<DateRange>, jiff::Error> {
        let now = calendar.now;
        let today = calendar.timezone.to_datetime(now).date();
        let (period_start, previous) = match self {
            Self::AllTime => {
                return Ok(first_matching_event
                    .filter(|&start| start < now)
                    .map(|start| DateRange { start, end: now }));
            }
            Self::Last7Days => return calendar.rolling_days(7),
            Self::Last30Days => return calendar.rolling_days(30),
            Self::Last90Days => return calendar.rolling_days(90),
            Self::Today => (today, None),
            Self::Yesterday => (today, Some(1.day())),
            Self::ThisWeek | Self::LastWeek => (
                today.checked_sub(today.weekday().to_monday_zero_offset().days())?,
                matches!(self, Self::LastWeek).then_some(1.week()),
            ),
            Self::ThisMonth | Self::LastMonth => {
                (today.first_of_month(), matches!(self, Self::LastMonth).then_some(1.month()))
            }
            Self::ThisYear | Self::LastYear => {
                (today.first_of_year(), matches!(self, Self::LastYear).then_some(1.year()))
            }
        };
        let (start, end) = match previous {
            Some(span) => (calendar.midnight(period_start.checked_sub(span)?)?, calendar.midnight(period_start)?),
            None => (calendar.midnight(period_start)?, now),
        };
        Ok((start < end).then_some(DateRange { start, end }))
    }
}

impl ReportRange {
    /// Whether this range depends on the report clock or recorded events.
    pub(super) fn is_relative(&self) -> bool {
        let Self::Bounds(ReportBounds { start, end }) = self else { return true };
        [start, end].iter().any(|bound| !matches!(bound, ReportBoundary::Timestamp(_) | ReportBoundary::Date(_)))
    }

    fn needs_first_event(&self) -> bool {
        matches!(
            self,
            Self::Bounds(ReportBounds { start: ReportBoundary::FirstEvent, .. })
                | Self::Bounds(ReportBounds { end: ReportBoundary::FirstEvent, .. })
        )
    }

    fn resolve(
        &self,
        calendar: &ReportCalendar,
        first_event: Option<Timestamp>,
        first_matching_event: Option<Timestamp>,
    ) -> ReportResult<Option<DateRange>> {
        let (start, end) = match self {
            Self::Bounds(ReportBounds { start, end }) => (start, end),
            Self::Preset(preset) => {
                return preset
                    .resolve(calendar, first_matching_event)
                    .map_err(|_| ReportError::Invalid("Date preset is out of bounds"));
            }
        };
        let start =
            start.resolve(calendar, first_event).map_err(|_| ReportError::Invalid("Range start is out of bounds"))?;
        let end = end.resolve(calendar, first_event).map_err(|_| ReportError::Invalid("Range end is out of bounds"))?;
        Ok(start
            .zip(end)
            .filter(|(start, end)| !self.needs_first_event() || start < end)
            .map(|(start, end)| DateRange { start, end }))
    }
}

/// Validate request settings and ranges that don't need event data.
pub(super) fn validate_range_request(
    ranges: &[ReportRange],
    filters: &[DimensionFilter],
    timezone: Option<&str>,
    limits: &LimitsConfig,
) -> ReportResult<ReportCalendar> {
    if ranges.is_empty() || ranges.len() > 4 {
        return Err(ReportError::Invalid("Reports require between 1 and 4 ranges"));
    }
    let timezone = timezone
        .map(TimeZone::get)
        .transpose()
        .map_err(|_| ReportError::Invalid("Use an IANA timezone such as Europe/Berlin"))?;
    let calendar = ReportCalendar { now: Timestamp::now(), timezone: timezone.unwrap_or(TimeZone::UTC) };
    validate_filters(filters, limits).map_err(ReportError::InvalidInput)?;
    for range in ranges {
        if let Some(resolved) = range.resolve(&calendar, None, None)? {
            validate_range(&resolved, limits)?;
        }
    }
    Ok(calendar)
}

/// Resolve report ranges against the same clock, including any event-dependent boundaries.
pub(super) fn resolve_ranges(
    conn: &DuckDBConn,
    entities: &[String],
    event: Option<&str>,
    ranges: &[ReportRange],
    calendar: &ReportCalendar,
    limits: &LimitsConfig,
) -> ReportResult<Vec<Option<DateRange>>> {
    let needs_first_event = ranges.iter().any(ReportRange::needs_first_event);
    let needs_first_matching = ranges.iter().any(|range| matches!(range, ReportRange::Preset(DatePreset::AllTime)));
    let first_event = if needs_first_event || (needs_first_matching && event.is_none()) {
        queries::earliest_event(conn, entities, None)?
    } else {
        None
    };
    let first_matching_event = if needs_first_matching && event.is_some() {
        queries::earliest_event(conn, entities, event)?
    } else {
        first_event
    };
    let ranges = ranges
        .iter()
        .map(|range| range.resolve(calendar, first_event, first_matching_event))
        .collect::<ReportResult<Vec<_>>>()?;
    for range in ranges.iter().flatten() {
        validate_range(range, limits)?;
    }
    Ok(ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_shortcuts_use_local_midnight() -> anyhow::Result<()> {
        let calendar =
            ReportCalendar { now: "2026-03-30T12:00:00Z".parse()?, timezone: TimeZone::get("Europe/Berlin")? };
        let first_event = "2024-01-02T03:04:05Z".parse()?;
        for (shortcut, expected) in [
            ("today", "2026-03-29T22:00:00Z"),
            ("yesterday", "2026-03-28T23:00:00Z"),
            ("-7d", "2026-03-22T23:00:00Z"),
            ("-30d", "2026-02-27T23:00:00Z"),
            ("-60d", "2026-01-28T23:00:00Z"),
            ("-2w", "2026-03-15T23:00:00Z"),
            ("-3mo", "2025-12-29T23:00:00Z"),
            ("-1y", "2025-03-29T23:00:00Z"),
            ("-1y 2mo", "2025-01-29T23:00:00Z"),
            ("-P1Y", "2025-03-29T23:00:00Z"),
            ("-1h", "2026-03-29T21:00:00Z"),
            ("start_of_week", "2026-03-29T22:00:00Z"),
            ("start_of_month", "2026-02-28T23:00:00Z"),
            ("start_of_year", "2025-12-31T23:00:00Z"),
            ("2026-11-12", "2026-11-11T23:00:00Z"),
            ("2026-11-12T00:00:00Z", "2026-11-12T00:00:00Z"),
            ("now", "2026-03-30T12:00:00Z"),
            ("first_event", "2024-01-02T03:04:05Z"),
        ] {
            let boundary = shortcut.parse::<ReportBoundary>()?;
            assert_eq!(boundary.resolve(&calendar, Some(first_event))?, Some(expected.parse()?), "{shortcut}");
        }
        assert!("-999999999d".parse::<ReportBoundary>().is_err());
        Ok(())
    }

    #[test]
    fn presets_use_local_calendar_periods_or_rolling_days() -> anyhow::Result<()> {
        let calendar =
            ReportCalendar { now: "2026-03-30T12:00:00Z".parse()?, timezone: TimeZone::get("Europe/Berlin")? };
        for (preset, start, end) in [
            ("today", "2026-03-29T22:00:00Z", "2026-03-30T12:00:00Z"),
            ("yesterday", "2026-03-28T23:00:00Z", "2026-03-29T22:00:00Z"),
            ("this_week", "2026-03-29T22:00:00Z", "2026-03-30T12:00:00Z"),
            ("last_week", "2026-03-22T23:00:00Z", "2026-03-29T22:00:00Z"),
            ("this_month", "2026-02-28T23:00:00Z", "2026-03-30T12:00:00Z"),
            ("last_month", "2026-01-31T23:00:00Z", "2026-02-28T23:00:00Z"),
            ("this_year", "2025-12-31T23:00:00Z", "2026-03-30T12:00:00Z"),
            ("last_year", "2024-12-31T23:00:00Z", "2025-12-31T23:00:00Z"),
            ("last_7_days", "2026-03-23T12:00:00Z", "2026-03-30T12:00:00Z"),
            ("last_30_days", "2026-02-28T12:00:00Z", "2026-03-30T12:00:00Z"),
            ("last_90_days", "2025-12-30T12:00:00Z", "2026-03-30T12:00:00Z"),
        ] {
            let parsed: DatePreset = serde_json::from_value(serde_json::json!(preset))?;
            assert_eq!(
                parsed.resolve(&calendar, None)?,
                Some(DateRange { start: start.parse()?, end: end.parse()? }),
                "{preset}"
            );
        }
        Ok(())
    }
}
