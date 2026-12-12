use std::sync::LazyLock;

use aide::axum::ApiRouter;
use axum::{
    body::Body,
    extract::{self, Request},
    response::{IntoResponse, Response as AxumResponse},
};
use http::{HeaderMap, Method, Response, StatusCode, header};
use rust_embed::RustEmbed;
use serde::Serialize;
use tower_http::cors::{Any, CorsLayer};

use crate::{
    config::{Config, FooterLink},
    web::RouterState,
};

#[derive(RustEmbed, Clone)]
#[folder = "../../packages/web/dist"]
struct Files;

const SCRIPT: &str = include_str!("../../../../../packages/tracker/lib/script.js");
static SCRIPT_ETAG: LazyLock<String> = LazyLock::new(|| format!("\"{}\"", blake3::hash(SCRIPT.as_bytes()).to_hex()));

pub(in crate::web) fn router() -> ApiRouter<RouterState> {
    let script_cors = CorsLayer::new()
        .allow_methods([Method::GET])
        .allow_origin(Any)
        .allow_credentials(false)
        .allow_headers([http::header::CONTENT_TYPE, http::header::ACCEPT]);

    ApiRouter::new()
        .route("/script.js", axum::routing::get(script).layer(script_cors))
        .fallback(axum::routing::get(serve))
}

async fn script(headers: HeaderMap) -> AxumResponse {
    let cache_headers = [
        (header::CACHE_CONTROL, "public, max-age=3600, stale-while-revalidate=86400"),
        (header::ETAG, SCRIPT_ETAG.as_str()),
    ];
    if headers.get(header::IF_NONE_MATCH).is_some_and(|etag| etag == SCRIPT_ETAG.as_str()) {
        return (StatusCode::NOT_MODIFIED, cache_headers).into_response();
    }
    (cache_headers, [(header::CONTENT_TYPE, "text/javascript")], SCRIPT).into_response()
}

const CONFIG_PLACEHOLDER: &str = "__LIWAN_CONFIG__";
const HEAD_HTML_PLACEHOLDER: &str = "<!-- LIWAN_HEAD_HTML -->";
const FOOTER_LINKS_PLACEHOLDER: &str = "<!-- LIWAN_FOOTER_LINKS -->";

