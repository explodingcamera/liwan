use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::response::sse::Event;
use axum::response::{IntoResponse, Response, Sse};
use http::{HeaderMap, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::tools::{ToolDefinition, ToolMeta, ToolResult};

const CURRENT_VERSION: &str = "2026-07-28";
const LEGACY_VERSION: &str = "2025-11-25";
const VERSIONS: &[&str] = &[CURRENT_VERSION, LEGACY_VERSION];
const VERSION_META: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_CAPABILITIES_META: &str = "io.modelcontextprotocol/clientCapabilities";

#[derive(Deserialize)]
/// A JSON-RPC request or notification.
pub(super) struct RpcRequest {
    #[serde(rename = "jsonrpc")]
    _jsonrpc: RpcVersion,
    #[serde(default)]
    pub(super) id: RpcId,
    pub(super) method: String,
    #[serde(default)]
    pub(super) params: Map<String, Value>,
    #[serde(flatten)]
    extensions: Map<String, Value>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
enum RpcVersion {
    #[serde(rename = "2.0")]
    V2,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(untagged)]
/// The identifier echoed in a reply, or missing for a notification.
pub(super) enum RpcId {
    Text(String),
    Signed(i64),
    Unsigned(u64),
    #[default]
    #[serde(skip)]
    Missing,
}

#[derive(Serialize)]
/// A JSON-RPC response with its wire metadata.
pub(super) struct RpcResponse<'a> {
    jsonrpc: RpcVersion,
    id: Option<&'a RpcId>,
    #[serde(flatten)]
    body: RpcBody,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum RpcBody {
    Result(Box<RpcSuccess>),
    Error { code: i32, message: &'static str },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RpcSuccess {
    result_type: &'static str,
    #[serde(flatten)]
    result: RpcResult,
    #[serde(flatten)]
    cache: Option<CacheHints>,
    #[serde(rename = "_meta")]
    meta: ResultMetadata,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CacheHints {
    ttl_ms: u32,
    cache_scope: &'static str,
}

#[derive(Serialize)]
struct ResultMetadata {
    #[serde(rename = "io.modelcontextprotocol/serverInfo")]
    server_info: ServerInfo,
    #[serde(flatten)]
    tool: Option<ToolMeta>,
}

impl RpcSuccess {
    fn new(mut result: RpcResult) -> Self {
        let cache = matches!(result, RpcResult::Discover { .. } | RpcResult::Catalog { .. })
            .then_some(CacheHints { ttl_ms: 300_000, cache_scope: "public" });
        let tool = match &mut result {
            RpcResult::Tool(result) => result.meta.take(),
            _ => None,
        };
        Self { result_type: "complete", result, cache, meta: ResultMetadata { server_info: SERVER_INFO, tool } }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
/// The payload returned by an MCP method.
pub(super) enum RpcResult {
    Initialize(InitializeResult),
    Discover {
        #[serde(rename = "supportedVersions")]
        supported_versions: &'static [&'static str],
        capabilities: Capabilities,
        instructions: String,
    },
    Empty {},
    Catalog {
        tools: &'static [ToolDefinition],
    },
    Tool(ToolResult),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
/// Server information returned by the legacy handshake.
pub(super) struct InitializeResult {
    protocol_version: &'static str,
    capabilities: Capabilities,
    server_info: ServerInfo,
    instructions: String,
}

#[derive(Serialize)]
/// Capabilities exposed by Liwan.
pub(super) struct Capabilities {
    tools: Map<String, Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerInfo {
    name: &'static str,
    version: &'static str,
    website_url: &'static str,
    icons: [ServerIcon; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerIcon {
    src: &'static str,
    mime_type: &'static str,
    sizes: [&'static str; 1],
}

const SERVER_INFO: ServerInfo = ServerInfo {
    name: "liwan",
    version: env!("CARGO_PKG_VERSION"),
    website_url: "https://liwan.dev",
    icons: [ServerIcon { src: "https://liwan.dev/favicon.svg", mime_type: "image/svg+xml", sizes: ["any"] }],
};

fn error<'a>(id: Option<&'a RpcId>, code: i32, message: &'static str) -> RpcResponse<'a> {
    RpcResponse { jsonrpc: RpcVersion::V2, id, body: RpcBody::Error { code, message } }
}

fn reply(body: impl Serialize, sse: bool) -> Response {
    if sse {
        let Ok(event) = Event::default().event("message").json_data(body) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        Sse::new(futures_util::stream::once(async move { Ok::<_, std::convert::Infallible>(event) })).into_response()
    } else {
        Json(body).into_response()
    }
}

/// The wire protocol used by this request.
#[derive(Clone, Copy)]
pub(super) enum Protocol {
    Legacy,
    Current,
}

impl RpcRequest {
    /// Decode an HTTP JSON body and reject messages with response-only fields.
    pub(super) fn decode(body: Result<Json<Self>, JsonRejection>) -> Result<Self, Response> {
        let request = match body {
            Ok(Json(request)) => request,
            Err(JsonRejection::JsonSyntaxError(_)) => {
                return Err((StatusCode::BAD_REQUEST, Json(error(None, -32700, "Parse error"))).into_response());
            }
            Err(JsonRejection::JsonDataError(_)) => return Err(Self::invalid()),
            Err(rejection) => return Err(rejection.into_response()),
        };
        if request.extensions.contains_key("result") || request.extensions.contains_key("error") {
            return Err(Self::invalid());
        }
        Ok(request)
    }

    /// Reject a malformed JSON-RPC message.
    pub(super) fn invalid() -> Response {
        (StatusCode::BAD_REQUEST, Json(error(None, -32600, "Invalid request"))).into_response()
    }

    /// Detect the protocol and validate headers against per-request metadata when required.
    pub(super) fn protocol(&self, headers: &HeaderMap) -> Result<Protocol, Response> {
        let Self { id, method, params, .. } = self;
        let protocol_header = headers.get("mcp-protocol-version");
        let meta = params.get("_meta");
        let body_version = meta.and_then(|meta| meta.get(VERSION_META)).and_then(Value::as_str);
        let modern = method == "server/discover"
            || body_version.is_some()
            || headers.contains_key("mcp-method")
            || protocol_header.and_then(|value| value.to_str().ok()).is_some_and(|version| version >= CURRENT_VERSION);
        if !modern {
            return if protocol_header.is_some_and(|value| value != LEGACY_VERSION) {
                Err(StatusCode::BAD_REQUEST.into_response())
            } else {
                Ok(Protocol::Legacy)
            };
        }

        let id = (!matches!(id, RpcId::Missing)).then_some(id);
        let header_mismatch = || (StatusCode::BAD_REQUEST, Json(error(id, -32020, "Header mismatch"))).into_response();
        let single_header = |name| {
            let mut values = headers.get_all(name).iter();
            let value = values.next()?.to_str().ok()?;
            values.next().is_none().then_some(value)
        };
        let version = body_version.ok_or_else(header_mismatch)?;
        if single_header("mcp-protocol-version") != Some(version) || single_header("mcp-method") != Some(method) {
            return Err(header_mismatch());
        }
        if version != CURRENT_VERSION {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({"jsonrpc":RpcVersion::V2,"id":id,"error":{
                    "code":-32022,"message":"Unsupported protocol version",
                    "data":{"supported":VERSIONS,"requested":version}
                }})),
            )
                .into_response());
        }
        if method == "tools/call" {
            use base64::{Engine as _, engine::general_purpose::STANDARD};

            let name = single_header("mcp-name").ok_or_else(header_mismatch)?;
            let decoded;
            let name = if let Some(encoded) = name.strip_prefix("=?base64?").and_then(|name| name.strip_suffix("?=")) {
                decoded = STANDARD.decode(encoded).map_err(|_| header_mismatch())?;
                std::str::from_utf8(&decoded).map_err(|_| header_mismatch())?
            } else {
                name
            };
            if params.get("name").and_then(Value::as_str) != Some(name) {
                return Err(header_mismatch());
            }
        }
        if id.is_none() || !meta.and_then(|meta| meta.get(CLIENT_CAPABILITIES_META)).is_some_and(Value::is_object) {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(error(id, -32602, "Missing request ID or client capabilities")),
            )
                .into_response());
        }
        Ok(Protocol::Current)
    }
}

fn prefers_sse(accept: &str) -> Option<bool> {
    ["application/json", "text/event-stream"]
        .into_iter()
        .filter_map(|format| {
            let (specificity, quality, preference) = accept
                .split(',')
                .enumerate()
                .filter_map(|(index, media_range)| {
                    let mut parts = media_range.split(';').map(str::trim);
                    let media_type = parts.next()?;
                    let specificity = match media_type {
                        "*/*" => 0,
                        "application/*" if format == "application/json" => 1,
                        "text/*" if format == "text/event-stream" => 1,
                        _ if media_type.eq_ignore_ascii_case(format) => 2,
                        _ => return None,
                    };
                    let quality = parts
                        .find_map(|part| part.strip_prefix("q="))
                        .map_or(Some(1.0), |value| value.parse::<f32>().ok())?;
                    (0.0..=1.0).contains(&quality).then_some((
                        specificity,
                        (quality * 1000.0).round() as u16,
                        std::cmp::Reverse(index),
                    ))
                })
                .max()?;
            (quality > 0).then_some(((quality, specificity, preference, format == "application/json"), format))
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, format)| format == "text/event-stream")
}

impl RpcResponse<'_> {
    /// Build a success response with metadata shared across protocol versions.
    pub(super) fn success(id: &RpcId, result: RpcResult) -> RpcResponse<'_> {
        RpcResponse { jsonrpc: RpcVersion::V2, id: Some(id), body: RpcBody::Result(Box::new(RpcSuccess::new(result))) }
    }
}

impl Protocol {
    /// Build the discovery or handshake response for this protocol.
    pub(super) fn server_info(self, max_range_days: i64) -> RpcResult {
        let capabilities = Capabilities { tools: Map::new() };
        let instructions = format!(
            "Liwan provides read-only reports for ranges up to {max_range_days} days. Start with list_projects. A project can cover several websites, so check an fqdn breakdown before filtering to one site. Projects can share tracking sources (entities), so summing their totals can double-count events.\n\n\
             Use get_custom_events to find event names and a property breakdown to inspect their properties. Use list_funnels and get_funnel for conversion through saved steps, and get_journey for common paths from a page. Use get_stats for whole-range visitor counts because groups can appear in multiple rows or time buckets. Unknown referrers don't establish direct traffic. Aggregate pageview counts alone don't establish conversions or journeys.\n\n\
             Data collection: https://liwan.dev/collected-data/. Metrics and dimensions: https://liwan.dev/reference/metrics/.",
        );
        match self {
            Self::Legacy => RpcResult::Initialize(InitializeResult {
                protocol_version: LEGACY_VERSION,
                capabilities,
                server_info: SERVER_INFO,
                instructions,
            }),
            Self::Current => RpcResult::Discover { supported_versions: VERSIONS, capabilities, instructions },
        }
    }
}

/// The protocol and content format negotiated for one HTTP response.
pub(super) struct Reply {
    protocol: Protocol,
    sse: bool,
}

impl Reply {
    /// Select JSON or SSE from the client's Accept header.
    pub(super) fn negotiate(protocol: Protocol, headers: &HeaderMap) -> Option<Self> {
        let accept = headers.get(header::ACCEPT).and_then(|value| value.to_str().ok()).unwrap_or("*/*");
        Some(Self { protocol, sse: prefers_sse(accept)? })
    }

    /// Send a successful JSON-RPC result in the negotiated format.
    pub(super) fn success(&self, id: &RpcId, result: RpcResult) -> Response {
        reply(RpcResponse::success(id, result), self.sse)
    }

    /// Use HTTP error statuses for the current protocol and JSON-RPC errors for the legacy protocol.
    pub(super) fn method_error(&self, id: &RpcId, status: StatusCode, code: i32, message: &'static str) -> Response {
        let body = error(Some(id), code, message);
        match self.protocol {
            Protocol::Legacy => reply(body, self.sse),
            Protocol::Current => (status, Json(body)).into_response(),
        }
    }
}
