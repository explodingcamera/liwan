use std::{net::IpAddr, str::FromStr};

use aide::axum::{ApiRouter, routing::post_with};
use anyhow::{Context, Result};
use axum::{
    Json,
    extract::{DefaultBodyLimit, State},
    response::{IntoResponse, Response},
};
use http::StatusCode;
use jiff::Timestamp;
use schemars::JsonSchema;
use url::Url;

use super::super::event::{
    ProcessEventRequest, RawEventProperties, enqueue_events, event_properties, process_event, validate_process_request,
};
use crate::app::models::AccessPermission;
use crate::web::{
    RouterState,
    auth::ApiKey,
    webext::{ApiErrorBody, ApiResult, AxumErrExt, GeoLocationHeaders, http_bail},
};

const MAX_BATCH_EVENTS: usize = 10_000;
const MAX_BATCH_BODY_BYTES: usize = 10 * 1024 * 1024;
const MAX_FUTURE_SECONDS: i64 = 5 * 60;

pub(super) fn router() -> ApiRouter<RouterState> {
    ApiRouter::new()
        .api_route(
            "/events",
            post_with(create_events, |op| {
                op.summary("Submit a batch of events")
                    .description(
                        "Queue events for collection. The API key must have events:batch access to the entity.",
                    )
                    .security_requirement("apiKey")
                    .response_with::<202, Json<BatchResponse>, _>(|r| r.description("Batch queued"))
                    .response_with::<400, Json<ApiErrorBody>, _>(|r| r.description("Invalid batch"))
                    .response_with::<401, Json<ApiErrorBody>, _>(|r| r.description("Missing or invalid API key"))
                    .response_with::<403, Json<ApiErrorBody>, _>(|r| {
                        r.description("API key lacks access to the entity")
                    })
                    .response_with::<413, Json<ApiErrorBody>, _>(|r| {
                        r.description("Batch exceeds the request or event limit")
                    })
                    .response_with::<415, Json<ApiErrorBody>, _>(|r| r.description("Expected a JSON body"))
                    .response_with::<422, Json<ApiErrorBody>, _>(|r| {
                        r.description("JSON body does not match the batch schema")
                    })
                    .default_response_with::<Json<ApiErrorBody>, _>(|r| r.description("API error"))
            }),
        )
        .layer(DefaultBodyLimit::max(MAX_BATCH_BODY_BYTES))
}

#[derive(serde::Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct BatchRequest {
    entity_id: String,
    events: Vec<BatchEventRequest>,
}

#[derive(serde::Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct BatchEventRequest {
    name: String,
    url: String,
    referrer: Option<String>,
    created_at: Option<String>,
    user_agent: Option<String>,
    ip: Option<String>,
    screen_width: Option<String>,
    orientation: Option<String>,
    properties: Option<RawEventProperties>,
}

#[derive(serde::Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct BatchResponse {
    accepted: usize,
    filtered: usize,
}

async fn create_events(
    state: State<RouterState>,
    ApiKey { id: key_id, access }: ApiKey,
    Json(request): Json<BatchRequest>,
) -> ApiResult<Response> {
    if request.entity_id.trim().is_empty() || request.entity_id.len() > 255 {
        http_bail!(StatusCode::BAD_REQUEST, "invalid entity_id")
    }
    if !access.can_access_entity(&request.entity_id, AccessPermission::EventsBatch) {
        http_bail!(StatusCode::FORBIDDEN, "API key cannot access this entity")
    }
    if request.events.is_empty() {
        http_bail!(StatusCode::BAD_REQUEST, "Batch must contain at least one event")
    }
    if request.events.len() > MAX_BATCH_EVENTS {
        http_bail!(StatusCode::PAYLOAD_TOO_LARGE, "Batch exceeds 10,000 events")
    }

    let requests = request
        .events
        .into_iter()
        .enumerate()
        .map(|(index, event)| {
            prepare_batch_event(&request.entity_id, event)
                .http_err_with(|| format!("invalid event at index {index}"), StatusCode::BAD_REQUEST)
        })
        .collect::<ApiResult<Vec<_>>>()?;

    let entity_id = request.entity_id;
    let processing_entity_id = entity_id.clone();
    let app = state.app.clone();
    let processed = tokio::task::spawn_blocking(move || {
        let settings = app.settings.resolved_for_entity(&processing_entity_id);
        requests
            .into_iter()
            .map(|request| {
                process_event(app.clone(), request, GeoLocationHeaders::default(), Some(&settings))
                    .map(|event| event.map(|(event, _)| event))
            })
            .collect::<Result<Vec<_>>>()
    })
    .await
    .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
    .http_err("Failed to process event batch", StatusCode::INTERNAL_SERVER_ERROR)?;

    let filtered = processed.iter().filter(|event| event.is_none()).count();
    let events = processed.into_iter().flatten().collect::<Vec<_>>();
    let accepted = events.len();
    if !events.is_empty() {
        enqueue_events(&state, events.into_iter()).await?;
    }
    tracing::debug!(key_id, entity_id, batch_size = accepted + filtered, accepted, filtered, "Accepted event batch");
    Ok((StatusCode::ACCEPTED, Json(BatchResponse { accepted, filtered })).into_response())
}

fn prepare_batch_event(entity_id: &str, event: BatchEventRequest) -> Result<ProcessEventRequest> {
    let ip = event.ip.as_deref().map(IpAddr::from_str).transpose().context("invalid IP address")?;
    let url = Url::from_str(&event.url).context("invalid URL")?;
    let now = Timestamp::now();
    let created_at = event
        .created_at
        .as_deref()
        .map(str::parse::<Timestamp>)
        .transpose()
        .context("invalid timestamp")?
        .unwrap_or(now);
    if created_at > now + jiff::SignedDuration::from_secs(MAX_FUTURE_SECONDS) {
        anyhow::bail!("timestamp is too far in the future");
    }
    let properties = event_properties(event.properties)?;
    let request = ProcessEventRequest {
        entity_id: entity_id.to_string(),
        name: event.name,
        url,
        referrer: event.referrer,
        screen_width: event.screen_width,
        orientation: event.orientation,
        properties,
        created_at,
        user_agent: event.user_agent,
        ip,
        exit: false,
    };
    validate_process_request(&request)?;
    Ok(request)
}
