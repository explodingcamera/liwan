use crate::app::models::{AccessPermission, AccessScope, ApiKeyExpiration};
use crate::web::{
    RouterState,
    auth::session::Admin,
    webext::{ApiResult, AxumErrExt, http_bail},
};
use aide::UseApi;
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
            "/api-keys",
            get(list_api_keys).post_with(create_api_key, |op| op.response::<201, Json<CreateApiKeyResponse>>()),
        )
        .api_route("/api-keys/{key_id}", patch(update_api_key).delete(delete_api_key))
        .api_route("/api-keys/{key_id}/regenerate", post(regenerate_api_key))
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct ApiKeyResponse {
    id: String,
    display_name: String,
    entities: AccessScope,
    projects: AccessScope,
    permissions: Vec<AccessPermission>,
    #[schemars(with = "crate::utils::timestamp::TimestampSchema")]
    created_at: jiff::Timestamp,
    #[schemars(with = "Option<crate::utils::timestamp::TimestampSchema>")]
    last_used_at: Option<jiff::Timestamp>,
    #[schemars(with = "Option<crate::utils::timestamp::TimestampSchema>")]
    expires_at: Option<jiff::Timestamp>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct ApiKeysResponse {
    keys: Vec<ApiKeyResponse>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct CreateApiKeyRequest {
    display_name: String,
    entities: AccessScope,
    projects: AccessScope,
    permissions: Vec<AccessPermission>,
    expiration: ApiKeyExpiration,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct CreateApiKeyResponse {
    key: ApiKeyResponse,
    plaintext: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct UpdateApiKeyRequest {
    display_name: Option<String>,
    entities: Option<AccessScope>,
    projects: Option<AccessScope>,
    permissions: Option<Vec<AccessPermission>>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct RegenerateApiKeyRequest {
    expiration: ApiKeyExpiration,
}

impl From<crate::app::models::ApiKey> for ApiKeyResponse {
    fn from(key: crate::app::models::ApiKey) -> Self {
        Self {
            id: key.id,
            display_name: key.display_name,
            entities: key.entities,
            projects: key.projects,
            permissions: key.permissions,
            created_at: key.created_at,
            last_used_at: key.last_used_at,
            expires_at: key.expires_at,
        }
    }
}

async fn list_api_keys(
    app: State<RouterState>,
    Admin(_): Admin,
) -> ApiResult<UseApi<impl IntoApiResponse, Json<ApiKeysResponse>>> {
    let keys = app
        .api_keys
        .all()
        .http_err("Failed to list API keys", StatusCode::INTERNAL_SERVER_ERROR)?
        .into_iter()
        .map(Into::into)
        .collect();
    Ok(([(http::header::CACHE_CONTROL, "private, no-store")], Json(ApiKeysResponse { keys })).into())
}

async fn create_api_key(
    app: State<RouterState>,
    Admin(user): Admin,
    Json(request): Json<CreateApiKeyRequest>,
) -> ApiResult<Response> {
    let (key, plaintext) = app
        .api_keys
        .create(&request.display_name, &request.entities, &request.projects, &request.permissions, request.expiration)
        .http_err("Failed to create API key", StatusCode::BAD_REQUEST)?;
    tracing::info!(key_id = key.id, actor = user.username, "Created API key");
    Ok((
        StatusCode::CREATED,
        [(http::header::CACHE_CONTROL, "private, no-store")],
        Json(CreateApiKeyResponse { key: key.into(), plaintext }),
    )
        .into_response())
}

async fn update_api_key(
    app: State<RouterState>,
    Path(key_id): Path<String>,
    Admin(user): Admin,
    Json(request): Json<UpdateApiKeyRequest>,
) -> ApiResult<impl IntoApiResponse> {
    if !app
        .api_keys
        .patch(
            &key_id,
            request.display_name.as_deref(),
            request.entities.as_ref(),
            request.projects.as_ref(),
            request.permissions.as_deref(),
        )
        .http_err("Failed to update API key", StatusCode::BAD_REQUEST)?
    {
        http_bail!(StatusCode::NOT_FOUND, "API key not found")
    }
    tracing::info!(key_id, actor = user.username, "Updated API key access");
    Ok(NoContent)
}

async fn delete_api_key(
    app: State<RouterState>,
    Path(key_id): Path<String>,
    Admin(user): Admin,
) -> ApiResult<impl IntoApiResponse> {
    if !app.api_keys.delete(&key_id).http_err("Failed to delete API key", StatusCode::INTERNAL_SERVER_ERROR)? {
        http_bail!(StatusCode::NOT_FOUND, "API key not found")
    }
    tracing::info!(key_id, actor = user.username, "Deleted API key");
    Ok(NoContent)
}

async fn regenerate_api_key(
    app: State<RouterState>,
    Path(key_id): Path<String>,
    Admin(user): Admin,
    Json(request): Json<RegenerateApiKeyRequest>,
) -> ApiResult<UseApi<impl IntoApiResponse, Json<CreateApiKeyResponse>>> {
    let Some((key, plaintext)) = app
        .api_keys
        .regenerate(&key_id, request.expiration)
        .http_err("Failed to regenerate API key", StatusCode::INTERNAL_SERVER_ERROR)?
    else {
        http_bail!(StatusCode::NOT_FOUND, "API key not found")
    };
    tracing::info!(key_id, actor = user.username, "Regenerated API key");
    Ok((
        [(http::header::CACHE_CONTROL, "private, no-store")],
        Json(CreateApiKeyResponse { key: key.into(), plaintext }),
    )
        .into())
}
