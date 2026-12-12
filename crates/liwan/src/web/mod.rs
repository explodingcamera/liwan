mod auth;
pub mod routes;
pub mod webext;

use std::net::{SocketAddr, ToSocketAddrs};
use std::ops::Deref;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use axum::extract::{ConnectInfo, Request, State};
use axum::middleware::Next;
use axum::response::Response;

use aide::{axum::ApiRouter, openapi};
use http::{HeaderName, HeaderValue, StatusCode, header};
use tokio::sync::mpsc::Sender;
use tower_http::{
    compression::CompressionLayer, set_header::SetResponseHeaderLayer, timeout::RequestBodyDeadlineLayer,
    trace::TraceLayer,
};

use crate::app::{
    Liwan,
    models::{Event, EventExit},
};
use crate::utils::ip_headers::should_trust_proxy_headers;
use routes::frontend::serve;

pub use auth::session::{self, MaybeSessionId};

#[derive(Clone)]
pub struct RouterState {
    pub app: Arc<Liwan>,
    pub events: Sender<Event>,
    pub exits: Sender<EventExit>,
    untrusted_proxy_warning: Arc<UntrustedProxyWarning>,
    settings_update: Arc<tokio::sync::Mutex<()>>,
}

const PROXY_WARNING_INTERVAL: Duration = Duration::from_secs(60 * 60);

#[derive(Default)]
struct UntrustedProxyWarning {
    last: Mutex<Option<Instant>>,
}

impl UntrustedProxyWarning {
    fn should_warn(&self, now: Instant) -> bool {
        let Ok(mut last) = self.last.lock() else {
            return false;
        };
        if last.is_some_and(|last| now.duration_since(last) < PROXY_WARNING_INTERVAL) {
            return false;
        }
        *last = Some(now);
        true
    }
}

/// Event ingestion queues used by the web server.
#[derive(Clone)]
pub struct EventQueues {
    /// Queue for normal event inserts.
    pub events: Sender<Event>,
    /// Queue for delayed event exit updates.
    pub exits: Sender<EventExit>,
}

// feTS treats directly resolved component references as circular and falls back to less precise types.
#[derive(Clone)]
struct WrapSchemaRefs;

impl schemars::transform::Transform for WrapSchemaRefs {
    fn transform(&mut self, schema: &mut schemars::Schema) {
        // An omitted nullable PATCH field is not the same as a null value.
        if schema.get("default").is_some_and(serde_json::Value::is_null) {
            schema.remove("default");
        }
        let already_wrapped = schema.as_object().is_some_and(|object| {
            object.len() == 1
                && object.get("anyOf").and_then(serde_json::Value::as_array).is_some_and(|any_of| {
                    any_of.len() == 1
                        && any_of[0]
                            .as_object()
                            .is_some_and(|reference| reference.len() == 1 && reference.contains_key("$ref"))
                })
        });
        if already_wrapped {
            return;
        }

        schemars::transform::transform_subschemas(self, schema);
        if let Some(reference) = schema.remove("$ref") {
            schema.insert("anyOf".to_string(), serde_json::json!([{ "$ref": reference }]));
        }
    }
}

impl Deref for RouterState {
    type Target = Arc<Liwan>;

    fn deref(&self) -> &Self::Target {
        &self.app
    }
}

async fn warn_untrusted_proxy_headers(State(state): State<RouterState>, request: Request, next: Next) -> Response {
    let peer_ip = request.extensions().get::<ConnectInfo<SocketAddr>>().map(|ConnectInfo(addr)| addr.ip());
    let is_private = peer_ip.is_some_and(|ip| {
        ip.is_loopback()
            || match ip {
                std::net::IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
                std::net::IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
            }
    });
    let has_client_ip_header =
        state.config.trusted_headers.iter().any(|source| request.headers().contains_key(source.as_header_name()));

    if is_private
        && has_client_ip_header
        && !should_trust_proxy_headers(peer_ip, &state.config.trusted_proxies)
        && state.untrusted_proxy_warning.should_warn(Instant::now())
    {
        tracing::warn!(
            peer_ip = %peer_ip.expect("private peer IP is present"),
            "Ignoring client IP headers from an untrusted private proxy. Add its address or network to `trusted_proxies` or `LIWAN_TRUSTED_PROXIES` if it should be trusted"
        );
    }

    next.run(request).await
}

