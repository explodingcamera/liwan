use std::convert::Infallible;
use std::fmt::Display;
use std::net::{IpAddr, SocketAddr};

use crate::app::core::reports::ReportError;
use crate::config::Config;
use crate::utils::geoip_headers::parse_geoip_headers;
use crate::utils::ip_headers::{parse_client_ip, should_trust_proxy_headers};
use crate::web::RouterState;
use aide::axum::IntoApiResponse;
use aide::{OperationInput, OperationOutput};
use axum::Json;
use axum::body::Body;
use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::middleware::Next;
use axum::response::IntoResponse;
use bottlecap_tower::{IpLimiterLayer, KeyedLimiter, KeyedLimiterLayer, Quota};
use http::{StatusCode, header};
use schemars::JsonSchema;
use serde::Serialize;

pub type ApiResult<T, E = ApiError> = Result<T, E>;

#[rustfmt::skip]
pub trait AxumErrExt<T> {
    fn http_err(self, message: impl Display, status: StatusCode) -> ApiResult<T>
    where
        Self: Sized,
    {
        self.http_err_with(|| message, status)
    }

    fn http_err_with<M: Display>(self, message: impl FnOnce() -> M, status: StatusCode) -> ApiResult<T>;
    fn http_status(self, status: StatusCode) -> ApiResult<T>;
}

impl<T> AxumErrExt<T> for Option<T> {
    fn http_err_with<M: Display>(self, message: impl FnOnce() -> M, status: StatusCode) -> ApiResult<T> {
        self.ok_or_else(|| ApiError::new(status, message()))
    }

    fn http_status(self, status: StatusCode) -> ApiResult<T> {
        self.ok_or_else(|| status.into())
    }
}

impl<T, E: Into<anyhow::Error>> AxumErrExt<T> for Result<T, E> {
    fn http_err_with<M: Display>(self, message: impl FnOnce() -> M, status: StatusCode) -> ApiResult<T> {
        self.map_err(|cause| ApiError::new(status, message()).with_cause(cause))
    }

    fn http_status(self, status: StatusCode) -> ApiResult<T> {
        self.map_err(|cause| ApiError::from(status).with_cause(cause))
    }
}

pub struct ApiError {
    pub message: String,
    pub status: StatusCode,
    pub retry_after: Option<u64>,
    pub details: Option<ApiErrorDetails>,
    cause: Option<anyhow::Error>,
}

impl ApiError {
    /// Create an error with a message suitable for returning to the client.
    pub fn new(status: StatusCode, message: impl Display) -> Self {
        Self { message: message.to_string(), status, retry_after: None, details: None, cause: None }
    }

    fn with_cause(mut self, cause: impl Into<anyhow::Error>) -> Self {
        self.cause = Some(cause.into());
        self
    }

