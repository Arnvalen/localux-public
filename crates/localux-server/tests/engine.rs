//! Exécution dans le temps (horloge de Tokio suspendue : 20 minutes passent en millisecondes).
//!
//! Ces tests utilisent l'adaptateur simulé, qui applique chaque commande **instantanément** :
//! ils prouvent le calendrier des commandes, pas la fluidité réelle des ampoules.

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::{app_at, app_with, call, get, local, send};
use localux_matter::MatterBackend;
use localux_server::clock::TestClock;
use localux_store::Store;
use serde_json::{Value, json};

async fn wait(seconds: u64) {
    tokio::time::sleep(Duration::from_secs(seconds)).await;
}

fn sunset() -> Value {
    json!({
        "schema": 1, "name": "Coucher de soleil", "fade_ms": 1000, "duration_ms": 1_200_000,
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
        ]
    })
}

fn aurora() -> Value {
    json!({
        "schema": 1, "name": "Aurore", "fade_ms": 500, "duration_ms": 60_000, "loop": true,
        "tracks": [
            { "device": "sim-e14", "keyframes": [
                { "t_ms": 0, "brightness_pct": 80, "color": { "x": 0.17, "y": 0.7 } },
                { "t_ms": 30_000, "brightness_pct": 60, "color": { "x": 0.25, "y": 0.1 } }
            ]},
            { "device": "sim-e27", "keyframes": [
                { "t_ms": 0, "brightness_pct": 80, "color_temperature_k": 4000 },
                { "t_ms": 30_000, "brightness_pct": 30, "color_temperature_k": 2200 }
            ]}
        ]
    })
}

async fn state(app: &axum::Router, id: &str) -> Value {
    get(app, &format!("/api/devices/{id}")).await["state"].clone()
}

