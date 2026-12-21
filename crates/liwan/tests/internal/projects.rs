use crate::common;
use anyhow::Result;
use http::StatusCode;
use jiff::{SignedDuration, Timestamp};
use liwan::app::models::{DisplayOverride, ProjectVisibility};
use serde_json::json;

#[tokio::test]
async fn live_visitors_use_their_latest_pageview() -> Result<()> {
    let mut config = liwan::config::Config::default();
    config.limits.report_max_dimension_results = 1;
    let app = liwan::app::Liwan::new_memory(config)?;
    let (queues, _receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.seed_database(0)?;
    let conn = app.events_conn()?;
    for (entity, visitor, event, minutes, path) in [
        ("entity-1", "a", "pageview", 4, "/first"),
        ("entity-1", "a", "pageview", 2, "/latest"),
        ("entity-1", "a", "signup", 1, "/event"),
        ("entity-1", "custom-only", "signup", 1, "/event"),
        ("entity-1", "b", "pageview", 1, "/latest"),
        ("entity-1", "c", "pageview", 3, "/other"),
        ("entity-1", "old", "pageview", 6, "/old"),
        ("entity-1", "future", "pageview", -1, "/future"),
        ("other-entity", "external", "pageview", 1, "/external"),
    ] {
        let date = Timestamp::now() - SignedDuration::from_mins(minutes);
        conn.execute(
            "insert into events (entity_id, visitor_group_id, event, created_at, fqdn, path) values (?, ?, ?, ?, 'example.com', ?)",
            duckdb::params![entity, visitor, event, date.to_string(), path],
        )?;
    }
    let path = "/api/internal/projects/public-project/current-visitors";
    let response = client.get(path).await;
    response.assert_status_success();
    response.assert_header("cache-control", "private, no-store");
    response.assert_json(&json!({ "count": 3 }));

    let pages_path = format!("{path}?pages=true");
    let response = client.get(&pages_path).await;
    response.assert_status_success();
    response.assert_json(&json!({
        "count": 3,
        "pages": [
            { "page": "example.com/latest", "visitors": 2 },
            { "page": "example.com/other", "visitors": 1 }
        ]
    }));

    let mut settings = app.project_settings.get("public-project")?;
    settings.dimension_display_overrides.insert("url".into(), DisplayOverride::Hide);
    app.project_settings.update(&settings)?;
    let response = client.get(&pages_path).await;
    response.assert_status_success();
    response.assert_json(&json!({ "count": 3 }));

    client.get("/api/internal/projects/private-project/current-visitors").await.assert_status(StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn graph_preserves_partial_buckets() -> Result<()> {
    let app = common::app();
    let (queues, _receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.seed_database(0)?;
    for (time, visitor, seconds) in [
        ("08:39:59", "outside", 100),
        ("08:40:00", "a", 10),
        ("09:00:00", "a", 30),
        ("09:29:59", "b", 80),
        ("09:30:00", "a", 60),
        ("10:05:00", "a", 120),
        ("10:10:00", "outside", 100),
    ] {
        let date = format!("2025-01-01T{time}Z").parse::<Timestamp>()?;
        app.events_conn()?.execute(
            "insert into events (entity_id, visitor_group_id, event, created_at, exited_at) values ('entity-1', ?, 'pageview', ?, ?)",
            duckdb::params![visitor, date.to_string(), (date + SignedDuration::from_secs(seconds)).to_string()],
        )?;
    }
    for (metric, expected) in [
        ("views", json!([1.0, 3.0, 1.0])),
        ("unique_visitors", json!([1.0, 2.0, 1.0])),
        ("avg_time_on_site", json!([10.0, 170.0 / 3.0, 120.0])),
        ("bounce_rate", json!([1.0, 1.0, 1.0])),
    ] {
        let response = client
            .post(
                "/api/internal/projects/public-project/reports/timeseries",
                json!({
                    "ranges": [
                        { "start": "2026-01-01T10:10:00Z", "end": "2026-01-01T11:40:00Z" },
                        { "start": "2025-01-01T08:40:00Z", "end": "2025-01-01T10:10:00Z" },
                    ],
                    "filters": [], "metric": metric, "interval": "hour", "timezone": "UTC",
                }),
            )
            .await;
        response.assert_status_success();
        let body: serde_json::Value = response.json();
        let rows = body["reports"][1].as_array().unwrap();
        assert_eq!(json!(rows.iter().map(|row| &row["value"]).collect::<Vec<_>>()), expected, "{metric}");
        assert_eq!(rows[0]["binStart"], "2025-01-01T08:00:00Z");
        assert_eq!(rows[1]["binStart"], "2025-01-01T09:00:00Z");
        assert_eq!(rows[2]["binStart"], "2025-01-01T10:00:00Z");
        assert_eq!(body["reports"][0].as_array().unwrap().len(), 2);
    }

    Ok(())
}

#[tokio::test]
async fn reports_follow_range_order() -> Result<()> {
    let mut config = liwan::config::Config::default();
    config.limits.report_max_concurrency = 1;
    let app = liwan::app::Liwan::new_memory(config)?;
    let (queues, _receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.seed_database(0)?;

    for day in 1..=2 {
        let date = format!("2026-01-0{day}T12:00:00Z").parse::<Timestamp>()?;
        for (event, path, count) in
            [("signup", "/included", day), ("signup", "/excluded", 5), ("pageview", "/included", 5)]
        {
            for _ in 0..count {
                app.events_conn()?.execute(
                    "insert into events (entity_id, visitor_group_id, event, created_at, path) values (?, ?, ?, ?, ?)",
                    duckdb::params!["entity-1", "visitor", event, date.to_string(), path],
                )?;
            }
        }
    }

    // Reverse chronological order, followed by an empty range and an overlapping range.
    let ranges = json!([
        { "start": "2026-01-02T00:00:00Z", "end": "2026-01-03T00:00:00Z" },
        { "start": "2026-01-01T00:00:00Z", "end": "2026-01-02T00:00:00Z" },
        { "start": "2026-01-03T00:00:00Z", "end": "2026-01-04T00:00:00Z" },
        { "start": "2026-01-01T12:00:00Z", "end": "2026-01-02T13:00:00Z" },
    ]);
    for endpoint in ["stats", "timeseries", "breakdowns", "custom-events"] {
        let response = client
            .post(
                &format!("/api/internal/projects/public-project/reports/{endpoint}"),
                json!({
                    "ranges": ranges,
                    "filters": [{ "dimension": "path", "filterType": "equal", "value": "/included" }],
                    "event": "signup", "metric": "views", "dimension": "path", "interval": "day", "timezone": "UTC",
                }),
            )
            .await;
        response.assert_status_success();
        let body: serde_json::Value = response.json();
        let reports = body["reports"].as_array().expect("reports should be an array");
        assert_eq!(reports.len(), 4);
        for (report, expected) in reports.iter().zip([2.0, 1.0, 0.0, 3.0]) {
            let value = match endpoint {
                "stats" => report["totalViews"].as_f64().unwrap(),
                "timeseries" | "breakdowns" => {
                    report.as_array().unwrap().iter().filter_map(|row| row["value"].as_f64()).sum()
                }
                _ => report["rows"].as_array().unwrap().iter().filter_map(|row| row["completions"].as_f64()).sum(),
            };
            assert_eq!(value, expected, "{endpoint}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn range_limits_and_samples_are_independent() -> Result<()> {
    let mut config = liwan::config::Config::default();
    config.limits.report_max_dimension_results = 1;
    config.limits.report_min_bounce_rate_sessions = 2;
    config.limits.report_min_avg_time_on_site_samples = 2;
    let app = liwan::app::Liwan::new_memory(config)?;
    let (queues, _receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.seed_database(0)?;
    for (day, path, count, seconds) in
        [(1, "/a", 2, 20), (1, "/b", 3, 60), (2, "/a", 1, 100), (2, "/b", 2, 50), (3, "/a", 1, 10)]
    {
        let date = format!("2026-01-0{day}T12:00:00Z").parse::<Timestamp>()?;
        for _ in 0..count {
            app.events_conn()?.execute(
                "insert into events (entity_id, visitor_group_id, event, created_at, path, exited_at) values ('entity-1', 'visitor', 'pageview', ?, ?, ?)",
                duckdb::params![date.to_string(), path, (date + SignedDuration::from_secs(seconds)).to_string()],
            )?;
        }
    }
    for (day, event, count) in
        [(1, "signup", 3), (1, "download", 1), (1, "purchase", 1), (2, "signup", 1), (2, "download", 2)]
    {
        let date = format!("2026-01-0{day}T12:00:00Z").parse::<Timestamp>()?;
        for _ in 0..count {
            app.events_conn()?.execute(
                "insert into events (entity_id, visitor_group_id, event, created_at) values ('entity-1', 'visitor', ?, ?)",
                duckdb::params![event, date.to_string()],
            )?;
        }
    }
    let ranges = json!([
        { "start": "2026-01-01T00:00:00Z", "end": "2026-01-02T00:00:00Z" },
        { "start": "2026-01-02T00:00:00Z", "end": "2026-01-03T00:00:00Z" },
        { "start": "2026-01-03T00:00:00Z", "end": "2026-01-04T00:00:00Z" },
    ]);
    for (metric, expected) in [
        ("views", json!([[["/a", 2.0], ["/b", 3.0]], [["/a", 1.0], ["/b", 2.0]], [["/a", 1.0], ["/b", null]]])),
        ("bounce_rate", json!([[["/a", 1.0], ["/b", 1.0]], [["/a", null], ["/b", 1.0]], [["/a", null], ["/b", null]]])),
        ("avg_time_on_site", json!([[["/b", 60.0]], [["/b", 50.0]], [["/b", null]]])),
    ] {
        let response = client
            .post(
                "/api/internal/projects/public-project/reports/breakdowns",
                json!({ "ranges": ranges, "filters": [], "dimension": "path", "metric": metric }),
            )
            .await;
        response.assert_status_success();
        let body: serde_json::Value = response.json();
        let rows = body["reports"]
            .as_array()
            .unwrap()
            .iter()
            .map(|report| {
                report
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| json!([row["dimensionValue"], row["value"]]))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(json!(rows), expected, "{metric}");
    }
    let response = client
        .post("/api/internal/projects/public-project/reports/stats", json!({ "ranges": ranges, "filters": [] }))
        .await;
    response.assert_status_success();
    let body: serde_json::Value = response.json();
    assert_eq!(body["reports"][0]["bounceRate"], 1.0);
    assert_eq!(body["reports"][1]["avgTimeOnSite"], 200.0 / 3.0);
    assert!(body["reports"][2]["bounceRate"].is_null());
    assert!(body["reports"][2]["avgTimeOnSite"].is_null());

    let response = client
        .post("/api/internal/projects/public-project/reports/custom-events", json!({ "ranges": ranges, "filters": [] }))
        .await;
    response.assert_status_success();
    let body: serde_json::Value = response.json();
    assert_eq!(body["reports"][0]["rows"].as_array().unwrap().len(), 2);
    assert_eq!(body["reports"][0]["rows"][0]["completions"], 3);
    assert_eq!(body["reports"][0]["rows"][1]["completions"], 1);
    assert_eq!(body["reports"][0]["truncated"], true);
    assert_eq!(body["reports"][1]["rows"][0]["completions"], 2);
    assert_eq!(body["reports"][1]["rows"][1]["completions"], 1);
    assert_eq!(body["reports"][1]["truncated"], false);
    assert_eq!(body["reports"][2]["rows"].as_array().unwrap().len(), 2);
    assert!(body["reports"][2]["rows"][0]["completions"].is_null());
    assert!(body["reports"][2]["rows"][1]["completions"].is_null());
    assert_eq!(body["reports"][2]["truncated"], false);
    Ok(())
}

#[tokio::test]
async fn report_ranges_are_validated() -> Result<()> {
    let app = common::app();
    let (queues, _receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.seed_database(0)?;
    let valid = json!({ "start": "2026-01-01T00:00:00Z", "end": "2026-01-02T00:00:00Z" });
    for endpoint in ["stats", "timeseries", "breakdowns", "custom-events"] {
        for ranges in [
            json!([]),
            json!(vec![valid.clone(); 5]),
            json!([valid, { "start": "2026-01-02T00:00:00Z", "end": "2026-01-01T00:00:00Z" }]),
            json!([valid, { "start": "2000-01-01T00:00:00Z", "end": "2026-01-01T00:00:00Z" }]),
        ] {
            client.post(
                &format!("/api/internal/projects/public-project/reports/{endpoint}"),
                json!({ "ranges": ranges, "filters": [], "metric": "views", "dimension": "path", "interval": "day" }),
            ).await.assert_status(StatusCode::BAD_REQUEST);
        }
    }
    // Every range is subject to the graph's datapoint limit.
    client
        .post(
            "/api/internal/projects/public-project/reports/timeseries",
            json!({
                "ranges": [valid, { "start": "2025-01-01T00:00:00Z", "end": "2026-01-01T00:00:00Z" }],
                "filters": [], "metric": "views", "interval": "hour",
            }),
        )
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn report_date_overflow_is_rejected() -> Result<()> {
    let app = common::app();
    let (queues, _receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.projects.create(
        &liwan::app::models::Project {
            id: "public".into(),
            display_name: "Public".into(),
            visibility: ProjectVisibility::Public,
            secret: None,
        },
        &[],
    )?;

    let end = Timestamp::MAX;
    let start = end - SignedDuration::from_mins(30);
    for interval in ["hour", "day"] {
        client
            .post(
                "/api/internal/projects/public/reports/timeseries",
                json!({
                    "ranges": [{ "start": start, "end": end }],
                    "filters": [], "metric": "views", "interval": interval, "timezone": "UTC",
                }),
            )
            .await
            .assert_status(StatusCode::BAD_REQUEST);
    }
    Ok(())
}

#[tokio::test]
async fn test_dashboard() -> Result<()> {
    let app = common::app();
    let (tx, _rx) = common::events();
    let client = common::TestClient::new(app.clone(), tx);

    app.seed_database(100)?;

    let project_id = "public-project";
    let api_prefix = format!("/api/internal/projects/{project_id}/reports");
    let stats_path = format!("{api_prefix}/stats");
    let graph_path = format!("{api_prefix}/timeseries");
    let dimension_path = format!("{api_prefix}/breakdowns");

    let funnels = client.get("/api/internal/projects/public-project/funnels").await;
    funnels.assert_status_success();
    let funnels = funnels.json::<serde_json::Value>();
    let funnels = funnels["funnels"].as_array().unwrap();
    assert_eq!(funnels.len(), 2);
    for funnel in funnels {
        let report =
            client.post(&format!("{api_prefix}/funnels/{}", funnel["id"]), json!({"range":"last_30_days"})).await;
        report.assert_status_success();
        let report = report.json::<serde_json::Value>();
        let counts = report["counts"].as_array().unwrap();
        let started = counts.first().and_then(serde_json::Value::as_u64).unwrap();
        let completed = counts.last().and_then(serde_json::Value::as_u64).unwrap();
        assert!(completed > 0 && completed < started);
    }

    let start_date = (Timestamp::now() - SignedDuration::from_hours(8760)).to_string();
    let end_date = Timestamp::now().to_string();
    let ranges = json!([{ "start": start_date, "end": end_date }]);

    let stats_requests = [
        json!({"ranges": ranges,"filters":[]}),
        json!({"ranges": ranges,"filters":[{"dimension":"fqdn","filterType":"equal","value":"example.org"},{"dimension":"url","filterType":"equal","value":"example.org/contact"},{"dimension":"referrer","filterType":"equal","value":"liwan.dev"},{"dimension":"country","filterType":"equal","value":"AU"},{"dimension":"city","filterType":"equal","value":"Sydney"},{"dimension":"platform","filterType":"equal","value":"iOS"},{"dimension":"browser","filterType":"equal","value":"Safari"}]}),
    ];

    let graph_requests = [
        json!({"ranges": ranges,"metric":"views","interval":"day","timezone":"UTC","filters":[]}),
        json!({"ranges": ranges,"metric":"views","interval":"day","timezone":"UTC","filters":[{"dimension":"fqdn","filterType":"equal","value":"example.org"},{"dimension":"url","filterType":"equal","value":"example.org/contact"},{"dimension":"referrer","filterType":"equal","value":"liwan.dev"},{"dimension":"country","filterType":"equal","value":"AU"},{"dimension":"city","filterType":"equal","value":"Sydney"},{"dimension":"platform","filterType":"equal","value":"iOS"},{"dimension":"browser","filterType":"equal","value":"Safari"}]}),
    ];

    let dimensions_requests = [
        json!({"dimension":"country","filters":[],"metric":"views","ranges": ranges}),
        json!({"dimension":"url","filters":[{"dimension":"fqdn","filterType":"equal","value":"example.org"},{"dimension":"url","filterType":"equal","value":"example.org/contact"},{"dimension":"referrer","filterType":"equal","value":"liwan.dev"},{"dimension":"country","filterType":"equal","value":"AU"},{"dimension":"city","filterType":"equal","value":"Sydney"},{"dimension":"platform","filterType":"equal","value":"iOS"},{"dimension":"browser","filterType":"equal","value":"Safari"},{"dimension":"mobile","filterType":"is_true"}],"metric":"views","ranges": ranges}),
        json!({"dimension":"city","filters":[{"dimension":"fqdn","filterType":"equal","value":"example.org"},{"dimension":"url","filterType":"equal","value":"example.org/contact"},{"dimension":"referrer","filterType":"equal","value":"liwan.dev"},{"dimension":"country","filterType":"equal","value":"AU"},{"dimension":"city","filterType":"equal","value":"Sydney"},{"dimension":"platform","filterType":"equal","value":"iOS"},{"dimension":"browser","filterType":"equal","value":"Safari"},{"dimension":"mobile","filterType":"is_true"}],"metric":"views","ranges": ranges}),
        json!({"dimension":"browser","filters":[{"dimension":"fqdn","filterType":"equal","value":"example.org"},{"dimension":"url","filterType":"equal","value":"example.org/contact"},{"dimension":"referrer","filterType":"equal","value":"liwan.dev"},{"dimension":"country","filterType":"equal","value":"AU"},{"dimension":"city","filterType":"equal","value":"Sydney"},{"dimension":"platform","filterType":"equal","value":"iOS"},{"dimension":"browser","filterType":"equal","value":"Safari"},{"dimension":"mobile","filterType":"is_true"}],"metric":"views","ranges": ranges}),
        json!({"dimension":"screen_width","filters":[],"metric":"views","ranges": ranges}),
        json!({"dimension":"url","filters":[{"dimension":"screen_width","filterType":"equal","value":"xs"}],"metric":"views","ranges": ranges}),
    ];

    for request in stats_requests.iter() {
        let res = client.post(&stats_path, request.clone()).await;
        res.assert_status_success();
    }

    for request in graph_requests.iter() {
        let res = client.post(&graph_path, request.clone()).await;
        res.assert_status_success();
    }

    for request in dimensions_requests.iter() {
        let res = client.post(&dimension_path, request.clone()).await;
        res.assert_status_success();
    }

    Ok(())
}
