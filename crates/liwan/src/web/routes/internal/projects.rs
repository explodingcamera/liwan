use crate::app::models::{DisplayOverride, ProjectAccess};
use crate::app::{
    models::{Project, ProjectDisplaySettings, ProjectVisibility},
    reports::{Dimension, Metric},
};
use crate::web::{
    RouterState,
    auth::session::Admin,
    webext::{ApiResult, AxumErrExt, http_bail},
};
use aide::axum::{ApiRouter, IntoApiResponse, routing::*};
use axum::response::NoContent;
use axum::{
    Json,
    extract::{Path, State},
};
use http::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(super) fn router() -> ApiRouter<RouterState> {
    ApiRouter::new()
        .api_route("/projects", get(list_projects).post_with(create_project, |op| op.response::<201, NoContent>()))
        .api_route("/projects/{project_id}", get(get_project).patch(update_project).delete(delete_project))
        .api_route("/projects/{project_id}/settings", get(get_project_settings).patch(update_project_settings))
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct UpdateProjectRequest {
    project: Option<UpdateProjectInfo>,
    entities: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct UpdateProjectInfo {
    display_name: Option<String>,
    visibility: Option<ProjectVisibility>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    secret: Option<Option<String>>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct CreateProjectRequest {
    id: String,
    display_name: String,
    visibility: ProjectVisibility,
    secret: Option<String>,
    entities: Vec<String>,
}

async fn create_project(
    app: State<RouterState>,
    Admin(_): Admin,
    Json(project): Json<CreateProjectRequest>,
) -> ApiResult<impl IntoApiResponse> {
    app.projects
        .create(
            &Project {
                id: project.id,
                display_name: project.display_name,
                visibility: project.visibility,
                secret: project.secret,
            },
            project.entities.as_slice(),
        )
        .http_err("Failed to create project", StatusCode::BAD_REQUEST)?;

    Ok(StatusCode::CREATED)
}

async fn update_project(
    app: State<RouterState>,
    Path(project_id): Path<String>,
    Admin(_): Admin,
    Json(req): Json<UpdateProjectRequest>,
) -> ApiResult<impl IntoApiResponse> {
    let project = req.project;
    if !app
        .projects
        .patch(
            &project_id,
            project.as_ref().and_then(|project| project.display_name.as_deref()),
            project.as_ref().and_then(|project| project.visibility),
            project.as_ref().and_then(|project| project.secret.as_ref().map(|secret| secret.as_deref())),
            req.entities.as_deref(),
        )
        .http_err("Failed to update project", StatusCode::BAD_REQUEST)?
    {
        http_bail!(StatusCode::NOT_FOUND, "Project not found");
    }

    Ok(NoContent)
}

async fn get_project_settings(
    app: State<RouterState>,
    Path(project_id): Path<String>,
    Admin(_): Admin,
) -> ApiResult<Json<ProjectDisplaySettings>> {
    app.projects.get(&project_id).http_status(StatusCode::NOT_FOUND)?;
    let settings = app
        .project_settings
        .get(&project_id)
        .http_err("Failed to get project display settings", StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(settings))
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ProjectDisplaySettingsPatch {
    metric_display_overrides: Option<BTreeMap<String, DisplayOverride>>,
    dimension_display_overrides: Option<BTreeMap<String, DisplayOverride>>,
}

async fn update_project_settings(
    app: State<RouterState>,
    Path(project_id): Path<String>,
    Admin(_): Admin,
    Json(patch): Json<ProjectDisplaySettingsPatch>,
) -> ApiResult<impl IntoApiResponse> {
    let _guard = app.settings_update.lock().await;
    app.projects.get(&project_id).http_status(StatusCode::NOT_FOUND)?;
    let mut settings = app.project_settings.get(&project_id).http_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    if let Some(value) = patch.metric_display_overrides {
        settings.metric_display_overrides = value;
    }
    if let Some(value) = patch.dimension_display_overrides {
        settings.dimension_display_overrides = value;
    }
    app.project_settings
        .update(&settings)
        .http_err("Failed to update project display settings", StatusCode::BAD_REQUEST)?;

    Ok(NoContent)
}

async fn delete_project(
    app: State<RouterState>,
    Path(project_id): Path<String>,
    Admin(_): Admin,
) -> ApiResult<impl IntoApiResponse> {
    let project = app.projects.get(&project_id).http_status(StatusCode::NOT_FOUND)?;

    app.projects.delete(&project.id).http_err("Failed to delete project", StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(NoContent)
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProjectResponse {
    pub id: String,
    pub display_name: String,
    pub entities: Vec<ProjectEntity>,
    pub visibility: ProjectVisibility,
    pub hidden_metrics: Vec<Metric>,
    pub hidden_dimensions: Vec<Dimension>,
    pub custom_events_hidden: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProjectsResponse {
    pub projects: Vec<ProjectResponse>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntity {
    pub id: String,
    pub display_name: String,
}

impl ProjectResponse {
    fn new(app: &crate::app::Liwan, project: Project) -> anyhow::Result<Self> {
        let entities = app.projects.entities(&project.id)?;
        let entity_ids: Vec<String> = entities.iter().map(|entity| entity.id.clone()).collect();
        let collection = app.settings.resolved_for_entities(&entity_ids);
        let display = app.project_settings.get(&project.id)?;
        let data = app.events.custom_data(&entity_ids, None)?;

        Ok(Self {
            id: project.id,
            display_name: project.display_name,
            entities: entities
                .into_iter()
                .map(|entity| ProjectEntity { id: entity.id, display_name: entity.display_name })
                .collect(),
            visibility: project.visibility,
            custom_events_hidden: display.is_custom_events_hidden(data),
            hidden_metrics: Metric::all()
                .iter()
                .copied()
                .filter(|metric| display.is_metric_hidden(&collection, *metric))
                .collect(),
            hidden_dimensions: Dimension::all()
                .iter()
                .copied()
                .filter(|dimension| display.is_dimension_hidden(&collection, data, *dimension))
                .collect(),
        })
    }
}

async fn list_projects(app: State<RouterState>, access: ProjectAccess) -> ApiResult<Json<ProjectsResponse>> {
    let projects = tokio::task::spawn_blocking(move || {
        app.projects
            .all()?
            .into_iter()
            .filter(|project| access.allows(project, true))
            .map(|project| ProjectResponse::new(&app, project))
            .collect::<anyhow::Result<Vec<_>>>()
    })
    .await
    .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
    .http_err("Failed to get projects", StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(ProjectsResponse { projects }))
}

async fn get_project(
    app: State<RouterState>,
    access: ProjectAccess,
    Path(project_id): Path<String>,
) -> ApiResult<Json<ProjectResponse>> {
    let resp = tokio::task::spawn_blocking(move || {
        let project = app.projects.get(&project_id).http_status(StatusCode::NOT_FOUND)?;
        if !access.allows(&project, false) {
            http_bail!(StatusCode::NOT_FOUND, "Project not found")
        }
        ProjectResponse::new(&app, project).http_err("Failed to get project", StatusCode::INTERNAL_SERVER_ERROR)
    })
    .await
    .http_status(StatusCode::INTERNAL_SERVER_ERROR)??;

    Ok(Json(resp))
}
