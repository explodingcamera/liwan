use aide::axum::{ApiRouter, routing};
use axum::Json;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::response::NoContent;
use bottlecap_tower::Quota;
use http::{StatusCode, header};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tower_http::set_header::SetResponseHeaderLayer;
use url::Url;

use super::super::oauth::issuer;
use crate::app::core::oauth::{OAuthConnection, PendingConsent};
use crate::app::models::{AccessScope, UserRole};
use crate::config::Config;
use crate::web::RouterState;
use crate::web::auth::oauth::{client, with_oauth};
use crate::web::auth::session::{Admin, Auth};
use crate::web::webext::{ApiResult, AxumErrExt, client_ip_limiter};

pub(crate) fn router(config: &Config) -> ApiRouter<RouterState> {
    ApiRouter::new()
        .merge(
            ApiRouter::new()
                .api_route("/oauth/consent", routing::post(prepare))
                .layer(client_ip_limiter(config, Quota::per_second(1).with_burst(5))),
        )
        .api_route("/oauth/decision", routing::post(decide))
        .api_route("/me/connections", routing::get(list_connections))
        .api_route("/me/connections/{connection_id}", routing::delete(delete_connection))
        .api_route("/users/{username}/connections", routing::delete(delete_user_connections))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, http::HeaderValue::from_static("no-store")))
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Authorization {
    client_id: String,
    redirect_uri: String,
    response_type: String,
    code_challenge_method: String,
    code_challenge: String,
    state: Option<String>,
    scope: Option<String>,
    resource: String,
}

#[derive(Serialize, JsonSchema)]
struct ConsentPrompt {
    consent: String,
    name: String,
    origin: String,
    admin: bool,
}

async fn prepare(
    State(app): State<RouterState>,
    Auth(user): Auth,
    Json(req): Json<Authorization>,
) -> ApiResult<Json<ConsentPrompt>> {
    if req.response_type != "code"
        || req.code_challenge_method != "S256"
        || req.resource != app.oauth.resource()
        || !app.oauth.allows_client(&req.client_id)
        || req.scope.as_deref().is_some_and(|scope| scope != "project:read")
        || req.code_challenge.len() != 43
        || !req.code_challenge.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(StatusCode::BAD_REQUEST.into());
    }
    let client = client::discover(&req.client_id, &req.redirect_uri)
        .await
        .http_err("Invalid OAuth client metadata", StatusCode::BAD_REQUEST)?;
    let origin = Url::parse(&client.client_id).http_status(StatusCode::BAD_REQUEST)?.origin().ascii_serialization();
    let admin = user.role == UserRole::Admin;
    let name = client.client_name.clone();
    let consent = with_oauth(&app.oauth, move |oauth| {
        oauth.prepare(
            &user.username,
            PendingConsent {
                client_id: &req.client_id,
                name: &client.client_name,
                redirect_uri: &req.redirect_uri,
                challenge: &req.code_challenge,
                state: req.state.as_deref(),
            },
        )
    })
    .await?;
    Ok(Json(ConsentPrompt { consent, name, origin, admin }))
}

#[derive(Deserialize, JsonSchema)]
struct Decision {
    consent: String,
    allow: bool,
    projects: Option<AccessScope>,
}

#[derive(Serialize, JsonSchema)]
struct ConsentRedirect {
    redirect: String,
}

async fn decide(
    State(app): State<RouterState>,
    Auth(user): Auth,
    Json(req): Json<Decision>,
) -> ApiResult<Json<ConsentRedirect>> {
    let projects = if req.allow { Some(req.projects.http_status(StatusCode::BAD_REQUEST)?) } else { None };
    let decision = with_oauth(&app.oauth, move |oauth| oauth.decide(&user.username, &req.consent, projects))
        .await?
        .http_status(StatusCode::BAD_REQUEST)?;
    let mut redirect = decision.redirect_uri;
    let mut params = redirect.query_pairs_mut();
    if let Some(code) = decision.code {
        params.append_pair("code", &code);
    } else {
        params.append_pair("error", "access_denied");
    }
    if let Some(state) = decision.state {
        params.append_pair("state", &state);
    }
    params.append_pair("iss", &issuer(&app.config));
    drop(params);
    Ok(Json(ConsentRedirect { redirect: redirect.into() }))
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct OAuthConnectionResponse {
    id: String,
    name: String,
    projects: AccessScope,
    expires: i64,
    last_used: Option<i64>,
}

impl From<OAuthConnection> for OAuthConnectionResponse {
    fn from(connection: OAuthConnection) -> Self {
        Self {
            id: connection.id,
            name: connection.name,
            projects: connection.projects,
            expires: connection.expires_at.as_second(),
            last_used: connection.last_used_at.map(|timestamp| timestamp.as_second()),
        }
    }
}

async fn list_connections(
    State(app): State<RouterState>,
    Auth(user): Auth,
) -> ApiResult<Json<Vec<OAuthConnectionResponse>>> {
    let connections = with_oauth(&app.oauth, move |oauth| oauth.list(&user.username)).await?;
    Ok(Json(connections.into_iter().map(OAuthConnectionResponse::from).collect()))
}

#[derive(Deserialize, JsonSchema)]
struct ConnectionPath {
    connection_id: String,
}

async fn delete_connection(
    State(app): State<RouterState>,
    Auth(user): Auth,
    Path(ConnectionPath { connection_id }): Path<ConnectionPath>,
) -> ApiResult<NoContent> {
    with_oauth(&app.oauth, move |oauth| oauth.revoke(&user.username, Some(&connection_id))).await?;
    Ok(NoContent)
}

#[derive(Deserialize, JsonSchema)]
struct UserPath {
    username: String,
}

async fn delete_user_connections(
    State(app): State<RouterState>,
    Admin(_): Admin,
    Path(UserPath { username }): Path<UserPath>,
) -> ApiResult<NoContent> {
    with_oauth(&app.oauth, move |oauth| oauth.revoke(&username, None)).await?;
    Ok(NoContent)
}
