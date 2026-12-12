use http::StatusCode;
mod common;
use anyhow::Result;
use liwan::app::models::{DisplayOverride, Entity};
use liwan::config::Config;
use liwan::utils::ip_headers::{ClientIpHeaderSource, TrustedProxy};
use serde_json::json;

#[tokio::test]
async fn test_event() -> Result<()> {
    let app = common::app();
    let (tx, mut rx) = common::events();
    let client = common::TestClient::new(app.clone(), tx);
    app.seed_database(0)?;

    let event = json!({
        "entity_id": "entity-1",
        "name": "pageview",
        "url": "https://example.com/"
    });

    // Require User-Agent
    let res = client.post("/api/event", event.clone()).await;
    res.assert_status(StatusCode::BAD_REQUEST);

    client
        .post_with_headers(
            "/api/event",
            json!({ "entity_id": "entity-1", "name": "pageview", "url": "not a URL" }),
            vec![("user-agent".to_string(), "test".to_string())],
        )
        .await
        .assert_status(StatusCode::BAD_REQUEST);

    // Create event
    let res = client.post_with_headers("/api/event", event, vec![("user-agent".to_string(), "test".to_string())]).await;
    res.assert_status_success();

    let event = tokio::time::timeout(std::time::Duration::from_secs(1), rx.events.recv())
        .await
        .expect("event should be received")
        .expect("event channel should not be closed");

    app.events.append(std::iter::once(event))?;

    let start = (jiff::Timestamp::now() - jiff::SignedDuration::from_hours(1)).to_string();
    let end = jiff::Timestamp::now().to_string();

    let res = client
        .post(
            "/api/internal/projects/public-project/reports/breakdowns",
            json!({
                "dimension": "url",
                "filters": [],
                "metric": "views",
                "ranges": [{ "start": start, "end": end }]
            }),
        )
        .await;
    res.assert_status_success();

    let body: serde_json::Value = res.json();
    let rows = body["reports"][0].as_array().expect("report should be an array");
    let row = rows.iter().find(|r| r["dimensionValue"].as_str() == Some("example.com/")).expect("url row should exist");
    assert_eq!(row["value"].as_f64(), Some(1.0));

    Ok(())
}

#[tokio::test]
async fn custom_event_reports_respect_display_setting() -> Result<()> {
    let app = common::app();
    let (queues, mut rx) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.seed_database(0)?;

    let now = jiff::Timestamp::now();
    app.events_conn()?.execute(
        "insert into events (entity_id, visitor_group_id, event, created_at, path) values (?, ?, ?, ?, ?)",
        duckdb::params!["entity-1", "visitor-1", "pageview", now.to_string(), "/home"],
    )?;
    let range = json!({ "start": (now - jiff::SignedDuration::from_hours(1)), "end": now + jiff::SignedDuration::from_hours(1) });
    let report = || json!({ "ranges": [range], "filters": [] });
    let endpoint = "/api/internal/projects/public-project/reports/custom-events";

    let project = || async { client.get("/api/internal/projects/public-project").await.json::<serde_json::Value>() };
    assert_eq!(project().await["customEventsHidden"], true);

    client
        .post_with_headers(
            "/api/event",
            json!({ "entity_id": "entity-1", "name": "signup", "url": "https://example.com/signup" }),
            vec![("user-agent".to_string(), "test".to_string())],
        )
        .await
        .assert_status_success();
    app.events.append(std::iter::once(rx.events.recv().await.expect("event should be queued")))?;
    assert_eq!(project().await["customEventsHidden"], false);
    let response = client.post(endpoint, report()).await;
    response.assert_status_success();
    let body: serde_json::Value = response.json();
    assert_eq!(body["reports"][0]["rows"][0]["name"], "signup");

    let selected = json!({ "ranges": [range], "filters": [], "event": "signup" });
    let response = client.post("/api/internal/projects/public-project/reports/stats", selected.clone()).await;
    response.assert_status_success();
    let stats: serde_json::Value = response.json();
    assert_eq!(stats["reports"].as_array().unwrap().len(), 1);
    assert_eq!(stats["reports"][0]["totalViews"], 1);
    assert!(stats["reports"][0]["bounceRate"].is_null());
    assert!(stats["reports"][0]["avgTimeOnSite"].is_null());
    let response = client
        .post(
            "/api/internal/projects/public-project/reports/breakdowns",
            json!({ "ranges": [range], "filters": [], "event": "signup", "metric": "views", "dimension": "path" }),
        )
        .await;
    response.assert_status_success();
    let rows = &response.json::<serde_json::Value>()["reports"][0];
    assert_eq!(rows[0]["dimensionValue"], "/signup");
    assert_eq!(rows[0]["value"], 1.0);
    let response = client
        .post(
            "/api/internal/projects/public-project/reports/timeseries",
            json!({ "ranges": [range], "filters": [], "event": "signup", "metric": "views", "interval": "hour" }),
        )
        .await;
    response.assert_status_success();
    let graph: serde_json::Value = response.json();
    assert_eq!(
        graph["reports"][0].as_array().unwrap().iter().map(|row| row["value"].as_f64().unwrap()).sum::<f64>(),
        1.0
    );
    let response = client
        .post(
            "/api/internal/projects/public-project/reports/breakdowns",
            json!({ "ranges": [range], "filters": [], "event": "signup", "metric": "views", "dimension": "url_entry" }),
        )
        .await;
    response.assert_status(StatusCode::BAD_REQUEST);
    let response = client
        .post(
            "/api/internal/projects/public-project/reports/timeseries",
            json!({ "ranges": [range], "filters": [], "event": "signup", "metric": "bounce_rate", "interval": "hour" }),
        )
        .await;
    response.assert_status(StatusCode::BAD_REQUEST);

    let mut settings = app.project_settings.get("public-project")?;
    settings.metric_display_overrides.insert("custom_events".into(), DisplayOverride::Hide);
    app.project_settings.update(&settings)?;
    client.post(endpoint, report()).await.assert_status(StatusCode::BAD_REQUEST);
    client
        .post("/api/internal/projects/public-project/reports/stats", selected)
        .await
        .assert_status(StatusCode::BAD_REQUEST);

    Ok(())
}

