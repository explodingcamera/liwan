use aide::axum::{ApiRouter, IntoApiResponse, routing::*};
use axum::response::NoContent;
use axum::{
    Json,
    extract::{Path, State},
};
use axum_extra::extract::CookieJar;
use http::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::task::spawn_blocking;

use crate::{
    PASSWORD_MIN_LENGTH,
    app::models::UserRole,
    web::{
        RouterState,
        auth::{
            cookies::{PROFILE_COOKIE_NAME, clear_session, profile_cookie},
            session::{Auth, MaybeSessionId},
        },
        webext::{ApiResult, AxumErrExt, http_bail},
    },
};

pub(super) fn router() -> ApiRouter<RouterState> {
    ApiRouter::new()
        .api_route(
            "/me",
            get_with(me, |op| op.response::<200, Json<MeResponse>>()).patch(update_profile).delete(delete_account),
        )
        .api_route("/me/password", put(update_password))
        .api_route("/me/sessions", get(list_sessions))
        .api_route("/me/sessions/{session_id}", delete(revoke_session))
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
    Ok((clear_session(&app), NoContent))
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
    Ok((CookieJar::new().add(profile_cookie(&app, &user.username, &display_name)), NoContent))
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct AccountSession {
    id: String,
    last_used_at: Option<String>,
    expires_at: String,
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
                expires_at: session.expires_at.to_string(),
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
    Ok(NoContent)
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
    Ok(NoContent)
}
