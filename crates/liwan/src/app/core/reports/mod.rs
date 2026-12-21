mod breakdowns;
mod custom_events;
mod execution;
mod funnels;
mod journeys;
mod project;
mod ranges;
mod shared;
mod stats;
mod timeseries;

pub(crate) use execution::ReportError;
pub(crate) use funnels::{FunnelReport, FunnelReportRequest, FunnelsResponse, funnel_report, list_funnels};
pub(crate) use journeys::{JourneyReport, JourneyRequest, journey_report};
pub(crate) use project::{
    BreakdownRequest, BreakdownResponse, CurrentVisitors, CustomEventsRequest, CustomEventsResponse, StatsRequest,
    StatsResponse, TimeseriesRequest, TimeseriesResponse, breakdown, current_visitors, custom_events, stats,
    timeseries,
};

/// DuckDB report queries for callers that already manage their own connection and access checks.
pub mod queries {
    pub use super::breakdowns::{BreakdownTable, breakdowns_report};
    pub use super::custom_events::{CustomEventsReport, custom_events_report};
    pub use super::stats::{CurrentVisitorPage, earliest_event, online_users, online_users_by_page, overall_stats};
    pub use super::timeseries::{build_timeseries_buckets, timeseries_report};
}

use anyhow::{Result, bail};
use jiff::{SignedDuration, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::{Debug, Display};

pub use crate::app::models::FilterType;
use crate::config::LimitsConfig;

fn validate_range(range: &DateRange, limits: &LimitsConfig) -> Result<(), ReportError> {
    if range.start >= range.end {
        return Err(ReportError::Invalid("Report range must end after it starts"));
    }
    if range.duration() > SignedDuration::from_secs(limits.report_max_range_days.saturating_mul(86_400)) {
        return Err(ReportError::RangeTooLong { max_range_days: limits.report_max_range_days });
    }
    Ok(())
}

fn validate_filters(filters: &[DimensionFilter], limits: &LimitsConfig) -> Result<()> {
    if filters.len() > limits.report_max_filters {
        bail!("Reports cannot contain more than {} filters", limits.report_max_filters);
    }
    if filters
        .iter()
        .filter_map(|filter| filter.value.as_ref())
        .any(|value| value.len() > limits.report_max_filter_value_bytes)
    {
        bail!("Report filter values cannot exceed {} bytes", limits.report_max_filter_value_bytes);
    }
    for filter in filters {
        match (filter.dimension, filter.filter_type, filter.value.is_some()) {
            (Dimension::Mobile, FilterType::IsTrue | FilterType::IsFalse | FilterType::IsNull, false) => {}
            (Dimension::Mobile, _, _) => bail!("Mobile filters must use is_true, is_false, or is_null without a value"),
            (_, FilterType::IsNull, false)
            | (_, FilterType::Equal | FilterType::Contains | FilterType::StartsWith | FilterType::EndsWith, true) => {}
            _ => bail!("Invalid filter type or value"),
        }
        match (filter.dimension, filter.key.as_deref()) {
            (Dimension::Property, Some(key)) => validate_property_key(key)?,
            (Dimension::Property, None) => bail!("Property filters require a key"),
            (_, Some(_)) => bail!("Only property filters can have a key"),
            (_, None) => {}
        }
    }

    Ok(())
}

const MAX_PROPERTY_KEY_CHARS: usize = 64;

/// Validate a custom property key.
pub fn validate_property_key(key: &str) -> Result<()> {
    if key.is_empty() || key.chars().count() > MAX_PROPERTY_KEY_CHARS {
        bail!("Property keys must be between 1 and {MAX_PROPERTY_KEY_CHARS} characters");
    }

    Ok(())
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Hash, PartialEq, Eq)]
pub struct DateRange {
    /// Inclusive start in RFC 3339 format, including a UTC offset or `Z`.
    #[schemars(with = "crate::utils::timestamp::TimestampSchema")]
    pub start: Timestamp,
    /// Exclusive end in RFC 3339 format, including a UTC offset or `Z`.
    #[schemars(with = "crate::utils::timestamp::TimestampSchema")]
    pub end: Timestamp,
}

impl DateRange {
    /// Return the range duration
    pub fn duration(&self) -> SignedDuration {
        self.end.duration_since(self.start)
    }
}

impl Display for DateRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} - {}", self.start, self.end)
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    /// Total events matching the selected event name, which defaults to pageview.
    Views,
    /// Distinct visitor groups, not unique people. Counts across rows or time buckets are not additive.
    UniqueVisitors,
    /// Fraction from 0 to 1 of sessions with one pageview.
    BounceRate,
    /// Mean measured pageview duration in seconds.
    AvgTimeOnSite,
}

impl Display for Metric {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Views => "views",
            Self::UniqueVisitors => "unique_visitors",
            Self::BounceRate => "bounce_rate",
            Self::AvgTimeOnSite => "avg_time_on_site",
        })
    }
}

impl Metric {
    /// Return all report metrics in dashboard order
    pub const fn all() -> &'static [Self] {
        &[Self::Views, Self::UniqueVisitors, Self::BounceRate, Self::AvgTimeOnSite]
    }
}

/// Time bucket size for graph reports
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TimeseriesInterval {
    /// Hourly buckets
    Hour,
    /// Daily buckets
    Day,
    /// Weekly buckets, starting Monday
    Week,
    /// Monthly buckets
    Month,
}

