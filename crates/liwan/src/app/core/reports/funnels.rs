use std::sync::Arc;

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::execution::{ReportResult, report_project, run_report};
use super::ranges::{ReportRange, resolve_ranges, validate_range_request};
use super::shared::{FLOW_WINDOW_SQL, MIN_FLOW_VISITOR_GROUPS, build_filter_clause};
use super::{DateRange, DimensionFilter, ReportError};
use crate::app::core::projects::{Funnel, FunnelStep};
use crate::app::models::ProjectAccess;
use crate::app::{DuckDBConn, Liwan};
use crate::utils::duckdb::{ParamVec, repeat_vars};
use crate::utils::timestamp::SqlTimestamp;

/// Date range and filters for the funnel entry step.
#[derive(Deserialize, JsonSchema)]
pub(crate) struct FunnelReportRequest {
    range: ReportRange,
    timezone: Option<String>,
    #[serde(default)]
    filters: Vec<DimensionFilter>,
}

/// Saved steps and the number of visitor groups that reached each step in order within one hour of starting.
#[derive(Serialize, JsonSchema)]
pub(crate) struct FunnelReport {
    funnel: Funnel,
    /// Null when fewer than five groups started, or from the first step with a nonzero reach or drop-off below five.
    counts: Vec<Option<u64>>,
}

/// Saved funnels available within a project.
#[derive(Serialize, JsonSchema)]
pub(crate) struct FunnelsResponse {
    funnels: Vec<Funnel>,
}

/// List saved funnels for a project the caller can view.
pub(crate) async fn list_funnels(
    app: &Arc<Liwan>,
    project_id: String,
    access: ProjectAccess,
) -> ReportResult<FunnelsResponse> {
    let app = Arc::clone(app);
    tokio::task::spawn_blocking(move || {
        let project = app.projects.get(&project_id).map_err(|_| ReportError::ProjectNotFound)?;
        if !access.allows(&project, false) {
            return Err(ReportError::ProjectNotFound);
        }
        Ok(FunnelsResponse { funnels: app.projects.funnels(&project_id)? })
    })
    .await
    .map_err(anyhow::Error::from)?
}

/// Run a saved funnel for a project the caller can view.
pub(crate) async fn funnel_report(
    app: &Arc<Liwan>,
    project_id: String,
    id: i64,
    access: ProjectAccess,
    req: FunnelReportRequest,
) -> ReportResult<Option<FunnelReport>> {
    let (entities, display) = report_project(app, project_id.clone(), access).await?;
    let projects = app.projects.clone();
    let Some(funnel) =
        tokio::task::spawn_blocking(move || projects.funnel(&project_id, id)).await.map_err(anyhow::Error::from)??
    else {
        return Ok(None);
    };

    let limits = app.config.limits.clone();
    let ranges = [req.range];
    let calendar = validate_range_request(&ranges, &req.filters, req.timezone.as_deref(), &limits)?;
    let steps = &funnel.definition.steps;
    if matches!(steps.first(), Some(FunnelStep::Event(_)))
        && req.filters.iter().any(DimensionFilter::is_session_page_filter)
    {
        return Err(ReportError::Invalid("Entry and exit page filters require a pageview as the first funnel step"));
    }
    if display.custom_events_display() == crate::app::models::DisplayOverride::Hide
        && steps.iter().any(|step| matches!(step, FunnelStep::Event(_)))
    {
        return Err(ReportError::Invalid("Custom events are hidden for this project"));
    }

    run_report(app, move |conn| {
        let ranges = resolve_ranges(conn, &entities, None, &ranges, &calendar, &limits)?;
        let steps = &funnel.definition.steps;
        let mut counts = match ranges[0].as_ref() {
            Some(range) if !entities.is_empty() => count_steps(conn, &entities, range, steps, &req.filters)?,
            _ => vec![0; steps.len()],
        }
        .into_iter();
        let started = counts.next().unwrap_or_default();
        let mut visible = Vec::with_capacity(steps.len());
        if started >= MIN_FLOW_VISITOR_GROUPS {
            visible.push(Some(started));
            let mut previous = started;
            for count in counts {
                let dropped = previous - count;
                if (1..MIN_FLOW_VISITOR_GROUPS).contains(&count) || (1..MIN_FLOW_VISITOR_GROUPS).contains(&dropped) {
                    break;
                }
                visible.push(Some(count));
                previous = count;
            }
        }
        visible.resize(steps.len(), None);
        Ok(Some(FunnelReport { funnel, counts: visible }))
    })
    .await
}

fn count_steps(
    conn: &DuckDBConn,
    entities: &[String],
    range: &DateRange,
    steps: &[FunnelStep],
    filters: &[DimensionFilter],
) -> Result<Vec<u64>> {
    let mut params = ParamVec::new();
    params.push(SqlTimestamp(range.start));
    params.push(SqlTimestamp(range.end));
    params.extend(entities);
    let entity_vars = repeat_vars(entities.len());
    let mut ctes = vec![format!(
        "scoped as not materialized (
            select *, (created_at, rowid) as position from events
            where created_at >= ?::timestamp and created_at < ?::timestamp and entity_id in ({entity_vars})
        )"
    )];
    let mut counts = Vec::new();
    // Keep each qualifying start so a later attempt can succeed. For each
    // attempt, the earliest next match leaves the most time for later steps.
    for (index, step) in steps.iter().enumerate() {
        let predicate = match step {
            FunnelStep::Pageview(path) => {
                params.push(path);
                "e.event = 'pageview' and e.path = ?"
            }
            FunnelStep::Event(name) => {
                params.push(name);
                "e.event = ?"
            }
        };
        let query = if index == 0 {
            let (filters_sql, filter_params) = build_filter_clause(filters)?;
            params.extend_from_params(filter_params);
            format!(
                "select e.entity_id, e.visitor_group_id, e.position, e.created_at as started_at
                 from scoped e where {predicate} {filters_sql}"
            )
        } else {
            let previous = index - 1;
            format!(
                "select e.entity_id, e.visitor_group_id, e.position, p.started_at
                 from step{previous} p asof join (
                     select e.entity_id, e.visitor_group_id, e.position, e.created_at from scoped e where {predicate}
                 ) e on e.entity_id = p.entity_id and e.visitor_group_id = p.visitor_group_id and p.position < e.position
                 where e.created_at <= p.started_at + {FLOW_WINDOW_SQL}"
            )
        };
        ctes.push(format!("step{index} as materialized ({query})"));
        counts.push(format!("select {index} as step, count(distinct (entity_id, visitor_group_id)) from step{index}"));
    }
    let sql = format!("with {} {} order by step", ctes.join(", "), counts.join(" union all "));
    Ok(conn
        .prepare_cached(&sql)?
        .query_map(duckdb::params_from_iter(params), |row| row.get(1))?
        .collect::<duckdb::Result<_>>()?)
}
