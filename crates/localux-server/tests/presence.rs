//! Extinction au départ : réglage par l'API, puis départs et retours d'un téléphone simulé (horloge de
//! Tokio suspendue). La détection réelle sur le Wi-Fi se mesure sur le Pi.

mod common;

use std::time::Duration;

use axum::Router;
use axum::http::{Method, StatusCode};
use common::{app_at, call, get, send};
use serde_json::{Value, json};

async fn wait(seconds: u64) {
    tokio::time::sleep(Duration::from_secs(seconds)).await;
}

async fn on(app: &Router, id: &str) -> bool {
    get(app, &format!("/api/devices/{id}")).await["state"]["on"] == true
}

async fn light(app: &Router, id: &str) {
    let uri = format!("/api/devices/{id}/state");
    let (status, body) = send(app, Method::PUT, &uri, json!({ "on": true })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn phone(app: &Router, sighting: &str) {
    let body = json!({ "sighting": sighting });
    let (status, _) = send(app, Method::PUT, "/api/sim/presence", body).await;
    assert_eq!(status, StatusCode::OK);
}

/// Salon (E14) éteint 5 min après le départ ; la chambre (E27) n'est pas concernée.
async fn setup() -> (Router, Value) {
    let (app, _, _) = app_at("2026-11-09T18:00").await;
    let mut ids = Vec::new();
    for (name, lamp) in [("Salon", "sim-e14"), ("Chambre", "sim-e27")] {
        let body = json!({ "name": name, "devices": [lamp] });
        let (status, room) = send(&app, Method::POST, "/api/rooms", body).await;
        assert_eq!(status, StatusCode::CREATED);
        ids.push(room["id"].clone());
        light(&app, lamp).await;
    }
    let settings =
        json!({ "enabled": true, "phone": "192.168.1.20", "delay_min": 5, "rooms": [ids[0]] });
    (app, settings)
}

async fn save(app: &Router, settings: &Value) -> Value {
    let (status, body) = send(app, Method::PUT, "/api/presence", settings.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[tokio::test(start_paused = true)]
async fn leaving_switches_the_chosen_rooms_off_once() {
    let (app, settings) = setup().await;
    phone(&app, "seen").await;
    save(&app, &settings).await;
    wait(1).await;
    assert_eq!(get(&app, "/api/presence").await["presence"], "home");

    phone(&app, "gone").await;
    wait(4 * 60 + 50).await;
    assert!(on(&app, "sim-e14").await, "pas avant la fin du délai");
    wait(70).await;
    assert!(!on(&app, "sim-e14").await, "salon éteint");
    assert!(on(&app, "sim-e27").await, "la chambre n'est pas concernée");
    let status = get(&app, "/api/presence").await;
    assert_eq!(status["presence"], "away");
    assert!(status["since_ms"].is_i64());

    // Rallumé à distance, téléphone toujours absent : l'extinction ne recommence pas.
    light(&app, "sim-e14").await;
    wait(30 * 60).await;
    assert!(on(&app, "sim-e14").await);

    // Le retour ne change rien aux lampes ; le départ suivant éteint de nouveau.
    phone(&app, "seen").await;
    wait(31).await;
    assert_eq!(get(&app, "/api/presence").await["presence"], "home");
    phone(&app, "gone").await;
    wait(6 * 60).await;
    assert!(!on(&app, "sim-e14").await);
}

#[tokio::test(start_paused = true)]
async fn doubt_short_silences_and_a_disabled_setting_switch_nothing_off() {
    let (app, mut settings) = setup().await;
    // Activé alors que le téléphone est déjà absent : il doit d'abord être vu.
    phone(&app, "gone").await;
    save(&app, &settings).await;
    wait(20 * 60).await;
    assert!(on(&app, "sim-e14").await, "téléphone jamais vu");

    phone(&app, "seen").await;
    wait(31).await;
    for _ in 0..5 {
        phone(&app, "gone").await;
        wait(4 * 60).await;
        phone(&app, "unsure").await;
        wait(31).await;
    }
    assert!(on(&app, "sim-e14").await, "réseau du Pi incertain");

    phone(&app, "gone").await;
    wait(60).await;
    settings["enabled"] = json!(false);
    save(&app, &settings).await;
    wait(20 * 60).await;
    assert!(on(&app, "sim-e14").await, "désactivé");
    assert_eq!(get(&app, "/api/presence").await["presence"], "unknown");
}

#[tokio::test]
async fn the_setting_is_validated_and_follows_room_deletion() {
    let (app, settings) = setup().await;
    assert_eq!(get(&app, "/api/presence").await["enabled"], false);
    for (key, bad, code) in [
        ("phone", json!(null), "invalid_presence"),
        ("phone", json!("8.8.8.8"), "invalid_presence"),
        ("delay_min", json!(0), "invalid_presence"),
        ("rooms", json!([]), "invalid_presence"),
        ("rooms", json!([999]), "invalid_presence"),
    ] {
        let mut body = settings.clone();
        body[key] = bad.clone();
        let (status, answer) = send(&app, Method::PUT, "/api/presence", body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{key} = {bad}");
        assert_eq!(answer["error"], code);
    }
    let mut body = settings.clone();
    body["phone"] = json!("pas une adresse");
    let (status, _) = send(&app, Method::PUT, "/api/presence", body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    assert_eq!(save(&app, &settings).await["phone"], "192.168.1.20");
    let uri = format!("/api/rooms/{}", settings["rooms"][0]);
    let (status, _) = call(&app, Method::DELETE, &uri, None, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let left = get(&app, "/api/presence").await;
    assert_eq!(
        (&left["enabled"], &left["rooms"]),
        (&json!(false), &json!([]))
    );
}