#[tokio::test]
async fn event_allows_cross_origin_requests() -> Result<()> {
    let app = common::app();
    let (tx, _rx) = common::events();
    let client = common::TestClient::new(app.clone(), tx);
    app.seed_database(0)?;

    let event = json!({
        "entity_id": "entity-1",
        "name": "pageview",
        "url": "https://example.com/"
    });

    let res = client
        .post_with_headers(
            "/api/event",
            event,
            vec![
                ("origin".to_string(), "https://site.example".to_string()),
                ("user-agent".to_string(), "test".to_string()),
            ],
        )
        .await;
    res.assert_status_success();

    assert!(res.headers().contains_key("ratelimit"));
    assert!(res.headers().contains_key("ratelimit-policy"));
    let exposed = res.header("access-control-expose-headers");
    let exposed = exposed.to_str()?;
    for header in ["retry-after", "ratelimit", "ratelimit-policy"] {
        assert!(exposed.split(',').any(|value| value.trim().eq_ignore_ascii_case(header)));
    }

    Ok(())
}

#[tokio::test]
async fn deleted_entity_does_not_accept_events() -> Result<()> {
    let app = common::app();
    let (tx, mut rx) = common::events();
    let client = common::TestClient::new(app.clone(), tx);
    app.entities
        .create(&Entity { id: "entity-to-delete".to_string(), display_name: "Entity to delete".to_string() }, &[])?;

    let event = json!({
        "entity_id": "entity-to-delete",
        "name": "pageview",
        "url": "https://example.com/"
    });
    let headers = vec![("user-agent".to_string(), "test".to_string())];

    client.post_with_headers("/api/event", event.clone(), headers.clone()).await.assert_status_success();
    rx.events.recv().await.expect("event should be received");

    app.entities.delete("entity-to-delete")?;
    client.post_with_headers("/api/event", event, headers).await.assert_status_success();
    assert!(rx.events.try_recv().is_err(), "deleted entity should not produce an event");

    Ok(())
}

