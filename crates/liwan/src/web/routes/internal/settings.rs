use crate::app::models::CollectionSettings;
use crate::app::models::{DataRetention, GeoDetail, IngestDropRule, VisitorGroupMode};
use crate::web::{
    RouterState,
    auth::session::Admin,
    webext::{ApiResult, AxumErrExt},
};
use aide::axum::{ApiRouter, IntoApiResponse, routing::*};
use axum::response::NoContent;
use axum::{Json, extract::State};
use http::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn router() -> ApiRouter<RouterState> {
    ApiRouter::new()
        .api_route("/settings", get(get_settings).patch(update_settings))
        .api_route("/settings/prune", post(prune_settings))
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct PruneRequest {
    dry_run: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct PruneEntityStats {
    entity_id: String,
    total_events: u64,
    deleted_events: u64,
    cleared_utm_events: u64,
    cleared_geo_events: u64,
    cleared_session_events: u64,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct PruneResponse {
    dry_run: bool,
    entities: Vec<PruneEntityStats>,
    total: PruneEntityStats,
}

async fn get_settings(app: State<RouterState>, Admin(_): Admin) -> ApiResult<Json<CollectionSettings>> {
    Ok(Json(app.settings.global()))
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CollectionSettingsPatch {
    visitor_group_mode: Option<VisitorGroupMode>,
    track_sessions: Option<bool>,
    track_utm_params: Option<bool>,
    track_geo: Option<GeoDetail>,
    data_retention: Option<DataRetention>,
    ingest_drop_rules: Option<Vec<IngestDropRule>>,
}

async fn update_settings(
    app: State<RouterState>,
    Admin(_): Admin,
    Json(patch): Json<CollectionSettingsPatch>,
) -> ApiResult<impl IntoApiResponse> {
    let _guard = app.settings_update.lock().await;
    let mut settings = app.settings.global();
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
    if let Some(value) = patch.ingest_drop_rules {
        settings.ingest_drop_rules = value;
    }
    app.settings.update_global(&settings).http_err("Failed to update collection settings", StatusCode::BAD_REQUEST)?;

    Ok(NoContent)
}

async fn prune_settings(
    app: State<RouterState>,
    Admin(_): Admin,
    Json(req): Json<PruneRequest>,
) -> ApiResult<Json<PruneResponse>> {
    let app = app.app.clone();
    let response = tokio::task::spawn_blocking(move || {
        let mut response = PruneResponse { dry_run: req.dry_run, ..Default::default() };
        for entity in app.entities.all()? {
            let settings = app.settings.resolved_for_entity(&entity.id);
            let stats = app.events.prune_entity(&entity.id, &settings, req.dry_run)?;
            let entity_stats = PruneEntityStats {
                entity_id: entity.id,
                total_events: stats.total_events,
                deleted_events: stats.deleted_events,
                cleared_utm_events: stats.cleared_utm_events,
                cleared_geo_events: stats.cleared_geo_events,
                cleared_session_events: stats.cleared_session_events,
            };
            response.total.total_events += entity_stats.total_events;
            response.total.deleted_events += entity_stats.deleted_events;
            response.total.cleared_utm_events += entity_stats.cleared_utm_events;
            response.total.cleared_geo_events += entity_stats.cleared_geo_events;
            response.total.cleared_session_events += entity_stats.cleared_session_events;
            response.entities.push(entity_stats);
        }
        anyhow::Ok(response)
    })
    .await
    .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
    .http_err("Failed to prune collection data", StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(response))
}
