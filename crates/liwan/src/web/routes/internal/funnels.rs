use aide::axum::{ApiRouter, routing::*};
use axum::{
    Json,
    extract::{Path, State},
    response::NoContent,
};
use http::StatusCode;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::app::core::{
    FunnelDefinition,
    reports::{self, FunnelsResponse},
};
use crate::app::models::ProjectAccess;
use crate::web::{
    RouterState,
    auth::session::Admin,
    webext::{ApiError, ApiResult, AxumErrExt, http_bail},
};

/// Project funnel definition routes.
pub(super) fn router() -> ApiRouter<RouterState> {
    ApiRouter::new()
        .api_route(
            "/projects/{project_id}/funnels",
            get(list_funnels).post_with(create_funnel, |op| op.response::<201, NoContent>()),
        )
        .api_route("/projects/{project_id}/funnels/{funnel_id}", put(update_funnel).delete(delete_funnel))
}

#[derive(Deserialize, JsonSchema)]
pub(super) struct FunnelPath {
    pub project_id: String,
    pub funnel_id: i64,
}

async fn list_funnels(
    app: State<RouterState>,
    Path(project_id): Path<String>,
    access: ProjectAccess,
) -> ApiResult<Json<FunnelsResponse>> {
    Ok(Json(reports::list_funnels(&app, project_id, access).await?))
}

async fn create_funnel(
    app: State<RouterState>,
    Path(project_id): Path<String>,
    Admin(_): Admin,
    Json(mut definition): Json<FunnelDefinition>,
) -> ApiResult<StatusCode> {
    definition.validate().map_err(|error| ApiError::new(StatusCode::BAD_REQUEST, error))?;
    if !app.projects.create_funnel(&project_id, &definition).http_status(StatusCode::INTERNAL_SERVER_ERROR)? {
        http_bail!(StatusCode::NOT_FOUND, "Project not found");
    }
    Ok(StatusCode::CREATED)
}

async fn update_funnel(
    app: State<RouterState>,
    Path(path): Path<FunnelPath>,
    Admin(_): Admin,
    Json(mut definition): Json<FunnelDefinition>,
) -> ApiResult<NoContent> {
    definition.validate().map_err(|error| ApiError::new(StatusCode::BAD_REQUEST, error))?;
    if !app
        .projects
        .update_funnel(&path.project_id, path.funnel_id, &definition)
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
    {
        http_bail!(StatusCode::NOT_FOUND, "Funnel not found");
    }
    Ok(NoContent)
}

async fn delete_funnel(app: State<RouterState>, Path(path): Path<FunnelPath>, Admin(_): Admin) -> ApiResult<NoContent> {
    if !app.projects.delete_funnel(&path.project_id, path.funnel_id).http_status(StatusCode::INTERNAL_SERVER_ERROR)? {
        http_bail!(StatusCode::NOT_FOUND, "Funnel not found");
    }
    Ok(NoContent)
}
