use crate::app::models::{DataRetention, GeoDetail, IngestDropRule, VisitorGroupMode};
use crate::web::{
    RouterState,
    auth::session::Admin,
    webext::{ApiResult, AxumErrExt, http_bail},
};
use crate::{
    app::models::{Entity, EntityCollectionSettings, ProjectVisibility, ResolvedCollectionSettings, UserRole},
    utils::validate::can_enumerate_project,
    web::auth::session::Auth,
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
            "/entities",
            get(list_entities).post_with(create_entity, |op| op.response::<201, Json<EntityResponse>>()),
        )
        .api_route("/entities/{entity_id}", patch(update_entity).delete(delete_entity))
        .api_route("/entities/{entity_id}/settings", get(get_entity_settings).patch(update_entity_settings))
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct EntityResponse {
    id: String,
    display_name: String,
    projects: Vec<EntityProject>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct EntityProject {
    id: String,
    display_name: String,
    visibility: ProjectVisibility,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct CreateEntityRequest {
    id: String,
    display_name: String,
    projects: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct UpdateEntityRequest {
    display_name: Option<String>,
    projects: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct EntitiesResponse {
    entities: Vec<EntityResponse>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct EntityCollectionSettingsResponse {
    settings: EntityCollectionSettings,
    resolved: ResolvedCollectionSettings,
}

async fn get_entity_settings(
    app: State<RouterState>,
    Path(entity_id): Path<String>,
    Admin(_): Admin,
) -> ApiResult<Json<EntityCollectionSettingsResponse>> {
    if !app.entities.exists(&entity_id).http_err("Failed to get entity", StatusCode::INTERNAL_SERVER_ERROR)? {
        http_bail!(StatusCode::NOT_FOUND, "Entity not found")
    }

    let settings = app.settings.entity(&entity_id);
    let resolved = app.settings.resolved_for_entity(&entity_id);
    Ok(Json(EntityCollectionSettingsResponse { settings, resolved }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct EntityCollectionSettingsPatch {
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    visitor_group_mode: Option<Option<VisitorGroupMode>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    track_sessions: Option<Option<bool>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    track_utm_params: Option<Option<bool>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    track_geo: Option<Option<GeoDetail>>,
    data_retention: Option<DataRetention>,
    allowed_hostnames: Option<Vec<String>>,
    ingest_drop_rules: Option<Vec<IngestDropRule>>,
}

async fn update_entity_settings(
    app: State<RouterState>,
    Path(entity_id): Path<String>,
    Admin(_): Admin,
    Json(patch): Json<EntityCollectionSettingsPatch>,
) -> ApiResult<impl IntoApiResponse> {
    let _guard = app.settings_update.lock().await;
    if !app.entities.exists(&entity_id).http_err("Failed to get entity", StatusCode::INTERNAL_SERVER_ERROR)? {
        http_bail!(StatusCode::NOT_FOUND, "Entity not found")
    }

    let mut settings = app.settings.entity(&entity_id);
    if let Some(value) = patch.visitor_group_mode {
        settings.visitor_group_mode = value;
    }
    if let Some(value) = patch.track_sessions {
        settings.track_sessions = value;
    }
    if let Some(value) = patch.track_utm_params {
        settings.track_utm_params = value;
    }
    if let Some(value) = patch.track_geo {
        settings.track_geo = value;
    }
    if let Some(value) = patch.data_retention {
        settings.data_retention = value;
    }
    if let Some(value) = patch.allowed_hostnames {
        settings.allowed_hostnames = value;
    }
    if let Some(value) = patch.ingest_drop_rules {
        settings.ingest_drop_rules = value;
    }
    app.settings
        .update_entity(&settings)
        .http_err("Failed to update entity collection settings", StatusCode::BAD_REQUEST)?;

    Ok(NoContent)
}

async fn list_entities(app: State<RouterState>, Auth(user): Auth) -> ApiResult<Json<EntitiesResponse>> {
    let entities = app.entities.all().http_err("Failed to get entities", StatusCode::INTERNAL_SERVER_ERROR)?;

    let mut resp = Vec::new();
    for entity in entities {
        let projects =
            app.entities.projects(&entity.id).http_err("Failed to get projects", StatusCode::INTERNAL_SERVER_ERROR)?;
        let visible_projects: Vec<_> =
            projects.into_iter().filter(|project| can_enumerate_project(project, Some(&user))).collect();
        if user.role != UserRole::Admin && visible_projects.is_empty() {
            continue;
        }
        resp.push(EntityResponse {
            id: entity.id.clone(),
            display_name: entity.display_name.clone(),
            projects: visible_projects
                .into_iter()
                .map(|project| EntityProject {
                    id: project.id,
                    display_name: project.display_name,
                    visibility: project.visibility,
                })
                .collect(),
        });
    }

    Ok(Json(EntitiesResponse { entities: resp }))
}

async fn create_entity(
    app: State<RouterState>,
    Admin(_): Admin,
    Json(entity): Json<CreateEntityRequest>,
) -> ApiResult<Response> {
    app.entities
        .create(
            &Entity { id: entity.id.clone(), display_name: entity.display_name.clone() },
            entity.projects.as_slice(),
        )
        .http_err("Failed to create entity", StatusCode::BAD_REQUEST)?;

    Ok((
        StatusCode::CREATED,
        Json(EntityResponse { id: entity.id, display_name: entity.display_name, projects: Vec::new() }),
    )
        .into_response())
}

async fn update_entity(
    app: State<RouterState>,
    Path(entity_id): Path<String>,
    Admin(_): Admin,
    Json(entity): Json<UpdateEntityRequest>,
) -> ApiResult<impl IntoApiResponse> {
    if !app
        .entities
        .patch(&entity_id, entity.display_name.as_deref(), entity.projects.as_deref())
        .http_err("Failed to update entity", StatusCode::BAD_REQUEST)?
    {
        http_bail!(StatusCode::NOT_FOUND, "Entity not found");
    }

    Ok(NoContent)
}

async fn delete_entity(
    app: State<RouterState>,
    Path(entity_id): Path<String>,
    Admin(_): Admin,
) -> ApiResult<impl IntoApiResponse> {
    let _guard = app.settings_update.lock().await;
    app.entities.delete(&entity_id).http_err("Failed to delete entity", StatusCode::INTERNAL_SERVER_ERROR)?;
    app.settings.reload().http_err("Failed to reload collection settings", StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(NoContent)
}
