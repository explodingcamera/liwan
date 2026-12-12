use crate::web::{
    RouterState,
    auth::session::Admin,
    webext::{ApiResult, AxumErrExt, http_bail},
};
use crate::{PASSWORD_MIN_LENGTH, app::models::UserRole};
use aide::axum::{ApiRouter, IntoApiResponse, routing::*};
use axum::response::NoContent;
use axum::{
    Json,
    extract::{Path, State},
};
use http::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn router() -> ApiRouter<RouterState> {
    ApiRouter::new()
        .api_route("/users", get(list_users).post_with(create_user, |op| op.response::<201, NoContent>()))
        .api_route("/users/{username}", patch(update_user).delete(delete_user))
        .api_route("/users/{username}/password", put(update_user_password))
        .api_route("/users/{username}/sessions", delete(revoke_user_sessions))
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct CreateUserRequest {
    username: String,
    password: String,
    role: UserRole,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct UpdateUserRequest {
    role: Option<UserRole>,
    teams: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct UserResponse {
    username: String,
    display_name: String,
    role: UserRole,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct UsersResponse {
    users: Vec<UserResponse>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct UpdatePasswordRequest {
    password: String,
}

async fn list_users(app: State<RouterState>, Admin(_): Admin) -> ApiResult<Json<UsersResponse>> {
    let users = tokio::task::spawn_blocking(move || app.users.all())
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to get users", StatusCode::INTERNAL_SERVER_ERROR)?
        .into_iter()
        .map(|u| UserResponse { username: u.username, display_name: u.display_name, role: u.role })
        .collect();

    Ok(Json(UsersResponse { users }))
}

async fn update_user(
    app: State<RouterState>,
    Path(username): Path<String>,
    Admin(session_user): Admin,
    user: Json<UpdateUserRequest>,
) -> ApiResult<impl IntoApiResponse> {
    if username.eq_ignore_ascii_case(&session_user.username) && user.role.is_some_and(|role| role != session_user.role)
    {
        http_bail!(StatusCode::FORBIDDEN, "Cannot change own role")
    }

    let updated = tokio::task::spawn_blocking(move || app.users.patch(&username, user.role, user.teams.as_deref()))
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to update user", StatusCode::BAD_REQUEST)?;
    if !updated {
        http_bail!(StatusCode::NOT_FOUND, "User not found")
    }

    Ok(NoContent)
}

async fn update_user_password(
    app: State<RouterState>,
    Path(username): Path<String>,
    Admin(session_user): Admin,
    params: Json<UpdatePasswordRequest>,
) -> ApiResult<impl IntoApiResponse> {
    let username = username.to_lowercase();
    if username == session_user.username {
        http_bail!(StatusCode::BAD_REQUEST, "Use your account settings to change your own password")
    }

    if params.password.len() < PASSWORD_MIN_LENGTH {
        http_bail!(StatusCode::BAD_REQUEST, "password must be at least 8 characters long");
    }

    let users = app.users.clone();
    let changed = tokio::task::spawn_blocking(move || users.update_password(&username, &params.password, None, None))
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to update password", StatusCode::INTERNAL_SERVER_ERROR)?;
    if !changed {
        http_bail!(StatusCode::BAD_REQUEST, "Failed to reset password");
    }

    Ok(NoContent)
}

async fn revoke_user_sessions(
    app: State<RouterState>,
    Path(username): Path<String>,
    Admin(_): Admin,
) -> ApiResult<impl IntoApiResponse> {
    let sessions = app.sessions.clone();
    tokio::task::spawn_blocking(move || sessions.revoke_user(&username))
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to revoke sessions", StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(NoContent)
}

async fn delete_user(
    app: State<RouterState>,
    Path(username): Path<String>,
    Admin(session_user): Admin,
) -> ApiResult<impl IntoApiResponse> {
    if username.eq_ignore_ascii_case(&session_user.username) {
        http_bail!(StatusCode::FORBIDDEN, "Cannot delete own user")
    }

    let deleted = tokio::task::spawn_blocking(move || app.users.delete(&username))
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to delete user", StatusCode::INTERNAL_SERVER_ERROR)?;
    if !deleted {
        http_bail!(StatusCode::NOT_FOUND, "User not found or cannot be deleted");
    }

    Ok(NoContent)
}

async fn create_user(
    app: State<RouterState>,
    Admin(_): Admin,
    params: Json<CreateUserRequest>,
) -> ApiResult<impl IntoApiResponse> {
    if params.password.len() < PASSWORD_MIN_LENGTH {
        http_bail!(StatusCode::BAD_REQUEST, "password must be at least 8 characters long");
    }

    let app = app.app.clone();
    tokio::task::spawn_blocking(move || app.users.create(&params.username, &params.password, params.role))
        .await
        .http_err("Failed to create user", StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("Failed to create user", StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(StatusCode::CREATED)
}