/// OpenAPI definitions for external clients and the bundled frontend.
pub struct ApiSpecs {
    /// Stable, versioned HTTP endpoints.
    pub public: openapi::OpenApi,
    /// Endpoints used by the bundled frontend.
    pub frontend: openapi::OpenApi,
}

fn configure_schema_generator() {
    aide::generate::in_context(|ctx| {
        ctx.schema = ctx.schema.settings().clone().with_transform(WrapSchemaRefs).into_generator();
    });
}

pub fn router(app: Arc<Liwan>, queues: EventQueues) -> Result<(axum::Router<()>, ApiSpecs)> {
    configure_schema_generator();
    let mut public = openapi::OpenApi {
        info: openapi::Info { title: "Liwan API".into(), version: "1.0.0".into(), ..Default::default() },
        ..openapi::OpenApi::default()
    };
    if !app.config.base_path().is_empty() {
        public.servers.push(openapi::Server { url: app.config.base_path().to_owned(), ..Default::default() });
    }
    let bearer_scheme = serde_json::from_value(serde_json::json!({
        "type": "http",
        "scheme": "bearer",
        "bearerFormat": "liw_<secret>",
        "description": "API key with events:batch access to the requested entity"
    }))?;
    aide::generate::infer_responses(false);
    let public_router = ApiRouter::new()
        .nest("/api/v1", routes::v1::router())
        .finish_api_with(&mut public, |api| api.security_scheme("apiKey", bearer_scheme));
    let mut frontend = public.clone();
    frontend.info.title = "Liwan frontend API".into();
    configure_schema_generator();
    aide::generate::infer_responses(true);

    let set_headers = tower::ServiceBuilder::new()
        .layer(SetResponseHeaderLayer::if_not_present(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_XSS_PROTECTION,
            HeaderValue::from_static("1; mode=block"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'self' data: 'unsafe-inline'; img-src 'self' data: https://*"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("permissions-policy"),
            HeaderValue::from_static(
                "camera=(), microphone=(), geolocation=(), payment=(), usb=(), interest-cohort=()",
            ),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::REFERRER_POLICY,
            HeaderValue::from_static("same-origin"),
        ));

    let state = RouterState {
        app: app.clone(),
        events: queues.events,
        exits: queues.exits,
        untrusted_proxy_warning: Arc::new(UntrustedProxyWarning::default()),
        settings_update: Arc::new(tokio::sync::Mutex::new(())),
    };
    let csrf = axum::middleware::from_fn_with_state(state.clone(), auth::session::protect_mutations);
    // Include OAuth consent routes in the client spec even when MCP is disabled.
    let consent =
        ApiRouter::new().nest("/api/internal", routes::internal::oauth::router(&app.config)).route_layer(csrf);
    let router = ApiRouter::new()
        .nest("/api/event", routes::event::router(&app.config))
        .nest("/api/internal", routes::internal::router(state.clone()))
        .merge(routes::external_auth::router(&app.config))
        .merge(routes::frontend::router())
        .finish_api(&mut frontend)
        .merge(public_router)
        .with_state(state.clone());
    let consent = consent.finish_api(&mut frontend);
    let router = if app.config.mcp.enabled {
        router.merge(
            routes::mcp::router().merge(routes::oauth::router(&app.config)).merge(consent).with_state(state.clone()),
        )
    } else {
        router
    };

    let base_path = app.config.base_path();
    let router = if base_path.is_empty() {
        router
    } else {
        let root = axum::routing::get({
            let state = state.clone();
            move |uri, request| serve(State(state.clone()), uri, request)
        });
        let slash_path = format!("{base_path}/");
        let redirect = axum::routing::get({
            let slash_path = slash_path.clone();
            move || {
                let slash_path = slash_path.clone();
                async move { (StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, slash_path)]) }
            }
        });
        axum::Router::new().nest(base_path, router).route(base_path, redirect).route(&slash_path, root)
    };
    let router = if app.config.mcp.enabled {
        router.merge(routes::oauth::metadata_routes(&app.config).with_state(state.clone()))
    } else {
        router
    };
    let router = router
        .layer(RequestBodyDeadlineLayer::new(Duration::from_secs(30)))
        .layer(axum::middleware::from_fn_with_state(state.clone(), webext::normalize_api_errors))
        .layer(CompressionLayer::new())
        .layer(set_headers)
        .layer(TraceLayer::new_for_http().make_span_with(|request: &Request| {
            tracing::debug_span!(
                "request",
                method = %request.method(),
                path = %request.uri().path(),
                version = ?request.version(),
            )
        }))
        .layer(axum::middleware::from_fn_with_state(state.clone(), warn_untrusted_proxy_headers));

    let router = if app.config.session_auto_renew {
        router.layer(axum::middleware::from_fn(auth::session::renew_session_cookies))
    } else {
        router
    };
    Ok((router, ApiSpecs { public, frontend }))
}

