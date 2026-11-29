use aide::axum::{ApiRouter, IntoApiResponse, routing::*};
use axum::{
    Json,
    extract::{Path, State},
};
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
        MaybeSessionId, RouterState,
        session::{Auth, PROFILE_COOKIE_NAME, clear_session, issue_session, profile_cookie},
        webext::{ApiResult, AxumErrExt, ClientIp, GeoLocationHeaders, client_ip_limiter, empty_response, http_bail},
    },
};

pub fn router(config: &Config) -> ApiRouter<RouterState> {
    let limiter = client_ip_limiter(config, Quota::per(std::time::Duration::from_secs(2), 1).with_burst(5));

    ApiRouter::new()
        .api_route("/auth/me", get_with(me, |op| op.response::<200, Json<MeResponse>>()).delete(delete_account))
        .api_route("/auth/me/profile", put(update_profile))
        .api_route("/auth/me/password", put(update_password))
        .api_route("/auth/me/sessions", get(list_sessions))
        .api_route("/auth/me/sessions/{session_id}", delete(revoke_session))
        .api_route("/auth/setup", post(setup))
        .api_route("/auth/logout", post(logout))
        .merge(ApiRouter::new().api_route("/auth/login", post(login)).layer(limiter))
        .layer(SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store")))
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct SetupRequest {
    pub token: String,
    pub username: String,
    pub password: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ChangePasswordRequest {
    password: String,
    current_password: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeResponse {
    pub username: String,
    pub display_name: String,
    pub role: UserRole,
    pub has_password: bool,
}

async fn me(
    State(app): State<RouterState>,
    Auth(user): Auth,
    cookies: CookieJar,
) -> ApiResult<(CookieJar, Json<MeResponse>)> {
    let users = app.users.clone();
    let account = spawn_blocking(move || {
        let (display_name, has_password) = users.account_details(&user.username)?;
        anyhow::Ok(MeResponse { username: user.username, display_name, role: user.role, has_password })
    })
    .await
    .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
    .http_err("Failed to load account", StatusCode::INTERNAL_SERVER_ERROR)?;
    let profile = profile_cookie(&app, &account.username, &account.display_name);
    let cookies = if cookies.get(PROFILE_COOKIE_NAME).is_some_and(|cookie| cookie.value() == profile.value()) {
        cookies
    } else {
        cookies.add(profile)
    };
    Ok((cookies, Json(account)))
}

async fn delete_account(State(app): State<RouterState>, Auth(user): Auth) -> ApiResult<impl IntoApiResponse> {
    let users = app.users.clone();
    let deleted = spawn_blocking(move || users.delete(&user.username))
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to delete account", StatusCode::INTERNAL_SERVER_ERROR)?;
    if !deleted {
        http_bail!(StatusCode::CONFLICT, "The last administrator cannot delete their account");
    }
    Ok((clear_session(&app), empty_response()))
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct UpdateProfileRequest {
    display_name: String,
}

async fn update_profile(
    State(app): State<RouterState>,
    Auth(user): Auth,
    Json(profile): Json<UpdateProfileRequest>,
) -> ApiResult<impl IntoApiResponse> {
    let display_name = profile.display_name.trim();
    if display_name.chars().take(101).count() > 100 || display_name.chars().any(char::is_control) {
        http_bail!(
            StatusCode::BAD_REQUEST,
            "Display name must be at most 100 characters and contain no control characters"
        );
    }
    let users = app.users.clone();
    let username = user.username.clone();
    let display_name = spawn_blocking(move || {
        let name = profile.display_name.trim();
        users.set_display_name(&username, (!name.is_empty()).then_some(name))?;
        let (display_name, _) = users.account_details(&username)?;
        anyhow::Ok(display_name)
    })
    .await
    .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
    .http_err("Failed to update profile", StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((CookieJar::new().add(profile_cookie(&app, &user.username, &display_name)), empty_response()))
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct AccountSession {
    id: String,
    last_used_at: Option<String>,
    country: Option<String>,
    city: Option<String>,
    device: Option<String>,
    current: bool,
}

async fn list_sessions(
    State(app): State<RouterState>,
    Auth(user): Auth,
    MaybeSessionId(current_id): MaybeSessionId,
) -> ApiResult<Json<Vec<AccountSession>>> {
    let current_id = current_id.ok_or(StatusCode::UNAUTHORIZED)?;
    let sessions = spawn_blocking(move || app.sessions.list_active(&user.username, &current_id))
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to list sessions", StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(
        sessions
            .into_iter()
            .map(|session| AccountSession {
                id: blake3::hash(session.token.as_bytes()).to_hex().to_string(),
                last_used_at: session.last_used_at.map(|time| time.to_string()),
                country: session.country,
                city: session.city,
                device: session.device,
                current: session.current,
            })
            .collect(),
    ))
}

async fn revoke_session(
    State(app): State<RouterState>,
    Auth(user): Auth,
    MaybeSessionId(current_id): MaybeSessionId,
    Path(session_id): Path<String>,
) -> ApiResult<impl IntoApiResponse> {
    let current_id = current_id.ok_or(StatusCode::UNAUTHORIZED)?;
    let revoked = spawn_blocking(move || app.sessions.revoke_one(&user.username, &current_id, &session_id))
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to revoke session", StatusCode::INTERNAL_SERVER_ERROR)?;
    if !revoked {
        http_bail!(StatusCode::NOT_FOUND, "Other session not found");
    }
    Ok(empty_response())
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

    Ok(empty_response())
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
    Ok((cookies, empty_response()))
}

async fn update_password(
    app: State<RouterState>,
    Auth(user): Auth,
    MaybeSessionId(session_id): MaybeSessionId,
    Json(params): Json<ChangePasswordRequest>,
) -> ApiResult<impl IntoApiResponse> {
    if params.password.len() < PASSWORD_MIN_LENGTH {
        http_bail!(StatusCode::BAD_REQUEST, "password must be at least 8 characters long");
    }
    let users = app.users.clone();
    let changed = spawn_blocking(move || {
        users.update_password(&user.username, &params.password, Some(&params.current_password), session_id.as_deref())
    })
    .await
    .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
    .http_err("Failed to update password", StatusCode::INTERNAL_SERVER_ERROR)?;
    if !changed {
        http_bail!(StatusCode::BAD_REQUEST, "Current password is incorrect");
    }
    Ok(empty_response())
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
    Ok((clear_session(&app), empty_response()))
}
