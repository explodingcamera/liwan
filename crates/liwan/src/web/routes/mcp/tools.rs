use axum::Json;
use axum::response::{IntoResponse, Response};
use http::{HeaderMap, StatusCode, header};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::LazyLock;

use super::protocol::{RpcId, RpcResponse, RpcResult};
use crate::app::core::reports;
use crate::app::models::{Access, AccessPermission, ProjectAccess, User};
use crate::web::RouterState;
use crate::web::auth::Principal;
use crate::web::routes::oauth::challenge;
use crate::web::webext::{ApiErrorDetails, ApiResult, AxumErrExt};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Tool {
    ListProjects,
    GetStats,
    GetTimeseries,
    GetBreakdown,
}

#[derive(Deserialize)]
/// The requested analytics tool and its arguments.
pub(super) struct ToolCall {
    name: Tool,
    #[serde(default)]
    arguments: Map<String, Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
/// The result or execution error returned by an analytics tool.
pub(super) struct ToolResult {
    content: [ToolText; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    structured_content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_error: Option<bool>,
    #[serde(skip)]
    pub(super) meta: Option<ToolMeta>,
}

#[derive(Serialize)]
struct ToolText {
    r#type: &'static str,
    text: String,
}

#[derive(Serialize)]
/// Authorization challenge returned to clients that need to connect.
pub(super) struct AuthChallenge {
    #[serde(rename = "mcp/www_authenticate")]
    www_authenticate: [String; 1],
}

#[derive(Serialize)]
#[serde(untagged)]
/// Additional information for authentication and report errors.
pub(super) enum ToolMeta {
    Auth(AuthChallenge),
    Error(ApiErrorDetails),
}

#[derive(Deserialize, JsonSchema)]
struct ProjectReport<T> {
    /// Project ID. Find it with `list_projects`.
    project_id: String,
    #[serde(flatten)]
    report: T,
}

#[derive(JsonSchema)]
struct ListProjects {}

#[derive(Serialize, JsonSchema)]
struct ProjectList {
    projects: Vec<ProjectSummary>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ProjectSummary {
    id: String,
    display_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
/// MCP schemas, permissions, and display details for a tool.
pub(super) struct ToolDefinition {
    name: Tool,
    title: &'static str,
    description: &'static str,
    input_schema: schemars::Schema,
    output_schema: schemars::Schema,
    annotations: ToolAnnotations,
    #[serde(flatten)]
    security: ToolSecurity,
    #[serde(rename = "_meta")]
    meta: ToolSecurity,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolAnnotations {
    read_only_hint: bool,
    destructive_hint: bool,
    open_world_hint: bool,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolSecurity {
    security_schemes: [SecurityScheme; 1],
}

#[derive(Clone, Copy, Serialize)]
struct SecurityScheme {
    r#type: &'static str,
    scopes: [AccessPermission; 1],
}

impl ToolDefinition {
    fn new<Input: JsonSchema, Output: JsonSchema>(name: Tool, title: &'static str, description: &'static str) -> Self {
        let security = ToolSecurity {
            security_schemes: [SecurityScheme { r#type: "oauth2", scopes: [AccessPermission::ProjectRead] }],
        };
        Self {
            name,
            title,
            description,
            input_schema: schemars::schema_for!(Input),
            output_schema: schemars::schema_for!(Output),
            annotations: ToolAnnotations { read_only_hint: true, destructive_hint: false, open_world_hint: false },
            security,
            meta: security,
        }
    }
}

/// Available read-only analytics tools.
pub(super) static TOOL_CATALOG: LazyLock<[ToolDefinition; 4]> = LazyLock::new(|| {
    [
        ToolDefinition::new::<ListProjects, ProjectList>(
            Tool::ListProjects,
            "List projects",
            "Find a project's ID by display name. Returns all discoverable projects sorted by ID.",
        ),
        ToolDefinition::new::<ProjectReport<reports::StatsRequest>, reports::StatsResponse>(
            Tool::GetStats,
            "Get traffic totals",
            "Get totals for date ranges or a preset. To compare a week with one 30 days earlier, shift both endpoints back 30 days and send both ranges. Use one range for a whole-period visitor count.",
        ),
        ToolDefinition::new::<ProjectReport<reports::TimeseriesRequest>, reports::TimeseriesResponse>(
            Tool::GetTimeseries,
            "Get traffic over time",
            "Group a metric into hourly, daily, weekly, or monthly buckets for date ranges or presets.",
        ),
        ToolDefinition::new::<ProjectReport<reports::BreakdownRequest>, reports::BreakdownResponse>(
            Tool::GetBreakdown,
            "Get a traffic breakdown",
            "Break down a metric by one dimension for date ranges or presets. Use path for pages or fqdn for hostnames. For properties, omit propertyKey to find keys or supply one to list its values.",
        ),
    ]
});

async fn call(app: &RouterState, request: ToolCall, grant: Access, user: User) -> ApiResult<Value> {
    let args = Value::Object(request.arguments);
    let access = ProjectAccess::Scoped { access: grant, owner: user };
    let result = match request.name {
        Tool::ListProjects => {
            let projects = app.projects.clone();
            let projects = tokio::task::spawn_blocking(move || projects.all())
                .await
                .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
                .http_status(StatusCode::INTERNAL_SERVER_ERROR)?;
            let mut projects: Vec<_> = projects
                .into_iter()
                .filter(|project| access.allows(project, true))
                .map(|project| ProjectSummary { id: project.id, display_name: project.display_name })
                .collect();
            projects.sort_unstable_by(|a, b| a.id.cmp(&b.id));
            serde_json::to_value(ProjectList { projects })
        }
        Tool::GetStats => {
            let req: ProjectReport<_> = serde_json::from_value(args).http_status(StatusCode::BAD_REQUEST)?;
            serde_json::to_value(reports::stats(app, req.project_id, access, req.report).await?)
        }
        Tool::GetTimeseries => {
            let req: ProjectReport<_> = serde_json::from_value(args).http_status(StatusCode::BAD_REQUEST)?;
            serde_json::to_value(reports::timeseries(app, req.project_id, access, req.report).await?)
        }
        Tool::GetBreakdown => {
            let req: ProjectReport<reports::BreakdownRequest> =
                serde_json::from_value(args).http_status(StatusCode::BAD_REQUEST)?;
            let metric = req.report.metric;
            let mut breakdown = reports::breakdown(app, req.project_id, access, req.report).await?;
            breakdown.rank_single_range(metric);
            serde_json::to_value(breakdown)
        }
    };
    result.http_status(StatusCode::INTERNAL_SERVER_ERROR)
}

/// Authorize and execute one analytics tool call.
pub(super) async fn run_tool(
    app: &RouterState,
    headers: &HeaderMap,
    id: &RpcId,
    request: ToolCall,
) -> Result<ToolResult, Response> {
    let identity = Principal::bearer(app, headers, "/mcp").await.map_err(IntoResponse::into_response)?;
    let Some(Principal::OAuth { access, owner }) = identity else {
        let challenge = challenge(&app.config);
        let result = ToolResult {
            content: [ToolText { r#type: "text", text: "Connect your Liwan account.".into() }],
            structured_content: None,
            is_error: Some(true),
            meta: Some(ToolMeta::Auth(AuthChallenge { www_authenticate: [challenge.clone()] })),
        };
        let body = RpcResponse::success(id, RpcResult::Tool(result));
        return Err((StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, challenge)], Json(body)).into_response());
    };

    let (text, structured_content, is_error, meta) = match call(app, request, access, owner).await {
        Ok(data) => (data.to_string(), Some(data), None, None),
        Err(error) => {
            error.log_cause();
            (error.message, None, Some(true), error.details.map(ToolMeta::Error))
        }
    };
    Ok(ToolResult { content: [ToolText { r#type: "text", text }], structured_content, is_error, meta })
}
