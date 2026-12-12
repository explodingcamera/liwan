mod protocol;
mod tools;

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, State};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use http::{HeaderMap, StatusCode, header};
use serde_json::Value;

use crate::web::RouterState;
use crate::web::auth::session::same_origin;
use protocol::{Protocol, Reply, RpcId, RpcRequest, RpcResult};
use tools::{TOOL_CATALOG, ToolCall, run_tool};

pub(crate) fn router() -> Router<RouterState> {
    Router::new().route("/mcp", post(handle).layer(DefaultBodyLimit::max(64 * 1024))).layer(
        tower_http::set_header::SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            http::HeaderValue::from_static("no-store"),
        ),
    )
}

async fn handle(
    State(app): State<RouterState>,
    headers: HeaderMap,
    body: Result<Json<RpcRequest>, JsonRejection>,
) -> Response {
    if headers.contains_key(header::ORIGIN) && !same_origin(&app.config, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let request = match RpcRequest::decode(body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let protocol = match request.protocol(&headers) {
        Ok(protocol) => protocol,
        Err(response) => return response,
    };
    let Some(reply) = Reply::negotiate(protocol, &headers) else {
        return StatusCode::NOT_ACCEPTABLE.into_response();
    };
    let RpcRequest { id, method, params, .. } = request;
    if matches!(id, RpcId::Missing) {
        return if method.starts_with("notifications/") {
            StatusCode::ACCEPTED.into_response()
        } else {
            RpcRequest::invalid()
        };
    }

    let result = match (protocol, method.as_str()) {
        (Protocol::Current, "server/discover") => protocol.server_info(app.config.limits.report_max_range_days),
        (Protocol::Legacy, "initialize") => {
            if params.get("protocolVersion").and_then(Value::as_str).is_none() {
                return reply.method_error(&id, StatusCode::BAD_REQUEST, -32602, "Missing protocolVersion");
            }
            protocol.server_info(app.config.limits.report_max_range_days)
        }
        (_, "ping") => RpcResult::Empty {},
        (_, "tools/list") => RpcResult::Catalog { tools: TOOL_CATALOG.as_slice() },
        (_, "tools/call") => {
            let Ok(request) = serde_json::from_value::<ToolCall>(Value::Object(params)) else {
                return reply.method_error(&id, StatusCode::BAD_REQUEST, -32602, "Invalid tool call");
            };
            match run_tool(&app, &headers, &id, request).await {
                Ok(result) => RpcResult::Tool(result),
                Err(response) => return response,
            }
        }
        _ => return reply.method_error(&id, StatusCode::NOT_FOUND, -32601, "Method not found"),
    };
    reply.success(&id, result)
}
