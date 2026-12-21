mod common;

use anyhow::Result;
use common::{TestClient, TestResponse};
use http::StatusCode;
use liwan::app::Liwan;
use liwan::app::models::{
    AccessPermission, AccessScope, ApiKeyExpiration, DisplayOverride, ProjectVisibility, UserRole,
};
use liwan::config::Config;
use oauth2::PkceCodeChallenge;
use serde_json::{Value, json};

const CLIENT_ID: &str = "https://reader.example/client.json";
const REDIRECT: &str = "https://reader.example/callback";
const RESOURCE: &str = "http://localhost:9042/mcp";
const CONSENT_PATH: &str = "/api/internal/oauth/consent";
const DECISION_PATH: &str = "/api/internal/oauth/decision";

fn consent_request(challenge: &PkceCodeChallenge) -> Value {
    json!({"responseType":"code","clientId":CLIENT_ID,"resource":RESOURCE,"redirectUri":REDIRECT,
        "state":"state","codeChallengeMethod":"S256","codeChallenge":challenge.as_str()})
}

async fn tool(client: &TestClient, path: &str, token: &str, name: &str, arguments: Value) -> TestResponse {
    client
        .post_with_headers(
            path,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
            vec![("authorization".into(), format!("Bearer {token}"))],
        )
        .await
}

async fn connect(client: &TestClient, directory: &std::path::Path, password: &str, resource: &str) -> Result<String> {
    let cookie = login(client, "user", password).await;
    let headers = vec![("cookie".into(), cookie), ("origin".into(), "http://localhost:9042".into())];
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let consent = insert_pending_consent(directory, &challenge, resource)?;
    let decision = json!({"consent":consent,"allow":true,"projects":"all"});
    let approved = client.post_with_headers(DECISION_PATH, decision, headers).await;
    approved.assert_status_success();
    let callback = url::Url::parse(approved.json::<Value>()["redirect"].as_str().unwrap())?;
    let code = callback.query_pairs().find(|(key, _)| key == "code").unwrap().1;
    let exchange = [
        ("grant_type", "authorization_code"),
        ("client_id", CLIENT_ID),
        ("code", code.as_ref()),
        ("code_verifier", verifier.secret()),
        ("redirect_uri", REDIRECT),
        ("resource", resource),
    ];
    let tokens = client.post_form("/oauth/token", &exchange).await;
    tokens.assert_status_success();
    Ok(tokens.json::<Value>()["access_token"].as_str().unwrap().to_string())
}

