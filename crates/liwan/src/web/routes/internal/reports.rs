use crate::app::core::reports::{
    self, BreakdownRequest, BreakdownResponse, CurrentVisitors, CustomEventsRequest, CustomEventsResponse,
    FunnelReport, FunnelReportRequest, StatsRequest, StatsResponse, TimeseriesRequest, TimeseriesResponse,
};
use crate::app::models::ProjectAccess;
use crate::web::RouterState;
use crate::web::webext::{ApiResult, http_bail};
use aide::axum::{ApiRouter, routing::*};
use axum::Json;
use axum::extract::{Path, Query, State};
use http::StatusCode;
use schemars::JsonSchema;
use serde::Deserialize;

use super::funnels::FunnelPath;

pub(super) fn router() -> ApiRouter<RouterState> {
    ApiRouter::new()
        .api_route("/projects/{project_id}/current-visitors", get(get_current_visitors))
        .api_route("/projects/{project_id}/reports/timeseries", post(get_timeseries))
        .api_route("/projects/{project_id}/reports/stats", post(get_stats))
        .api_route("/projects/{project_id}/reports/breakdowns", post(get_breakdowns))
        .api_route("/projects/{project_id}/reports/custom-events", post(get_custom_events))
        .api_route("/projects/{project_id}/reports/funnels/{funnel_id}", post(get_funnel_report))
}

async fn get_funnel_report(
    app: State<RouterState>,
    Path(path): Path<FunnelPath>,
    access: ProjectAccess,
    Json(req): Json<FunnelReportRequest>,
) -> ApiResult<Json<FunnelReport>> {
    let Some(report) = reports::funnel_report(&app, path.project_id, path.funnel_id, access, req).await? else {
        http_bail!(StatusCode::NOT_FOUND, "Funnel not found");
    };
    Ok(Json(report))
}

async fn get_custom_events(
    app: State<RouterState>,
    Path(project_id): Path<String>,
    access: ProjectAccess,
    Json(req): Json<CustomEventsRequest>,
) -> ApiResult<Json<CustomEventsResponse>> {
    Ok(Json(reports::custom_events(&app, project_id, access, req).await?))
}

async fn get_timeseries(
    app: State<RouterState>,
    Path(project_id): Path<String>,
    access: ProjectAccess,
    Json(req): Json<TimeseriesRequest>,
) -> ApiResult<Json<TimeseriesResponse>> {
    Ok(Json(reports::timeseries(&app, project_id, access, req).await?))
}

async fn get_stats(
    app: State<RouterState>,
    Path(project_id): Path<String>,
    access: ProjectAccess,
    Json(req): Json<StatsRequest>,
) -> ApiResult<Json<StatsResponse>> {
    Ok(Json(reports::stats(&app, project_id, access, req).await?))
}

async fn get_breakdowns(
    app: State<RouterState>,
    access: ProjectAccess,
    Path(project_id): Path<String>,
    Json(req): Json<BreakdownRequest>,
) -> ApiResult<Json<BreakdownResponse>> {
    Ok(Json(reports::breakdown(&app, project_id, access, req).await?))
}

#[derive(Deserialize, JsonSchema)]
struct CurrentVisitorsQuery {
    /// Include the page breakdown as well as the count.
    pages: Option<bool>,
}

async fn get_current_visitors(
    app: State<RouterState>,
    Path(project_id): Path<String>,
    access: ProjectAccess,
    Query(query): Query<CurrentVisitorsQuery>,
) -> ApiResult<Json<CurrentVisitors>> {
    Ok(Json(reports::current_visitors(&app, project_id, access, query.pages.unwrap_or(false)).await?))
}