/// Dimension selected for table reports and filters
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone, Copy, Hash, Eq, PartialEq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    /// Tracked hostname and path. Use for page reports to keep hostnames separate.
    Url,
    /// First URL in a session
    UrlEntry,
    /// Last URL in a session
    UrlExit,
    /// Recorded hostname. Use to discover websites within a project before filtering to one.
    Fqdn,
    /// Tracked path without the hostname. Identical paths across hostnames are grouped together.
    Path,
    /// Referrer domain
    Referrer,
    /// Operating system family
    Platform,
    /// Browser family
    Browser,
    /// Device type
    Mobile,
    /// GeoIP country
    Country,
    /// GeoIP city
    City,
    /// UTM source
    UtmSource,
    /// UTM medium
    UtmMedium,
    /// UTM campaign
    UtmCampaign,
    /// UTM content
    UtmContent,
    /// UTM term
    UtmTerm,
    /// Screen width bucket
    ScreenWidth,
    /// Screen orientation
    Orientation,
    /// Custom property keys, or the values of one key when a property key is given
    Property,
}

impl Display for Dimension {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Url => "url",
            Self::UrlEntry => "url_entry",
            Self::UrlExit => "url_exit",
            Self::Fqdn => "fqdn",
            Self::Path => "path",
            Self::Referrer => "referrer",
            Self::Platform => "platform",
            Self::Browser => "browser",
            Self::Mobile => "mobile",
            Self::Country => "country",
            Self::City => "city",
            Self::UtmSource => "utm_source",
            Self::UtmMedium => "utm_medium",
            Self::UtmCampaign => "utm_campaign",
            Self::UtmContent => "utm_content",
            Self::UtmTerm => "utm_term",
            Self::ScreenWidth => "screen_width",
            Self::Orientation => "orientation",
            Self::Property => "property",
        })
    }
}

impl Dimension {
    /// Return all report dimensions in dashboard order
    pub const fn all() -> &'static [Self] {
        &[
            Self::Platform,
            Self::Browser,
            Self::Url,
            Self::UrlEntry,
            Self::UrlExit,
            Self::Path,
            Self::Mobile,
            Self::Referrer,
            Self::City,
            Self::Country,
            Self::Fqdn,
            Self::UtmCampaign,
            Self::UtmContent,
            Self::UtmMedium,
            Self::UtmSource,
            Self::UtmTerm,
            Self::ScreenWidth,
            Self::Orientation,
            Self::Property,
        ]
    }
}

/// One point in a graph report
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TimeseriesPoint {
    /// Start timestamp of the graph bucket
    #[schemars(with = "crate::utils::timestamp::TimestampSchema")]
    pub bin_start: Timestamp,
    /// Selected metric: event or visitor-group count, bounce fraction (0–1), or seconds. Empty buckets return 0.
    pub value: f64,
}

/// Graph report points ordered by bucket start
pub type Timeseries = Vec<TimeseriesPoint>;

/// Dimension values mapped to their metric value. A missing key represents an unrecorded dimension.
pub type ReportTable = BTreeMap<Option<String>, Option<f64>>;

/// Overall metric summary for a report range
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReportStats {
    /// Count of events matching the selected event name, which defaults to pageview.
    pub total_views: u64,
    /// Distinct visitor groups. Groups reset daily and depend on the site's grouping settings.
    pub unique_visitors: u64,
    /// Bounce rate as a fraction from 0 to 1, or null when unavailable.
    pub bounce_rate: Option<f64>,
    /// Mean measured pageview duration in seconds, or null when unavailable.
    pub avg_time_on_site: Option<f64>,
}

/// Filters are combined with AND. Use the raw breakdown `dimensionValue`, such as `AU` for Australia.
/// For `city`, use the city name without the country prefix. For `mobile`, use a boolean check.
/// For a null dimension value, use `is_null` and omit `value`.
/// Example: `{"dimension":"property","key":"logged_in","filterType":"equal","value":"true"}`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Hash, Eq, PartialEq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub struct DimensionFilter {
    pub(super) dimension: Dimension,
    /// Property key, required for property filters
    pub(super) key: Option<String>,
    /// String comparisons need `value`. `is_null` checks for missing values or property keys.
    /// `is_true` and `is_false` apply only to `mobile`. These checks omit `value`.
    pub(super) filter_type: FilterType,
    /// Negate the match. Missing values still don't match a string comparison. Defaults to false.
    pub(super) inversed: Option<bool>,
    /// Match case for string comparisons. Defaults to false. `%` and `_` are wildcards either way.
    pub(super) strict: Option<bool>,
    pub(super) value: Option<String>,
}

impl DimensionFilter {
    /// Whether this filter depends on pageview session boundaries.
    pub fn is_session_page_filter(&self) -> bool {
        matches!(self.dimension, Dimension::UrlEntry | Dimension::UrlExit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(days: i64) -> DateRange {
        let start = Timestamp::UNIX_EPOCH;
        DateRange { start, end: start + SignedDuration::from_hours(24 * days) }
    }

    fn filter(value: Option<String>) -> DimensionFilter {
        DimensionFilter {
            dimension: Dimension::Path,
            key: None,
            filter_type: FilterType::Equal,
            inversed: None,
            strict: None,
            value,
        }
    }

    #[test]
    fn request_limits_accept_large_normal_reports() {
        let limits = LimitsConfig::default();
        assert!(validate_range(&range(limits.report_max_range_days), &limits).is_ok());
        assert!(validate_filters(&vec![filter(Some("x".into())); limits.report_max_filters], &limits).is_ok());
    }

    #[test]
    fn request_limits_reject_excessive_inputs() {
        let limits = LimitsConfig::default();
        assert!(validate_range(&range(limits.report_max_range_days + 1), &limits).is_err());
        assert!(validate_filters(&vec![filter(None); limits.report_max_filters + 1], &limits).is_err());
        assert!(
            validate_filters(&[filter(Some("x".repeat(limits.report_max_filter_value_bytes + 1)))], &limits).is_err()
        );
    }
}
