use std::time::Duration;

use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};

use crate::{
    app::{Liwan, OIDC_CALLBACK},
    config::Config,
};

pub(in crate::web) const PROFILE_COOKIE_NAME: &str = "liwan-profile";
pub static SESSION_COOKIE_NAME: &str = "liwan-session";
pub(in crate::web) const EXTERNAL_AUTH_STATE_COOKIE_NAME: &str = "liwan-external-auth-state";

fn browser_cookie(
    config: &Config,
    name: &'static str,
    path: String,
    max_age: Duration,
    http_only: bool,
    same_site: SameSite,
) -> Cookie<'static> {
    Cookie::build((name, ""))
        .max_age(max_age.try_into().unwrap())
        .http_only(http_only)
        .path(path)
        .same_site(same_site)
        .secure(config.secure())
        .build()
}

fn profile_cookie_template(app: &Liwan) -> Cookie<'static> {
    let path = app.config.base_path();
    browser_cookie(
        &app.config,
        PROFILE_COOKIE_NAME,
        if path.is_empty() { "/".into() } else { path.into() },
        app.config.session_duration(),
        false,
        SameSite::Strict,
    )
}

/// Build the browser-readable profile hint. Never use it to authenticate requests.
pub(in crate::web) fn profile_cookie(app: &Liwan, username: &str, display_name: &str) -> Cookie<'static> {
    let profile = serde_json::json!({ "username": username, "displayName": display_name }).to_string();
    let mut cookie = profile_cookie_template(app);
    cookie.set_value(profile);
    cookie
}

/// Build the private browser session cookie.
pub(in crate::web) fn session_cookie(app: &Liwan) -> Cookie<'static> {
    browser_cookie(
        &app.config,
        SESSION_COOKIE_NAME,
        app.config.path("/api"),
        app.config.session_duration(),
        true,
        SameSite::Strict,
    )
}

/// Clear the session and profile cookies.
pub(in crate::web) fn clear_session(app: &Liwan) -> CookieJar {
    let mut session = session_cookie(app);
    session.make_removal();
    let mut profile = profile_cookie_template(app);
    profile.make_removal();
    CookieJar::new().add(session).add(profile)
}

/// Build the state cookie used during external sign-in.
pub(in crate::web) fn external_auth_state_cookie(config: &Config) -> Cookie<'static> {
    browser_cookie(
        config,
        EXTERNAL_AUTH_STATE_COOKIE_NAME,
        config.path(OIDC_CALLBACK),
        Duration::from_secs(10 * 60),
        true,
        SameSite::Lax,
    )
}
