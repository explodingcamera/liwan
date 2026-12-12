use std::sync::Arc;

use jiff::{SignedDuration, Timestamp, ToSpan, tz::TimeZone};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    self as reports, DateRange, Dimension, DimensionFilter, Metric, ReportError, ReportStats, TimeseriesInterval,
    execution::{ReportResult, report_project, run_report},
    queries,
};
use crate::app::models::{DisplayOverride, ProjectAccess};
use crate::app::{DuckDBConn, Liwan};
use crate::config::LimitsConfig;

#[derive(Serialize, Deserialize, JsonSchema, Clone)]
pub(crate) struct TimeseriesResponse {
    /// Reports in the same order as the requested ranges.
    reports: Vec<reports::Timeseries>,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct StatsRequest {
    /// One to four presets or ranges. Results follow the input order.
    #[schemars(length(min = 1, max = 4))]
    ranges: Vec<ReportRange>,
    #[serde(default)]
    filters: Vec<DimensionFilter>,
    /// Event name. Defaults to `pageview`.
    event: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TimeseriesRequest {
    /// One to four presets or ranges. Results follow the input order.
    #[schemars(length(min = 1, max = 4))]
    ranges: Vec<ReportRange>,
    #[serde(default)]
    filters: Vec<DimensionFilter>,
    interval: TimeseriesInterval,
    /// IANA time zone for bucket boundaries. Defaults to UTC.
    timezone: Option<String>,
    metric: Metric,
    /// Event name. Defaults to `pageview`.
    event: Option<String>,
}

/// A named period or explicit report boundaries.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
enum ReportRange {
    Preset(DatePreset),
    Bounds { start: RangeStart, end: RangeEnd },
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
enum RangeStart {
    Boundary(StartBoundary),
    /// Inclusive RFC 3339 timestamp.
    Timestamp(#[schemars(with = "crate::utils::timestamp::TimestampSchema")] Timestamp),
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
enum RangeEnd {
    Boundary(EndBoundary),
    /// Exclusive RFC 3339 timestamp.
    Timestamp(#[schemars(with = "crate::utils::timestamp::TimestampSchema")] Timestamp),
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum StartBoundary {
    /// The project's earliest recorded event, regardless of the report's event name.
    FirstEvent,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum EndBoundary {
    /// The time at which the server evaluates the report.
    Now,
}

/// Named date ranges for analytics reports.
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum DatePreset {
    /// From the earliest event through now, subject to the range limit. Reports for one event type use that type.
    AllTime,
    /// The preceding seven 24-hour days.
    #[serde(rename = "last_7_days")]
    Last7Days,
    /// The preceding thirty 24-hour days.
    #[serde(rename = "last_30_days")]
    Last30Days,
    /// From Monday at 00:00 UTC through now.
    ThisWeek,
    /// The previous complete Monday-to-Monday week in UTC.
    LastWeek,
    /// From the beginning of the current UTC month through now.
    ThisMonth,
}

impl DatePreset {
    /// Return `None` for `AllTime`, which needs the first recorded event.
    fn clock_range(self, end: Timestamp) -> anyhow::Result<Option<DateRange>> {
        let (start, end) = match self {
            Self::AllTime => return Ok(None),
            Self::Last7Days => (end - SignedDuration::from_hours(7 * 24), end),
            Self::Last30Days => (end - SignedDuration::from_hours(30 * 24), end),
            Self::ThisWeek | Self::LastWeek => {
                let date = TimeZone::UTC.to_datetime(end).date();
                let monday = date
                    .checked_sub(date.weekday().to_monday_zero_offset().days())?
                    .to_zoned_datetime(TimeZone::UTC)?
                    .timestamp();
                if matches!(self, Self::LastWeek) {
                    (monday - SignedDuration::from_hours(7 * 24), monday)
                } else {
                    (monday, end)
                }
            }
            Self::ThisMonth => {
                let start = TimeZone::UTC
                    .to_datetime(end)
                    .date()
                    .first_of_month()
                    .to_zoned_datetime(TimeZone::UTC)?
                    .timestamp();
                (start, end)
            }
        };
        Ok(Some(DateRange { start, end }))
    }
}

impl ReportRange {
    fn resolve(
        &self,
        now: Timestamp,
        first_event: Option<Timestamp>,
        first_matching_event: Option<Timestamp>,
    ) -> anyhow::Result<Option<DateRange>> {
        let (start, end) = match self {
            Self::Preset(DatePreset::AllTime) => (first_matching_event, now),
            Self::Preset(preset) => return preset.clock_range(now),
            Self::Bounds { start, end } => {
                let end = match end {
                    RangeEnd::Boundary(EndBoundary::Now) => now,
                    RangeEnd::Timestamp(timestamp) => *timestamp,
                };
                match start {
                    RangeStart::Boundary(StartBoundary::FirstEvent) => (first_event, end),
                    RangeStart::Timestamp(start) => return Ok(Some(DateRange { start: *start, end })),
                }
            }
        };
        Ok(start.filter(|start| *start < end).map(|start| DateRange { start, end }))
    }
}

fn validate_range_request(
    ranges: &[ReportRange],
    filters: &[DimensionFilter],
    limits: &LimitsConfig,
) -> ReportResult<Timestamp> {
    if ranges.is_empty() || ranges.len() > 4 {
        return Err(ReportError::Invalid("Reports require between 1 and 4 ranges"));
    }
    let now = Timestamp::now();
    reports::validate_filters(filters, limits).map_err(ReportError::InvalidInput)?;
    for range in ranges {
        if let Some(resolved) = range.resolve(now, None, None)? {
            reports::validate_range(&resolved, limits)?;
        }
    }
    Ok(now)
}

fn resolve_ranges(
    conn: &DuckDBConn,
    entities: &[String],
    event: Option<&str>,
    ranges: &[ReportRange],
    now: Timestamp,
    limits: &LimitsConfig,
) -> ReportResult<Vec<Option<DateRange>>> {
    let first_event =
        if ranges.iter().any(|range| matches!(range, ReportRange::Bounds { start: RangeStart::Boundary(_), .. })) {
            queries::earliest_event(conn, entities, None)?
        } else {
            None
        };
    let first_matching_event = if ranges.iter().any(|range| matches!(range, ReportRange::Preset(DatePreset::AllTime))) {
        queries::earliest_event(conn, entities, event)?
    } else {
        None
    };
    let ranges = ranges
        .iter()
        .map(|range| range.resolve(now, first_event, first_matching_event))
        .collect::<anyhow::Result<Vec<_>>>()?;
    for range in ranges.iter().flatten() {
        reports::validate_range(range, limits)?;
    }
    Ok(ranges)
}

/// Totals in the requested range order.
#[derive(Serialize, JsonSchema)]
pub(crate) struct StatsResponse {
    reports: Vec<StatsRangeResponse>,
}

/// Totals for one report range.
#[derive(Serialize, JsonSchema)]
struct StatsRangeResponse {
    /// Report dates. Null when the requested start depends on events and there are none in range.
    range: Option<DateRange>,
    #[serde(flatten)]
    stats: ReportStats,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BreakdownRequest {
    /// One to four presets or ranges. Top values are selected separately for each range.
    #[schemars(length(min = 1, max = 4))]
    ranges: Vec<ReportRange>,
    #[serde(default)]
    filters: Vec<DimensionFilter>,
    pub(crate) metric: Metric,
    dimension: Dimension,
    /// Top values to select per range, capped by the server limit. Defaults to that limit.
    #[schemars(range(min = 1))]
    limit: Option<usize>,
    /// For `property`, omit to list keys or supply a key to list its values.
    property_key: Option<String>,
    /// Event name. Defaults to `pageview`.
    event: Option<String>,
}

fn report_event(
    event: Option<&str>,
    filters: &[DimensionFilter],
    metric: Option<Metric>,
    display: DisplayOverride,
) -> ReportResult<String> {
    let event = event.unwrap_or("pageview");
    if event.trim().is_empty() || event.len() > 255 {
        return Err(ReportError::Invalid("Invalid event name"));
    }
    if event != "pageview" && display == DisplayOverride::Hide {
        return Err(ReportError::Invalid("Custom events are hidden for this project"));
    }
    if event != "pageview"
        && (filters.iter().any(DimensionFilter::is_session_page_filter)
            || matches!(metric, Some(Metric::BounceRate | Metric::AvgTimeOnSite)))
    {
        return Err(ReportError::Invalid("Pageview session metrics and filters are not supported for custom events"));
    }
    Ok(event.to_owned())
}

#[derive(Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BreakdownResponse {
    /// Reports follow the input range order. Each resolved range includes the values selected across all ranges.
    /// This can exceed the per-range limit. Visitor groups can appear in more than one row.
    reports: Vec<Vec<BreakdownRow>>,
}

impl BreakdownResponse {
    /// Rank a single report by its metric while preserving comparison order for multiple reports.
    pub(crate) fn rank_single_range(&mut self, metric: Metric) {
        if let [rows] = self.reports.as_mut_slice() {
            rows.sort_by(|a, b| match (a.value, b.value) {
                (Some(a), Some(b)) if metric == Metric::BounceRate => a.total_cmp(&b),
                (Some(a), Some(b)) => b.total_cmp(&a),
                _ => b.value.is_some().cmp(&a.value.is_some()),
            });
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
struct BreakdownRow {
    dimension_value: String,
    /// Selected metric: event or visitor-group count, bounce fraction (0–1), or seconds.
    /// Null means no data or too few samples for a session metric.
    value: Option<f64>,
    display_name: Option<String>,
    icon: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct CustomEventsRequest {
    /// One to four presets or ranges. Top events are selected separately for each range.
    #[schemars(length(min = 1, max = 4))]
    ranges: Vec<ReportRange>,
    filters: Vec<DimensionFilter>,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct CustomEventsResponse {
    /// Reports in range order, each containing the events selected by any range.
    reports: Vec<queries::CustomEventsReport>,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct CurrentVisitors {
    count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pages: Option<Vec<queries::CurrentVisitorPage>>,
}

/// Count custom events visible in the project.
pub(crate) async fn custom_events(
    app: &Arc<Liwan>,
    project_id: String,
    reader: ProjectAccess,
    req: CustomEventsRequest,
) -> ReportResult<CustomEventsResponse> {
    let (entities, display) = report_project(app, project_id, reader).await?;
    if display.custom_events_display() == DisplayOverride::Hide {
        return Err(ReportError::Invalid("Custom events are hidden for this project"));
    }
    let limits = app.config.limits.clone();
    let now = validate_range_request(&req.ranges, &req.filters, &limits)?;
    if req.filters.iter().any(DimensionFilter::is_session_page_filter) {
        return Err(ReportError::Invalid("Entry and exit page filters are not supported for custom events"));
    }
    let limit = limits.report_max_dimension_results;
    let reports = run_report(app, move |conn| {
        let ranges = resolve_ranges(conn, &entities, None, &req.ranges, now, &limits)?;
        let resolved: Vec<_> = ranges.iter().flatten().cloned().collect();
        let mut reports = queries::custom_events_report(conn, &entities, &resolved, &req.filters, limit)?.into_iter();
        Ok(ranges.into_iter().map(|range| range.and_then(|_| reports.next()).unwrap_or_default()).collect())
    })
    .await?;
    Ok(CustomEventsResponse { reports })
}

/// Count current visitors, with an optional page breakdown.
pub(crate) async fn current_visitors(
    app: &Arc<Liwan>,
    project_id: String,
    reader: ProjectAccess,
    pages: bool,
) -> ReportResult<CurrentVisitors> {
    let (entities, display) = report_project(app, project_id, reader).await?;
    let include_pages = pages && !display.is_dimension_hidden(&[], Default::default(), Dimension::Url);
    run_report(app, move |conn| {
        if !include_pages {
            return Ok(CurrentVisitors { count: queries::online_users(conn, &entities)?, pages: None });
        }
        let pages = queries::online_users_by_page(conn, &entities)?;
        let count = pages.iter().map(|page| page.visitors).sum();
        Ok(CurrentVisitors { count, pages: Some(pages) })
    })
    .await
}

/// Group a project metric into time buckets.
pub(crate) async fn timeseries(
    app: &Arc<Liwan>,
    project_id: String,
    reader: ProjectAccess,
    req: TimeseriesRequest,
) -> ReportResult<TimeseriesResponse> {
    let (entities, display) = report_project(app, project_id, reader).await?;

    let limits = app.config.limits.clone();
    let now = validate_range_request(&req.ranges, &req.filters, &limits)?;
    let collection = app.settings.resolved_for_entities(&entities);
    let event = report_event(req.event.as_deref(), &req.filters, Some(req.metric), display.custom_events_display())?;

    if display.is_metric_hidden(&collection, req.metric) {
        return Err(ReportError::Invalid("Metric is hidden for this project"));
    }

    run_report(app, move |conn| {
        let ranges = resolve_ranges(conn, &entities, Some(&event), &req.ranges, now, &limits)?;
        let resolved: Vec<_> = ranges.iter().flatten().cloned().collect();
        let buckets = resolved
            .iter()
            .map(|range| {
                queries::build_timeseries_buckets(
                    range,
                    req.interval,
                    req.timezone.as_deref(),
                    limits.report_max_datapoints,
                )
            })
            .collect::<anyhow::Result<Vec<_>>>()
            .map_err(ReportError::InvalidInput)?;
        let mut reports =
            queries::timeseries_report(conn, &entities, &event, &resolved, &buckets, &req.filters, &req.metric)?
                .into_iter();
        let reports = ranges.into_iter().map(|range| range.and_then(|_| reports.next()).unwrap_or_default()).collect();
        Ok(TimeseriesResponse { reports })
    })
    .await
}

/// Summarize project traffic for each requested date range.
pub(crate) async fn stats(
    app: &Arc<Liwan>,
    project_id: String,
    reader: ProjectAccess,
    req: StatsRequest,
) -> ReportResult<StatsResponse> {
    let (entities, display) = report_project(app, project_id, reader).await?;
    let limits = app.config.limits.clone();
    let now = validate_range_request(&req.ranges, &req.filters, &limits)?;
    let event = report_event(req.event.as_deref(), &req.filters, None, display.custom_events_display())?;
    let collection = app.settings.resolved_for_entities(&entities);

    run_report(app, move |conn| {
        let ranges = resolve_ranges(conn, &entities, Some(&event), &req.ranges, now, &limits)?;
        let resolved: Vec<_> = ranges.iter().flatten().cloned().collect();
        let mut reports = queries::overall_stats(conn, &entities, &event, &resolved, &req.filters, &limits)?;
        for stats in &mut reports {
            if display.is_metric_hidden(&collection, Metric::BounceRate) {
                stats.bounce_rate = None;
            }
            if display.is_metric_hidden(&collection, Metric::AvgTimeOnSite) {
                stats.avg_time_on_site = None;
            }
        }
        let mut stats = reports.into_iter();
        let reports = ranges
            .into_iter()
            .map(|range| {
                let stats = if range.is_some() { stats.next().unwrap_or_default() } else { ReportStats::default() };
                StatsRangeResponse { range, stats }
            })
            .collect();
        Ok(StatsResponse { reports })
    })
    .await
}

/// Group a project metric by dimension.
pub(crate) async fn breakdown(
    app: &Arc<Liwan>,
    project_id: String,
    reader: ProjectAccess,
    req: BreakdownRequest,
) -> ReportResult<BreakdownResponse> {
    let (entities, display) = report_project(app, project_id, reader).await?;
    let limits = app.config.limits.clone();
    let now = validate_range_request(&req.ranges, &req.filters, &limits)?;
    let collection = app.settings.resolved_for_entities(&entities);
    let event = report_event(req.event.as_deref(), &req.filters, Some(req.metric), display.custom_events_display())?;
    match (req.dimension, req.property_key.as_deref()) {
        (Dimension::Property, Some(key)) => {
            reports::validate_property_key(key).map_err(ReportError::InvalidInput)?;
        }
        (_, Some(_)) => return Err(ReportError::Invalid("Only property reports can have a property key")),
        _ => {}
    }
    if event != "pageview" && matches!(req.dimension, Dimension::UrlEntry | Dimension::UrlExit) {
        return Err(ReportError::Invalid("Entry and exit pages are not supported for custom events"));
    }

    if display.is_metric_hidden(&collection, req.metric) {
        return Err(ReportError::Invalid("Metric is hidden for this project"));
    }
    let property = req.dimension == Dimension::Property;
    if !property && display.is_dimension_hidden(&collection, Default::default(), req.dimension) {
        return Err(ReportError::Invalid("Dimension is hidden for this project"));
    }

    if req.limit == Some(0) {
        return Err(ReportError::Invalid("Breakdown limit must be at least 1"));
    }
    let server_limit = limits.report_max_dimension_results;
    let max_results = req.limit.unwrap_or(server_limit).min(server_limit);
    let min_samples = match req.metric {
        Metric::BounceRate => limits.report_min_bounce_rate_sessions,
        Metric::AvgTimeOnSite => limits.report_min_avg_time_on_site_samples,
        _ => 0,
    };
    let events = app.events.clone();
    let reports = run_report(app, move |conn| {
        if property {
            let data = events.custom_data(&entities, Some(conn))?;
            if display.is_dimension_hidden(&collection, data, req.dimension) {
                return Ok(None);
            }
        }
        let ranges = resolve_ranges(conn, &entities, Some(&event), &req.ranges, now, &limits)?;
        let resolved: Vec<_> = ranges.iter().flatten().cloned().collect();
        let mut tables = queries::breakdowns_report(
            conn,
            &entities,
            &event,
            &resolved,
            &req.dimension,
            req.property_key.as_deref(),
            &req.filters,
            &req.metric,
            max_results,
            min_samples,
        )?
        .into_iter();
        let mut reports = Vec::with_capacity(ranges.len());
        for range in ranges {
            let stats = range.and_then(|_| tables.next()).unwrap_or_default();
            let mut data = Vec::with_capacity(stats.len());
            for (key, value) in stats {
                let (display_name, icon) = match req.dimension {
                    Dimension::Referrer => {
                        let display_name = crate::utils::referrer::get_referer_name(&key);
                        let icon = display_name.as_deref().and_then(crate::utils::referrer::get_referer_icon);
                        (display_name, icon)
                    }
                    Dimension::Browser => {
                        let display_name = match key.as_str() {
                            "Edge" => Some("Microsoft Edge".to_string()),
                            _ => None,
                        };
                        (display_name, None)
                    }
                    Dimension::Country => (crate::utils::geo::get_country_name(&key), None),
                    Dimension::City => {
                        let (country, city) = key
                            .split_at_checked(2)
                            .map_or((None, None), |(a, b)| (Some(a.to_string()), Some(b.to_string())));
                        (city.filter(|city| !city.is_empty()), country)
                    }
                    Dimension::ScreenWidth | Dimension::Orientation => {
                        let display_name =
                            key.chars().next().map(|c| c.to_uppercase().collect::<String>() + &key[c.len_utf8()..]);
                        (display_name, None)
                    }
                    _ => (None, None),
                };
                data.push(BreakdownRow { dimension_value: key, value, display_name, icon });
            }

            reports.push(data);
        }
        Ok(Some(reports))
    })
    .await?
    .ok_or(ReportError::Invalid("Dimension is hidden for this project"))?;
    Ok(BreakdownResponse { reports })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_week_presets_start_on_monday() -> anyhow::Result<()> {
        let now = "2026-01-01T12:00:00Z".parse()?;
        let monday = "2025-12-29T00:00:00Z".parse()?;
        let previous_monday = "2025-12-22T00:00:00Z".parse()?;

        assert_eq!(DatePreset::ThisWeek.clock_range(now)?, Some(DateRange { start: monday, end: now }));
        assert_eq!(DatePreset::LastWeek.clock_range(now)?, Some(DateRange { start: previous_monday, end: monday }));
        Ok(())
    }
}