#[tokio::test]
async fn exit_payload_uses_the_exit_queue() -> Result<()> {
    let mut config = Config::default();
    config.trusted_headers = vec![ClientIpHeaderSource::Header("x-client-ip".to_string())].into();
    config.trusted_proxies = vec![TrustedProxy::Ip("127.0.0.1".parse()?)].into();
    let app = liwan::app::Liwan::new_memory(config)?;
    let (queues, mut receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.seed_database(0)?;

    let headers =
        vec![("user-agent".to_string(), "test".to_string()), ("x-client-ip".to_string(), "8.8.8.8".to_string())];
    client
        .post_with_headers(
            "/api/event",
            json!({ "entity_id": "entity-1", "name": "signup", "url": "https://example.com/", "exit": true }),
            headers.clone(),
        )
        .await
        .assert_status_success();
    assert!(receivers.exits.try_recv().is_err(), "custom events should not enqueue exit signals");
    assert!(receivers.events.try_recv().is_err(), "custom exit payloads should not insert events");

    let event = json!({
        "entity_id": "entity-1",
        "name": "pageview",
        "url": "https://example.com/",
        "exit": true
    });
    client.post_with_headers("/api/event", event, headers).await.assert_status_success();

    let exit = tokio::time::timeout(std::time::Duration::from_secs(1), receivers.exits.recv())
        .await
        .expect("exit should be received")
        .expect("exit channel should not be closed");
    assert_eq!(exit.event, "pageview");
    assert_eq!(exit.fqdn.as_deref(), Some("example.com"));
    assert!(receivers.events.try_recv().is_err(), "exit payload should not insert an event");

    Ok(())
}

#[tokio::test]
async fn event_properties_are_reported() -> Result<()> {
    let app = common::app();
    let (tx, mut rx) = common::events();
    let client = common::TestClient::new(app.clone(), tx);
    app.seed_database(0)?;
    let user_agent = || vec![("user-agent".to_string(), "test".to_string())];

    client
        .post_with_headers(
            "/api/event",
            json!({
                "entity_id": "entity-1",
                "name": "pageview",
                "url": "https://example.com/",
                "properties": { "plan": "pro", "beta": true, "unset": null }
            }),
            user_agent(),
        )
        .await
        .assert_status_success();
    let event = tokio::time::timeout(std::time::Duration::from_secs(1), rx.events.recv())
        .await
        .expect("event should be received")
        .expect("event channel should not be closed");
    app.events.append(std::iter::once(event))?;

    let now = jiff::Timestamp::now();
    let range =
        json!({ "start": now - jiff::SignedDuration::from_hours(1), "end": now + jiff::SignedDuration::from_hours(1) });
    let dimension = |property_key: Option<&str>| json!({ "ranges": [range], "filters": [], "metric": "views", "dimension": "property", "propertyKey": property_key });
    let response = client.post("/api/internal/projects/public-project/reports/breakdowns", dimension(None)).await;
    response.assert_status_success();
    let body: serde_json::Value = response.json();
    assert_eq!(body["reports"][0][0]["dimensionValue"], "beta");
    assert_eq!(body["reports"][0][1]["dimensionValue"], "plan");

    let response =
        client.post("/api/internal/projects/public-project/reports/breakdowns", dimension(Some("plan"))).await;
    response.assert_status_success();
    let body: serde_json::Value = response.json();
    assert_eq!(body["reports"][0][0]["dimensionValue"], "pro");
    assert_eq!(body["reports"][0][0]["value"], 1.0);

    let filters = json!([{ "dimension": "property", "key": "plan", "filterType": "equal", "value": "free" }]);
    let response = client
        .post("/api/internal/projects/public-project/reports/stats", json!({ "ranges": [range], "filters": filters }))
        .await;
    response.assert_status_success();
    assert_eq!(response.json::<serde_json::Value>()["reports"][0]["totalViews"], 0);

    let missing_key = json!([{ "dimension": "property", "filterType": "equal", "value": "free" }]);
    client
        .post(
            "/api/internal/projects/public-project/reports/stats",
            json!({ "ranges": [range], "filters": missing_key }),
        )
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn tracker_script_is_cached_and_revalidated() -> Result<()> {
    let app = common::app();
    let (tx, _rx) = common::events();
    let client = common::TestClient::new(app.clone(), tx);

    let res = client.get("/script.js").await;
    res.assert_status_success();
    assert_eq!(res.header("content-type"), "text/javascript");
    assert_eq!(res.header("cache-control"), "public, max-age=3600, stale-while-revalidate=86400");
    let etag = res.header("etag").to_str()?.to_string();

    let res = client.get_with_headers("/script.js", vec![("if-none-match".to_string(), etag)]).await;
    res.assert_status(StatusCode::NOT_MODIFIED);

    Ok(())
}