#[cfg(debug_assertions)]
pub fn save_spec(specs: ApiSpecs) -> Result<()> {
    use std::path::Path;

    let frontend = Path::new("packages/web/src/api/dashboard.ts");
    if frontend.exists() {
        let schema = format!("export default {} as const;\n", serde_json::to_string(&specs.frontend)?);
        if std::fs::read_to_string(frontend).ok().as_deref() != Some(&schema) {
            tracing::info!(path = %frontend.display(), "Updating OpenAPI spec");
            std::fs::write(frontend, schema)?;
        }
    }
    Ok(())
}

pub async fn start_webserver(app: Arc<Liwan>, queues: EventQueues) -> Result<()> {
    match app.onboarding.token() {
        Some(onboarding) => {
            let mut get_started = app.config.public_url("/setup")?;
            get_started.query_pairs_mut().append_pair("t", &onboarding);
            tracing::info!("It looks like you're running Liwan for the first time!");
            tracing::info!("You can get started by visiting: {get_started}");
            tracing::info!("To see all available commands, run `liwan --help`");
        }
        _ => {
            tracing::info!("Liwan is running on {} ({})", app.config.base_url, app.config.listen_addr());
        }
    }

    let router = router(app.clone(), queues)?;

    #[cfg(debug_assertions)]
    {
        save_spec(router.1)?;
        if std::path::Path::new("data/config.example.toml").is_file() {
            crate::config::Config::save_schema(std::path::Path::new("config.schema.json"))?;
        }
    }

    let socket_addrs: Vec<_> =
        app.config.listen_addr().to_socket_addrs().context("Failed to resolve listen address")?.collect();

    let listener = tokio::net::TcpListener::bind(socket_addrs.as_slice())
        .await
        .with_context(|| format!("Failed to bind to address {}", app.config.listen_addr()))?;

    let service = router.0.into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, service)
        .with_graceful_shutdown(crate::utils::signals::shutdown())
        .await
        .context("server exited unexpectedly")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrusted_proxy_warning_is_rate_limited() {
        let warning = UntrustedProxyWarning::default();
        let now = Instant::now();

        assert!(warning.should_warn(now));
        assert!(!warning.should_warn(now + PROXY_WARNING_INTERVAL - Duration::from_secs(1)));
        assert!(warning.should_warn(now + PROXY_WARNING_INTERVAL));
    }
}