#[tokio::test]
async fn tools_follow_current_account_access() -> Result<()> {
    let mut config = Config::default();
    config.mcp.enabled = true;
    config.limits.report_max_range_days = 7;
    let dir = tempfile::tempdir()?;
    config.data_dir = dir.path().to_str().unwrap().into();
    let app = Liwan::try_new(config)?;
    app.seed_database(0)?;
    let client = mcp_client(app.clone());
    let token = &connect(&client, dir.path(), "user", RESOURCE).await?;
    let (_, ingest_key) = app.api_keys.create(
        "Ingest",
        &AccessScope::All,
        &AccessScope::default(),
        &[AccessPermission::EventsBatch],
        ApiKeyExpiration::SevenDays,
    )?;
    tool(&client, "/mcp", &ingest_key, "list_projects", json!({})).await.assert_status(StatusCode::UNAUTHORIZED);
    let projects =
        |r: TestResponse| r.json::<Value>()["result"]["structuredContent"]["projects"].as_array().unwrap().len();
    let response = client
        .post_with_headers(
            "/mcp",
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_projects","_meta":{
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}
            }}}),
            vec![
                ("authorization".into(), format!("Bearer {token}")),
                ("mcp-protocol-version".into(), "2026-07-28".into()),
                ("mcp-method".into(), "tools/call".into()),
                ("mcp-name".into(), "list_projects".into()),
            ],
        )
        .await;
    response.assert_status_success();
    assert_eq!(projects(response), 1);
    let team = app.teams.create("Analysts")?;
    app.teams.patch(&team, Some("Analysts"), Some(&["user".into()]), Some(&AccessScope::All), None)?;
    assert_eq!(projects(tool(&client, "/mcp", token, "list_projects", json!({})).await), 2);
    app.users.patch("user", Some(UserRole::User), Some(&[]))?;
    let mut project = app.projects.get("private-project")?;
    project.visibility = ProjectVisibility::Unlisted;
    app.projects.patch(&project.id, None, Some(project.visibility), None, None)?;
    assert_eq!(projects(tool(&client, "/mcp", token, "list_projects", json!({})).await), 1);
    app.events_conn()?.execute(
        "insert into events (entity_id, visitor_group_id, event, created_at, path, properties, referrer)
         values ('entity-1', 'visitor', 'pageview', '2026-01-01T12:00:00Z', '/included', null, null),
                ('entity-1', 'visitor', 'pageview', '2026-01-01T13:00:00Z', '/excluded', null, 'Unknown'),
                ('entity-1', 'visitor', 'pageview', '2026-01-01T14:00:00Z', '/included', null, null),
                ('entity-1', 'visitor', 'signup', '2026-01-01T15:00:00Z', '/included', map(['plan'], ['pro']), null),
                ('entity-1', 'visitor', 'download', '2026-01-01T16:00:00Z', '/excluded', null, null)",
        [],
    )?;
    let funnel_path = "/api/internal/projects/private-project/funnels";
    let admin = vec![("cookie".into(), login(&client, "admin", "admin").await)];
    let funnel = json!({"name":"Signup","steps":[
        {"type":"pageview","value":"/included"},
        {"type":"pageview","value":"/included"},
        {"type":"event","value":"signup"},
        {"type":"event","value":"download"},
        {"type":"event","value":"signup"}
    ]});
    client.post_with_headers(funnel_path, funnel.clone(), admin.clone()).await.assert_status(StatusCode::CREATED);
    let list_args = json!({"project_id": "private-project"});
    let saved = tool(&client, "/mcp", token, "list_funnels", list_args.clone()).await.json::<Value>();
    let saved = &saved["result"]["structuredContent"]["funnels"][0];
    assert_eq!(saved["name"], funnel["name"]);
    assert_eq!(saved["steps"], funnel["steps"]);
    let funnel_id = saved["id"].as_i64().unwrap();
    let other_project = "/api/internal/projects/public-project";
    let other_funnel = format!("{other_project}/funnels/{funnel_id}");
    client.put_with_headers(&other_funnel, funnel.clone(), admin.clone()).await.assert_status(StatusCode::NOT_FOUND);
    client.delete_with_headers(&other_funnel, admin.clone()).await.assert_status(StatusCode::NOT_FOUND);
    client
        .post(&format!("{other_project}/reports/funnels/{funnel_id}"), json!({"range":"today"}))
        .await
        .assert_status(StatusCode::NOT_FOUND);
    let viewer = vec![("cookie".into(), login(&client, "user", "user").await)];
    client
        .post_with_headers(&format!("{other_project}/funnels"), funnel.clone(), viewer)
        .await
        .assert_status(StatusCode::FORBIDDEN);
    let funnel_args = json!({
        "project_id":"private-project","funnel_id":funnel_id,
        "range":{"start":"2026-01-01","end":"2026-01-02"},
        "filters":[{"dimension":"path","filterType":"equal","value":"/included"}]
    });
    let expected = client
        .post(&format!("/api/internal/projects/private-project/reports/funnels/{funnel_id}"), funnel_args.clone())
        .await;
    expected.assert_status_success();
    let result = tool(&client, "/mcp", token, "get_funnel", funnel_args.clone()).await.json::<Value>();
    let data = &result["result"]["structuredContent"];
    assert_eq!(data["counts"], json!([null, null, null, null, null]));
    assert_eq!(*data, expected.json::<Value>());
    app.events_conn()?.execute(
        "insert into events (entity_id, visitor_group_id, event, created_at, path)
         select 'entity-1', i::varchar, event, created_at::timestamp, path
         from (values
           ('pageview', '2026-01-02T10:00:00Z', '/included', 0, 12),
           ('pageview', '2026-01-02T11:01:00Z', '/included', 7, 12),
           ('pageview', '2026-01-02T12:00:00Z', '/included', 0, 7),
           ('pageview', '2026-01-02T12:59:00Z', '/included', 0, 7),
           ('signup', '2026-01-02T13:00:00Z', '/other', 0, 6),
           ('download', '2026-01-02T13:01:00Z', '/other', 0, 6)
         ) steps(event, created_at, path, first_group, end_group) cross join range(12) visitors(i)
         where i >= first_group and i < end_group",
        [],
    )?;
    let mut partial = funnel_args.clone();
    partial["range"] = json!({"start":"2026-01-02","end":"2026-01-03"});
    let result = tool(&client, "/mcp", token, "get_funnel", partial).await.json::<Value>();
    assert_eq!(result["result"]["structuredContent"]["counts"], json!([12, 7, null, null, null]));

    app.events_conn()?.execute(
        "insert into events (entity_id, visitor_group_id, event, created_at, fqdn, path)
         select 'entity-1', cohort || group_idx::varchar, 'pageview', created_at::timestamp, 'example.com', path
         from (values
            ('a', '2026-01-03T12:00:00Z', '/start'),
            ('a', '2026-01-03T12:05:00Z', '/next'),
            ('a', '2026-01-03T12:35:00Z', '/start'),
            ('a', '2026-01-03T13:05:00Z', '/finish'),
            ('a', '2026-01-03T13:40:00Z', '/later'),
            ('b', '2026-01-03T12:00:00Z', '/start'),
            ('b', '2026-01-03T12:31:00Z', '/next'),
            ('c', '2026-01-03T23:59:00Z', '/start'),
            ('c', '2026-01-04T00:01:00Z', '/next')
         ) events(cohort, created_at, path) cross join range(5) groups(group_idx)
         union all
         select 'entity-1', 'repeat-visitor', 'pageview',
             timestamp '2026-01-03T12:00:00Z' + hour_idx * interval '1 hour' + minutes * interval '1 minute',
             'example.com', path
         from range(6) hours(hour_idx) cross join (values (0, '/start'), (1, '/rare')) event(minutes, path)",
        [],
    )?;
    let journey_args = json!({
        "project_id":"private-project","startPath":"/start",
        "range":{"start":"2026-01-03","end":"2026-01-04"},
        "filters":[{"dimension":"path","filterType":"equal","value":"/start"}]
    });
    let result = tool(&client, "/mcp", token, "get_journey", journey_args.clone()).await.json::<Value>();
    let data = &result["result"]["structuredContent"];
    assert_eq!(
        *data,
        json!({"totalSessions":15,"truncated":false,"paths":[
            {"pages":[],"sessions":10},
            {"pages":["example.com/next","example.com/start"],"sessions":5}
        ]})
    );
    let args = json!({"project_id":"private-project","ranges":[{"start":"2026-01-01","end":"2026-01-02"}],
        "filters":[{"dimension":"path","filterType":"equal","value":"/included"}],"interval":"hour","metric":"views","dimension":"path"});
    for (name, path) in [
        ("get_stats", "stats"),
        ("get_timeseries", "timeseries"),
        ("get_breakdown", "breakdowns"),
        ("get_custom_events", "custom-events"),
    ] {
        let expected =
            client.post(&format!("/api/internal/projects/private-project/reports/{path}"), args.clone()).await;
        expected.assert_status_success();
        let response = tool(&client, "/mcp", token, name, args.clone()).await;
        let body = response.json::<Value>();
        let data = &body["result"]["structuredContent"];
        if name == "get_stats" {
            assert_eq!(
                data["reports"][0]["range"],
                json!({"start":"2026-01-01T00:00:00Z","end":"2026-01-02T00:00:00Z"})
            );
        }
        if name == "get_custom_events" {
            assert_eq!(data["reports"][0]["rows"], json!([{"name":"signup","completions":1,"uniques":1}]));
            let mut props = args.clone();
            props["event"] = data["reports"][0]["rows"][0]["name"].clone();
            props["dimension"] = json!("property");
            let keys = tool(&client, "/mcp", token, "get_breakdown", props.clone()).await.json::<Value>();
            assert_eq!(keys["result"]["structuredContent"]["reports"][0][0]["dimensionValue"], "plan");
            props["propertyKey"] = json!("plan");
            let values = tool(&client, "/mcp", token, "get_breakdown", props).await.json::<Value>();
            assert_eq!(values["result"]["structuredContent"]["reports"][0][0]["dimensionValue"], "pro");
        }
        assert_eq!(*data, expected.json::<Value>());
    }
    let mut limited = args.clone();
    limited["filters"] = json!([]);
    limited["limit"] = json!(1);
    let path = "/api/internal/projects/private-project/reports/breakdowns";
    let expected = client.post(path, limited.clone()).await;
    expected.assert_status_success();
    let response = tool(&client, "/mcp", token, "get_breakdown", limited.clone()).await.json::<Value>();
    let data = &response["result"]["structuredContent"];
    assert_eq!(*data, expected.json::<Value>());
    assert_eq!(data["reports"][0].as_array().unwrap().len(), 1);
    assert_eq!(data["reports"][0][0]["dimensionValue"], "/included");
    assert_eq!(data["truncated"], json!([true]));
    assert!(!data.as_object().unwrap().contains_key("resolvedRanges"));

    let mut referrers = limited.clone();
    referrers["dimension"] = json!("referrer");
    referrers["limit"] = json!(2);
    let result = tool(&client, "/mcp", token, "get_breakdown", referrers.clone()).await.json::<Value>();
    let data = &result["result"]["structuredContent"];
    assert_eq!(data["truncated"], json!([false]));
    let rows = data["reports"][0].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["dimensionValue"], Value::Null);
    assert_eq!(rows[0]["displayName"], "Unknown");
    assert_eq!(rows[0]["value"].as_f64(), Some(2.0));
    assert_eq!(rows[1]["dimensionValue"], "Unknown");
    referrers["filters"] = json!([{"dimension":"referrer","filterType":"is_null"}]);
    let result = tool(&client, "/mcp", token, "get_stats", referrers).await.json::<Value>();
    assert_eq!(result["result"]["structuredContent"]["reports"][0]["totalViews"].as_f64(), rows[0]["value"].as_f64());

    let mut comparison = limited.clone();
    comparison["ranges"].as_array_mut().unwrap().push(json!({
        "start": "2026-01-01T13:00:00Z",
        "end": "2026-01-01T14:00:00Z",
    }));
    let result = tool(&client, "/mcp", token, "get_breakdown", comparison).await.json::<Value>();
    let data = &result["result"]["structuredContent"];
    assert_eq!(data["reports"][0].as_array().unwrap().len(), 2);
    assert_eq!(data["truncated"], json!([false, false]));

    limited["limit"] = json!(2);
    let expected = client.post(path, limited.clone()).await;
    expected.assert_status_success();
    assert_eq!(expected.json::<Value>()["reports"][0][0]["dimensionValue"], "/excluded");
    let ranked = tool(&client, "/mcp", token, "get_breakdown", limited.clone()).await.json::<Value>();
    assert_eq!(ranked["result"]["structuredContent"]["reports"][0][0]["dimensionValue"], "/included");

    limited["limit"] = json!(0);
    client.post(path, limited.clone()).await.assert_status(StatusCode::BAD_REQUEST);
    let response = tool(&client, "/mcp", token, "get_breakdown", limited).await.json::<Value>();
    assert_eq!(response["result"]["isError"], true);

    let mut invalid_filter = args.clone();
    invalid_filter["filters"] = json!([{"dimension":"path","filterType":"equal"}]);
    client.post(path, invalid_filter.clone()).await.assert_status(StatusCode::BAD_REQUEST);
    let response = tool(&client, "/mcp", token, "get_breakdown", invalid_filter).await.json::<Value>();
    assert_eq!(response["result"]["content"][0]["text"], "Invalid report input");

    for (field, invalid) in [("start", "2026-02-30"), ("end", "2026-01-02T00:00:00")] {
        let mut invalid_range = args.clone();
        invalid_range["ranges"][0][field] = json!(invalid);
        let response = tool(&client, "/mcp", token, "get_stats", invalid_range).await.json::<Value>();
        let message = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(message.starts_with(&format!("Invalid range {field}.")), "{message}");
        assert!(message.contains("YYYY-MM-DD") && message.contains("RFC 3339"), "{message}");
    }

    let mut display = app.project_settings.get("private-project")?;
    display.dimension_display_overrides.insert("path".into(), DisplayOverride::Hide);
    app.project_settings.update(&display)?;
    let hidden = tool(&client, "/mcp", token, "get_breakdown", args.clone()).await.json::<Value>();
    assert_eq!(hidden["result"]["isError"], true);
    client
        .post("/api/internal/projects/private-project/reports/breakdowns", args.clone())
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    let mut too_long = args;
    too_long["ranges"][0]["end"] = json!("2026-02-01T00:00:00Z");
    let result = tool(&client, "/mcp", token, "get_stats", too_long.clone()).await.json::<Value>();
    assert_eq!(result["result"]["isError"], true);
    assert_eq!(result["result"]["_meta"]["maxRangeDays"], 7);
    let response = client.post("/api/internal/projects/private-project/reports/stats", too_long).await;
    response.assert_status(StatusCode::BAD_REQUEST);
    assert_eq!(response.json::<Value>()["error"], "report_range_too_long");
    app.projects.patch(&project.id, None, Some(ProjectVisibility::Private), None, None)?;
    for (name, args) in [("list_funnels", list_args), ("get_funnel", funnel_args), ("get_journey", journey_args)] {
        let denied = tool(&client, "/mcp", token, name, args).await.json::<Value>();
        assert_eq!(denied["result"]["isError"], true);
    }
    let mut renamed = funnel;
    renamed["name"] = json!("Account signup");
    let editor_path = format!("{funnel_path}/{funnel_id}");
    client.put_with_headers(&editor_path, renamed, admin.clone()).await.assert_status(StatusCode::NO_CONTENT);
    let saved = client.get_with_headers(funnel_path, admin.clone()).await.json::<Value>();
    assert_eq!(saved["funnels"][0]["name"], "Account signup");
    client.delete_with_headers(&editor_path, admin.clone()).await.assert_status(StatusCode::NO_CONTENT);
    let saved = client.get_with_headers(funnel_path, admin).await.json::<Value>();
    assert_eq!(saved["funnels"], json!([]));
    let denied =
        tool(&client, "/mcp", token, "get_custom_events", json!({"project_id": project.id, "ranges": ["today"]}))
            .await
            .json::<Value>();
    assert_eq!(denied["result"]["isError"], true);
    app.users.patch("user", Some(UserRole::Admin), Some(&[]))?;
    assert_eq!(projects(tool(&client, "/mcp", token, "list_projects", json!({})).await), 2);
    app.users.delete("user")?;
    app.users.create("user", "replacement", UserRole::Admin)?;
    tool(&client, "/mcp", token, "list_projects", json!({})).await.assert_status(StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn report_presets_share_range_resolution() -> Result<()> {
    use jiff::{SignedDuration, Timestamp};

    let dir = tempfile::tempdir()?;
    let mut config = Config::default();
    config.data_dir = dir.path().to_str().unwrap().into();
    config.mcp.enabled = true;
    config.limits.report_max_range_days = 7;
    let app = Liwan::try_new(config)?;
    app.seed_database(0)?;
    let client = mcp_client(app.clone());
    let token = &connect(&client, dir.path(), "user", RESOURCE).await?;
    let now = Timestamp::from_second(Timestamp::now().as_second())?;
    let start = now - SignedDuration::from_hours(48);
    let all_time = json!({"ranges":[{"start":"first_event","end":now.to_string()}]});
    let path = "/api/internal/projects/public-project/reports/stats";
    let empty = client.post(path, all_time.clone()).await;
    empty.assert_status_success();
    assert!(empty.json::<Value>()["reports"][0]["range"].is_null());
    let conn = app.events_conn()?;
    for timestamp in [start, now - SignedDuration::from_hours(1)] {
        conn.execute(
            "insert into events (entity_id, visitor_group_id, event, created_at)
             values ('entity-1', 'visitor', 'pageview', ?)",
            [timestamp.to_string()],
        )?;
    }

    for preset in ["all_time", "last_7_days"] {
        let result =
            tool(&client, "/mcp", token, "get_stats", json!({"project_id":"public-project","ranges":[preset]}))
                .await
                .json::<Value>();
        let report = &result["result"]["structuredContent"]["reports"][0];
        assert_eq!(report["totalViews"], 2);
        assert_eq!(report["uniqueVisitors"], 1);
        if preset == "all_time" {
            assert_eq!(report["range"]["start"], start.to_string());
        }
    }

    let reports = json!({
        "project_id": "public-project",
        "ranges": [{"start": "first_event", "end": start.to_string()}, "all_time", "last_7_days"],
        "interval": "day", "metric": "views", "dimension": "path", "filters": [],
    });
    for (name, path) in
        [("get_timeseries", "timeseries"), ("get_breakdown", "breakdowns"), ("get_custom_events", "custom-events")]
    {
        let expected =
            client.post(&format!("/api/internal/projects/public-project/reports/{path}"), reports.clone()).await;
        expected.assert_status_success();
        let response = tool(&client, "/mcp", token, name, reports.clone()).await.json::<Value>();
        let expected = expected.json::<Value>();
        for data in [&expected, &response["result"]["structuredContent"]] {
            assert!(data["resolvedRanges"][0].is_null());
            assert_eq!(data["resolvedRanges"][1]["start"], start.to_string());
            assert!(data["resolvedRanges"][2]["end"].as_str().is_some());
            let ranges = data["reports"].as_array().unwrap();
            assert_eq!(ranges.len(), 3);
            if name == "get_custom_events" {
                assert_eq!(ranges[0], json!({"rows":[],"truncated":false}));
                continue;
            }
            assert_eq!(ranges[0], json!([]));
            for rows in &ranges[1..] {
                assert_eq!(rows.as_array().unwrap().iter().map(|row| row["value"].as_f64().unwrap()).sum::<f64>(), 2.0);
            }
        }
    }
    let dashboard = client.post(path, all_time.clone()).await;
    dashboard.assert_status_success();
    let dashboard = dashboard.json::<Value>();
    assert_eq!(dashboard["reports"][0]["range"], json!({ "start": start.to_string(), "end": now.to_string() }));
    let mut args = all_time;
    args["project_id"] = json!("public-project");
    let result = tool(&client, "/mcp", token, "get_stats", args).await.json::<Value>();
    assert_eq!(result["result"]["structuredContent"], dashboard);

    let args = json!({
        "project_id": "public-project",
        "timezone": "Europe/Berlin",
        "ranges": [
            "yesterday",
            {"start": "-1d", "end": "today"},
            {"start": "-2d", "end": "-1d"},
            {"start": (start - SignedDuration::from_hours(1)).to_string(), "end": "first_event"},
        ],
    });
    let result = tool(&client, "/mcp", token, "get_stats", args).await.json::<Value>();
    let reports = &result["result"]["structuredContent"]["reports"];
    assert!(reports[0]["range"]["start"].is_string());
    assert_eq!(reports[0], reports[1]);
    assert_eq!(reports[2]["range"]["end"], reports[1]["range"]["start"]);
    assert_eq!(reports[3]["range"]["end"], start.to_string());

    conn.execute(
        "insert into events (entity_id, visitor_group_id, event, created_at)
         values ('entity-1', 'earlier-visitor', 'pageview', ?)",
        [(now - SignedDuration::from_hours(8 * 24)).to_string()],
    )?;
    let args = json!({
        "project_id":"public-project", "ranges":["all_time"], "metric":"views", "interval":"day", "dimension":"path",
    });
    for name in ["get_stats", "get_timeseries", "get_breakdown"] {
        let result = tool(&client, "/mcp", token, name, args.clone()).await.json::<Value>();
        assert_eq!(result["result"]["_meta"]["error"], "report_range_too_long");
    }
    Ok(())
}

#[tokio::test]
async fn lists_all_discoverable_projects() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut config = Config::default();
    config.data_dir = dir.path().to_str().unwrap().into();
    config.mcp.enabled = true;
    let app = Liwan::try_new(config)?;
    app.users.create("user", "test-password", UserRole::User)?;
    let db = rusqlite::Connection::open(dir.path().join("liwan-app.sqlite"))?;
    db.execute(
        "with recursive numbers(n) as (values (1) union all select n + 1 from numbers where n < 201)
         insert into projects (id, display_name, visibility)
         select printf('project-%03d', n), printf('Project %d', n),
                case when n % 2 = 1 then 'public' else 'private' end
         from numbers",
        [],
    )?;
    let client = mcp_client(app);
    let token = &connect(&client, dir.path(), "test-password", RESOURCE).await?;
    let response = tool(&client, "/mcp", token, "list_projects", json!({})).await.json::<Value>();
    let projects: Vec<_> = (1..=201)
        .step_by(2)
        .map(|n| json!({"id": format!("project-{n:03}"), "displayName": format!("Project {n}")}))
        .collect();
    assert_eq!(response["result"]["structuredContent"], json!({ "projects": projects }));
    Ok(())
}

