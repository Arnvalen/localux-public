//! Boutons et capteurs : API, action des appuis, relevé des mesures.

use std::collections::HashMap;
use std::time::Duration;

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use localux_domain::{
    AccessoryEvent, AccessorySnapshot, Availability, ButtonAction, ButtonBinding, DeviceId, Press,
    Readings, RoomId, StateRequest, normalize_name, validate_bindings,
};
use localux_matter::BackendError;
use localux_store::Measurement;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;

use crate::app::{ApiError, AppState, CommandKeys, RenameRequest, no_content};
use crate::catalog::{activate, apply_to_devices};
use crate::notice::Topic;

/// Un relevé toutes les 5 min : assez pour suivre l'air d'une pièce, peu d'écritures sur la carte SD.
const RECORD_EVERY: Duration = Duration::from_secs(5 * 60);
const KEEP_MS: i64 = 30 * 24 * HOUR_MS;
const HOUR_MS: i64 = 3_600_000;
const MAX_HISTORY_HOURS: i64 = 30 * 24;
/// Nombre de points d'un graphique : au-delà, l'écran d'un téléphone ne les distingue plus.
const MAX_POINTS: i64 = 300;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/accessories", get(list))
        .route("/accessories/{id}", patch(rename))
        .route("/accessories/{id}/actions", put(set_actions))
        .route("/accessories/{id}/history", get(history))
        .route("/sim/accessories/{id}", put(sim_change))
        .route("/sim/accessories/{id}/press", post(sim_press))
}

#[derive(Serialize)]
struct AccessoryView {
    #[serde(flatten)]
    accessory: AccessorySnapshot,
    actions: Vec<ButtonBinding>,
}

async fn find(app: &AppState, id: &DeviceId) -> Result<AccessorySnapshot, ApiError> {
    app.backend
        .accessories()
        .await?
        .into_iter()
        .find(|a| a.id == *id)
        .ok_or_else(|| BackendError::UnknownDevice(id.clone()).into())
}

fn view(app: &AppState, accessory: AccessorySnapshot) -> Result<AccessoryView, ApiError> {
    let actions = app
        .store
        .button_bindings()?
        .into_iter()
        .filter_map(|(id, binding)| (id == accessory.id).then_some(binding))
        .collect();
    Ok(AccessoryView {
        accessory: app.named_accessory(accessory),
        actions,
    })
}

async fn list(State(app): State<AppState>) -> Result<Json<Vec<AccessoryView>>, ApiError> {
    let mut actions: HashMap<DeviceId, Vec<ButtonBinding>> = HashMap::new();
    for (id, binding) in app.store.button_bindings()? {
        actions.entry(id).or_default().push(binding);
    }
    let accessories = app.backend.accessories().await?;
    Ok(Json(
        accessories
            .into_iter()
            .map(|a| AccessoryView {
                actions: actions.remove(&a.id).unwrap_or_default(),
                accessory: app.named_accessory(a),
            })
            .collect(),
    ))
}

