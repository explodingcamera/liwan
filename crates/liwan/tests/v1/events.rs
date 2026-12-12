use crate::common;
use anyhow::Result;
use http::StatusCode;
use liwan::app::models::{AccessPermission, AccessScope, Entity, Project, ProjectVisibility};
use serde_json::json;

#[tokio::test]
async fn authenticated_batch_is_validated_and_queued_atomically() -> Result<()> {
    let app = common::app();
    let (queues, mut receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.entities.create(&Entity { id: "server".into(), display_name: "Server".into() }, &[])?;
    let (key, plaintext) = app.api_keys.create(
        "test",
        &liwan::app::models::AccessScope::Selected(vec!["server".into()]),
        &liwan::app::models::AccessScope::Selected(vec![]),
        &[AccessPermission::EventsBatch],
        liwan::app::models::ApiKeyExpiration::Never,
    )?;
    let headers = || vec![("authorization".to_string(), format!("Bearer {plaintext}"))];
    let created_at = "2000-01-01T00:00:00+00:00";

    let response = client
        .post_with_headers(
            "/api/v1/events",
            json!({ "entityId": "server", "events": [
                { "name": "pageview", "url": "https://example.com/docs", "createdAt": created_at, "ip": "8.8.8.8", "properties": { "plan": "pro", "seats": 5 } },
                { "name": "pageview", "url": "https://example.com/bot", "userAgent": "Googlebot" }
            ] }),
            headers(),
        )
        .await;
    response.assert_status(StatusCode::ACCEPTED);
    let body: serde_json::Value = response.json();
    assert_eq!(body, json!({ "accepted": 1, "filtered": 1 }));
    let event = receivers.events.recv().await.expect("event should be queued");
    assert_eq!(event.entity_id, "server");
    assert_eq!(event.created_at, created_at.parse::<jiff::Timestamp>()?);
    assert_eq!(event.properties.get("plan").map(String::as_str), Some("pro"));
    assert_eq!(event.properties.get("seats").map(String::as_str), Some("5"));

    let invalid = client
        .post_with_headers(
            "/api/v1/events",
            json!({ "entityId": "server", "events": [
                { "name": "pageview", "url": "https://example.com/valid" },
                { "name": "pageview", "url": "https://example.com/invalid", "ip": "not-an-ip" }
            ] }),
            headers(),
        )
        .await;
    invalid.assert_status(StatusCode::BAD_REQUEST);
    assert!(receivers.events.try_recv().is_err());

    client
        .post_with_headers(
            "/api/v1/events",
            json!({ "entityId": "other", "events": [{ "name": "pageview", "url": "https://example.com" }] }),
            headers(),
        )
        .await
        .assert_status(StatusCode::FORBIDDEN);

    app.projects.create(
        &Project {
            id: "group".into(),
            display_name: "Group".into(),
            visibility: ProjectVisibility::Private,
            secret: None,
        },
        &["server".into()],
    )?;
    app.api_keys.patch(
        &key.id,
        Some("test"),
        Some(&AccessScope::Selected(vec![])),
        Some(&AccessScope::Selected(vec!["group".into()])),
        Some(&[AccessPermission::EventsBatch]),
    )?;
    let batch = || json!({ "entityId": "server", "events": [{ "name": "pageview", "url": "https://example.com" }] });
    client.post_with_headers("/api/v1/events", batch(), headers()).await.assert_status(StatusCode::ACCEPTED);
    receivers.events.recv().await.expect("project-scoped event should be queued");
    app.projects.patch("group", None, None, None, Some(&[]))?;
    client.post_with_headers("/api/v1/events", batch(), headers()).await.assert_status(StatusCode::FORBIDDEN);
    app.projects.patch("group", None, None, None, Some(&["server".into()]))?;
    app.api_keys.patch(
        &key.id,
        Some("test"),
        Some(&AccessScope::Selected(vec![])),
        Some(&AccessScope::Selected(vec!["group".into()])),
        Some(&[]),
    )?;
    client.post_with_headers("/api/v1/events", batch(), headers()).await.assert_status(StatusCode::FORBIDDEN);

    app.api_keys.delete(&key.id)?;
    client
        .post_with_headers(
            "/api/v1/events",
            json!({ "entityId": "server", "events": [{ "name": "pageview", "url": "https://example.com" }] }),
            headers(),
        )
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn full_queue_rejects_the_complete_batch() -> Result<()> {
    let app = common::app();
    let (events, mut receiver) = tokio::sync::mpsc::channel(1);
    let (exits, _exit_receiver) = tokio::sync::mpsc::channel(1);
    let client = common::TestClient::new(app.clone(), liwan::web::EventQueues { events, exits });
    app.entities.create(&Entity { id: "server".into(), display_name: "Server".into() }, &[])?;
    let (_, plaintext) = app.api_keys.create(
        "test",
        &liwan::app::models::AccessScope::Selected(vec!["server".into()]),
        &liwan::app::models::AccessScope::Selected(vec![]),
        &[AccessPermission::EventsBatch],
        liwan::app::models::ApiKeyExpiration::Never,
    )?;

    let response = client
        .post_with_headers(
            "/api/v1/events",
            json!({ "entityId": "server", "events": [
                { "name": "pageview", "url": "https://example.com/one" },
                { "name": "pageview", "url": "https://example.com/two" }
            ] }),
            vec![("authorization".to_string(), format!("Bearer {plaintext}"))],
        )
        .await;

    response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
    assert!(receiver.try_recv().is_err());
    Ok(())
}
