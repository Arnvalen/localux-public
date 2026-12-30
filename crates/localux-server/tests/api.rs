//! Tests de l'API HTTP avec l'adaptateur simulé, sans réseau (le routeur est appelé directement).

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::{TOKEN, app, call, call_full};
use http_body_util::BodyExt;
use localux_matter::{MatterBackend, SimBackend};
use localux_server::app::{AppState, router};
use localux_server::web::ca_router;
use serde_json::{Value, json};
use tower::ServiceExt;

#[tokio::test]
async fn health_is_open() {
    let (app, _) = app(Some(TOKEN)).await;
    let (status, body) = call(&app, Method::GET, "/api/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "status": "ok" }));
}

#[tokio::test]
async fn lists_both_bulbs_with_their_own_capabilities() {
    let (app, _) = app(None).await;
    let (status, body) = call(&app, Method::GET, "/api/devices", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let devices = body.as_array().unwrap();
    assert_eq!(devices.len(), 2);
    let find = |id: &str| devices.iter().find(|d| d["id"] == id).unwrap();
    assert_eq!(find("sim-e14")["capabilities"]["color"], true);
    assert_eq!(find("sim-e27")["capabilities"]["color"], false);
    assert_eq!(find("sim-e27")["availability"], "connected");
}

#[tokio::test]
async fn a_click_turns_the_simulated_bulb_on_and_dims_it() {
    let (app, _) = app(None).await;
    let (status, body) = call(
        &app,
        Method::PUT,
        "/api/devices/sim-e14/state",
        Some(json!({ "on": true, "brightness_pct": 42 })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["state"]["on"], true);
    assert_eq!(body["state"]["brightness_pct"], 42);
    // L'état est bien conservé côté service.
    let (_, body) = call(&app, Method::GET, "/api/devices/sim-e14", None, None).await;
    assert_eq!(body["state"]["brightness_pct"], 42);
}

#[tokio::test]
async fn color_is_applied_on_the_color_bulb_from_srgb() {
    let (app, _) = app(None).await;
    let (status, body) = call(
        &app,
        Method::PUT,
        "/api/devices/sim-e14/state",
        Some(json!({ "color_srgb": [255, 0, 0] })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["state"]["color_mode"], "color");
    assert!((body["state"]["color"]["x"].as_f64().unwrap() - 0.64).abs() < 0.01);
}

#[tokio::test]
async fn white_bulb_never_receives_a_color_command() {
    let (app, _) = app(None).await;
    for payload in [
        json!({ "color_srgb": [255, 0, 0] }),
        json!({ "color": { "x": 0.3, "y": 0.3 } }),
    ] {
        let (status, body) = call(
            &app,
            Method::PUT,
            "/api/devices/sim-e27/state",
            Some(payload),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"], "unsupported_capability");
    }
    let (_, body) = call(&app, Method::GET, "/api/devices/sim-e27", None, None).await;
    assert_eq!(
        body["state"]["color"],
        Value::Null,
        "l'état ne doit pas avoir changé"
    );
    // Le blanc reste utilisable.
    let (status, _) = call(
        &app,
        Method::PUT,
        "/api/devices/sim-e27/state",
        Some(json!({ "color_temperature_k": 3000 })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn invalid_requests_are_rejected_with_explicit_errors() {
    let (app, _) = app(None).await;
    let (status, body) = call(
        &app,
        Method::PUT,
        "/api/devices/nope/state",
        Some(json!({ "on": true })),
        None,
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::NOT_FOUND, Some("unknown_device"))
    );

    let (status, body) = call(
        &app,
        Method::PUT,
        "/api/devices/sim-e14/state",
        Some(json!({ "brightness_pct": 150 })),
        None,
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("out_of_range"))
    );

    let (status, body) = call(
        &app,
        Method::PUT,
        "/api/devices/sim-e14/state",
        Some(json!({})),
        None,
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("empty_request"))
    );

    let (status, body) = call(
        &app,
        Method::PUT,
        "/api/devices/sim-e14/state",
        Some(json!({ "on": true, "rgb": "red" })),
        None,
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("bad_request"))
    );
}

#[tokio::test]
async fn disconnected_bulb_reports_503_then_recovers() {
    let (app, _) = app(None).await;
    let (status, body) = call(
        &app,
        Method::PUT,
        "/api/sim/devices/sim-e27/availability",
        Some(json!({ "availability": "disconnected" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["availability"], "disconnected");

    let (status, body) = call(
        &app,
        Method::PUT,
        "/api/devices/sim-e27/state",
        Some(json!({ "on": true })),
        None,
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("device_unavailable"))
    );

    call(
        &app,
        Method::PUT,
        "/api/sim/devices/sim-e27/availability",
        Some(json!({ "availability": "connected" })),
        None,
    )
    .await;
    let (status, _) = call(
        &app,
        Method::PUT,
        "/api/devices/sim-e27/state",
        Some(json!({ "on": true })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn token_is_enforced_on_the_api_but_not_on_static_assets() {
    let (app, _) = app(Some(TOKEN)).await;
    let (status, _, body) = call_full(&app, Method::GET, "/api/devices", None, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::UNAUTHORIZED, Some("unauthorized"))
    );
    let (status, headers, _) = call_full(
        &app,
        Method::GET,
        "/api/devices",
        None,
        Some("wrong-token-wrong-token-wrong-tok"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(headers.get(header::WWW_AUTHENTICATE).unwrap(), "Bearer");
    let (status, _) = call(&app, Method::GET, "/api/devices", None, Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        Method::PUT,
        "/api/devices/sim-e14/state",
        Some(json!({ "on": true })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let response = app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn sim_hooks_are_absent_without_the_simulated_backend() {
    let backend: Arc<dyn MatterBackend> = Arc::new(SimBackend::kajplats_pair());
    let app = router(AppState::new(backend, None).await);
    let (status, _) = call(
        &app,
        Method::PUT,
        "/api/sim/devices/sim-e27/availability",
        Some(json!({ "availability": "disconnected" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn status_reports_version_and_backend() {
    let (app, _) = app(None).await;
    let (status, body) = call(&app, Method::GET, "/api/status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["backend"], "sim");
    // Numéro du paquet suivi du commit compilé : « 1.1.0 (a01beff) ».
    let version = body["version"].as_str().unwrap();
    assert_eq!(version, localux_server::VERSION);
    let commit = version
        .strip_prefix(concat!(env!("CARGO_PKG_VERSION"), " ("))
        .and_then(|rest| rest.strip_suffix(')'))
        .expect("numéro (commit)");
    let hash = commit.strip_suffix(", modifié").unwrap_or(commit);
    assert!(
        hash == "commit inconnu"
            || (hash.len() == 7 && hash.bytes().all(|b| b.is_ascii_hexdigit())),
        "{version}"
    );
}

#[tokio::test]
async fn pwa_assets_are_served_with_security_headers() {
    let (app, _) = app(None).await;
    let get = |uri: &'static str| {
        let app = app.clone();
        async move {
            app.oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap()
        }
    };

    let index = get("/").await;
    assert_eq!(index.status(), StatusCode::OK);
    assert!(
        index.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("default-src 'self'")
    );
    assert_eq!(index.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    let html = String::from_utf8(
        index
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(html.contains("<title>Localux</title>") && html.contains("rel=\"manifest\""));

    let manifest = get("/manifest.webmanifest").await;
    assert_eq!(
        manifest.headers()[header::CONTENT_TYPE],
        "application/manifest+json"
    );
    let manifest: Value =
        serde_json::from_slice(&manifest.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(manifest["name"], "Localux");
    let sizes: Vec<_> = manifest["icons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["sizes"].as_str().unwrap())
        .collect();
    assert!(sizes.contains(&"192x192") && sizes.contains(&"512x512"));

    for (uri, ctype) in [
        ("/sw.js", "text/javascript"),
        ("/app.js", "text/javascript"),
        ("/state.js", "text/javascript"),
        ("/ui.js", "text/javascript"),
        ("/color.js", "text/javascript"),
        ("/scenes.js", "text/javascript"),
        ("/alarms.js", "text/javascript"),
        ("/style.css", "text/css"),
        ("/icon-192.png", "image/png"),
        ("/icon-512.png", "image/png"),
    ] {
        let response = get(uri).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        assert!(
            response.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with(ctype),
            "{uri}"
        );
    }
    assert_eq!(get("/inconnu").await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn api_responses_are_not_cacheable() {
    let (app, _) = app(None).await;
    let (_, headers, _) = call_full(&app, Method::GET, "/api/devices", None, None).await;
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn event_stream_pushes_state_changes() {
    let (app, sim) = app(None).await;
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/events")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let mut body = response.into_body();

    let (status, _) = call(
        &app,
        Method::PUT,
        "/api/devices/sim-e14/state",
        Some(json!({ "on": true })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    drop(sim);

    // Le flux donne aussi la liste des exécutions en cours, dès la connexion (ordre libre).
    let mut text = String::new();
    while !(text.contains("event: device") && text.contains("event: runs")) {
        let frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .expect("un événement doit arriver")
            .unwrap()
            .unwrap();
        text.push_str(std::str::from_utf8(&frame.into_data().unwrap()).unwrap());
    }
    assert!(
        text.contains("\"sim-e14\"") && text.contains("\"on\":true"),
        "{text}"
    );
}

async fn landing_page(host: Option<&str>) -> String {
    let app = ca_router("PEM".into(), "localux.local".into(), 8443);
    let mut request = Request::builder().uri("/");
    if let Some(host) = host {
        request = request.header(header::HOST, host);
    }
    let response = app
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn ca_landing_page_links_to_the_address_it_was_opened_with() {
    let page = landing_page(Some("192.168.1.121:8080")).await;
    assert!(
        page.contains("href=\"https://192.168.1.121:8443\""),
        "{page}"
    );
}

#[tokio::test]
async fn ca_landing_page_falls_back_to_the_default_host() {
    for host in [None, Some("evil.example/<script>")] {
        let page = landing_page(host).await;
        assert!(
            page.contains("href=\"https://localux.local:8443\""),
            "{page}"
        );
        assert!(!page.contains("<script>"));
    }
}