async fn activate(app: &axum::Router, scene: Value) -> Value {
    let (status, saved) = send(app, Method::POST, "/api/scenes", scene).await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    let (status, run) = call(
        app,
        Method::POST,
        &format!("/api/scenes/{}/activate", saved["id"]),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{run}");
    run
}

#[tokio::test(start_paused = true)]
async fn twenty_minute_sunset_runs_alone_with_one_command_per_segment() {
    let (app, sim, _) = app_at("2026-11-09T21:00").await;
    let mut events = sim.subscribe();
    // Aucun client n'écoute le flux d'événements : le téléphone est « déconnecté ».
    let run = activate(&app, sunset()).await;
    assert_eq!(
        run["ends_ms"].as_i64().unwrap() - run["started_ms"].as_i64().unwrap(),
        1_201_000
    );

    wait(2).await;
    let e14 = state(&app, "sim-e14").await;
    assert_eq!(
        (e14["brightness_pct"].as_i64(), e14["color_mode"].as_str()),
        (Some(50), Some("color"))
    );
    assert_eq!(state(&app, "sim-e27").await["color_temperature_k"], 2200);

    wait(600).await;
    assert_eq!(state(&app, "sim-e14").await["brightness_pct"], 5);
    assert_eq!(get(&app, "/api/runs").await.as_array().unwrap().len(), 1);

    wait(600).await;
    assert!(
        get(&app, "/api/runs").await.as_array().unwrap().is_empty(),
        "scène terminée"
    );

    // 20 minutes : 10 commandes au total (fondu 2 + 2, segments 2 + 2 + 2), aucune image intermédiaire.
    let mut commands = 0;
    while events.try_recv().is_ok() {
        commands += 1;
    }
    assert_eq!(commands, 10);
    assert_eq!(
        state(&app, "sim-e14").await["on"],
        true,
        "une scène arrivée à son terme laisse les lampes allumées"
    );
}

fn id(s: &str) -> localux_domain::DeviceId {
    localux_domain::DeviceId::new(s)
}

async fn stop(app: &axum::Router, run: &Value) -> StatusCode {
    call(
        app,
        Method::DELETE,
        &format!("/api/runs/{}", run["id"]),
        None,
        None,
    )
    .await
    .0
}

#[tokio::test(start_paused = true)]
async fn stopping_a_scene_switches_its_bulbs_off() {
    let (app, _, _) = app_at("2026-11-09T21:00").await;
    let run = activate(&app, sunset()).await;
    wait(30).await;
    assert_eq!(stop(&app, &run).await, StatusCode::NO_CONTENT);
    wait(1).await;
    assert!(get(&app, "/api/runs").await.as_array().unwrap().is_empty());
    for lamp in ["sim-e14", "sim-e27"] {
        assert_eq!(state(&app, lamp).await["on"], false, "{lamp} éteinte");
    }
    // Arrêt en double (deux appuis) : la scène est déjà arrêtée.
    assert_eq!(stop(&app, &run).await, StatusCode::NOT_FOUND);
    // Rallumée à la main ensuite : rien ne la rééteint.
    send(
        &app,
        Method::PUT,
        "/api/devices/sim-e14/state",
        json!({ "on": true }),
    )
    .await;
    wait(90).await;
    assert_eq!(state(&app, "sim-e14").await["on"], true);
}

#[tokio::test(start_paused = true)]
async fn the_switch_off_of_a_stopped_scene_is_resent_when_the_bulb_answers_again() {
    let (app, sim, _) = app_at("2026-11-09T21:00").await;
    let run = activate(&app, sunset()).await;
    wait(30).await;
    // La clé Thread décroche au moment de l'arrêt, puis revient.
    set_e27(&sim, localux_domain::Availability::Disconnected);
    assert_eq!(stop(&app, &run).await, StatusCode::NO_CONTENT);
    wait(5).await;
    assert_eq!(state(&app, "sim-e27").await["on"], true);
    set_e27(&sim, localux_domain::Availability::Connected);
    wait(10).await;
    assert_eq!(
        state(&app, "sim-e27").await["on"],
        false,
        "extinction renvoyée"
    );
}

#[tokio::test(start_paused = true)]
async fn a_stop_answers_at_once_even_when_a_bulb_is_silent() {
    let (app, sim, _) = app_at("2026-11-09T21:00").await;
    // Clé Thread muette pour l'E27 : chacune de ses commandes attend 15 s (le moteur abandonne à 5 s).
    sim.set_delay(&id("sim-e27"), Duration::from_secs(15))
        .unwrap();
    let run = activate(&app, aurora()).await;
    wait(2).await;
    let asked = tokio::time::Instant::now();
    assert_eq!(stop(&app, &run).await, StatusCode::NO_CONTENT);
    assert!(
        asked.elapsed() < Duration::from_millis(100),
        "arrêt en {:?}",
        asked.elapsed()
    );
    wait(1).await;
    assert_eq!(
        state(&app, "sim-e14").await["on"],
        false,
        "l'E14 n'attend pas l'E27"
    );
}

#[tokio::test(start_paused = true)]
async fn a_manual_command_is_not_delayed_by_another_silent_bulb() {
    let (app, sim, _) = app_at("2026-11-09T21:00").await;
    let run = activate(&app, aurora()).await;
    wait(2).await;
    sim.set_delay(&id("sim-e27"), Duration::from_secs(15))
        .unwrap();
    // L'étape suivante de l'E27 (à 31 s) reste sans réponse ; on règle l'E14 pendant ce temps.
    wait(30).await;
    let asked = tokio::time::Instant::now();
    let (status, _) = send(
        &app,
        Method::PUT,
        "/api/devices/sim-e14/state",
        json!({ "brightness_pct": 42 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        asked.elapsed() < Duration::from_millis(100),
        "commande en {:?}",
        asked.elapsed()
    );
    assert_eq!(state(&app, "sim-e14").await["brightness_pct"], 42);
    assert_eq!(
        get(&app, "/api/runs").await[0]["devices"],
        json!(["sim-e27"])
    );
    assert_eq!(stop(&app, &run).await, StatusCode::NO_CONTENT);
}

/// Une étape de scène sans réponse n'est plus attendue quand on reprend la lampe.
#[tokio::test(start_paused = true)]
async fn a_manual_command_does_not_wait_for_the_silent_step_of_its_own_bulb() {
    let (app, sim, _) = app_at("2026-11-09T21:00").await;
    activate(&app, aurora()).await;
    wait(2).await;
    sim.set_delay(&id("sim-e14"), Duration::from_secs(15))
        .unwrap();
    wait(30).await; // L'étape de 30 s est partie et reste sans réponse.
    sim.set_delay(&id("sim-e14"), Duration::ZERO).unwrap();
    let asked = tokio::time::Instant::now();
    let uri = "/api/devices/sim-e14/state";
    let (status, _) = send(&app, Method::PUT, uri, json!({ "on": false })).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        asked.elapsed() <= Duration::from_secs(1),
        "extinction en {:?}",
        asked.elapsed()
    );
    assert_eq!(state(&app, "sim-e14").await["on"], false);
}

#[tokio::test(start_paused = true)]
async fn a_scene_fading_to_off_dims_until_its_end_then_switches_off() {
    let (app, _, _) = app_at("2026-11-09T21:00").await;
    activate(
        &app,
        json!({
            "schema": 1, "name": "Extinction", "fade_ms": 1000, "duration_ms": 60_000,
            "tracks": [{ "device": "sim-e27", "keyframes": [
                { "t_ms": 0, "brightness_pct": 50, "color_temperature_k": 2700 },
                { "t_ms": 60_000, "brightness_pct": 0, "color_temperature_k": 2200 }
            ]}]
        }),
    )
    .await;
    wait(30).await;
    let e27 = state(&app, "sim-e27").await;
    assert_eq!(
        (e27["on"].as_bool(), e27["brightness_pct"].as_i64()),
        (Some(true), Some(1)),
        "encore allumée à mi-parcours, en route vers le minimum"
    );
    wait(32).await;
    assert_eq!(
        state(&app, "sim-e27").await["on"],
        false,
        "éteinte au terme"
    );
    assert!(get(&app, "/api/runs").await.as_array().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_manual_command_takes_the_bulb_back_from_a_scene() {
    let (app, _, _) = app_at("2026-11-09T21:00").await;
    let run = activate(&app, aurora()).await;
    wait(2).await;
    let (status, _) = send(
        &app,
        Method::PUT,
        "/api/devices/sim-e27/state",
        json!({ "brightness_pct": 42 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let runs = get(&app, "/api/runs").await;
    assert_eq!(runs[0]["devices"], json!(["sim-e14"]));

    let before = state(&app, "sim-e14").await["color"].clone();
    wait(100).await;
    assert_eq!(
        state(&app, "sim-e27").await["brightness_pct"],
        42,
        "la scène ne touche plus l'E27"
    );
    assert_ne!(
        state(&app, "sim-e14").await["color"],
        before,
        "la boucle continue sur l'E14"
    );

    // Commande de pièce : libère aussi. Plus d'appareil, plus d'exécution.
    let (_, room) = send(
        &app,
        Method::POST,
        "/api/rooms",
        json!({ "name": "Salon", "devices": ["sim-e14"] }),
    )
    .await;
    send(
        &app,
        Method::PUT,
        &format!("/api/rooms/{}/state", room["id"]),
        json!({ "on": false }),
    )
    .await;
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

#[tokio::test(start_paused = true)]
async fn a_later_scene_takes_over_the_bulbs_it_targets() {
    let (app, _, _) = app_at("2026-11-09T21:00").await;
    activate(&app, aurora()).await;
    let mut only_e14 = sunset();
    only_e14["tracks"].as_array_mut().unwrap().pop();
    activate(&app, only_e14).await;
    let runs = get(&app, "/api/runs").await;
    let names: Vec<(&str, &Value)> = runs
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["name"].as_str().unwrap(), &r["devices"]))
        .collect();
    assert_eq!(
        names,
        vec![
            ("Aurore", &json!(["sim-e27"])),
            ("Coucher de soleil", &json!(["sim-e14"]))
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn scenes_resume_at_their_position_after_a_restart() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let start = local("2026-11-09T21:00");
    let (before, _) = app_with(store.clone(), Arc::new(TestClock::new(start))).await;
    activate(&before, sunset()).await;
    // Un aperçu prend l'E27 : la scène enregistrée ne garde que l'E14.
    let mut preview = aurora();
    preview["tracks"].as_array_mut().unwrap().remove(0);
    let (_, preview) = send(&before, Method::POST, "/api/scenes/preview", preview).await;
    assert_eq!(get(&before, "/api/runs").await.as_array().unwrap().len(), 2);

    // Redémarrage 15 minutes plus tard : nouveau processus, nouvelle connexion aux ampoules.
    let later = start
        .checked_add(jiff::SignedDuration::from_mins(15))
        .unwrap();
    let (after, sim) = app_with(store, Arc::new(TestClock::new(later))).await;
    let runs = get(&after, "/api/runs").await;
    assert_eq!(
        runs.as_array().unwrap().len(),
        1,
        "l'aperçu {preview} n'est pas repris"
    );
    assert_eq!(runs[0]["name"], "Coucher de soleil");
    assert_eq!(runs[0]["started_ms"].as_i64(), Some(start.as_millisecond()));
    assert_eq!(
        runs[0]["devices"],
        json!(["sim-e14"]),
        "seuls les appareils encore pilotés"
    );
    // Chaque lampe repart vers le point clé de son segment en cours.
    common::wait_state(&after, "sim-e14", json!({"brightness_pct":5,"on":true})).await;
    let e14 = sim
        .device(&localux_domain::DeviceId::new("sim-e14"))
        .await
        .unwrap();
    assert_eq!((e14.state.brightness_pct, e14.state.on), (Some(5), true));

    wait(6 * 60).await;
    assert!(
        get(&after, "/api/runs")
            .await
            .as_array()
            .unwrap()
            .is_empty(),
        "fin à l'heure prévue"
    );
}

fn weekday_alarm(time: &str) -> Value {
    json!({
        "name": "Semaine", "time": time, "days": [1, 2, 3, 4, 5],
        "duration_min": 20, "devices": ["sim-e14", "sim-e27"]
    })
}

#[tokio::test(start_paused = true)]
async fn alarm_starts_alone_and_reaches_full_light_at_the_chosen_time() {
    // Lundi 9 novembre 2026, 06:00 à Zurich. Réveil 06:30, lever de soleil de 20 minutes.
    let (app, _, _) = app_at("2026-11-09T06:00").await;
    let (_, alarm) = send(&app, Method::POST, "/api/alarms", weekday_alarm("06:30")).await;
    assert_eq!(
        alarm["next_start_ms"].as_i64(),
        Some(local("2026-11-09T06:10").as_millisecond())
    );

    wait(9 * 60).await;
    assert!(
        get(&app, "/api/runs").await.as_array().unwrap().is_empty(),
        "pas avant 06:10"
    );
    wait(61).await;
    let runs = get(&app, "/api/runs").await;
    assert_eq!(runs[0]["source"]["kind"], "alarm");
    let e14 = state(&app, "sim-e14").await;
    assert_eq!(
        (e14["on"].as_bool(), e14["color_mode"].as_str()),
        (Some(true), Some("color")),
        "aube rouge sur l'E14"
    );
    assert!(
        state(&app, "sim-e27").await["color"].is_null(),
        "l'E27 reste en blanc"
    );

    wait(20 * 60).await;
    assert!(get(&app, "/api/runs").await.as_array().unwrap().is_empty());
    for id in ["sim-e14", "sim-e27"] {
        let s = state(&app, id).await;
        assert_eq!(
            (
                s["brightness_pct"].as_i64(),
                s["color_temperature_k"].as_i64()
            ),
            (Some(100), Some(4000)),
            "{id}"
        );
    }
    let alarms = get(&app, "/api/alarms").await;
    assert_eq!(
        alarms[0]["next_start_ms"].as_i64(),
        Some(local("2026-11-10T06:10").as_millisecond())
    );
}

#[tokio::test(start_paused = true)]
async fn service_started_during_a_sunrise_picks_it_up_where_it_should_be() {
    let (app, _, _) = app_at("2026-11-09T06:20").await;
    send(&app, Method::POST, "/api/alarms", weekday_alarm("06:30")).await;
    wait(1).await;
    let runs = get(&app, "/api/runs").await;
    assert_eq!(
        runs.as_array().unwrap().len(),
        1,
        "démarré en retard, à mi-parcours"
    );
    // 10 min sur 20 : l'E14 est dans son segment ambre (45 % du chemin de 1 à 100 %).
    assert_eq!(state(&app, "sim-e14").await["brightness_pct"], 46);
}

#[tokio::test(start_paused = true)]
async fn a_missed_sunrise_is_not_played_late() {
    let (app, _, _) = app_at("2026-11-09T06:40").await;
    send(&app, Method::POST, "/api/alarms", weekday_alarm("06:30")).await;
    wait(120).await;
    assert!(get(&app, "/api/runs").await.as_array().unwrap().is_empty());
    assert_eq!(state(&app, "sim-e14").await["on"], false);
}

#[tokio::test(start_paused = true)]
async fn a_stopped_sunrise_is_not_restarted() {
    let (app, _, _) = app_at("2026-11-09T06:09").await;
    send(&app, Method::POST, "/api/alarms", weekday_alarm("06:30")).await;
    wait(90).await;
    let run = get(&app, "/api/runs").await[0].clone();
    call(
        &app,
        Method::DELETE,
        &format!("/api/runs/{}", run["id"]),
        None,
        None,
    )
    .await;
    wait(180).await;
    assert!(
        get(&app, "/api/runs").await.as_array().unwrap().is_empty(),
        "l'occurrence est déjà consommée"
    );
}

#[tokio::test(start_paused = true)]
async fn a_one_time_alarm_disables_itself() {
    let (app, _, _) = app_at("2026-11-09T06:00").await;
    let mut once = weekday_alarm("06:30");
    once["days"] = json!([]);
    send(&app, Method::POST, "/api/alarms", once).await;
    wait(11 * 60).await;
    let alarms = get(&app, "/api/alarms").await;
    assert_eq!(alarms[0]["enabled"], false);
    assert_eq!(
        get(&app, "/api/runs").await.as_array().unwrap().len(),
        1,
        "le lever de soleil continue"
    );
}

#[tokio::test(start_paused = true)]
async fn auto_off_keeps_full_light_then_only_switches_off_owned_lamps() {
    let (app, _, store) = app_at("2026-11-09T06:09").await;
    let mut alarm = weekday_alarm("06:30");
    alarm["days"] = json!([]);
    alarm["auto_off_min"] = json!(2);
    let (status, saved) = send(&app, Method::POST, "/api/alarms", alarm).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(saved["auto_off_min"], 2);
    wait(21 * 60 + 1).await;
    assert_eq!(state(&app, "sim-e14").await["brightness_pct"], 100);
    assert_eq!(get(&app, "/api/alarms").await[0]["enabled"], false);
    assert_eq!(
        get(&app, "/api/runs").await[0]["ends_ms"],
        local("2026-11-09T06:32").as_millisecond()
    );
    let (status, _) = send(
        &app,
        Method::PUT,
        "/api/devices/sim-e27/state",
        json!({"on": true, "brightness_pct": 42}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    wait(118).await;
    assert_eq!(state(&app, "sim-e14").await["on"], true);
    wait(2).await;
    assert_eq!(state(&app, "sim-e14").await["on"], false);
    assert_eq!(state(&app, "sim-e27").await["brightness_pct"], 42);
    assert!(store.runs().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn auto_off_retries_only_the_unreachable_lamp() {
    let (app, sim, store) = app_at("2026-11-09T06:09").await;
    let mut alarm = weekday_alarm("06:30");
    alarm["auto_off_min"] = json!(1);
    send(&app, Method::POST, "/api/alarms", alarm).await;
    wait(21 * 60 + 1).await;
    set_e27(&sim, localux_domain::Availability::Disconnected);
    wait(60).await;
    assert_eq!(state(&app, "sim-e14").await["on"], false);
    assert_eq!(state(&app, "sim-e27").await["on"], true);
    assert_eq!(
        store.runs().unwrap()[0].devices,
        [localux_domain::DeviceId::new("sim-e27")]
    );
    set_e27(&sim, localux_domain::Availability::Connected);
    wait(15).await;
    assert_eq!(state(&app, "sim-e27").await["on"], false);
    assert!(store.runs().unwrap().is_empty());
}

fn saved_auto_off(store: &Store) {
    let start = local("2026-11-09T06:10").as_millisecond();
    let end = local("2026-11-09T06:30").as_millisecond();
    let mut definition = weekday_alarm("06:30");
    definition["days"] = json!([]);
    definition["enabled"] = json!(false);
    // La définition a été modifiée après le déclenchement. L'ancienne échéance est conservée.
    definition["auto_off_min"] = json!(80);
    let alarm = store
        .create_alarm(&serde_json::from_value(definition).unwrap())
        .unwrap();
    store.mark_alarm_fired(&alarm, start).unwrap();
    let source = json!({"kind":"alarm", "alarm_id":alarm.id, "start_ms":start,
        "auto_off":{"sunrise_end_ms":end,"at_ms":end + 120_000}});
    let lamps = [localux_domain::DeviceId::new("sim-e14")];
    store
        .insert_run(&source.to_string(), start, &lamps)
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn auto_off_restores_its_deadline_without_switching_the_lamp_on() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    saved_auto_off(&store);
    let clock = Arc::new(TestClock::new(local("2026-11-09T06:31")));
    let (app, sim) = app_with(store.clone(), clock).await;
    wait(1).await;
    assert_eq!(
        get(&app, "/api/runs").await[0]["ends_ms"],
        local("2026-11-09T06:32").as_millisecond()
    );
    assert_eq!(state(&app, "sim-e14").await["on"], false);
    // La lampe a gardé son état pendant le redémarrage du serveur.
    sim.apply(
        &localux_domain::DeviceId::new("sim-e14"),
        localux_domain::LightCommand::SetOn(true),
    )
    .await
    .unwrap();
    wait(60).await;
    assert_eq!(state(&app, "sim-e14").await["on"], false);
    assert!(store.runs().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_missed_auto_off_is_only_replayed_during_its_catch_up_window() {
    for (time, remains_on) in [("06:52", false), ("07:03", true)] {
        let store = Arc::new(Store::open_in_memory().unwrap());
        saved_auto_off(&store);
        let clock = Arc::new(TestClock::new(local(&format!("2026-11-09T{time}"))));
        let (app, sim) = app_with(store.clone(), clock).await;
        sim.apply(
            &localux_domain::DeviceId::new("sim-e14"),
            localux_domain::LightCommand::SetOn(true),
        )
        .await
        .unwrap();
        wait(1).await;
        assert_eq!(state(&app, "sim-e14").await["on"], remains_on);
        assert!(store.runs().unwrap().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_saved_alarm_waits_for_a_trusted_clock_and_respects_manual_control() {
    use localux_server::clock::Clock;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct SyncClock(TestClock, AtomicBool);
    impl Clock for SyncClock {
        fn now(&self) -> jiff::Timestamp {
            self.0.now()
        }
        fn synchronized(&self) -> bool {
            self.1.load(Ordering::Relaxed)
        }
    }

    for manual_control in [false, true] {
        let store = Arc::new(Store::open_in_memory().unwrap());
        saved_auto_off(&store);
        let clock = Arc::new(SyncClock(
            TestClock::new(local("2026-11-09T06:15")),
            AtomicBool::new(false),
        ));
        let (app, _) = app_with(store.clone(), clock.clone()).await;
        wait(1).await;
        assert_eq!(state(&app, "sim-e14").await["on"], false);
        assert_eq!(store.runs().unwrap().len(), 1);
        if manual_control {
            switch_on(&app, "sim-e14").await;
        }
        clock.1.store(true, Ordering::Relaxed);
        wait(60).await;
        assert_eq!(
            get(&app, "/api/runs").await.as_array().unwrap().len(),
            usize::from(!manual_control)
        );
        assert_eq!(state(&app, "sim-e14").await["on"], true);
        wait(17 * 60).await;
        assert_eq!(state(&app, "sim-e14").await["on"], manual_control);
    }
}

#[tokio::test(start_paused = true)]
async fn no_alarm_without_a_synchronized_clock() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let clock = Arc::new(TestClock::unsynchronized(local("2026-11-09T06:00")));
    let (app, _) = app_with(store, clock).await;
    send(&app, Method::POST, "/api/alarms", weekday_alarm("06:30")).await;
    wait(15 * 60).await;
    assert!(get(&app, "/api/runs").await.as_array().unwrap().is_empty());
    assert_eq!(get(&app, "/api/status").await["time_synchronized"], false);
}

#[tokio::test(start_paused = true)]
async fn alarm_takes_its_bulbs_from_a_running_scene() {
    let (app, _, _) = app_at("2026-11-09T06:00").await;
    activate(&app, aurora()).await;
    let mut alarm = weekday_alarm("06:30");
    alarm["devices"] = json!(["sim-e14"]);
    send(&app, Method::POST, "/api/alarms", alarm).await;
    wait(11 * 60).await;
    let runs = get(&app, "/api/runs").await;
    let owners: Vec<(&str, &Value)> = runs
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["source"]["kind"].as_str().unwrap(), &r["devices"]))
        .collect();
    assert_eq!(
        owners,
        vec![
            ("scene", &json!(["sim-e27"])),
            ("alarm", &json!(["sim-e14"]))
        ]
    );
}

fn warm_static() -> Value {
    json!({
        "schema": 1, "name": "Chaleureux", "fade_ms": 800,
        "tracks": [
            { "device": "sim-e14", "keyframes": [{ "t_ms": 0, "brightness_pct": 70, "color_temperature_k": 2700 }] },
            { "device": "sim-e27", "keyframes": [{ "t_ms": 0, "brightness_pct": 70, "color_temperature_k": 2700 }] }
        ]
    })
}

fn set_e27(sim: &localux_matter::SimBackend, availability: localux_domain::Availability) {
    sim.set_availability(&localux_domain::DeviceId::new("sim-e27"), availability)
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_scene_step_is_resent_when_the_bulb_answers_again() {
    let (app, sim, _) = app_at("2026-11-09T21:00").await;
    set_e27(&sim, localux_domain::Availability::Disconnected);
    activate(&app, warm_static()).await;
    common::wait_state(&app, "sim-e14", json!({"brightness_pct":70})).await;
    assert_eq!(state(&app, "sim-e14").await["brightness_pct"], 70);
    assert_ne!(state(&app, "sim-e27").await["brightness_pct"], 70);

    // La radio revient quelques secondes plus tard (clé Thread relancée).
    wait(5).await;
    set_e27(&sim, localux_domain::Availability::Connected);
    wait(10).await;
    let e27 = state(&app, "sim-e27").await;
    assert_eq!(
        (
            e27["on"].as_bool(),
            e27["brightness_pct"].as_i64(),
            e27["color_temperature_k"].as_i64()
        ),
        (Some(true), Some(70), Some(2700)),
        "étape renvoyée au retour de l'E27"
    );
}

#[tokio::test(start_paused = true)]
async fn a_bulb_back_after_a_minute_is_left_alone() {
    let (app, sim, _) = app_at("2026-11-09T21:00").await;
    set_e27(&sim, localux_domain::Availability::Disconnected);
    activate(&app, warm_static()).await;
    // Vraie coupure de courant : la lampe revient bien après la fenêtre de renvoi.
    wait(90).await;
    set_e27(&sim, localux_domain::Availability::Connected);
    wait(60).await;
    assert_ne!(
        state(&app, "sim-e27").await["brightness_pct"],
        70,
        "pas de rallumage tardif"
    );
}

#[tokio::test(start_paused = true)]
async fn a_scene_is_announced_before_a_silent_bulb_answers() {
    let (app, sim, _) = app_at("2026-11-09T21:00").await;
    // Clé Thread muette : la commande reste sans réponse jusqu'au délai de 5 s du moteur.
    sim.set_delay(
        &localux_domain::DeviceId::new("sim-e27"),
        Duration::from_secs(15),
    )
    .unwrap();
    let (status, saved) = send(&app, Method::POST, "/api/scenes", sunset()).await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    let uri = format!("/api/scenes/{}/activate", saved["id"]);
    let activation = tokio::spawn({
        let app = app.clone();
        async move { call(&app, Method::POST, &uri, None, None).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let runs = get(&app, "/api/runs").await;
    assert_eq!(
        runs.as_array().map(Vec::len),
        Some(1),
        "exécution affichée sans attendre l'E27 : {runs}"
    );
    let (status, _) = activation.await.unwrap();
    assert_eq!(status, StatusCode::OK);
    common::wait_state(&app, "sim-e14", json!({"on":true})).await;
    assert_eq!(
        state(&app, "sim-e14").await["on"],
        true,
        "l'E14 a reçu ses étapes sans attendre l'E27"
    );
}

#[tokio::test(start_paused = true)]
async fn a_manual_command_cancels_a_pending_resend() {
    let (app, sim, _) = app_at("2026-11-09T21:00").await;
    set_e27(&sim, localux_domain::Availability::Disconnected);
    activate(&app, warm_static()).await;
    set_e27(&sim, localux_domain::Availability::Connected);
    let (status, _) = send(
        &app,
        Method::PUT,
        "/api/devices/sim-e27/state",
        json!({ "on": true, "brightness_pct": 42 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    wait(30).await;
    assert_eq!(
        state(&app, "sim-e27").await["brightness_pct"],
        42,
        "la commande manuelle l'emporte sur le renvoi"
    );
}

// ------------------------------------------------------------- couvre-feux

/// Pièce contenant `devices` ; renvoie son identifiant.
async fn room(app: &axum::Router, name: &str, devices: &[&str]) -> Value {
    let (status, room) = send(
        app,
        Method::POST,
        "/api/rooms",
        json!({ "name": name, "devices": devices }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{room}");
    room["id"].clone()
}

async fn switch_on(app: &axum::Router, id: &str) {
    let (status, body) = send(
        app,
        Method::PUT,
        &format!("/api/devices/{id}/state"),
        json!({ "on": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn add_curfew(app: &axum::Router, time: &str, rooms: Value) -> Value {
    let (status, curfew) = send(
        app,
        Method::POST,
        "/api/curfews",
        json!({ "name": "Nuit", "time": time, "days": [1, 2, 3, 4, 5, 6, 7], "rooms": rooms }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{curfew}");
    curfew
}

#[tokio::test(start_paused = true)]
async fn a_curfew_switches_its_rooms_off_at_the_chosen_time() {
    // Lundi 9 novembre 2026, 22:50 à Zurich. Couvre-feu à 23:00 sur le salon (E14 seule).
    let (app, _, _) = app_at("2026-11-09T22:50").await;
    let salon = room(&app, "Salon", &["sim-e14"]).await;
    switch_on(&app, "sim-e14").await;
    switch_on(&app, "sim-e27").await;
    let curfew = add_curfew(&app, "23:00", json!([salon])).await;
    assert_eq!(
        curfew["next_ms"].as_i64(),
        Some(local("2026-11-09T23:00").as_millisecond())
    );

    wait(9 * 60).await;
    assert_eq!(state(&app, "sim-e14").await["on"], true, "pas avant 23:00");
    wait(61).await;
    assert_eq!(state(&app, "sim-e14").await["on"], false, "salon éteint");
    assert_eq!(
        state(&app, "sim-e27").await["on"],
        true,
        "l'E27, hors du salon, reste allumée"
    );
    assert_eq!(
        get(&app, "/api/curfews").await[0]["next_ms"].as_i64(),
        Some(local("2026-11-10T23:00").as_millisecond()),
        "prochaine extinction : le lendemain"
    );
    // On peut rallumer aussitôt : le couvre-feu ne recommence pas.
    switch_on(&app, "sim-e14").await;
    wait(10 * 60).await;
    assert_eq!(state(&app, "sim-e14").await["on"], true);
}

#[tokio::test(start_paused = true)]
async fn a_curfew_takes_its_lamps_from_a_running_scene() {
    let (app, _, _) = app_at("2026-11-09T22:58").await;
    let salon = room(&app, "Salon", &["sim-e14"]).await;
    activate(&app, aurora()).await;
    add_curfew(&app, "23:00", json!([salon])).await;
    wait(3 * 60).await;
    assert_eq!(state(&app, "sim-e14").await["on"], false);
    let runs = get(&app, "/api/runs").await;
    assert_eq!(
        runs[0]["devices"],
        json!(["sim-e27"]),
        "la scène continue sans l'E14"
    );
    assert_eq!(state(&app, "sim-e27").await["on"], true);
}

#[tokio::test(start_paused = true)]
async fn the_extinction_is_resent_when_the_bulb_answers_again() {
    let (app, sim, _) = app_at("2026-11-09T22:59").await;
    let chambre = room(&app, "Chambre", &["sim-e27"]).await;
    switch_on(&app, "sim-e27").await;
    add_curfew(&app, "23:00", json!([chambre])).await;
    // La clé Thread décroche juste avant l'heure, puis revient.
    wait(30).await;
    set_e27(&sim, localux_domain::Availability::Disconnected);
    wait(35).await;
    assert_eq!(state(&app, "sim-e27").await["on"], true);
    set_e27(&sim, localux_domain::Availability::Connected);
    wait(20).await;
    assert_eq!(
        state(&app, "sim-e27").await["on"],
        false,
        "extinction renvoyée"
    );
}

#[tokio::test(start_paused = true)]
async fn saving_a_curfew_after_its_time_switches_nothing_off_now() {
    let (app, _, _) = app_at("2026-11-09T23:10").await;
    let salon = room(&app, "Salon", &["sim-e14"]).await;
    switch_on(&app, "sim-e14").await;
    let curfew = add_curfew(&app, "23:00", json!([salon])).await;
    assert_eq!(
        curfew["next_ms"].as_i64(),
        Some(local("2026-11-10T23:00").as_millisecond())
    );
    wait(2 * 60).await;
    assert_eq!(state(&app, "sim-e14").await["on"], true);
}

#[tokio::test(start_paused = true)]
async fn a_curfew_missed_during_a_restart_is_applied_within_half_an_hour() {
    for (restart, applied) in [("2026-11-09T23:20", true), ("2026-11-09T23:40", false)] {
        let store = Arc::new(Store::open_in_memory().unwrap());
        {
            let clock = Arc::new(TestClock::new(local("2026-11-09T22:00")));
            let (before, _) = app_with(store.clone(), clock).await;
            let salon = room(&before, "Salon", &["sim-e14"]).await;
            add_curfew(&before, "23:00", json!([salon])).await;
        }
        // Service arrêté de 22:00 à `restart` : l'extinction de 23:00 n'a pas été faite.
        let clock = Arc::new(TestClock::new(local(restart)));
        let (_after, _) = app_with(store.clone(), clock).await;
        wait(1).await;
        let done = store.curfews().unwrap()[0].last_fired_ms;
        assert_eq!(
            done == Some(local("2026-11-09T23:00").as_millisecond()),
            applied,
            "redémarrage à {restart} : {done:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_caught_up_curfew_does_not_take_lamps_from_a_later_alarm() {
    for (curfew, remains_on) in [("06:00", true), ("06:12", false)] {
        let store = Arc::new(Store::open_in_memory().unwrap());
        {
            let clock = Arc::new(TestClock::new(local("2026-11-09T05:30")));
            let (app, _) = app_with(store.clone(), clock).await;
            let salon = room(&app, "Salon", &["sim-e14"]).await;
            add_curfew(&app, curfew, json!([salon])).await;
            send(&app, Method::POST, "/api/alarms", weekday_alarm("06:30")).await;
        }
        let clock = Arc::new(TestClock::new(local("2026-11-09T06:15")));
        let (app, _) = app_with(store, clock).await;
        wait(1).await;
        assert_eq!(state(&app, "sim-e14").await["on"], remains_on);
        assert_eq!(state(&app, "sim-e27").await["on"], true);
    }
}

#[tokio::test(start_paused = true)]
async fn no_curfew_without_a_synchronized_clock() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let clock = Arc::new(TestClock::unsynchronized(local("2026-11-09T22:59")));
    let (app, _) = app_with(store, clock).await;
    let salon = room(&app, "Salon", &["sim-e14"]).await;
    switch_on(&app, "sim-e14").await;
    add_curfew(&app, "23:00", json!([salon])).await;
    wait(5 * 60).await;
    assert_eq!(state(&app, "sim-e14").await["on"], true);
}

/// Boucle de 60 s reprise `restart_at` secondes après son activation : changements vus en 5 min.
async fn changes_after_restart(restart_at: i64) -> usize {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let start = local("2026-11-09T21:00");
    let (app, _) = app_with(store.clone(), Arc::new(TestClock::new(start))).await;
    let scene = json!({
        "schema": 1, "name": "Boucle", "fade_ms": 0, "duration_ms": 60_000, "loop": true,
        "tracks": [{ "device": "sim-e27", "keyframes": [
            { "t_ms": 0, "brightness_pct": 80 }, { "t_ms": 30_000, "brightness_pct": 30 }
        ]}]
    });
    let (_, saved) = send(&app, Method::POST, "/api/scenes", scene).await;
    let uri = format!("/api/scenes/{}/activate", saved["id"]);
    let (status, _) = call(&app, Method::POST, &uri, None, None).await;
    assert_eq!(status, StatusCode::OK);

    let later = start + jiff::SignedDuration::from_secs(restart_at);
    let (app, _) = app_with(store, Arc::new(TestClock::new(later))).await;
    wait(1).await;
    let brightness =
        async || get(&app, "/api/devices/sim-e27").await["state"]["brightness_pct"].clone();
    let mut last = brightness().await;
    let mut changes = 0;
    for _ in 0..300 {
        wait(1).await;
        let now = brightness().await;
        if now != last {
            changes += 1;
            last = now;
        }
    }
    changes
}

#[tokio::test(start_paused = true)]
async fn a_loop_goes_on_after_a_restart_in_any_segment() {
    for restart_at in [10, 45, 105] {
        let changes = changes_after_restart(restart_at).await;
        assert!(
            changes >= 8,
            "reprise à {restart_at} s : {changes} changement(s) en 5 min"
        );
    }
}

fn short_alarm(duration_min: u16, enabled: bool) -> Value {
    json!({
        "name": "R", "time": "07:00", "days": [1, 2, 3, 4, 5], "duration_min": duration_min,
        "devices": ["sim-e27"], "enabled": enabled
    })
}

async fn run_count(app: &axum::Router) -> usize {
    get(app, "/api/runs").await.as_array().unwrap().len()
}

#[tokio::test(start_paused = true)]
async fn a_stopped_alarm_stays_stopped_when_its_duration_changes() {
    // Plus long, puis plus court : le nouveau début serait passé, ou encore à venir.
    for duration in [45, 20] {
        let (app, _, _) = app_at("2026-11-09T06:29").await;
        let (_, saved) = send(&app, Method::POST, "/api/alarms", short_alarm(30, true)).await;
        wait(300).await;
        let runs = get(&app, "/api/runs").await;
        let uri = format!("/api/runs/{}", runs[0]["id"]);
        call(&app, Method::DELETE, &uri, None, None).await;
        let uri = format!("/api/alarms/{}", saved["id"]);
        let (status, _) = send(&app, Method::PUT, &uri, short_alarm(duration, true)).await;
        assert_eq!(status, StatusCode::OK);
        for _ in 0..30 {
            wait(60).await;
            assert_eq!(
                run_count(&app).await,
                0,
                "réveil arrêté reparti ({duration} min)"
            );
        }
        // Le lendemain à 06:50, le réveil est en cours : il n’est pas perdu.
        wait(24 * 3600 - 14 * 60).await;
        assert_eq!(
            run_count(&app).await,
            1,
            "réveil du lendemain ({duration} min)"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn disabling_an_alarm_stops_its_running_sunrise() {
    let (app, _, _) = app_at("2026-11-09T06:29").await;
    let (_, saved) = send(&app, Method::POST, "/api/alarms", short_alarm(30, true)).await;
    wait(300).await;
    assert_eq!(run_count(&app).await, 1);
    let uri = format!("/api/alarms/{}", saved["id"]);
    send(&app, Method::PUT, &uri, short_alarm(30, false)).await;
    wait(5).await;
    assert_eq!(run_count(&app).await, 0);
}

#[tokio::test(start_paused = true)]
async fn editing_a_fired_one_time_alarm_keeps_its_sunrise() {
    let (app, _, _) = app_at("2026-11-09T06:29").await;
    let mut alarm = short_alarm(30, true);
    alarm["days"] = json!([]);
    let (_, saved) = send(&app, Method::POST, "/api/alarms", alarm.clone()).await;
    wait(300).await;
    // Déclenché, donc désactivé tout seul : le renommer ne doit rien arrêter.
    alarm["enabled"] = json!(false);
    alarm["name"] = json!("Renommé");
    send(
        &app,
        Method::PUT,
        &format!("/api/alarms/{}", saved["id"]),
        alarm,
    )
    .await;
    wait(5).await;
    assert_eq!(run_count(&app).await, 1);
}

#[tokio::test]
async fn a_segment_too_long_for_a_lamp_is_refused() {
    let (app, _, _) = app_at("2026-11-09T21:00").await;
    let scene = json!({
        "schema": 1, "name": "Deux heures", "fade_ms": 0, "duration_ms": 7_200_000,
        "tracks": [{ "device": "sim-e27", "keyframes": [
            { "t_ms": 0, "brightness_pct": 80 }, { "t_ms": 7_200_000, "brightness_pct": 5 }
        ]}]
    });
    let (status, body) = send(&app, Method::POST, "/api/scenes", scene).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}
