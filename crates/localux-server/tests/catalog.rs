//! Pièces, noms d'appareils, scènes et réveils : validation et persistance par l'API.

mod common;

use axum::http::{Method, StatusCode};
use common::{app, call, get, send};
use serde_json::{Value, json};

fn sunset() -> Value {
    json!({
        "schema": 1,
        "name": "Coucher de soleil",
        "fade_ms": 1000,
        "duration_ms": 1_200_000,
        "loop": false,
        "tracks": [
            { "device": "sim-e14", "keyframes": [
                { "t_ms": 0, "brightness_pct": 90, "color_temperature_k": 2700 },
                { "t_ms": 600_000, "brightness_pct": 50, "color": { "x": 0.6, "y": 0.38 } },
                { "t_ms": 1_200_000, "brightness_pct": 5, "color": { "x": 0.68, "y": 0.31 } }
            ]},
            { "device": "sim-e27", "keyframes": [
                { "t_ms": 0, "brightness_pct": 90, "color_temperature_k": 2700 },
                { "t_ms": 1_200_000, "brightness_pct": 5, "color_temperature_k": 2200 }
            ]}
        ],
        "editor": { "palette": ["#ffb14e", "#ff6a2b"], "easing": "linear" }
    })
}

fn concentration(room_id: Option<i64>) -> Value {
    json!({
        "schema": 1,
        "name": "Concentration",
        "room_id": room_id,
        "fade_ms": 0,
        "tracks": [
            { "device": "sim-e14", "keyframes": [{ "t_ms": 0, "brightness_pct": 100, "color_temperature_k": 4000 }] },
            { "device": "sim-e27", "keyframes": [{ "t_ms": 0, "brightness_pct": 100, "color_temperature_k": 4000 }] }
        ]
    })
}

