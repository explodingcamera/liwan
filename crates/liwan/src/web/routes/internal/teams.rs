use crate::app::models::AccessScope;
use crate::web::{
    RouterState,
    auth::session::Admin,
    webext::{ApiResult, AxumErrExt, http_bail},
};
use aide::axum::{ApiRouter, IntoApiResponse, routing::*};
use axum::response::{IntoResponse, NoContent, Response};
use axum::{
    Json,
    extract::{Path, State},
};
use http::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn router() -> ApiRouter<RouterState> {
    ApiRouter::new()
        .api_route(
            "/teams",
            get(list_teams).post_with(create_team, |op| op.response::<201, Json<CreateTeamResponse>>()),
        )
        .api_route("/teams/{team_id}", patch(update_team).delete(delete_team))
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct TeamResponse {
    id: String,
    display_name: String,
    users: Vec<String>,
    entities: AccessScope,
    projects: AccessScope,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct TeamsResponse {
    teams: Vec<TeamResponse>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CreateTeamRequest {
    display_name: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CreateTeamResponse {
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct UpdateTeamRequest {
    display_name: Option<String>,
    users: Option<Vec<String>>,
    projects: Option<AccessScope>,
    entities: Option<AccessScope>,
}

async fn list_teams(app: State<RouterState>, Admin(_): Admin) -> ApiResult<Json<TeamsResponse>> {
    let teams = tokio::task::spawn_blocking(move || app.teams.all())
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to get teams", StatusCode::INTERNAL_SERVER_ERROR)?
        .into_iter()
        .map(|team| TeamResponse {
            id: team.id,
            display_name: team.display_name,
            users: team.users,
            entities: team.access.entities,
            projects: team.access.projects,
        })
        .collect();
    Ok(Json(TeamsResponse { teams }))
}

async fn create_team(
    app: State<RouterState>,
    Admin(_): Admin,
    Json(req): Json<CreateTeamRequest>,
) -> ApiResult<Response> {
    let id = tokio::task::spawn_blocking(move || app.teams.create(&req.display_name))
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to create team", StatusCode::BAD_REQUEST)?;
    Ok((StatusCode::CREATED, Json(CreateTeamResponse { id })).into_response())
}

async fn update_team(
    app: State<RouterState>,
    Path(team_id): Path<String>,
    Admin(_): Admin,
    Json(req): Json<UpdateTeamRequest>,
) -> ApiResult<impl IntoApiResponse> {
    let updated = tokio::task::spawn_blocking(move || {
        app.teams.patch(
            &team_id,
            req.display_name.as_deref(),
            req.users.as_deref(),
            req.projects.as_ref(),
            req.entities.as_ref(),
        )
    })
    .await
    .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
    .http_err("Failed to update team", StatusCode::BAD_REQUEST)?;
    if !updated {
        http_bail!(StatusCode::NOT_FOUND, "Team not found");
    }
    Ok(NoContent)
}

async fn delete_team(
    app: State<RouterState>,
    Path(team_id): Path<String>,
    Admin(_): Admin,
) -> ApiResult<impl IntoApiResponse> {
    tokio::task::spawn_blocking(move || app.teams.delete(&team_id))
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to delete team", StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(NoContent)
}
