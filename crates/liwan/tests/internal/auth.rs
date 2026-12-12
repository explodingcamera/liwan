use anyhow::Result;
use http::StatusCode;
use jiff::{SignedDuration, Timestamp};
use liwan::{
    app::{
        Liwan,
        models::{self, UserRole},
    },
    config::Config,
};
use serde_json::json;
use tower::ServiceExt;

#[tokio::test]
async fn session_under_base_path() -> Result<()> {
    let mut config = liwan::config::Config::default();
    config.base_url = "https://liwan.example/analytics".into();
    let app = liwan::app::Liwan::new_memory(config)?;
    app.users.create("viewer", "viewer-password", UserRole::User)?;
    let (queues, _receivers) = common::events();
    let client = common::TestClient::new(app, queues);
    let response = client
        .post("/analytics/api/internal/auth/login", json!({ "username": "viewer", "password": "viewer-password" }))
        .await;
    response.assert_status(StatusCode::NO_CONTENT);
    let cookies = common::cookies(&response);
    let session = cookies.iter().find(|cookie| cookie.name() == "liwan-session").unwrap();
    assert_eq!(session.path(), Some("/analytics/api"));
    let headers = vec![("cookie".into(), common::cookie_header(&cookies))];
    client.get_with_headers("/analytics/api/internal/me", headers).await.assert_status(StatusCode::OK);
    Ok(())
}

use crate::common;