#[tokio::test]
async fn rooms_are_created_validated_and_a_device_lives_in_one_room() {
    let (app, _) = app(None).await;
    let (status, salon) = send(
        &app,
        Method::POST,
        "/api/rooms",
        json!({ "name": " Salon ", "devices": ["sim-e14", "sim-e27"] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(salon["name"], "Salon");

    let (status, body) = send(
        &app,
        Method::POST,
        "/api/rooms",
        json!({ "name": "Cave", "devices": ["inconnu"] }),
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid_room"))
    );
    let (status, body) = send(
        &app,
        Method::POST,
        "/api/rooms",
        json!({ "name": "", "devices": [] }),
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid_room"))
    );

    let (status, _) = send(
        &app,
        Method::POST,
        "/api/rooms",
        json!({ "name": "Chambre", "devices": ["sim-e27"] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let rooms = get(&app, "/api/rooms").await;
    assert_eq!(
        rooms[0]["devices"],
        json!(["sim-e14"]),
        "l'E27 a rejoint la chambre"
    );
    assert_eq!(rooms[1]["devices"], json!(["sim-e27"]));

    let uri = format!("/api/rooms/{}", salon["id"]);
    let (status, renamed) = send(
        &app,
        Method::PUT,
        &uri,
        json!({ "name": "Séjour", "devices": ["sim-e14"] }),
    )
    .await;
    assert_eq!(
        (status, renamed["name"].as_str()),
        (StatusCode::OK, Some("Séjour"))
    );
    let (status, _) = send(&app, Method::PUT, "/api/rooms/999", json!({ "name": "x" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn room_command_gives_each_bulb_what_it_can_do() {
    let (app, _) = app(None).await;
    let (_, room) = send(
        &app,
        Method::POST,
        "/api/rooms",
        json!({ "name": "Salon", "devices": ["sim-e14", "sim-e27"] }),
    )
    .await;
    let uri = format!("/api/rooms/{}/state", room["id"]);

    let (status, body) = send(
        &app,
        Method::PUT,
        &uri,
        json!({ "on": true, "color_srgb": [255, 0, 0] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let updated: Vec<&str> = body["updated"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        updated,
        vec!["sim-e14", "sim-e27"],
        "l'E27 est allumée, sans couleur"
    );
    assert_eq!(body["updated"][0]["state"]["color_mode"], "color");
    assert_eq!(body["updated"][1]["state"]["color"], Value::Null);
    assert!(body["errors"].as_array().unwrap().is_empty());

    let (_, body) = send(
        &app,
        Method::PUT,
        &uri,
        json!({ "color_srgb": [0, 0, 255] }),
    )
    .await;
    assert_eq!(
        body["skipped"],
        json!(["sim-e27"]),
        "rien à envoyer à l'ampoule blanche"
    );

    let (_, body) = send(
        &app,
        Method::PUT,
        &uri,
        json!({ "brightness_pct": 30, "color_temperature_k": 9000 }),
    )
    .await;
    for device in body["updated"].as_array().unwrap() {
        assert_eq!(device["state"]["brightness_pct"], 30);
        assert_eq!(
            device["state"]["color_temperature_k"], 4000,
            "ramené dans la plage"
        );
    }

    send(
        &app,
        Method::PUT,
        "/api/sim/devices/sim-e27/availability",
        json!({ "availability": "unavailable" }),
    )
    .await;
    let (_, body) = send(&app, Method::PUT, &uri, json!({ "on": false })).await;
    assert_eq!(body["errors"][0]["device"], "sim-e27");
    assert_eq!(body["errors"][0]["error"], "device_unavailable");
    assert_eq!(body["updated"][0]["state"]["on"], false);
}

#[tokio::test]
async fn devices_can_be_renamed_and_reset() {
    let (app, _) = app(None).await;
    let (status, body) = send(
        &app,
        Method::PATCH,
        "/api/devices/sim-e14",
        json!({ "name": "Lampe de chevet" }),
    )
    .await;
    assert_eq!(
        (status, body["name"].as_str()),
        (StatusCode::OK, Some("Lampe de chevet"))
    );
    let devices = get(&app, "/api/devices").await;
    assert!(
        devices
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["name"] == "Lampe de chevet")
    );
    // Le nom suit aussi les commandes.
    let (_, body) = send(
        &app,
        Method::PUT,
        "/api/devices/sim-e14/state",
        json!({ "on": true }),
    )
    .await;
    assert_eq!(body["name"], "Lampe de chevet");

    let (status, body) = send(
        &app,
        Method::PATCH,
        "/api/devices/sim-e14",
        json!({ "name": "  " }),
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid_name"))
    );
    let (_, body) = send(
        &app,
        Method::PATCH,
        "/api/devices/sim-e14",
        json!({ "name": null }),
    )
    .await;
    assert_eq!(body["name"], "E14 couleur (simulée)");
    let (status, _) = send(
        &app,
        Method::PATCH,
        "/api/devices/nope",
        json!({ "name": "x" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn scenes_are_validated_against_real_capabilities() {
    let (app, _) = app(None).await;
    let (status, saved) = send(&app, Method::POST, "/api/scenes", sunset()).await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    assert_eq!(
        saved["editor"]["easing"], "linear",
        "réglages de l'éditeur conservés"
    );

    // Couleur demandée à l'E27 : refusée, même si elle expose des attributs XY.
    let mut bad = sunset();
    bad["tracks"][1]["keyframes"][1] =
        json!({ "t_ms": 1_200_000, "brightness_pct": 5, "color": { "x": 0.6, "y": 0.38 } });
    let (status, body) = send(&app, Method::POST, "/api/scenes", bad).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid_scene"))
    );
    assert!(
        body["message"].as_str().unwrap().contains("sim-e27"),
        "{body}"
    );

    let mut future = sunset();
    future["schema"] = json!(2);
    let (status, _) = send(&app, Method::POST, "/api/scenes", future).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let mut strobe = sunset();
    strobe["tracks"][1]["keyframes"][1]["t_ms"] = json!(200);
    let (status, _) = send(&app, Method::POST, "/api/scenes", strobe).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "segments de moins d'une seconde refusés"
    );

    let (status, body) = send(&app, Method::POST, "/api/scenes", concentration(Some(42))).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("unknown_room"))
    );

    let (status, body) = send(
        &app,
        Method::POST,
        "/api/scenes",
        json!({ "schema": 1, "name": "x", "tracks": [], "pirate": 1 }),
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("bad_request"))
    );

    let scenes = get(&app, "/api/scenes").await;
    assert_eq!(scenes.as_array().unwrap().len(), 1);
    assert_eq!(scenes[0]["id"], saved["id"]);
}

#[tokio::test(start_paused = true)]
async fn scene_crud_and_activation() {
    let (app, _) = app(None).await;
    let (_, room) = send(
        &app,
        Method::POST,
        "/api/rooms",
        json!({ "name": "Bureau", "devices": ["sim-e14", "sim-e27"] }),
    )
    .await;
    let (_, scene) = send(
        &app,
        Method::POST,
        "/api/scenes",
        concentration(room["id"].as_i64()),
    )
    .await;
    let uri = format!("/api/scenes/{}", scene["id"]);
    assert_eq!(get(&app, &uri).await["name"], "Concentration");

    let (status, run) = call(&app, Method::POST, &format!("{uri}/activate"), None, None).await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["name"], "Concentration");
    // L'activation annonce le travail ; les instructions réseau sont ensuite espacées.
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let devices = get(&app, "/api/devices").await;
            if devices
                .as_array()
                .unwrap()
                .iter()
                .all(|d| d["state"]["color_temperature_k"] == 4000 && d["state"]["on"] == true)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    for id in ["sim-e14", "sim-e27"] {
        let device = get(&app, &format!("/api/devices/{id}")).await;
        assert_eq!(device["state"]["brightness_pct"], 100);
        assert_eq!(device["state"]["color_temperature_k"], 4000);
        assert_eq!(device["state"]["on"], true);
    }

    let mut changed = concentration(room["id"].as_i64());
    changed["name"] = json!("Lecture");
    let (status, body) = send(&app, Method::PUT, &uri, changed).await;
    assert_eq!(
        (status, body["name"].as_str()),
        (StatusCode::OK, Some("Lecture"))
    );

    // Supprimer la pièce supprime ses scènes.
    let (status, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/rooms/{}", room["id"]),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&app, Method::GET, &uri, None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&app, Method::POST, &format!("{uri}/activate"), None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn unsaved_scene_can_be_previewed_on_the_bulbs() {
    let (app, _) = app(None).await;
    let (status, run) = send(&app, Method::POST, "/api/scenes/preview", sunset()).await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["source"]["kind"], "preview");
    assert_eq!(get(&app, "/api/runs").await.as_array().unwrap().len(), 1);
    assert!(
        get(&app, "/api/scenes")
            .await
            .as_array()
            .unwrap()
            .is_empty(),
        "rien n'est enregistré"
    );
    let (status, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/runs/{}", run["id"]),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(get(&app, "/api/runs").await.as_array().unwrap().is_empty());
    let (status, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/runs/{}", run["id"]),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn alarms_are_validated_and_listed_with_their_next_occurrence() {
    let (app, _) = app(None).await;
    let alarm = json!({
        "name": "Semaine", "time": "06:45", "days": [5, 1, 2, 3, 4],
        "duration_min": 30, "devices": ["sim-e14", "sim-e27"]
    });
    let (status, saved) = send(&app, Method::POST, "/api/alarms", alarm.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    assert_eq!(saved["days"], json!([1, 2, 3, 4, 5]));
    assert_eq!(saved["sunrise_colors"], true);
    assert!(saved["auto_off_min"].is_null());
    let (start, end) = (
        saved["next_start_ms"].as_i64().unwrap(),
        saved["next_end_ms"].as_i64().unwrap(),
    );
    assert_eq!(end - start, 30 * 60_000);

    for (field, value) in [
        ("time", json!("6h45")),
        ("duration_min", json!(0)),
        ("auto_off_min", json!(0)),
        ("auto_off_min", json!(181)),
        ("devices", json!(["nope"])),
        ("days", json!([9])),
    ] {
        let mut bad = alarm.clone();
        bad[field] = value;
        let (status, body) = send(&app, Method::POST, "/api/alarms", bad).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid_alarm")),
            "{field}"
        );
    }

    let mut off = alarm.clone();
    off["enabled"] = json!(false);
    off["auto_off_min"] = json!(180);
    let uri = format!("/api/alarms/{}", saved["id"]);
    let (status, body) = send(&app, Method::PUT, &uri, off).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["auto_off_min"], 180);
    assert_eq!(get(&app, "/api/alarms").await[0]["auto_off_min"], 180);
    assert_eq!(
        body["next_start_ms"],
        Value::Null,
        "un réveil désactivé n'a pas de prochaine occurrence"
    );

    let (status, run) = call(&app, Method::POST, &format!("{uri}/test"), None, None).await;
    assert_eq!(
        (status, run["name"].as_str()),
        (StatusCode::OK, Some("Test : Semaine"))
    );

    let (status, _) = call(&app, Method::DELETE, &uri, None, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        get(&app, "/api/alarms")
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn status_reports_time_zone_and_synchronization() {
    let (app, _) = app(None).await;
    let status = get(&app, "/api/status").await;
    assert_eq!(status["time_zone"], "Europe/Zurich");
    assert!(status["now_ms"].as_i64().unwrap() > 0);
    assert!(status["time_synchronized"].is_boolean());
}

#[tokio::test]
async fn oversized_bodies_are_refused() {
    let (app, _) = app(None).await;
    let mut huge = sunset();
    huge["name"] = json!("x".repeat(70 * 1024));
    let (status, _) = send(&app, Method::POST, "/api/scenes", huge).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn curfews_are_validated_listed_and_follow_room_deletion() {
    let (app, _) = app(None).await;
    let (_, salon) = send(
        &app,
        Method::POST,
        "/api/rooms",
        json!({ "name": "Salon", "devices": ["sim-e14"] }),
    )
    .await;
    let (_, chambre) = send(
        &app,
        Method::POST,
        "/api/rooms",
        json!({ "name": "Chambre", "devices": ["sim-e27"] }),
    )
    .await;
    let curfew = json!({
        "name": "Nuit", "time": "23:00", "days": [7, 1, 2, 3, 4, 5, 6],
        "rooms": [salon["id"], chambre["id"]]
    });
    let (status, saved) = send(&app, Method::POST, "/api/curfews", curfew.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    assert_eq!(saved["days"], json!([1, 2, 3, 4, 5, 6, 7]));
    assert_eq!(saved["enabled"], true);
    assert!(saved["next_ms"].as_i64().is_some());

    for (field, value) in [
        ("time", json!("23h")),
        ("days", json!([])),
        ("days", json!([8])),
        ("rooms", json!([])),
        ("rooms", json!([999])),
    ] {
        let mut bad = curfew.clone();
        bad[field] = value;
        let (status, body) = send(&app, Method::POST, "/api/curfews", bad).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid_curfew")),
            "{field}"
        );
    }

    let uri = format!("/api/curfews/{}", saved["id"]);
    let mut off = curfew.clone();
    off["enabled"] = json!(false);
    let (status, body) = send(&app, Method::PUT, &uri, off).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["next_ms"],
        Value::Null,
        "un couvre-feu désactivé n'a pas de prochaine extinction"
    );

    // La pièce supprimée quitte le couvre-feu.
    let (status, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/rooms/{}", salon["id"]),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        get(&app, "/api/curfews").await[0]["rooms"],
        json!([chambre["id"]])
    );

    let (status, _) = call(&app, Method::DELETE, &uri, None, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        get(&app, "/api/curfews")
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    let (status, _) = call(&app, Method::DELETE, &uri, None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
