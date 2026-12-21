use std::sync::Arc;

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::execution::{ReportResult, report_project, run_report};
use super::ranges::{ReportRange, resolve_ranges, validate_range_request};
use super::shared::{FLOW_WINDOW_SQL, MIN_FLOW_VISITOR_GROUPS, SESSION_DURATION_SQL, build_filter_clause};
use super::{DateRange, Dimension, DimensionFilter, ReportError};
use crate::app::models::ProjectAccess;
use crate::app::{DuckDBConn, Liwan};
use crate::utils::duckdb::{ParamVec, repeat_vars};
use crate::utils::timestamp::SqlTimestamp;

/// Starting page, date range, and optional filters for a journey report.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JourneyRequest {
    /// Exact path of a pageview, such as `/pricing`. Matches across hostnames.
    start_path: String,
    /// A named preset or explicit range, such as `last_30_days`.
    range: ReportRange,
    /// IANA timezone for calendar dates and shortcuts. Defaults to UTC.
    timezone: Option<String>,
    /// Filters apply to the starting pageview.
    #[serde(default)]
    filters: Vec<DimensionFilter>,
}

/// An aggregate path followed after the starting page.
#[derive(Serialize, JsonSchema)]
struct JourneyPath {
    /// Up to three subsequent pageviews as hostname plus path. Empty means none within one hour, the range, and the session.
    pages: Vec<String>,
    /// Sessions that followed this path.
    sessions: u64,
}

/// Top paths from a starting page, in descending session count order.
#[derive(Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JourneyReport {
    /// Sessions on paths followed by at least five visitor groups, including paths omitted by the result limit.
    total_sessions: u64,
    paths: Vec<JourneyPath>,
    truncated: bool,
}

/// Report the most common paths after the first matching pageview in each session.
pub(crate) async fn journey_report(
    app: &Arc<Liwan>,
    project_id: String,
    access: ProjectAccess,
    req: JourneyRequest,
) -> ReportResult<JourneyReport> {
    let (entities, display) = report_project(app, project_id, access).await?;
    let collection = app.settings.resolved_for_entities(&entities);
    if collection.is_empty()
        || collection.iter().any(|settings| !settings.track_sessions)
        || [Dimension::Url, Dimension::Path]
            .into_iter()
            .any(|dimension| display.is_dimension_hidden(&collection, Default::default(), dimension))
    {
        return Err(ReportError::Invalid(
            "Journeys require visible pages and session tracking for all project entities",
        ));
    }
    if !req.start_path.starts_with('/') || req.start_path.len() > 2048 {
        return Err(ReportError::Invalid("The starting page path must start with / and be at most 2048 bytes"));
    }

    let limits = app.config.limits.clone();
    let ranges = [req.range];
    let calendar = validate_range_request(&ranges, &req.filters, req.timezone.as_deref(), &limits)?;
    let limit = limits.report_max_dimension_results.min(10);
    run_report(app, move |conn| {
        let ranges = resolve_ranges(conn, &entities, Some("pageview"), &ranges, &calendar, &limits)?;
        match ranges[0].as_ref() {
            Some(range) => Ok(count_paths(conn, &entities, range, &req.start_path, &req.filters, limit)?),
            None => Ok(JourneyReport::default()),
        }
    })
    .await
}

fn count_paths(
    conn: &DuckDBConn,
    entities: &[String],
    range: &DateRange,
    start_path: &str,
    filters: &[DimensionFilter],
    limit: usize,
) -> Result<JourneyReport> {
    let entity_vars = repeat_vars(entities.len());
    let (filters_sql, filter_params) = build_filter_clause(filters)?;
    let mut params = ParamVec::new();
    params.push(SqlTimestamp(range.start));
    params.push(SqlTimestamp(range.end));
    params.extend(entities);
    params.push(start_path);
    params.push(start_path);
    params.extend_from_params(filter_params);

    // Keep every pageview for groups that visited the starting path. Applying
    // the starting-page filters before numbering sessions would break paths.
    let sql = format!(
        "with pageviews as not materialized (
            select *, rowid as event_order from events
             where created_at >= ?::timestamp and created_at < ?::timestamp
                and entity_id in ({entity_vars}) and event = 'pageview'
        ), gaps as (
            select pageviews.*, coalesce(nullif(concat(fqdn, path), ''), 'Unknown page') as page,
                created_at - lag(created_at) over (
                    partition by entity_id, visitor_group_id order by created_at, event_order
                ) as gap
             from pageviews semi join (
                 select entity_id, visitor_group_id from pageviews where path = ?
             ) anchors using (entity_id, visitor_group_id)
        ), sessions as (
            select *, count(*) filter (where gap is null or gap > {SESSION_DURATION_SQL}) over (
                partition by entity_id, visitor_group_id order by created_at, event_order rows unbounded preceding
            ) as session_idx
            from gaps
        ), sequences as (
            select *, [
                lead(struct_pack(label := page, viewed_at := created_at), 1) over timeline,
                lead(struct_pack(label := page, viewed_at := created_at), 2) over timeline,
                lead(struct_pack(label := page, viewed_at := created_at), 3) over timeline
            ] as next_pages
            from sessions
            window timeline as (
                partition by entity_id, visitor_group_id, session_idx order by created_at, event_order
            )
         ), starts as (
             select entity_id, visitor_group_id,
                 list_transform(
                    list_filter(next_pages, lambda item: item.viewed_at <= created_at + {FLOW_WINDOW_SQL}),
                    lambda item: item.label
                 ) as pages
             from sequences where path = ? {filters_sql}
            qualify row_number() over (
                partition by entity_id, visitor_group_id, session_idx order by created_at, event_order
            ) = 1
         ), grouped as (
             select pages, count(*) as sessions from starts group by pages
            having count(distinct (entity_id, visitor_group_id)) >= {MIN_FLOW_VISITOR_GROUPS}
        )
        select to_json(pages)::varchar, sessions, sum(sessions) over ()::ubigint, count(*) over ()
        from grouped order by sessions desc, pages limit {limit}"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut rows = stmt.query(duckdb::params_from_iter(params))?;
    let mut report = JourneyReport::default();
    while let Some(row) = rows.next()? {
        report.total_sessions = row.get(2)?;
        report.truncated = row.get::<_, usize>(3)? > limit;
        report
            .paths
            .push(JourneyPath { pages: serde_json::from_str(&row.get::<_, String>(0)?)?, sessions: row.get(1)? });
    }
    Ok(report)
}