#[tokio::test]
async fn stateless_discovery_under_base_path() -> Result<()> {
    let mut config = Config::default();
    config.base_url = "https://example.com/liwan".into();
    config.mcp.enabled = true;
    let client = mcp_client(Liwan::new_memory(config)?);
    let resource = client.get("/.well-known/oauth-protected-resource/liwan/mcp").await.json::<Value>();
    assert_eq!(resource["resource"], "https://example.com/liwan/mcp");
    let server = client.get("/.well-known/oauth-authorization-server/liwan").await.json::<Value>();
    assert_eq!(server["authorization_endpoint"], "https://example.com/liwan/oauth/authorize");
    let path = "/liwan/mcp";
    let init = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"reader","version":"1"}}});
    let handshake = client.post(path, init.clone()).await.json::<Value>();
    assert_eq!(handshake["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(handshake["result"]["serverInfo"]["icons"][0]["src"], "https://liwan.dev/favicon.svg");
    assert_eq!(handshake["result"]["resultType"], "complete");
    client
        .post_with_headers(path, init.clone(), vec![("origin".into(), "https://other.example".into())])
        .await
        .assert_status(StatusCode::FORBIDDEN);
    client
        .post_with_headers(path, init.clone(), vec![("mcp-protocol-version".into(), "2025-03-26".into())])
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    client
        .post_with_headers(path, init.clone(), vec![("accept".into(), "text/event-stream, application/json".into())])
        .await
        .assert_header("content-type", "text/event-stream");
    client
        .post_with_headers(path, init, vec![("accept".into(), "text/event-stream;q=0, application/json".into())])
        .await
        .assert_header("content-type", "application/json");
    client
        .post(path, json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await
        .assert_status(StatusCode::ACCEPTED);
    for (body, code) in [
        ("{", -32700),
        (r#"{"jsonrpc":"2.0","id":null,"method":"notifications/initialized"}"#, -32600),
        (r#"{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}"#, -32600),
    ] {
        let response = client.post_raw(path, "application/json", body).await;
        response.assert_status(StatusCode::BAD_REQUEST);
        assert_eq!(response.json::<Value>()["error"]["code"], code, "{body}");
    }
    let tools = client.post(path, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).await.json::<Value>();
    let tools = tools["result"]["tools"].as_array().unwrap();
    for (name, property) in [
        ("list_projects", "projects"),
        ("get_stats", "reports"),
        ("get_timeseries", "reports"),
        ("get_breakdown", "reports"),
        ("get_custom_events", "reports"),
        ("list_funnels", "funnels"),
        ("get_funnel", "counts"),
        ("get_journey", "paths"),
    ] {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        assert_eq!(tool["outputSchema"]["type"], "object");
        assert_eq!(tool["outputSchema"]["properties"][property]["type"], "array");
        assert!(tool["inputSchema"].get("$defs").is_none());
        assert!(tool["outputSchema"].get("$defs").is_none());
    }
    let unauth = tool(&client, path, "liw_invalid", "list_projects", json!({})).await;
    unauth.assert_status(StatusCode::UNAUTHORIZED);
    assert!(unauth.header("www-authenticate").to_str()?.contains("/.well-known/oauth-protected-resource/liwan/mcp"));
    Ok(())
}

#[tokio::test]
async fn modern_mcp_uses_per_request_metadata() -> Result<()> {
    let mut config = Config::default();
    config.mcp.enabled = true;
    let client = mcp_client(Liwan::new_memory(config)?);
    let request = |method: &str, version: &str| {
        json!({"jsonrpc":"2.0","id":1,"method":method,"params":{"_meta":{
            "io.modelcontextprotocol/protocolVersion":version,
            "io.modelcontextprotocol/clientCapabilities":{}
        }}})
    };
    let headers = |method: &str, version: &str| {
        vec![("mcp-protocol-version".into(), version.into()), ("mcp-method".into(), method.into())]
    };
    let version = "2026-07-28";
    let discover = "server/discover";
    let response =
        client.post_with_headers("/mcp", request(discover, version), headers(discover, version)).await.json::<Value>();
    assert_eq!(response["result"]["supportedVersions"], json!([version, "2025-11-25"]));
    assert_eq!(response["result"]["resultType"], "complete");
    assert_eq!(response["result"]["ttlMs"], 300_000);
    assert_eq!(response["result"]["cacheScope"], "public");
    assert_eq!(
        response["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["icons"][0],
        json!({"src":"https://liwan.dev/favicon.svg","mimeType":"image/svg+xml","sizes":["any"]})
    );
    let response = client
        .post_with_headers("/mcp", request("tools/list", version), headers("tools/list", version))
        .await
        .json::<Value>();
    assert_eq!(response["result"]["tools"].as_array().unwrap().len(), 8);
    assert_eq!(response["result"]["ttlMs"], 300_000);
    assert_eq!(response["result"]["cacheScope"], "public");

    let unsupported = "2027-01-01";
    let response =
        client.post_with_headers("/mcp", request(discover, unsupported), headers(discover, unsupported)).await;
    response.assert_status(StatusCode::BAD_REQUEST);
    assert_eq!(response.json::<Value>()["error"]["data"]["supported"], json!([version, "2025-11-25"]));
    let response = client.post_with_headers("/mcp", request(discover, version), headers("tools/list", version)).await;
    response.assert_status(StatusCode::BAD_REQUEST);
    assert_eq!(response.json::<Value>()["error"]["code"], -32020);
    let response = client.post_with_headers("/mcp", request("unknown", version), headers("unknown", version)).await;
    response.assert_status(StatusCode::NOT_FOUND);
    assert_eq!(response.json::<Value>()["error"]["code"], -32601);
    Ok(())
}

#[tokio::test]
async fn disable_and_reenable_preserves_grants() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut config = Config::default();
    config.data_dir = dir.path().to_str().unwrap().into();
    config.mcp.enabled = true;
    let token = &{
        let app = Liwan::try_new(config.clone())?;
        app.seed_database(0)?;
        connect(&mcp_client(app), dir.path(), "user", RESOURCE).await?
    };
    config.mcp.enabled = false;
    {
        let client = mcp_client(Liwan::try_new(config.clone())?);
        client.get("/.well-known/oauth-authorization-server").await.assert_status(StatusCode::NOT_FOUND);
        client.get("/oauth/authorize").await.assert_status(StatusCode::NOT_FOUND);
        tool(&client, "/mcp", token, "list_projects", json!({})).await.assert_status(StatusCode::METHOD_NOT_ALLOWED);
        login(&client, "user", "user").await;
    }
    config.mcp.enabled = true;
    let client = mcp_client(Liwan::try_new(config)?);
    let result = tool(&client, "/mcp", token, "list_projects", json!({})).await.json::<Value>();
    assert!(result["result"]["structuredContent"]["projects"].is_array());
    Ok(())
}

#[tokio::test]
async fn consent_code_rotation_and_revocation() -> Result<()> {
    for renew in [false, true] {
        verify_connection_lifecycle(renew).await?;
    }
    Ok(())
}

async fn verify_connection_lifecycle(renew: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut config = Config::default();
    config.data_dir = dir.path().to_str().unwrap().into();
    config.mcp.enabled = true;
    config.session_auto_renew = renew;
    let app = Liwan::try_new(config.clone())?;
    app.seed_database(0)?;
    let client = mcp_client(app.clone());
    let cookie = login(&client, "user", "user").await;
    let malformed = client.post_form("/oauth/token", &[("grant_type", "authorization_code")]).await;
    malformed.assert_status(StatusCode::BAD_REQUEST);
    malformed.assert_json(&json!({"error":"invalid_request"}));
    let headers = vec![("cookie".into(), cookie), ("origin".into(), "http://localhost:9042".into())];
    let db = rusqlite::Connection::open(dir.path().join("liwan-app.sqlite"))?;
    let (client_id, redirect, resource) = (CLIENT_ID, REDIRECT, RESOURCE);
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let request = consent_request(&challenge);
    client.post(CONSENT_PATH, request.clone()).await.assert_status(StatusCode::UNAUTHORIZED);
    let mut invalid = request.clone();
    invalid["resource"] = json!("https://other.example/mcp");
    client.post_with_headers(CONSENT_PATH, invalid, headers.clone()).await.assert_status(StatusCode::BAD_REQUEST);
    let mut unreachable = request;
    unreachable["clientId"] = json!("https://127.0.0.1/client.json");
    client.post_with_headers(CONSENT_PATH, unreachable, headers.clone()).await.assert_status(StatusCode::BAD_REQUEST);
    let consent = insert_pending_consent(dir.path(), &challenge, RESOURCE)?;
    for projects in [json!([]), json!(["private-project"]), json!(["missing-project"])] {
        client
            .post_with_headers(
                DECISION_PATH,
                json!({"consent":consent,"allow":true,"projects":projects}),
                headers.clone(),
            )
            .await
            .assert_status(StatusCode::BAD_REQUEST);
    }
    let decision = json!({"consent":consent,"allow":true,"projects":["public-project"]});
    let approved = client.post_with_headers(DECISION_PATH, decision.clone(), headers.clone()).await;
    approved.assert_status_success();
    client.post_with_headers(DECISION_PATH, decision, headers.clone()).await.assert_status(StatusCode::BAD_REQUEST);
    let callback = url::Url::parse(approved.json::<Value>()["redirect"].as_str().unwrap())?;
    let params = callback.query_pairs().collect::<std::collections::HashMap<_, _>>();
    assert_eq!(params["state"], "state");
    assert_eq!(params["iss"], "http://localhost:9042");
    let mut exchange = [
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", params["code"].as_ref()),
        ("code_verifier", verifier.secret()),
        ("redirect_uri", "https://wrong.example"),
        ("resource", resource),
    ];
    client.post_form("/oauth/token", &exchange).await.assert_json(&json!({"error":"invalid_grant"}));
    exchange[4].1 = redirect;
    exchange[3].1 = "wrong";
    client.post_form("/oauth/token", &exchange).await.assert_json(&json!({"error":"invalid_grant"}));
    exchange[3].1 = verifier.secret();
    let tokens = client.post_form("/oauth/token", &exchange).await.json::<Value>();
    client.post_form("/oauth/token", &exchange).await.assert_json(&json!({"error":"invalid_grant"}));
    let refresh_token = tokens["refresh_token"].as_str().unwrap();
    assert!(refresh_token.starts_with("liw_r_"));
    let refresh = [("grant_type", "refresh_token"), ("client_id", client_id), ("refresh_token", refresh_token)];
    let old = tokens["access_token"].as_str().unwrap();
    assert!(old.starts_with("liw_s_"));
    tool(&client, "/mcp", old, "list_projects", json!({})).await.assert_status_success();
    app.users.patch("user", Some(UserRole::Admin), Some(&[]))?;
    drop(app);
    drop(client);
    config.mcp.allowed_client_ids = Some(vec![]);
    let denied = mcp_client(Liwan::try_new(config.clone())?);
    tool(&denied, "/mcp", old, "list_projects", json!({})).await.assert_status(StatusCode::UNAUTHORIZED);
    denied.post_form("/oauth/token", &refresh).await.assert_json(&json!({"error":"invalid_client"}));
    drop(denied);
    config.mcp.allowed_client_ids = Some(vec![client_id.into()]);
    let client = mcp_client(Liwan::try_new(config)?);
    let now: i64 = db.query_row("select unixepoch()", [], |row| row.get(0))?;
    db.execute("update oauth_connections set access_expires=?1-1, expires=?1+86400", [now])?;
    tool(&client, "/mcp", old, "list_projects", json!({})).await.assert_status(StatusCode::UNAUTHORIZED);
    let new = client.post_form("/oauth/token", &refresh).await.json::<Value>();
    client.post_form("/oauth/token", &refresh).await.assert_json(&json!({"error":"invalid_grant"}));
    tool(&client, "/mcp", old, "list_projects", json!({})).await.assert_status(StatusCode::UNAUTHORIZED);
    let access = new["access_token"].as_str().unwrap();
    let list = tool(&client, "/mcp", access, "list_projects", json!({})).await.json::<Value>();
    assert_eq!(
        list["result"]["structuredContent"]["projects"],
        json!([{"id":"public-project","displayName":"Public Project"}])
    );
    let report = tool(
        &client,
        "/mcp",
        access,
        "get_stats",
        json!({"project_id":"private-project","ranges":[{"start":"2026-01-01T00:00:00Z","end":"2026-01-02T00:00:00Z"}],"filters":[]}),
    )
    .await
    .json::<Value>();
    assert_eq!(report["result"]["isError"], true);
    client
        .post_with_headers("/api/v1/events", json!({}), vec![("authorization".into(), format!("Bearer {access}"))])
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
    client
        .post_with_headers(
            "/mcp",
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_projects"}}),
            headers.clone(),
        )
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
    let rows = client.get_with_headers("/api/internal/me/connections", headers.clone()).await.json::<Value>();
    assert_eq!(rows[0]["name"], "Reader");
    assert_eq!(rows[0]["projects"], json!(["public-project"]));
    let expires = rows[0]["expires"].as_i64().unwrap();
    if renew {
        assert!(expires >= now + 30 * 24 * 60 * 60);
    } else {
        assert_eq!(expires, now + 24 * 60 * 60);
    }
    let id = rows[0]["id"].as_str().unwrap();
    client.delete_with_headers(&format!("/api/internal/me/connections/{id}"), headers).await.assert_status_success();
    tool(&client, "/mcp", access, "list_projects", json!({})).await.assert_status(StatusCode::UNAUTHORIZED);
    client
        .post_form("/oauth/token", &[refresh[0], refresh[1], ("refresh_token", new["refresh_token"].as_str().unwrap())])
        .await
        .assert_json(&json!({"error":"invalid_grant"}));
    Ok(())
}

fn mcp_client(app: std::sync::Arc<Liwan>) -> TestClient {
    TestClient::new(app, common::events().0)
}

async fn login(client: &TestClient, username: &str, password: &str) -> String {
    common::cookie_header(&common::login(client, username, password).await)
}

// Start after client metadata discovery so the HTTP integration tests do not depend on external DNS or HTTPS.
fn insert_pending_consent(
    directory: &std::path::Path,
    challenge: &PkceCodeChallenge,
    resource: &str,
) -> Result<String> {
    let db = rusqlite::Connection::open(directory.join("liwan-app.sqlite"))?;
    let consent = challenge.as_str();
    db.execute(
        "insert into oauth_connections
         (id, username, name, client_id, redirect_uri, resource, challenge, state, projects, permission, consent_hash, expires)
         values (?, 'user', 'Reader', ?, ?, ?, ?, 'state', '\"all\"', 'project:read', ?, unixepoch()+600)",
        rusqlite::params![consent, CLIENT_ID, REDIRECT, resource, challenge.as_str(), blake3::hash(consent.as_bytes()).to_hex().as_str()],
    )?;
    Ok(consent.to_owned())
}
