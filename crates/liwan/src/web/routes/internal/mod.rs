mod api_keys;
mod auth;
mod authentication;
mod entities;
mod funnels;
mod me;
pub(crate) mod oauth;
mod projects;
mod reports;
mod settings;
mod teams;
mod users;

use aide::axum::ApiRouter;
use http::{HeaderValue, header};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::web::RouterState;

pub(in crate::web) fn router(app: RouterState) -> ApiRouter<RouterState> {
    let config = &app.config;
    ApiRouter::new()
        .merge(api_keys::router())
        .merge(auth::router(config))
        .merge(authentication::router())
        .merge(me::router())
        .merge(entities::router())
        .merge(funnels::router())
        .merge(projects::router())
        .merge(settings::router())
        .merge(teams::router())
        .merge(users::router())
        .route_layer(axum::middleware::from_fn_with_state(app, crate::web::auth::session::protect_mutations))
        .merge(reports::router())
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        ))
}

// Distinguish an omitted PATCH field from an explicit null.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}