    /// Log the internal cause when rendering this error for a client.
    pub(crate) fn log_cause(&self) {
        if let Some(cause) = &self.cause {
            if self.status.is_server_error() {
                tracing::error!(status = self.status.as_u16(), error = ?cause, "{}", self.message);
            } else {
                tracing::debug!(status = self.status.as_u16(), error = ?cause, "{}", self.message);
            }
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "error", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum ApiErrorDetails {
    ReportRangeTooLong { max_range_days: i64 },
}

#[derive(Serialize, JsonSchema)]
pub(super) struct ApiErrorBody {
    status: Option<&'static str>,
    message: String,
    code: u16,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    details: Option<ApiErrorDetails>,
}

impl OperationOutput for ApiError {
    type Inner = Self;
}

impl From<StatusCode> for ApiError {
    fn from(status: StatusCode) -> Self {
        Self::new(status, status.canonical_reason().unwrap_or("Unknown error"))
    }
}

impl From<ReportError> for ApiError {
    fn from(error: ReportError) -> Self {
        let (status, message) = match error {
            ReportError::ProjectNotFound => (StatusCode::NOT_FOUND, "Project not found"),
            ReportError::Invalid(message) => (StatusCode::BAD_REQUEST, message),
            ReportError::InvalidInput(error) => {
                return Self::new(StatusCode::BAD_REQUEST, "Invalid report input").with_cause(error);
            }
            ReportError::RangeTooLong { max_range_days } => {
                return Self {
                    details: Some(ApiErrorDetails::ReportRangeTooLong { max_range_days }),
                    ..Self::new(
                        StatusCode::BAD_REQUEST,
                        format_args!("Report range cannot exceed {max_range_days} days"),
                    )
                };
            }
            ReportError::Unavailable(message) => (StatusCode::SERVICE_UNAVAILABLE, message),
            ReportError::Timeout => (StatusCode::GATEWAY_TIMEOUT, "Report query timed out"),
            ReportError::Internal(error) => return Self::from(StatusCode::INTERNAL_SERVER_ERROR).with_cause(error),
        };
        Self::new(status, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> http::Response<Body> {
        self.log_cause();
        let body = Json(ApiErrorBody {
            status: self.status.canonical_reason(),
            message: self.message,
            code: self.status.as_u16(),
            details: self.details,
        });
        let mut response = (self.status, body).into_response();
        if let Some(seconds) = self.retry_after
            && let Ok(value) = http::HeaderValue::from_str(&seconds.to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        response
    }
}

/// Give framework errors the same JSON format as handler errors.
pub(super) async fn normalize_api_errors(
    State(app): State<RouterState>,
    request: Request,
    next: Next,
) -> http::Response<Body> {
    let path = request.uri().path().strip_prefix(app.config.base_path()).unwrap_or_default();
    let api = ["/api/internal", "/api/v1"]
        .iter()
        .any(|prefix| path == *prefix || path.strip_prefix(prefix).is_some_and(|suffix| suffix.starts_with('/')));
    let mut response = next.run(request).await;
    let status = response.status();
    if api
        && (status.is_client_error() || status.is_server_error())
        && !response.headers().get(header::CONTENT_TYPE).is_some_and(|value| value == "application/json")
    {
        response.headers_mut().remove(header::CONTENT_LENGTH);
        response.headers_mut().insert(header::CONTENT_TYPE, http::HeaderValue::from_static("application/json"));
        *response.body_mut() = ApiError::from(status).into_response().into_body();
    }
    response
}

pub(crate) fn empty_response() -> impl IntoApiResponse {
    #[derive(Serialize, JsonSchema)]
    struct StatusResponse {
        status: String,
    }

    (StatusCode::OK, Json(StatusResponse { status: "OK".into() }))
}

macro_rules! http_bail {
    ($status:expr, $($arg:tt)*) => {
        return Err(crate::web::webext::ApiError::new($status, format_args!($($arg)*)))
    };
}
pub(crate) use http_bail;

#[derive(Debug, Copy, Clone)]
pub struct ClientIp(pub Option<IpAddr>);
impl OperationInput for ClientIp {}

impl FromRequestParts<RouterState> for ClientIp {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut http::request::Parts,
        state: &RouterState,
    ) -> Result<Self, Self::Rejection> {
        let peer_ip =
            ConnectInfo::<SocketAddr>::from_request_parts(parts, state).await.ok().map(|ConnectInfo(addr)| addr.ip());
        let is_public = |ip: &IpAddr| {
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && match ip {
                    IpAddr::V4(ip) => !ip.is_private() && !ip.is_link_local() && !ip.is_broadcast(),
                    IpAddr::V6(ip) => !ip.is_unique_local() && !ip.is_unicast_link_local(),
                }
        };

        if should_trust_proxy_headers(peer_ip, &state.config.trusted_proxies) {
            for header in state.config.trusted_headers.iter() {
                if let Some(ip) =
                    parse_client_ip(&parts.headers, header, peer_ip, &state.config.trusted_proxies).filter(is_public)
                {
                    return Ok(ClientIp(Some(ip)));
                }
            }
        }

        Ok(ClientIp(peer_ip.filter(is_public)))
    }
}

/// Rate-limit client IPs, grouping IPv6 clients by /64 and trusting headers only from configured proxies.
pub fn client_ip_limiter(config: &Config, quota: Quota) -> IpLimiterLayer {
    let headers = config.trusted_headers.as_ref().to_vec();
    let trusted_proxies = config.trusted_proxies.as_ref().to_vec();
    KeyedLimiterLayer::by_ip(KeyedLimiter::new(quota)).with_rate_limit_headers(true).with_ip_extractor(
        move |request_headers, peer_ip| {
            if !should_trust_proxy_headers(peer_ip, &trusted_proxies) {
                return peer_ip;
            }
            headers
                .iter()
                .find_map(|header| parse_client_ip(request_headers, header, peer_ip, &trusted_proxies))
                .or(peer_ip)
        },
    )
}

#[derive(Debug, Clone, Default)]
pub struct GeoLocationHeaders {
    pub country: Option<String>,
    pub city: Option<String>,
}
impl OperationInput for GeoLocationHeaders {}

impl FromRequestParts<RouterState> for GeoLocationHeaders {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut http::request::Parts,
        state: &RouterState,
    ) -> Result<Self, Self::Rejection> {
        let peer_ip =
            ConnectInfo::<SocketAddr>::from_request_parts(parts, state).await.ok().map(|ConnectInfo(addr)| addr.ip());
        if !should_trust_proxy_headers(peer_ip, &state.config.trusted_proxies) {
            return Ok(Self::default());
        }

        let values = parse_geoip_headers(&parts.headers, &state.config.geoip.headers);
        Ok(Self { country: values.country, city: values.city })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::ip_headers::{ClientIpHeaderSource, TrustedProxy};
    use tower::ServiceExt;

    fn request(peer_ip: &str) -> http::Request<()> {
        let mut request = http::Request::builder().header("x-forwarded-for", "203.0.113.10").body(()).unwrap();
        request.extensions_mut().insert(ConnectInfo(SocketAddr::new(peer_ip.parse().unwrap(), 1234)));
        request
    }

    #[tokio::test]
    async fn rate_limit_key_uses_headers_only_for_trusted_proxies() {
        let mut config = Config::default();
        config.trusted_headers = vec![ClientIpHeaderSource::Header("x-forwarded-for".into())].into();
        config.trusted_proxies = vec![TrustedProxy::Ip("10.0.0.1".parse().unwrap())].into();
        let app = axum::Router::new()
            .route("/", axum::routing::get(|| async {}))
            .layer(client_ip_limiter(&config, Quota::per_hour(1)));
        for (ip, status) in [
            ("10.0.0.1", StatusCode::OK),
            ("203.0.113.10", StatusCode::TOO_MANY_REQUESTS),
            ("10.0.0.2", StatusCode::OK),
            ("10.0.0.2", StatusCode::TOO_MANY_REQUESTS),
        ] {
            let response = app.clone().oneshot(request(ip).map(|_| Body::empty())).await.unwrap();
            assert_eq!(response.status(), status, "client {ip}");
        }
    }

    #[tokio::test]
    async fn rate_limit_key_ignores_headers_without_trusted_proxies() {
        let mut config = Config::default();
        config.trusted_headers = vec![ClientIpHeaderSource::Header("x-forwarded-for".into())].into();
        let app = axum::Router::new()
            .route("/", axum::routing::get(|| async {}))
            .layer(client_ip_limiter(&config, Quota::per_hour(1)));
        for (ip, status) in [
            ("10.0.0.1", StatusCode::OK),
            ("10.0.0.2", StatusCode::OK),
            ("10.0.0.1", StatusCode::TOO_MANY_REQUESTS),
            ("2001:db8::1", StatusCode::OK),
            ("2001:db8::2", StatusCode::TOO_MANY_REQUESTS),
            ("2001:db8:0:1::1", StatusCode::OK),
        ] {
            let response = app.clone().oneshot(request(ip).map(|_| Body::empty())).await.unwrap();
            assert_eq!(response.status(), status, "client {ip}");
        }
    }
}
