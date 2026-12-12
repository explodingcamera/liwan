use axum::extract::rejection::FormRejection;
use axum::extract::{DefaultBodyLimit, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use bottlecap_tower::Quota;
use http::{StatusCode, header};
use oauth2::{PkceCodeChallenge, PkceCodeVerifier};
use serde::{Deserialize, Serialize};
use tower_http::set_header::SetResponseHeaderLayer;

use super::frontend::serve;
use crate::app::core::oauth::{ACCESS_TOKEN_SECONDS, TokenGrant};
use crate::config::Config;
use crate::web::RouterState;
use crate::web::auth::oauth::with_oauth;
use crate::web::webext::client_ip_limiter;

pub(crate) fn router(config: &Config) -> Router<RouterState> {
    Router::new()
        .route(
            "/oauth/authorize",
            get(serve).layer(SetResponseHeaderLayer::overriding(
                header::REFERRER_POLICY,
                http::HeaderValue::from_static("no-referrer"),
            )),
        )
        .route("/oauth/token", post(token).layer(client_ip_limiter(config, Quota::per_second(5).with_burst(20))))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, http::HeaderValue::from_static("no-store")))
}

pub(crate) fn metadata_routes(config: &Config) -> Router<RouterState> {
    Router::new()
        .route(&format!("/.well-known/oauth-protected-resource{}/mcp", config.base_path()), get(protected))
        .route(&format!("/.well-known/oauth-authorization-server{}", config.base_path()), get(server))
}

pub(super) fn issuer(config: &Config) -> String {
    config.public_url("").expect("validated base URL").as_str().trim_end_matches('/').to_owned()
}
pub(super) fn challenge(config: &Config) -> String {
    let origin = config.public_url("/").unwrap().origin().ascii_serialization();
    format!(
        "Bearer resource_metadata=\"{origin}/.well-known/oauth-protected-resource{}/mcp\", scope=\"project:read\"",
        config.base_path()
    )
}

#[derive(Serialize)]
struct ResourceMetadata {
    resource: String,
    resource_name: &'static str,
    resource_documentation: &'static str,
    authorization_servers: [String; 1],
    scopes_supported: [&'static str; 1],
    bearer_methods_supported: [&'static str; 1],
}

async fn protected(State(app): State<RouterState>) -> Json<ResourceMetadata> {
    Json(ResourceMetadata {
        resource: app.oauth.resource().to_owned(),
        resource_name: "Liwan",
        resource_documentation: "https://liwan.dev/guides/mcp/",
        authorization_servers: [issuer(&app.config)],
        scopes_supported: ["project:read"],
        bearer_methods_supported: ["header"],
    })
}

#[derive(Serialize)]
struct ServerMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    response_types_supported: [&'static str; 1],
    grant_types_supported: [&'static str; 2],
    token_endpoint_auth_methods_supported: [&'static str; 1],
    code_challenge_methods_supported: [&'static str; 1],
    scopes_supported: [&'static str; 1],
    authorization_response_iss_parameter_supported: bool,
    client_id_metadata_document_supported: bool,
}

async fn server(State(app): State<RouterState>) -> Json<ServerMetadata> {
    let base = issuer(&app.config);
    Json(ServerMetadata {
        authorization_endpoint: format!("{base}/oauth/authorize"),
        token_endpoint: format!("{base}/oauth/token"),
        issuer: base,
        response_types_supported: ["code"],
        grant_types_supported: ["authorization_code", "refresh_token"],
        token_endpoint_auth_methods_supported: ["none"],
        code_challenge_methods_supported: ["S256"],
        scopes_supported: ["project:read"],
        authorization_response_iss_parameter_supported: true,
        client_id_metadata_document_supported: true,
    })
}

#[derive(Deserialize)]
struct Exchange {
    grant_type: GrantType,
    client_id: String,
    resource: Option<String>,
    scope: Option<String>,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum GrantType {
    AuthorizationCode,
    RefreshToken,
    #[serde(other)]
    Unsupported,
}

#[derive(Serialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: String,
    expires_in: i64,
    token_type: &'static str,
    scope: &'static str,
}

#[derive(Serialize)]
struct TokenError {
    error: &'static str,
}

async fn token(State(app): State<RouterState>, form: Result<Form<Exchange>, FormRejection>) -> Response {
    let error = |error| (StatusCode::BAD_REQUEST, Json(TokenError { error })).into_response();
    let Ok(Form(req)) = form else {
        return error("invalid_request");
    };
    if !app.oauth.allows_client(&req.client_id) {
        return error("invalid_client");
    }
    if req.resource.as_deref().is_some_and(|resource| resource != app.oauth.resource()) {
        return error("invalid_target");
    }
    if req.scope.as_deref().is_some_and(|scope| scope != "project:read") {
        return error("invalid_scope");
    }
    let grant = match req.grant_type {
        GrantType::AuthorizationCode => {
            let (Some(code), Some(redirect_uri), Some(verifier)) = (req.code, req.redirect_uri, req.code_verifier)
            else {
                return error("invalid_request");
            };
            if !(43..=128).contains(&verifier.len())
                || !verifier.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
            {
                return error("invalid_grant");
            }
            let challenge = PkceCodeChallenge::from_code_verifier_sha256(&PkceCodeVerifier::new(verifier));
            TokenGrant::Code { code, redirect_uri, challenge: challenge.as_str().to_owned() }
        }
        GrantType::RefreshToken => {
            let Some(token) = req.refresh_token else { return error("invalid_request") };
            TokenGrant::Refresh(token)
        }
        GrantType::Unsupported => return error("unsupported_grant_type"),
    };
    let renew = app.config.session_auto_renew;
    let tokens = with_oauth(&app.oauth, move |oauth| oauth.exchange(&req.client_id, grant, renew)).await;
    match tokens {
        Ok(Some(tokens)) => Json(TokenResponse {
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            expires_in: ACCESS_TOKEN_SECONDS,
            token_type: "Bearer",
            scope: "project:read",
        })
        .into_response(),
        Ok(None) => error("invalid_grant"),
        Err(status) => status.into_response(),
    }
}