async fn rename(
    State(app): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<RenameRequest>, JsonRejection>,
) -> Result<Json<AccessoryView>, ApiError> {
    let Json(request) = body?;
    let accessory = find(&app, &DeviceId::new(id)).await?;
    let name = request.name.as_deref().map(normalize_name).transpose()?;
    app.set_name(&accessory.id, name)?;
    app.notify(Topic::Accessories);
    Ok(Json(view(&app, accessory)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionsRequest {
    actions: Vec<ButtonBinding>,
}

/// Remplace toutes les actions d'une télécommande.
async fn set_actions(
    State(app): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<ActionsRequest>, JsonRejection>,
) -> Result<Json<AccessoryView>, ApiError> {
    let Json(ActionsRequest { actions }) = body?;
    let accessory = find(&app, &DeviceId::new(id)).await?;
    let rooms = app.store.rooms()?;
    let scenes = app.store.scenes()?;
    validate_bindings(
        &actions,
        accessory.buttons,
        |id| rooms.iter().any(|r| r.id == id),
        |id| scenes.iter().any(|s| s.id == id),
    )?;
    app.store.set_button_bindings(&accessory.id, &actions)?;
    app.notify(Topic::Accessories);
    Ok(Json(view(&app, accessory)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryQuery {
    hours: Option<i64>,
}

#[derive(Serialize)]
struct History {
    from_ms: i64,
    to_ms: i64,
    /// Durée moyennée dans chaque point ; un écart plus grand est un trou dans les mesures.
    bucket_ms: i64,
    points: Vec<Measurement>,
}

async fn history(
    State(app): State<AppState>,
    Path(id): Path<String>,
    query: Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<History>, ApiError> {
    let Query(query) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let hours = query.hours.unwrap_or(24);
    if !(1..=MAX_HISTORY_HOURS).contains(&hours) {
        return Err(ApiError::BadRequest(format!(
            "durée de 1 à {MAX_HISTORY_HOURS} heures"
        )));
    }
    let accessory = find(&app, &DeviceId::new(id)).await?;
    let to_ms = app.clock.now().as_millisecond();
    let span_ms = hours * HOUR_MS;
    let record_ms = i64::try_from(RECORD_EVERY.as_millis()).unwrap_or(i64::MAX);
    let bucket_ms = record_ms.max(span_ms / MAX_POINTS);
    let from_ms = to_ms - span_ms;
    Ok(Json(History {
        from_ms,
        to_ms,
        bucket_ms,
        points: app.store.measurements(&accessory.id, from_ms, bucket_ms)?,
    }))
}

// ------------------------------------------------------------- appuis et relevés

/// Lance l'écoute des boutons et le relevé des capteurs.
pub(crate) fn spawn(app: &AppState) {
    let mut events = app.backend.subscribe_accessories();
    let state = app.clone();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(AccessoryEvent::Pressed { id, button, press }) => {
                    // À part : une lampe muette ne retarde pas l'appui suivant.
                    tokio::spawn(pressed(state.clone(), id, button, press));
                }
                Ok(AccessoryEvent::Changed { .. }) => {}
                Err(RecvError::Lagged(lost)) => {
                    tracing::warn!(lost, "appuis ou mesures perdus");
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
    let state = app.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(RECORD_EVERY).await;
            record(&state).await;
        }
    });
}

async fn pressed(app: AppState, id: DeviceId, button: u8, press: Press) {
    let action = match app.store.button_action(&id, button, press) {
        Ok(Some(action)) => action,
        Ok(None) => return,
        Err(e) => {
            tracing::error!(error = %e, "action du bouton illisible");
            return;
        }
    };
    if let Err(e) = run(&app, action).await {
        let (_, code, message) = e.parts();
        tracing::warn!(%id, button, press = press.as_str(), code, message, "action du bouton non faite");
    }
}

async fn run(app: &AppState, action: ButtonAction) -> Result<(), ApiError> {
    match action {
        ButtonAction::Off { room_id } => {
            let devices = targets(app, room_id).await?;
            switch_off(app, devices).await;
        }
        ButtonAction::On { room_id } => {
            let devices = targets(app, room_id).await?;
            switch_on(app, devices).await;
        }
        ButtonAction::Toggle { room_id } => {
            let devices = targets(app, room_id).await?;
            let lit = app.backend.devices().await?.into_iter().any(|d| {
                d.availability == Availability::Connected && d.state.on && devices.contains(&d.id)
            });
            if lit {
                switch_off(app, devices).await;
            } else {
                switch_on(app, devices).await;
            }
        }
        ButtonAction::Scene { scene_id } => {
            let _ = activate(app, scene_id).await?;
        }
    }
    Ok(())
}

/// Lampes de la pièce, ou toutes celles de l'appartement.
async fn targets(app: &AppState, room_id: Option<RoomId>) -> Result<Vec<DeviceId>, ApiError> {
    match room_id {
        Some(id) => Ok(app
            .store
            .room(id)?
            .ok_or(ApiError::NotFound("pièce inconnue"))?
            .devices),
        None => Ok(app
            .backend
            .devices()
            .await?
            .into_iter()
            .map(|d| d.id)
            .collect()),
    }
}

/// Personne ne regarde l'écran en quittant la pièce : l'extinction est renvoyée pendant une minute
/// à une lampe qui ne répond pas, comme pour un couvre-feu.
async fn switch_off(app: &AppState, devices: Vec<DeviceId>) {
    app.engine.switch_off(devices, i64::MAX).await;
}

async fn switch_on(app: &AppState, devices: Vec<DeviceId>) {
    let request = StateRequest {
        on: Some(true),
        ..StateRequest::default()
    };
    let result = apply_to_devices(app, devices, &request, &CommandKeys::default()).await;
    for failure in result.errors {
        tracing::warn!(id = %failure.device, error = failure.error, "lampe non allumée par le bouton");
    }
}

/// Sans heure fiable, une mesure serait rangée au mauvais endroit : elle n'est pas gardée.
async fn record(app: &AppState) {
    if !app.clock.synchronized() {
        return;
    }
    let accessories = match app.backend.accessories().await {
        Ok(accessories) => accessories,
        Err(e) => {
            tracing::warn!(error = %e, "capteurs illisibles");
            return;
        }
    };
    let readings: Vec<_> = accessories
        .into_iter()
        .filter(|a| a.availability == Availability::Connected && !a.readings.is_empty())
        .map(|a| (a.id, a.readings))
        .collect();
    if readings.is_empty() {
        return;
    }
    let now_ms = app.clock.now().as_millisecond();
    if let Err(e) = app
        .store
        .add_measurements(now_ms, &readings, now_ms - KEEP_MS)
    {
        tracing::warn!(error = %e, "mesures non enregistrées");
    }
}

// ------------------------------------------------------------------ simulation

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SimChange {
    availability: Option<Availability>,
    readings: Option<Readings>,
}

async fn sim_change(
    State(app): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<SimChange>, JsonRejection>,
) -> Result<Json<AccessoryView>, ApiError> {
    let sim = app.simulator()?;
    let Json(change) = body?;
    let id = DeviceId::new(id);
    if let Some(availability) = change.availability {
        sim.set_accessory_availability(&id, availability)?;
    }
    if let Some(readings) = change.readings {
        sim.set_readings(&id, readings)?;
    }
    let accessory = find(&app, &id).await?;
    Ok(Json(view(&app, accessory)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SimPress {
    button: u8,
    press: Press,
}

async fn sim_press(
    State(app): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<SimPress>, JsonRejection>,
) -> Result<Response, ApiError> {
    let sim = app.simulator()?;
    let Json(SimPress { button, press }) = body?;
    sim.press(&DeviceId::new(id), button, press)?;
    Ok(no_content())
}