fn cache_control(path: &str, is_html: bool) -> &'static str {
    if path.starts_with("_assets/") {
        "public, max-age=31536000, immutable"
    } else if is_html {
        "private, no-cache"
    } else {
        "public, no-cache"
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HtmlConfig {
    base_url: String,
    disable_favicons: bool,
    mcp: bool,
}

/// Dynamic routes are exported with a placeholder segment, e.g. `p/{id}` is served from `p/project`.
const ROUTE_PLACEHOLDERS: [(&str, &str); 6] = [
    ("p/", "project"),
    ("settings/projects/", "project"),
    ("settings/entities/", "entity"),
    ("settings/api-keys/", "key"),
    ("settings/users/", "user"),
    ("settings/teams/", "team"),
];

pub(in crate::web) async fn serve(
    extract::State(state): extract::State<RouterState>,
    orig_uri: extract::OriginalUri,
    req: Request,
) -> Result<impl IntoResponse, StatusCode> {
    let mut path = orig_uri
        .path()
        .strip_prefix(state.config.base_path())
        .unwrap_or(orig_uri.path())
        .trim_start_matches('/')
        .trim_end_matches('/')
        .to_string();
    if path.is_empty() {
        path = "index.html".to_string();
    }
    if matches!(path.as_str(), "oauth/authorize" | "oauth/authorize/index.html")
        && (!state.config.mcp.enabled || orig_uri.path() != state.config.path("/oauth/authorize"))
    {
        return Err(StatusCode::NOT_FOUND);
    }

    if req.method() != http::Method::GET {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }

    for (prefix, placeholder) in ROUTE_PLACEHOLDERS {
        if let Some(rest) = path.strip_prefix(prefix) {
            path = match rest.split_once('/') {
                Some((_, rest)) => format!("{prefix}{placeholder}/{rest}"),
                None => format!("{prefix}{placeholder}"),
            };
        }
    }

    let file = if let Some(content) = Files::get(&path) {
        Some(content)
    } else {
        path = format!("{path}/index.html");
        Files::get(&path)
    };

    let orig_path = orig_uri.path();
    if orig_path.ends_with('/') && file.is_some() && orig_path != format!("{}/", state.config.base_path()) {
        let redirect = orig_uri.path().trim_start_matches('/').trim_end_matches('/');
        return Ok(Response::builder()
            .status(StatusCode::MOVED_PERMANENTLY)
            .header(header::LOCATION, format!("/{redirect}"))
            .body(Body::empty())
            .unwrap());
    }

    let Some(content) = file else { return Err(StatusCode::NOT_FOUND) };

    let mime = content.metadata.mimetype();
    let is_html = mime == "text/html";

    let (body, hash) = if is_html {
        let html = std::str::from_utf8(&content.data).map_err(|err| {
            tracing::error!("failed to read embedded HTML as UTF-8: {err}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
        let config = HtmlConfig {
            base_url: state.config.base_url.clone(),
            disable_favicons: state.config.disable_favicons,
            mcp: state.config.mcp.enabled,
        };
        let config_json = serde_json::to_string(&config).map_err(|err| {
            tracing::error!("failed to serialize HTML config: {err}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
        let base_path = state.config.base_path();
        let body = html.replace(CONFIG_PLACEHOLDER, &config_json.replace('<', "\\u003c"));
        let body = if base_path.is_empty() {
            body
        } else {
            body.replace("href=\"/", &format!("href=\"{base_path}/"))
                .replace("src=\"/", &format!("src=\"{base_path}/"))
                .replace("=\"/_assets/", &format!("=\"{base_path}/_assets/"))
                .replace("url=/", &format!("url={base_path}/"))
                .replace("url(\"/_assets/", &format!("url(\"{base_path}/_assets/"))
        };
        let body = inject_custom_html(body, &state.config);
        let hash = blake3::hash(body.as_bytes()).to_hex().to_string();
        (Body::from(body), hash)
    } else {
        let hash = crate::utils::encode_hex(&content.metadata.sha256_hash());
        (Body::from(content.data), hash)
    };

    let etag = format!("\"{hash}\"");
    let builder = Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::ETAG, etag.as_str())
        .header(header::CACHE_CONTROL, cache_control(&path, is_html));

    if req.headers().get(header::IF_NONE_MATCH).is_some_and(|value| value == etag.as_str()) {
        return Ok(builder.status(StatusCode::NOT_MODIFIED).body(Body::empty()).unwrap());
    }

    Ok(builder.body(body).unwrap())
}

fn inject_custom_html(html: String, config: &Config) -> String {
    let links = config
        .footer_links
        .iter()
        .map(|link| match link {
            FooterLink::Html(html) => html.clone(),
            FooterLink::Link { label, url } => format!("<a href=\"{url}\">{label}</a>"),
        })
        .collect::<Vec<_>>()
        .join("\n");

    html.replace(FOOTER_LINKS_PLACEHOLDER, &links).replace(HEAD_HTML_PLACEHOLDER, &config.head_html.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caches_generated_assets_and_revalidates_mutable_files() {
        assert_eq!(cache_control("_assets/app.abc12345.js", false), "public, max-age=31536000, immutable");
        assert_eq!(cache_control("index.html", true), "private, no-cache");
        assert_eq!(cache_control("favicon.svg", false), "public, no-cache");
    }

    #[test]
    fn custom_html_is_inserted_without_leaking_markers() {
        let mut config = Config::default();
        config.head_html =
            vec!["<meta name=\"custom\" content=\"enabled\">".into(), "<meta name=\"second\">".into()].into();
        config.footer_links = vec![
            FooterLink::Link { label: "Terms".into(), url: "https://example.com/terms".into() },
            FooterLink::Html("<a href=\"/help\">Help</a>".into()),
        ];
        let html = format!(
            "<head>{HEAD_HTML_PLACEHOLDER}</head><footer>{FOOTER_LINKS_PLACEHOLDER}<a href=\"/attributions\">Licenses</a></footer>"
        );
        let rendered = inject_custom_html(html, &config);

        assert!(rendered.contains("<meta name=\"custom\" content=\"enabled\">"));
        assert!(rendered.contains("<meta name=\"second\">"));
        assert!(rendered.contains("<a href=\"https://example.com/terms\">Terms</a>"));
        assert!(rendered.contains("<a href=\"/help\">Help</a>"));
        assert!(rendered.contains("<a href=\"/attributions\">Licenses</a>"));
        assert!(!rendered.contains(HEAD_HTML_PLACEHOLDER));
        assert!(!rendered.contains(FOOTER_LINKS_PLACEHOLDER));

        let empty =
            inject_custom_html(format!("{HEAD_HTML_PLACEHOLDER}{FOOTER_LINKS_PLACEHOLDER}"), &Config::default());
        assert!(empty.is_empty());
    }
}