#[tokio::test]
async fn test_login() -> Result<()> {
    let app = common::app();
    let (tx, _rx) = common::events();
    let client = common::TestClient::new(app.clone(), tx);

    app.users.create("test", "testtesttesttest", UserRole::User)?;

    let response = client.get("/api/internal/me").await;
    response.assert_status(StatusCode::UNAUTHORIZED);
    assert!(common::cookies(&response).is_empty());

    // login
    let login = json!({ "username": "TEST", "password": "testtesttesttest" });
    let res = client.post("/api/internal/auth/login", login).await;

    res.assert_status_success();
    let cookies = common::cookies(&res);

    // user info
    let res = client
        .get_with_headers("/api/internal/me", vec![("cookie".to_string(), common::cookie_header(&cookies))])
        .await;
    res.assert_status_success();
    let json: serde_json::Value = res.json();
    assert_eq!(json, json!({ "username": "test", "displayName": "test", "role": "user", "hasPassword": true }));

    // logout
    let res = client
        .post_with_headers(
            "/api/internal/auth/logout",
            json!({}),
            vec![("cookie".to_string(), common::cookie_header(&cookies))],
        )
        .await;
    res.assert_status_success();

    // test that the user is logged out
    let res = client
        .get_with_headers("/api/internal/me", vec![("cookie".to_string(), common::cookie_header(&cookies))])
        .await;

    res.assert_status(StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn test_setup() -> Result<()> {
    let app = common::app();
    let (tx, _rx) = common::events();
    let client = common::TestClient::new(app.clone(), tx);

    let token = app.onboarding.token().expect("onboarding should exist");

    // Invalid token should return 401
    let setup = json!({ "token": "invalid_token", "username": "admin2", "password": "adminadminadmin" });
    let res = client.post("/api/internal/auth/setup", setup).await;
    res.assert_status(StatusCode::UNAUTHORIZED);

    // Valid token should return 200
    let setup = json!({ "token": token, "username": "admin", "password": "adminadminadmin" });
    let res = client.post("/api/internal/auth/setup", setup).await;
    res.assert_status_success();

    // Check that the user is created
    let login = json!({ "username": "admin", "password": "adminadminadmin" });
    let res = client.post("/api/internal/auth/login", login).await;
    res.assert_status_success();

    // Check that the onboarding is cleared
    assert_eq!(app.onboarding.token(), None, "onboarding should be cleared");
    let setup = json!({ "token": token, "username": "admin", "password": "adminadminadmin" });
    let res = client.post("/api/internal/auth/setup", setup).await;
    res.assert_status(StatusCode::UNAUTHORIZED);

    let setup = json!({ "token": token, "username": "admin2", "password": "adminadminadmin2" });
    let res = client.post("/api/internal/auth/setup", setup).await;
    res.assert_status(StatusCode::UNAUTHORIZED);

    Ok(())
}

#[tokio::test]
async fn expired_session() -> Result<()> {
    let app = common::app();
    let (tx, _rx) = common::events();
    let client = common::TestClient::new(app.clone(), tx);

    app.users.create("test", "testtesttesttest", UserRole::User)?;

    // login
    let login = json!({ "username": "test", "password": "testtesttesttest" });
    let res = client.post("/api/internal/auth/login", login).await;
    res.assert_status_success();
    let cookies = common::cookies(&res);

    let session_id = cookies.iter().find(|cookie| cookie.name() == "liwan-session").unwrap().value().to_string();

    // user info
    let res = client
        .get_with_headers("/api/internal/me", vec![("cookie".to_string(), common::cookie_header(&cookies))])
        .await;
    res.assert_status_success();
    let json: serde_json::Value = res.json();
    assert_eq!(json, json!({ "username": "test", "displayName": "test", "role": "user", "hasPassword": true }));

    // delete the session
    app.sessions.delete(&session_id)?;

    // test that the user is logged out
    let res = client
        .get_with_headers("/api/internal/me", vec![("cookie".to_string(), common::cookie_header(&cookies))])
        .await;
    res.assert_status(StatusCode::UNAUTHORIZED);

    // a session past its expiration is rejected and its cookies are cleared
    app.sessions.create(
        "expired-session",
        "test",
        Timestamp::now() - SignedDuration::from_mins(1),
        None,
        None,
        None,
    )?;
    let res = client
        .get_with_headers(
            "/api/internal/me",
            vec![("cookie".to_string(), "liwan-session=expired-session; liwan-profile=test".to_string())],
        )
        .await;
    res.assert_status(StatusCode::UNAUTHORIZED);

    let cookies = common::cookies(&res);
    assert!(cookies.iter().any(|cookie| cookie.name() == "liwan-session"));
    assert!(cookies.iter().any(|cookie| cookie.name() == "liwan-profile"));
    Ok(())
}

#[tokio::test]
async fn authentication_cookie_boundaries() -> Result<()> {
    let mut config = Config::default();
    config.base_url = "https://liwan.example.com".to_string();
    config.session_duration = jiff::Span::new().days(1);
    let app = Liwan::new_memory(config)?;
    let (tx, _rx) = common::events();
    let client = common::TestClient::new(app.clone(), tx);

    app.users.create("test", "testtest", UserRole::User)?;
    let cookies = common::login(&client, "test", "testtest").await;
    let session = cookies.iter().find(|cookie| cookie.name() == "liwan-session").expect("session cookie");
    let profile = cookies.iter().find(|cookie| cookie.name() == "liwan-profile").expect("profile cookie");

    assert_eq!(session.path(), Some("/api"));
    assert_eq!(session.http_only(), Some(true));
    assert_eq!(session.secure(), Some(true));
    assert_eq!(session.same_site(), Some(axum_extra::extract::cookie::SameSite::Strict));
    assert_eq!(session.max_age().map(|age| age.whole_seconds()), Some(24 * 60 * 60));
    assert_eq!(profile.path(), Some("/"));
    assert!(!profile.http_only().unwrap_or(false));
    assert_eq!(profile.secure(), Some(true));
    assert_eq!(profile.same_site(), Some(axum_extra::extract::cookie::SameSite::Strict));
    assert_eq!(profile.max_age().map(|age| age.whole_seconds()), Some(24 * 60 * 60));

    let res = client
        .get_with_headers(
            "/api/internal/me",
            vec![("cookie".to_string(), format!("liwan-profile={}", profile.value()))],
        )
        .await;
    res.assert_status(StatusCode::UNAUTHORIZED);
    assert!(common::cookies(&res).iter().any(|cookie| cookie.name() == "liwan-profile"));

    let session_id = session.value().to_string();
    let res = client
        .get_with_headers("/api/internal/me", vec![("cookie".to_string(), format!("liwan-session={session_id}"))])
        .await;
    res.assert_status_success();
    assert!(common::cookies(&res).iter().any(|cookie| cookie.name() == "liwan-profile"));
    assert!(app.sessions.get(&session_id)?.is_some());

    let cookies = common::login(&client, "test", "testtest").await;
    let session = cookies.iter().find(|cookie| cookie.name() == "liwan-session").expect("session cookie");
    let res = client
        .get_with_headers(
            "/api/internal/me",
            vec![("cookie".to_string(), format!("liwan-session={}; liwan-profile=forged", session.value()))],
        )
        .await;
    res.assert_json(&json!({ "username": "test", "displayName": "test", "role": "user", "hasPassword": true }));
    let refreshed = common::cookies(&res);
    assert_eq!(refreshed.iter().find(|cookie| cookie.name() == "liwan-profile").unwrap().value(), profile.value());

    Ok(())
}

#[tokio::test]
async fn password_change_preserves_only_current_session() -> Result<()> {
    let app = common::app();
    let (queues, _receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    for (username, role) in [("admin", UserRole::Admin), ("viewer", UserRole::User)] {
        app.users.create(username, "old-password", role)?;
        let cookies = common::login(&client, username, "old-password").await;
        let headers = || vec![("cookie".into(), common::cookie_header(&cookies))];
        let other_session = format!("other-{username}");
        app.sessions.create(
            &other_session,
            &username.to_uppercase(),
            Timestamp::now() + SignedDuration::from_hours(24),
            None,
            None,
            None,
        )?;
        let path = "/api/internal/me/password";

        client
            .put_with_headers(
                path,
                json!({ "password": "new-password", "currentPassword": "wrong-password" }),
                headers(),
            )
            .await
            .assert_status(StatusCode::BAD_REQUEST);
        assert!(app.sessions.get(&other_session)?.is_some());
        assert!(app.users.check_login(username, "old-password")?);
        client
            .put_with_headers(path, json!({ "password": "new-password", "currentPassword": "old-password" }), headers())
            .await
            .assert_status_success();
        assert!(app.sessions.get(&other_session)?.is_none());
        assert!(!app.users.check_login(username, "old-password")?);
        assert!(app.users.check_login(username, "new-password")?);
        client.get_with_headers("/api/internal/me", headers()).await.assert_status_success();

        assert!(app.users.update_password(username, "reset-password", None, None)?);
        client.get_with_headers("/api/internal/me", headers()).await.assert_status(StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

#[tokio::test]
async fn update_own_display_name() -> Result<()> {
    let app = common::app();
    let (queues, _receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.users.create("viewer", "viewer-password", UserRole::User)?;
    let cookies = common::login(&client, "viewer", "viewer-password").await;
    let headers = || vec![("cookie".into(), common::cookie_header(&cookies))];
    let path = "/api/internal/me";

    let (router, _) = liwan::web::router(app.clone(), common::events().0)?;
    let without_origin = router
        .oneshot(
            http::Request::patch(path)
                .header("cookie", common::cookie_header(&cookies))
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"displayName":"New Name"}"#))?,
        )
        .await?;
    assert_eq!(without_origin.status(), StatusCode::FORBIDDEN);

    client
        .patch_with_headers(path, json!({ "displayName": "New Name" }), vec![])
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
    let mut cross_origin = headers();
    cross_origin.push(("origin".into(), "https://other.example".into()));
    client
        .patch_with_headers(path, json!({ "displayName": "New Name" }), cross_origin)
        .await
        .assert_status(StatusCode::FORBIDDEN);
    for (name, expected) in [("  Léa; A+B  ", "Léa; A+B"), ("", "viewer")] {
        let response = client.patch_with_headers(path, json!({ "displayName": name }), headers()).await;
        response.assert_status(StatusCode::NO_CONTENT);
        let cookies = common::cookies(&response);
        let profile = cookies.iter().find(|cookie| cookie.name() == "liwan-profile").unwrap();
        let decoded = axum_extra::extract::cookie::Cookie::parse_encoded(format!("liwan-profile={}", profile.value()))?;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(decoded.value())?,
            json!({
                "username": "viewer",
                "displayName": expected,
            })
        );
        client.get_with_headers("/api/internal/me", headers()).await.assert_json(
            &json!({ "username": "viewer", "displayName": expected, "role": "user", "hasPassword": true }),
        );
    }
    assert!(app.users.check_login("viewer", "viewer-password")?);
    Ok(())
}

#[tokio::test]
async fn delete_own_account_preserves_last_admin() -> Result<()> {
    let app = common::app();
    let (queues, _receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.users.create("admin", "admin-password", UserRole::Admin)?;
    app.users.create("viewer", "viewer-password", UserRole::User)?;
    let path = "/api/internal/me";
    let admin = common::login(&client, "admin", "admin-password").await;
    let viewer = common::login(&client, "viewer", "viewer-password").await;
    let viewer_headers = || vec![("cookie".into(), common::cookie_header(&viewer))];
    client
        .delete_with_headers(path, vec![("cookie".into(), common::cookie_header(&admin))])
        .await
        .assert_status(StatusCode::CONFLICT);
    client.delete_with_headers(path, viewer_headers()).await.assert_status_success();
    client.get_with_headers(path, viewer_headers()).await.assert_status(StatusCode::UNAUTHORIZED);
    assert!(app.users.get("viewer").is_err());
    assert!(app.users.get("admin").is_ok());
    Ok(())
}

#[tokio::test]
async fn manage_own_sessions() -> Result<()> {
    let app = common::app();
    let (queues, _receivers) = common::events();
    let client = common::TestClient::new(app.clone(), queues);
    app.users.create("viewer", "viewer-password", UserRole::User)?;
    app.users.create("other", "other-password", UserRole::User)?;
    let login = client
        .post_with_headers(
            "/api/internal/auth/login",
            json!({ "username": "viewer", "password": "viewer-password" }),
            vec![(
                "user-agent".into(),
                "Mozilla/5.0 (X11; Linux x86_64; rv:130.0) Gecko/20100101 Firefox/130.0".into(),
            )],
        )
        .await;
    login.assert_status_success();
    let cookies = common::cookies(&login);
    let headers = || vec![("cookie".into(), common::cookie_header(&cookies))];
    let now = Timestamp::now();
    let expires_at = now + SignedDuration::from_hours(1);
    app.sessions.create("viewer-other", "VIEWER", expires_at, Some("DE"), Some("Berlin"), Some("Firefox on Linux"))?;
    app.sessions.create("viewer-third", "viewer", expires_at + SignedDuration::from_hours(1), None, None, None)?;
    app.sessions.create("viewer-expired", "viewer", now - SignedDuration::from_hours(1), None, None, None)?;
    app.sessions.create("another-user", "other", expires_at, None, None, None)?;

    let path = "/api/internal/me/sessions";
    client.get_with_headers(path, vec![]).await.assert_status(StatusCode::UNAUTHORIZED);
    let response = client.get_with_headers(path, headers()).await;
    response.assert_status_success();
    assert_eq!(response.headers()[http::header::CACHE_CONTROL], "private, no-store");
    let sessions: Vec<serde_json::Value> = response.json();
    assert_eq!(sessions.len(), 3);
    assert_eq!(sessions[0]["current"], true);
    assert_eq!(sessions[0]["device"], "Firefox on Linux");
    let public_id = blake3::hash(b"viewer-other").to_hex().to_string();
    let other = sessions.iter().find(|session| session["id"] == public_id).unwrap();
    assert_eq!(other["country"], "DE");
    assert_eq!(other["city"], "Berlin");
    assert_eq!(other["device"], "Firefox on Linux");
    assert!(other["lastUsedAt"].as_str().unwrap().parse::<Timestamp>()? >= now);
    assert!(
        !response
            .json::<serde_json::Value>()
            .to_string()
            .contains(cookies.iter().find(|cookie| cookie.name() == "liwan-session").unwrap().value())
    );

    let current = sessions[0]["id"].as_str().unwrap();
    client.delete_with_headers(&format!("{path}/{public_id}"), vec![]).await.assert_status(StatusCode::UNAUTHORIZED);
    let other_user = blake3::hash(b"another-user").to_hex();
    for id in [current, other_user.as_str()] {
        client.delete_with_headers(&format!("{path}/{id}"), headers()).await.assert_status(StatusCode::NOT_FOUND);
    }
    client.delete_with_headers(&format!("{path}/{public_id}"), headers()).await.assert_status_success();
    assert!(app.sessions.get("viewer-other")?.is_none());
    assert!(app.sessions.get("viewer-third")?.is_some());

    assert!(app.sessions.get("another-user")?.is_some());
    Ok(())
}

#[tokio::test]
async fn private_projects() -> Result<()> {
    let app = common::app();
    let (tx, _rx) = common::events();
    let client = common::TestClient::new(app.clone(), tx);

    app.projects.create(
        &models::Project {
            display_name: "Private Project".to_string(),
            id: "private-project".to_string(),
            visibility: models::ProjectVisibility::Private,
            secret: None,
        },
        &[],
    )?;

    let res = client.get("/api/internal/projects").await;
    res.assert_json(&json!({"projects": []}));

    app.users.create("unassigned", "testtest", UserRole::User)?;
    app.users.create("assigned", "testtest", UserRole::User)?;
    let team_id = app.teams.create("Viewers")?;
    app.teams.patch(
        &team_id,
        Some("Viewers"),
        Some(&["assigned".into()]),
        Some(&models::AccessScope::Selected(vec!["private-project".into()])),
        None,
    )?;

    let unassigned = common::login(&client, "unassigned", "testtest").await;
    let assigned = common::login(&client, "assigned", "testtest").await;
    let unassigned_header = vec![("cookie".to_string(), common::cookie_header(&unassigned))];
    let assigned_header = vec![("cookie".to_string(), common::cookie_header(&assigned))];

    let res = client.get_with_headers("/api/internal/projects", unassigned_header.clone()).await;
    res.assert_json(&json!({"projects": []}));

    let res = client.get_with_headers("/api/internal/projects", assigned_header.clone()).await;
    assert_eq!(res.header("cache-control"), "private, no-store");
    res.assert_json(&json!({"projects": [{"displayName": "Private Project", "id": "private-project", "visibility": "private", "entities": [], "hiddenMetrics": [], "hiddenDimensions": ["property"], "customEventsHidden": true}]}));

    let prefix = "/api/internal/projects/private-project/reports";
    let start = (Timestamp::now() - SignedDuration::from_hours(1)).to_string();
    let end = Timestamp::now().to_string();
    let reports = [
        (
            format!("{prefix}/timeseries"),
            json!({"ranges":[{"start":start,"end":end}],"filters":[],"interval":"hour","timezone":"UTC","metric":"views"}),
        ),
        (format!("{prefix}/stats"), json!({"ranges":[{"start":start,"end":end}],"filters":[]})),
        (format!("{prefix}/custom-events"), json!({"ranges":[{"start":start,"end":end}],"filters":[]})),
        (
            format!("{prefix}/breakdowns"),
            json!({"ranges":[{"start":start,"end":end}],"filters":[],"metric":"views","dimension":"url"}),
        ),
    ];

    for (path, body) in reports {
        client.post(&path, body.clone()).await.assert_status(StatusCode::NOT_FOUND);
        client
            .post_with_headers(&path, body.clone(), unassigned_header.clone())
            .await
            .assert_status(StatusCode::NOT_FOUND);
        client.post_with_headers(&path, body, assigned_header.clone()).await.assert_status_success();
    }

    Ok(())
}
