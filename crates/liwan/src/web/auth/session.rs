use std::sync::{Arc, OnceLock};

use aide::OperationInput;
use axum::{
    extract::{Request, State},
    http::{
        HeaderMap, StatusCode,
        header::{SET_COOKIE, USER_AGENT},
        request::Parts,
    },
    middleware::Next,
    response::{IntoResponse, Response},
};
use axum_extra::extract::CookieJar;
use jiff::Timestamp;

use crate::web::{
    RouterState,
    webext::{ApiError, ClientIp, GeoLocationHeaders},
};
use crate::{
    app::{
        Liwan,
        models::{ProjectAccess, User, UserRole},
    },
    utils::hash::session_token,
};

pub use super::cookies::SESSION_COOKIE_NAME;
use super::cookies::{PROFILE_COOKIE_NAME, clear_session, profile_cookie, session_cookie};

/// Creates a Liwan session and adds its browser cookies.
pub(crate) async fn issue_session(
    app: &Liwan,
    cookies: CookieJar,
    username: &str,
    ClientIp(ip): ClientIp,
    geo_headers: GeoLocationHeaders,
    headers: &HeaderMap,
) -> anyhow::Result<CookieJar> {
    let session_id = session_token();
    let sessions = app.sessions.clone();
    let users = app.users.clone();
    let id = session_id.clone();
    let username = username.to_lowercase();
    let name = username.clone();
    let expires_at = Timestamp::now() + app.config.session_duration();
    let location = ip.and_then(|ip| app.geoip.lookup(&ip).ok()).unwrap_or_default();
    let country = location.country_code.or(geo_headers.country);
    let city = location.city.or(geo_headers.city);
    let device = headers.get(USER_AGENT).and_then(|header| header.to_str().ok()).and_then(|header| {
        let agent = crate::utils::useragent::parse(header);
        match (agent.ua_family.filter(|name| name != "Other"), agent.os_family.filter(|name| name != "Unknown")) {
            (Some(browser), Some(os)) => Some(format!("{browser} on {os}")),
            (browser, os) => browser.or(os),
        }
    });
    let display_name = tokio::task::spawn_blocking(move || {
        let (display_name, _) = users.account_details(&name)?;
        sessions.create(&id, &name, expires_at, country.as_deref(), city.as_deref(), device.as_deref())?;
        anyhow::Ok(display_name)
    })
    .await??;

    let mut session_cookie = session_cookie(app);
    session_cookie.set_value(session_id);

    Ok(cookies.add(profile_cookie(app, &username, &display_name)).add(session_cookie))
}

#[derive(Debug, Clone)]
pub struct MaybeSessionId(pub Option<String>);

#[derive(Debug, Clone)]
pub struct Auth(pub User);

/// An authenticated administrator.
pub struct Admin(pub User);

#[derive(Debug, Clone)]
pub struct MaybeAuth(pub Option<User>);

impl OperationInput for Auth {}
impl OperationInput for Admin {}
impl OperationInput for MaybeAuth {}
impl OperationInput for ProjectAccess {}
impl OperationInput for MaybeSessionId {}

fn logout_response(app: &Liwan) -> Response {
    (clear_session(app), ApiError::from(StatusCode::UNAUTHORIZED)).into_response()
}

type SessionRenewal = Arc<OnceLock<CookieJar>>;

/// Forward renewed cookies unless the handler already wrote a cookie of the same name.
pub(crate) async fn renew_session_cookies(mut request: Request, next: Next) -> Response {
    let renewal = SessionRenewal::default();
    request.extensions_mut().insert(renewal.clone());
    let mut response = next.run(request).await;
    if let Some(cookies) = renewal.get() {
        for value in cookies.clone().into_response().headers().get_all(SET_COOKIE) {
            if let Some(end) = value.as_bytes().iter().position(|byte| *byte == b'=')
                && !response
                    .headers()
                    .get_all(SET_COOKIE)
                    .iter()
                    .any(|existing| existing.as_bytes().starts_with(&value.as_bytes()[..=end]))
            {
                response.headers_mut().append(SET_COOKIE, value.clone());
            }
        }
    }
    response
}

