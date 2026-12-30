//! Outils partagés par les tests d'intégration : le routeur est appelé directement, sans réseau.

#![allow(dead_code)]

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use localux_matter::SimBackend;
use localux_server::app::{AppState, Services, router};
use localux_server::clock::{Clock, TestClock};
use localux_store::Store;
use serde_json::Value;
use tower::ServiceExt;

pub const TOKEN: &str = "0123456789abcdef0123456789abcdef";

pub async fn app(token: Option<&str>) -> (Router, Arc<SimBackend>) {
    let sim = Arc::new(SimBackend::kajplats_pair());
    (
        router(AppState::simulated(sim.clone(), token.map(String::from)).await),
        sim,
    )
}

pub fn zurich() -> TimeZone {
    TimeZone::get("Europe/Zurich").unwrap()
}

/// Instant à partir d'une heure locale de Zurich.
pub fn local(s: &str) -> Timestamp {
    let dt: jiff::civil::DateTime = s.parse().unwrap();
    dt.to_zoned(zurich()).unwrap().timestamp()
}

/// Service simulé avec une base et une horloge données (redémarrages, réveils).
pub async fn app_with(store: Arc<Store>, clock: Arc<dyn Clock>) -> (Router, Arc<SimBackend>) {
    let sim = Arc::new(SimBackend::kajplats_pair());
    let services = Services {
        store,
        time_zone: zurich(),
        clock,
    };
    let state = AppState::start(sim.clone(), Some(sim.clone()), None, services).await;
    (router(state), sim)
}

pub async fn app_at(local_time: &str) -> (Router, Arc<SimBackend>, Arc<Store>) {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let (app, sim) = app_with(store.clone(), Arc::new(TestClock::new(local(local_time)))).await;
    (app, sim, store)
}

pub async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let (status, _, value) = call_full(app, method, uri, body, token).await;
    (status, value)
}

pub async fn call_full(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let request = match body {
        Some(json) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, value)
}

pub async fn get(app: &Router, uri: &str) -> Value {
    let (status, body) = call(app, Method::GET, uri, None, None).await;
    assert_eq!(status, StatusCode::OK, "GET {uri} : {body}");
    body
}

/// Attend un état observable avec une limite indépendante de l'espacement interne des envois.
pub async fn wait_state(app: &Router, id: &str, expected: Value) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let actual = get(app, &format!("/api/devices/{id}")).await["state"].clone();
            if expected
                .as_object()
                .unwrap()
                .iter()
                .all(|(key, value)| actual[key] == *value)
            {
                return actual;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("état de la lampe non atteint dans la seconde")
}

pub async fn send(app: &Router, method: Method, uri: &str, body: Value) -> (StatusCode, Value) {
    call(app, method, uri, Some(body), None).await
}
