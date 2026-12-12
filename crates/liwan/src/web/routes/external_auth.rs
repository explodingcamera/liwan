use std::time::Duration;

use aide::{UseApi, axum::ApiRouter};
use axum::{
    extract::{Query, State},
    response::{IntoResponse, Redirect, Response},
};
use axum_extra::extract::CookieJar;
use bottlecap_tower::Quota;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use schemars::JsonSchema;
use serde::Deserialize;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::{
    app::OIDC_CALLBACK,
    config::Config,
    web::{
        RouterState,
        auth::{
            cookies::{EXTERNAL_AUTH_STATE_COOKIE_NAME, external_auth_state_cookie},
            session::issue_session,
        },
        webext::{ApiResult, ClientIp, GeoLocationHeaders, client_ip_limiter, http_bail},
    },
};

const CALLBACK_ERROR_PATH: &str = "/login?externalAuthError=1";

pub(in crate::web) fn router(config: &Config) -> ApiRouter<RouterState> {
    let start_limiter = client_ip_limiter(config, Quota::per_second(1).with_burst(5));
    let callback_limiter = client_ip_limiter(config, Quota::per(Duration::from_secs(2), 1).with_burst(5));

    ApiRouter::new()
        .merge(ApiRouter::new().route("/auth/oidc/start", axum::routing::get(start)).layer(start_limiter))
        .merge(ApiRouter::new().route(OIDC_CALLBACK, axum::routing::get(callback)).layer(callback_limiter))
        .layer(SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, HeaderValue::from_static("no-store")))
}

#[derive(Deserialize, JsonSchema)]
struct StartQuery {
    #[serde(default = "default_return_to")]
    return_to: String,
}

#[derive(Deserialize, JsonSchema)]
struct CallbackQuery {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

fn default_return_to() -> String {
    "/".to_string()
}

async fn start(
    app: State<RouterState>,
    cookies: CookieJar,
    Query(query): Query<StartQuery>,
) -> ApiResult<UseApi<Response, ()>> {
    if app.onboarding.token().is_some() {
        http_bail!(StatusCode::NOT_FOUND, "external authentication is unavailable");
    }
    let return_to = query.return_to;
    let return_to = if return_to == "/" { app.config.path("/") } else { return_to };
    let allowed_path = app.config.path("/");
    let normalized_path = url::Url::parse(&app.config.base_url)
        .ok()
        .and_then(|base| base.join(&return_to).ok())
        .map(|url| url.path().to_string());
    if !return_to.starts_with(&allowed_path)
        || !normalized_path.as_deref().is_some_and(|path| path.starts_with(&allowed_path))
    {
        http_bail!(StatusCode::BAD_REQUEST, "return path must be within the Liwan base path");
    }
    let start = match app.external_auth.begin(return_to).await {
        Ok(start) => start,
        Err(error) => {
            tracing::warn!(%error, "external authentication start failed");
            http_bail!(StatusCode::BAD_REQUEST, "external authentication is unavailable");
        }
    };
    let mut state_cookie = external_auth_state_cookie(&app.config);
    state_cookie.set_value(start.state);
    Ok((cookies.add(state_cookie), Redirect::to(start.authorization_url.as_str())).into_response().into())
}

async fn callback(
    app: State<RouterState>,
    cookies: CookieJar,
    ip: ClientIp,
    geo_headers: GeoLocationHeaders,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> UseApi<Response, ()> {
    let error_path = app.config.path(CALLBACK_ERROR_PATH);
    let cookie_state = cookies.get(EXTERNAL_AUTH_STATE_COOKIE_NAME).map(|cookie| cookie.value().to_string());
    let Some(cookie_state) = cookie_state else {
        tracing::debug!("external authentication callback has no state cookie");
        return (cookies, Redirect::to(&error_path)).into_response().into();
    };
    if query.state.as_deref() != Some(cookie_state.as_str()) {
        tracing::debug!("external authentication callback has an invalid state");
        return (cookies, Redirect::to(&error_path)).into_response().into();
    }

    let mut removal = external_auth_state_cookie(&app.config);
    removal.make_removal();
    let cookies = cookies.add(removal);
    if query.error.is_some() {
        app.external_auth.cancel(&cookie_state);
        tracing::debug!(provider_error = ?query.error, "external authentication callback was rejected");
        return (cookies, Redirect::to(&error_path)).into_response().into();
    }
    let Some(code) = query.code else {
        app.external_auth.cancel(&cookie_state);
        tracing::debug!("external authentication callback has no authorization code");
        return (cookies, Redirect::to(&error_path)).into_response().into();
    };

    let response = match app.external_auth.finish(&cookie_state, code).await {
        Ok(login) => match issue_session(&app, cookies.clone(), &login.username, ip, geo_headers, &headers).await {
            Ok(cookies) => (cookies, Redirect::to(&login.return_to)).into_response(),
            Err(error) => {
                tracing::error!(%error, "failed to create external authentication session");
                (cookies, Redirect::to(&error_path)).into_response()
            }
        },
        Err(error) => {
            tracing::warn!(%error, "external authentication callback failed");
            (cookies, Redirect::to(&error_path)).into_response()
        }
    };
    response.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_cookie_is_scoped_to_callback() {
        let mut config = Config::default();
        config.base_url = "https://example.com/liwan".to_string();
        let cookie = external_auth_state_cookie(&config);
        assert_eq!(cookie.path(), Some("/liwan/api/dashboard/auth/external/callback"));
        assert_eq!(cookie.secure(), Some(true));
    }
}
