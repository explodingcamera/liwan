use axum::Json;
use axum::response::{IntoResponse, Response};
use http::{HeaderMap, StatusCode, header};
use schemars::{JsonSchema, generate::SchemaSettings};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use std::sync::LazyLock;

use super::protocol::{RpcId, RpcResponse, RpcResult};
use crate::app::core::reports;
use crate::app::models::{Access, AccessPermission, ProjectAccess, User};
use crate::web::RouterState;
use crate::web::auth::Principal;
use crate::web::routes::oauth::challenge;
use crate::web::webext::{ApiError, ApiErrorDetails, ApiResult, AxumErrExt};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Tool {
    ListProjects,
    GetStats,
    GetTimeseries,
    GetBreakdown,
    GetCustomEvents,
    ListFunnels,
    GetFunnel,
    GetJourney,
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

impl<T: DeserializeOwned> ProjectReport<T> {
    fn parse(arguments: Value) -> ApiResult<Self> {
        serde_json::from_value(arguments).map_err(|error| ApiError::new(StatusCode::BAD_REQUEST, error))
    }
}

#[derive(JsonSchema)]
struct ListProjects {}

#[derive(Deserialize, JsonSchema)]
struct ListFunnels {}

#[derive(Deserialize, JsonSchema)]
struct GetFunnelRequest {
    /// Saved funnel ID. Find it with `list_funnels`.
    funnel_id: i64,
    #[serde(flatten)]
    report: reports::FunnelReportRequest,
}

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
        let schema = SchemaSettings::default().with(|settings| settings.inline_subschemas = true);
        Self {
            name,
            title,
            description,
            input_schema: schema.clone().into_generator().into_root_schema_for::<Input>(),
            output_schema: schema.into_generator().into_root_schema_for::<Output>(),
            annotations: ToolAnnotations { read_only_hint: true, destructive_hint: false, open_world_hint: false },
            security,
            meta: security,
        }
    }
}

/// Available read-only analytics tools.
pub(super) static TOOL_CATALOG: LazyLock<[ToolDefinition; 8]> = LazyLock::new(|| {
    [
        ToolDefinition::new::<ListProjects, ProjectList>(
            Tool::ListProjects,
            "List projects",
            "Find project IDs by display name. Returns discoverable projects sorted by ID.",
        ),
        ToolDefinition::new::<ProjectReport<reports::StatsRequest>, reports::StatsResponse>(
            Tool::GetStats,
            "Get traffic totals",
            "Get totals for one or more date ranges. Presets: today, yesterday, last_7_days, last_30_days, last_90_days, this_week, last_week, this_month, last_month, this_year, last_year, all_time. Use calendar boundaries such as {\"start\":\"-30d\",\"end\":\"today\"} for complete days in the requested timezone. Use one range for a whole-period visitor count.",
        ),
        ToolDefinition::new::<ProjectReport<reports::TimeseriesRequest>, reports::TimeseriesResponse>(
            Tool::GetTimeseries,
            "Get traffic over time",
            "Group a metric into time buckets. Visitor groups rotate daily on the server's schedule and can span report buckets. Use get_stats for whole-range visitor counts. Zero can represent an unmeasured duration or bounce rate.",
        ),
        ToolDefinition::new::<ProjectReport<reports::BreakdownRequest>, reports::BreakdownResponse>(
            Tool::GetBreakdown,
            "Get a traffic breakdown",
            "Use url for pages and fqdn for hostnames. Path groups identical paths across hostnames. Use property to list keys for the selected event, date range, and filters. Set propertyKey to list its values. Multi-range results align rows by dimension value. Sort the chosen range by value to rank it. Null means unavailable, not zero.",
        ),
        ToolDefinition::new::<ProjectReport<reports::CustomEventsRequest>, reports::CustomEventsResponse>(
            Tool::GetCustomEvents,
            "List custom events",
            "Discover custom event names and counts for a project over date ranges or presets. Excludes pageviews. Pass a returned name as event in other reports, including property breakdowns.",
        ),
        ToolDefinition::new::<ProjectReport<ListFunnels>, reports::FunnelsResponse>(
            Tool::ListFunnels,
            "List saved funnels",
            "Find saved funnel IDs, names, and ordered steps for a project.",
        ),
        ToolDefinition::new::<ProjectReport<GetFunnelRequest>, reports::FunnelReport>(
            Tool::GetFunnel,
            "Get funnel conversion",
            "Count visitor groups that reached each saved step in order within one hour of a qualifying start, in the same range and entity. A later attempt can count. Filters apply to the first step. Null means insufficient data to disclose a count. Calculate overall conversion only when both the first and final counts are available.",
        ),
        ToolDefinition::new::<ProjectReport<reports::JourneyRequest>, reports::JourneyReport>(
            Tool::GetJourney,
            "Get page journeys",
            "Find common paths after the first matching pageview in each session. Returns up to three subsequent pageviews within one hour, the selected range, and the same session (a gap over 30 minutes ends it). Only paths followed by at least five visitor groups count toward the results or total. Filters apply to the starting pageview. An empty path means no subsequent pageview qualified.",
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
            let req = ProjectReport::parse(args)?;
            serde_json::to_value(reports::stats(app, req.project_id, access, req.report).await?)
        }
        Tool::GetTimeseries => {
            let req = ProjectReport::parse(args)?;
            serde_json::to_value(reports::timeseries(app, req.project_id, access, req.report).await?)
        }
        Tool::GetBreakdown => {
            let req = ProjectReport::<reports::BreakdownRequest>::parse(args)?;
            let metric = req.report.metric;
            let mut breakdown = reports::breakdown(app, req.project_id, access, req.report).await?;
            breakdown.rank_single_range(metric);
            serde_json::to_value(breakdown)
        }
        Tool::GetCustomEvents => {
            let req = ProjectReport::parse(args)?;
            serde_json::to_value(reports::custom_events(app, req.project_id, access, req.report).await?)
        }
        Tool::ListFunnels => {
            let req = ProjectReport::<ListFunnels>::parse(args)?;
            serde_json::to_value(reports::list_funnels(app, req.project_id, access).await?)
        }
        Tool::GetFunnel => {
            let req = ProjectReport::<GetFunnelRequest>::parse(args)?;
            let report = reports::funnel_report(app, req.project_id, req.report.funnel_id, access, req.report.report)
                .await?
                .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Funnel not found"))?;
            serde_json::to_value(report)
        }
        Tool::GetJourney => {
            let req = ProjectReport::parse(args)?;
            serde_json::to_value(reports::journey_report(app, req.project_id, access, req.report).await?)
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
