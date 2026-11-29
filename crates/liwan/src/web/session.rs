use aide::OperationInput;
use axum::{
    http::{HeaderMap, StatusCode, header::USER_AGENT, request::Parts},
    response::{IntoResponse, Response},
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use jiff::Timestamp;

use crate::web::{
    RouterState,
    webext::{ClientIp, GeoLocationHeaders},
};
use crate::{
    app::{
        Liwan,
        models::{User, UserRole},
    },
    utils::hash::session_token,
};

pub(crate) const PROFILE_COOKIE_NAME: &str = "liwan-profile";
pub static SESSION_COOKIE_NAME: &str = "liwan-session";

fn public_cookie(app: &Liwan) -> Cookie<'static> {
    let mut public_cookie = Cookie::new(PROFILE_COOKIE_NAME, "");
    public_cookie.set_max_age(Some(app.config.session_duration().try_into().unwrap()));
    public_cookie.set_http_only(false);
    let path = app.config.base_path();
    public_cookie.set_path(if path.is_empty() { "/".to_string() } else { path.to_string() });
    public_cookie.set_same_site(SameSite::Strict);
    public_cookie.set_secure(app.config.secure());
    public_cookie
}

/// Build the browser-readable profile hint.
/// Never use the profile contents for authentication.
pub(crate) fn profile_cookie(app: &Liwan, username: &str, display_name: &str) -> Cookie<'static> {
    let profile = serde_json::json!({ "username": username, "displayName": display_name }).to_string();
    let mut cookie = public_cookie(app);
    cookie.set_value(profile);
    cookie
}

fn session_cookie(app: &Liwan) -> Cookie<'static> {
    let mut session_cookie = Cookie::new(SESSION_COOKIE_NAME, "");
    session_cookie.set_max_age(Some(app.config.session_duration().try_into().unwrap()));
    session_cookie.set_http_only(true);
    session_cookie.set_path(app.config.path("/api/dashboard"));
    session_cookie.set_same_site(SameSite::Strict);
    session_cookie.set_secure(app.config.secure());
    session_cookie
}

pub(crate) fn clear_session(app: &Liwan) -> CookieJar {
    let mut session_cookie = session_cookie(app);
    session_cookie.make_removal();
    let mut profile = public_cookie(app);
    profile.make_removal();
    CookieJar::new().add(session_cookie).add(profile)
}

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
impl OperationInput for MaybeSessionId {}

fn logout_response(app: &Liwan) -> Response {
    (clear_session(app), StatusCode::UNAUTHORIZED).into_response()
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
        let user = user.ok_or_else(|| logout_response(&state.app))?;
        Ok(Auth(user))
    }
}

impl axum::extract::FromRequestParts<RouterState> for Admin {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &RouterState) -> Result<Self, Self::Rejection> {
        let Auth(user) = Auth::from_request_parts(parts, state).await?;
        if user.role != UserRole::Admin {
            return Err(super::webext::ApiError::from(StatusCode::FORBIDDEN).into_response());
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
        let sessions = state.sessions.clone();
        let user = tokio::task::spawn_blocking(move || sessions.get(&session_id))
            .await
            .map_err(|_| logout_response(&state.app))?
            .map_err(|_| logout_response(&state.app))?
            .ok_or_else(|| logout_response(&state.app))?;
        Ok(MaybeAuth(Some(user)))
    }
}
