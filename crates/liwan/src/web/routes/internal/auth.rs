use aide::axum::{ApiRouter, IntoApiResponse, routing::*};
use axum::response::NoContent;
use axum::{Json, extract::State};
use axum_extra::extract::CookieJar;
use bottlecap_tower::Quota;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::task::spawn_blocking;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::{
    PASSWORD_MIN_LENGTH,
    app::models::UserRole,
    config::Config,
    web::{
        RouterState,
        auth::{
            cookies::clear_session,
            session::{MaybeSessionId, issue_session},
        },
        webext::{ApiResult, AxumErrExt, ClientIp, GeoLocationHeaders, client_ip_limiter, http_bail},
    },
};

pub fn router(config: &Config) -> ApiRouter<RouterState> {
    let limiter = client_ip_limiter(config, Quota::per(std::time::Duration::from_secs(2), 1).with_burst(5));

    ApiRouter::new()
        .api_route("/auth/setup", post_with(setup, |op| op.response::<201, NoContent>()))
        .api_route("/auth/logout", post(logout))
        .merge(ApiRouter::new().api_route("/auth/login", post(login)).layer(limiter))
        .layer(SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store")))
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetupRequest {
    pub token: String,
    pub username: String,
    pub password: String,
}

async fn setup(app: State<RouterState>, Json(params): Json<SetupRequest>) -> ApiResult<impl IntoApiResponse> {
    if params.password.len() < PASSWORD_MIN_LENGTH {
        http_bail!(StatusCode::BAD_REQUEST, "password must be at least 8 characters long");
    }

    let completed = spawn_blocking(move || {
        app.onboarding
            .complete_setup(&params.token, || app.users.create(&params.username, &params.password, UserRole::Admin))
    })
    .await
    .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
    .http_err("failed to complete setup", StatusCode::INTERNAL_SERVER_ERROR)?;
    if !completed {
        http_bail!(StatusCode::UNAUTHORIZED, "invalid setup token");
    }

    Ok(StatusCode::CREATED)
}

async fn login(
    app: State<RouterState>,
    cookies: CookieJar,
    ip: ClientIp,
    geo_headers: GeoLocationHeaders,
    headers: HeaderMap,
    Json(params): Json<LoginRequest>,
) -> ApiResult<impl IntoApiResponse> {
    let username = params.username.clone();

    let app2 = app.clone();
    let authorized =
        spawn_blocking(move || app2.users.check_login(&params.username, &params.password).unwrap_or(false))
            .await
            .unwrap_or(false);

    if !(authorized) {
        http_bail!(StatusCode::UNAUTHORIZED, "invalid username or password");
    }

    let cookies = issue_session(&app, cookies, &username, ip, geo_headers, &headers)
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((cookies, NoContent))
}

async fn logout(
    app: State<RouterState>,
    MaybeSessionId(session_id): MaybeSessionId,
) -> ApiResult<impl IntoApiResponse> {
    if let Some(session_id) = session_id {
        let sessions = app.sessions.clone();
        match spawn_blocking(move || sessions.delete(&session_id)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "failed to expire logout session"),
            Err(error) => tracing::warn!(%error, "failed to run logout session expiry"),
        }
    }
    Ok((clear_session(&app), NoContent))
}