/// Require same-origin browser requests for session mutations.
pub(in crate::web) async fn protect_mutations(
    State(app): State<RouterState>,
    request: Request,
    next: Next,
) -> Response {
    if !request.method().is_safe() && !same_origin(&app.config, request.headers()) {
        return ApiError::new(StatusCode::FORBIDDEN, "Request origin does not match the Liwan origin").into_response();
    }
    next.run(request).await
}

/// Compare an Origin header with the configured browser origin.
pub(in crate::web) fn same_origin(config: &crate::config::Config, headers: &HeaderMap) -> bool {
    headers.get(http::header::ORIGIN).is_some_and(|origin| {
        config.public_url("/").is_ok_and(|url| origin == url.origin().ascii_serialization().as_str())
    })
}

impl axum::extract::FromRequestParts<RouterState> for MaybeSessionId {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &RouterState) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        let session_cookie = jar.get(SESSION_COOKIE_NAME);
        let has_profile = jar.get(PROFILE_COOKIE_NAME).is_some();

        // Clear a stale profile hint if the private session cookie is missing.
        if has_profile && session_cookie.is_none() {
            return Err(logout_response(&state.app));
        }

        Ok(MaybeSessionId(session_cookie.map(|c| c.value().to_string())))
    }
}

impl axum::extract::FromRequestParts<RouterState> for Auth {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &RouterState) -> Result<Self, Self::Rejection> {
        let MaybeAuth(user) = MaybeAuth::from_request_parts(parts, state).await?;
        let user = user.ok_or_else(|| ApiError::from(StatusCode::UNAUTHORIZED).into_response())?;
        Ok(Auth(user))
    }
}

impl axum::extract::FromRequestParts<RouterState> for Admin {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &RouterState) -> Result<Self, Self::Rejection> {
        let Auth(user) = Auth::from_request_parts(parts, state).await?;
        if user.role != UserRole::Admin {
            return Err(ApiError::from(StatusCode::FORBIDDEN).into_response());
        }
        Ok(Self(user))
    }
}

impl axum::extract::FromRequestParts<RouterState> for MaybeAuth {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &RouterState) -> Result<Self, Self::Rejection> {
        let MaybeSessionId(Some(session_id)) = MaybeSessionId::from_request_parts(parts, state).await? else {
            return Ok(MaybeAuth(None));
        };
        let app = state.app.clone();
        let renewal = parts.extensions.get::<SessionRenewal>().cloned();
        let user = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let duration = renewal.as_ref().map(|_| app.config.session_duration());
            let Some((user, renewed)) = app.sessions.get_with_renewal(&session_id, duration)? else {
                return Ok(None);
            };
            if renewed && let Some(renewal) = renewal {
                let mut session = session_cookie(&app);
                session.set_value(session_id);
                let mut cookies = CookieJar::new().add(session);
                if let Ok((display_name, _)) = app.users.account_details(&user.username) {
                    cookies = cookies.add(profile_cookie(&app, &user.username, &display_name));
                }
                let _ = renewal.set(cookies);
            }
            Ok(Some(user))
        })
        .await
        .map_err(|_| logout_response(&state.app))?
        .map_err(|_| logout_response(&state.app))?
        .ok_or_else(|| logout_response(&state.app))?;
        Ok(MaybeAuth(Some(user)))
    }
}

impl axum::extract::FromRequestParts<RouterState> for ProjectAccess {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &RouterState) -> Result<Self, Self::Rejection> {
        let MaybeAuth(user) = MaybeAuth::from_request_parts(parts, app).await?;
        Ok(user.map_or(Self::Anonymous, Self::Account))
    }
}
