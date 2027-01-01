//! Boutons et capteurs : actions des appuis, mesures gardées, erreurs de l'API.

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::{Method, StatusCode};
use common::{app, app_at, app_with, call, get, local, send, wait_state};
use localux_domain::{Availability, DeviceId, Readings};
use localux_server::clock::TestClock;
use localux_store::Store;
use serde_json::{Value, json};

const REMOTE: &str = "/api/accessories/sim-bilresa";
const SENSOR: &str = "/api/accessories/sim-alpstuga";

async fn bind(app: &Router, actions: Value) -> (StatusCode, Value) {
    let uri = format!("{REMOTE}/actions");
    send(app, Method::PUT, &uri, json!({ "actions": actions })).await
}

async fn press(app: &Router, button: u8, press: &str) {
    let body = json!({ "button": button, "press": press });
    let (status, _) = send(
        app,
        Method::POST,
        "/api/sim/accessories/sim-bilresa/press",
        body,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

async fn turn(app: &Router, id: &str, on: bool) {
    let uri = format!("/api/devices/{id}/state");
    let (status, _) = send(app, Method::PUT, &uri, json!({ "on": on })).await;
    assert_eq!(status, StatusCode::OK);
}

async fn room(app: &Router, name: &str, devices: Value) -> i64 {
    let body = json!({ "name": name, "devices": devices });
    let (status, room) = send(app, Method::POST, "/api/rooms", body).await;
    assert_eq!(status, StatusCode::CREATED);
    room["id"].as_i64().unwrap()
}

#[tokio::test]
async fn accessories_are_listed_apart_from_the_lamps() {
    let (app, _) = app(None).await;
    assert_eq!(get(&app, "/api/devices").await.as_array().unwrap().len(), 2);
    let all = get(&app, "/api/accessories").await;
    assert_eq!(all.as_array().unwrap().len(), 2);
    let sensor = &all[0];
    assert_eq!(sensor["id"], "sim-alpstuga");
    assert_eq!(
        (&sensor["sensor"], &sensor["buttons"]),
        (&json!(true), &json!(0))
    );
    assert_eq!(sensor["readings"]["co2_ppm"], 850.0);
    assert_eq!(all[1]["buttons"], 2);
    assert_eq!(all[1]["actions"], json!([]));
}

#[tokio::test]
async fn a_press_switches_off_the_room_or_the_whole_flat() {
    let (app, _) = app(None).await;
    let bedroom = room(&app, "Chambre", json!(["sim-e14"])).await;
    let (status, remote) = bind(
        &app,
        json!([
            { "button": 1, "press": "short", "action": { "kind": "off", "room_id": bedroom } },
            { "button": 1, "press": "long", "action": { "kind": "off" } }
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(remote["actions"][0]["action"]["room_id"], bedroom);
    turn(&app, "sim-e14", true).await;
    turn(&app, "sim-e27", true).await;

    press(&app, 1, "short").await;
    wait_state(&app, "sim-e14", json!({ "on": false })).await;
    let other = get(&app, "/api/devices/sim-e27").await;
    assert_eq!(other["state"]["on"], true, "l'autre pièce reste allumée");

    press(&app, 1, "long").await;
    wait_state(&app, "sim-e27", json!({ "on": false })).await;
}

#[tokio::test]
async fn toggle_switches_everything_off_if_one_lamp_is_on() {
    let (app, _) = app(None).await;
    let toggle = json!([{ "button": 2, "press": "short", "action": { "kind": "toggle" } }]);
    assert_eq!(bind(&app, toggle).await.0, StatusCode::OK);
    turn(&app, "sim-e14", true).await;
    press(&app, 2, "short").await;
    wait_state(&app, "sim-e14", json!({ "on": false })).await;
    press(&app, 2, "short").await;
    wait_state(&app, "sim-e14", json!({ "on": true })).await;
    wait_state(&app, "sim-e27", json!({ "on": true })).await;
}

#[tokio::test]
async fn a_lit_lamp_that_no_longer_answers_does_not_decide_the_toggle() {
    let (app, sim) = app(None).await;
    let toggle = json!([{ "button": 2, "press": "short", "action": { "kind": "toggle" } }]);
    bind(&app, toggle).await;
    turn(&app, "sim-e27", true).await;
    // Coupée à l'interrupteur mural : son dernier état connu est « allumée ».
    sim.set_availability(&DeviceId::new("sim-e27"), Availability::Disconnected)
        .unwrap();
    press(&app, 2, "short").await;
    wait_state(&app, "sim-e14", json!({ "on": true })).await;
}

#[tokio::test]
async fn a_press_starts_a_scene_and_switching_off_ends_it() {
    let (app, _) = app(None).await;
    let scene = json!({
        "schema": 1, "name": "Soirée", "fade_ms": 0, "duration_ms": 600_000, "loop": true,
        "tracks": [{ "device": "sim-e14", "keyframes": [
            { "t_ms": 0, "brightness_pct": 40, "color_temperature_k": 2200 },
            { "t_ms": 600_000, "brightness_pct": 40, "color_temperature_k": 2200 }
        ]}]
    });
    let (status, scene) = send(&app, Method::POST, "/api/scenes", scene).await;
    assert_eq!(status, StatusCode::CREATED);
    let actions = json!([
        { "button": 1, "press": "double", "action": { "kind": "scene", "scene_id": scene["id"] } },
        { "button": 1, "press": "short", "action": { "kind": "off" } }
    ]);
    assert_eq!(bind(&app, actions).await.0, StatusCode::OK);
    press(&app, 1, "double").await;
    wait_state(&app, "sim-e14", json!({ "on": true, "brightness_pct": 40 })).await;
    assert_eq!(get(&app, "/api/runs").await.as_array().unwrap().len(), 1);
    press(&app, 1, "short").await;
    wait_state(&app, "sim-e14", json!({ "on": false })).await;
    assert_eq!(get(&app, "/api/runs").await, json!([]));
}

#[tokio::test]
async fn invalid_actions_are_refused_and_change_nothing() {
    let (app, _) = app(None).await;
    let good = json!([{
        "button": 1, "press": "short", "action": { "kind": "off", "room_id": null }
    }]);
    assert_eq!(bind(&app, good.clone()).await.0, StatusCode::OK);
    for wrong in [
        json!([{ "button": 3, "press": "short", "action": { "kind": "off" } }]),
        json!([{ "button": 1, "press": "short", "action": { "kind": "off", "room_id": 99 } }]),
        json!([{ "button": 1, "press": "short", "action": { "kind": "scene", "scene_id": 99 } }]),
        json!([good[0], good[0]]),
    ] {
        let (status, body) = bind(&app, wrong.clone()).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid_action")),
            "{wrong}"
        );
    }
    let all = get(&app, "/api/accessories").await;
    assert_eq!(all[1]["actions"], good);
    let uri = "/api/accessories/inconnu/actions";
    let (status, _) = send(&app, Method::PUT, uri, json!({ "actions": [] })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn deleting_a_room_forgets_the_presses_that_target_it() {
    let (app, _) = app(None).await;
    let bedroom = room(&app, "Chambre", json!(["sim-e14"])).await;
    let off = |room: Value| json!({ "kind": "off", "room_id": room });
    bind(
        &app,
        json!([
            { "button": 1, "press": "short", "action": off(json!(bedroom)) },
            { "button": 2, "press": "short", "action": off(Value::Null) }
        ]),
    )
    .await;
    let uri = format!("/api/rooms/{bedroom}");
    let (status, _) = call(&app, Method::DELETE, &uri, None, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // Un appui « éteindre la chambre » ne doit jamais devenir « éteindre tout l'appartement ».
    let actions = get(&app, "/api/accessories").await[1]["actions"].clone();
    assert_eq!(actions.as_array().unwrap().len(), 1);
    assert_eq!(actions[0]["button"], 2);
}

#[tokio::test]
async fn an_accessory_is_renamed_like_a_lamp() {
    let (app, _) = app(None).await;
    let (status, body) = send(&app, Method::PATCH, REMOTE, json!({ "name": " Entrée " })).await;
    assert_eq!(
        (status, body["name"].as_str()),
        (StatusCode::OK, Some("Entrée"))
    );
    assert_eq!(get(&app, "/api/accessories").await[1]["name"], "Entrée");
    let (_, body) = send(&app, Method::PATCH, REMOTE, json!({ "name": null })).await;
    assert_eq!(body["name"], "Télécommande (simulée)");
}

#[tokio::test(start_paused = true)]
async fn readings_are_kept_every_five_minutes_and_averaged() {
    let (app, sim, _) = app_at("2026-12-31T08:00:00").await;
    let id = DeviceId::new("sim-alpstuga");
    let co2 = |ppm| Readings {
        co2_ppm: Some(ppm),
        ..Readings::default()
    };
    sim.set_readings(&id, co2(800.0)).unwrap();
    tokio::time::sleep(Duration::from_secs(301)).await;
    sim.set_readings(&id, co2(1200.0)).unwrap();
    tokio::time::sleep(Duration::from_secs(300)).await;
    // Capteur débranché : pas de mesure inventée à partir de la dernière connue.
    sim.set_accessory_availability(&id, Availability::Disconnected)
        .unwrap();
    tokio::time::sleep(Duration::from_secs(600)).await;

    let day = get(&app, &format!("{SENSOR}/history")).await;
    assert_eq!(day["bucket_ms"], 300_000);
    let values: Vec<_> = day["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["co2_ppm"].as_f64().unwrap())
        .collect();
    assert_eq!(values, [800.0, 1200.0]);
    let month = get(&app, &format!("{SENSOR}/history?hours=720")).await;
    assert_eq!(month["bucket_ms"], 8_640_000);
    assert_eq!(month["points"][0]["co2_ppm"], 1000.0, "moyenne");
    for hours in ["0", "721", "x"] {
        let uri = format!("{SENSOR}/history?hours={hours}");
        let (status, _) = call(&app, Method::GET, &uri, None, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{hours}");
    }
}

#[tokio::test(start_paused = true)]
async fn nothing_is_recorded_without_a_reliable_time() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let clock = TestClock::unsynchronized(local("2026-12-31T08:00:00"));
    let (app, _) = app_with(store, Arc::new(clock)).await;
    tokio::time::sleep(Duration::from_secs(1000)).await;
    let day = get(&app, &format!("{SENSOR}/history")).await;
    assert_eq!(day["points"], json!([]));
}
