//! Pièces, scènes, exécutions en cours, réveils et couvre-feux.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use localux_domain::{
    AlarmDefinition, AlarmId, CurfewDefinition, CurfewId, DeviceId, DeviceSnapshot, Room, RoomId,
    RoomRequest, SceneDefinition, SceneId, StateRequest,
};
use serde::Serialize;

use crate::app::{ApiError, AppState, no_content};
use crate::engine::{RunInfo, RunSource, StartRun};
use crate::notice::Topic;

/// Durée d'un test de réveil : le lever de soleil complet, accéléré.
const ALARM_TEST_MS: u32 = 30_000;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/rooms", get(list_rooms).post(create_room))
        .route("/rooms/{id}", put(update_room).delete(delete_room))
        .route("/rooms/{id}/state", put(set_room_state))
        .route("/scenes", get(list_scenes).post(create_scene))
        .route("/scenes/preview", post(preview_scene))
        .route(
            "/scenes/{id}",
            get(get_scene).put(update_scene).delete(delete_scene),
        )
        .route("/scenes/{id}/activate", post(activate_scene))
        .route("/runs", get(list_runs))
        .route("/runs/{id}", delete(stop_run))
        .route("/alarms", get(list_alarms).post(create_alarm))
        .route("/alarms/{id}", put(update_alarm).delete(delete_alarm))
        .route("/alarms/{id}/test", post(test_alarm))
        .route("/curfews", get(list_curfews).post(create_curfew))
        .route("/curfews/{id}", put(update_curfew).delete(delete_curfew))
}

fn created<T: Serialize>(value: T) -> Response {
    (StatusCode::CREATED, Json(value)).into_response()
}

// ------------------------------------------------------------------ pièces

async fn list_rooms(State(app): State<AppState>) -> Result<Json<Vec<Room>>, ApiError> {
    Ok(Json(app.store.rooms()?))
}

async fn validated_room(
    app: &AppState,
    body: Result<Json<RoomRequest>, JsonRejection>,
) -> Result<RoomRequest, ApiError> {
    let Json(request) = body?;
    let caps = app.capabilities().await?;
    Ok(request.validate(|d| caps.contains_key(d))?)
}

async fn create_room(
    State(app): State<AppState>,
    body: Result<Json<RoomRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let request = validated_room(&app, body).await?;
    let room = app.store.create_room(&request.name, &request.devices)?;
    app.notify(Topic::Rooms);
    Ok(created(room))
}

async fn update_room(
    State(app): State<AppState>,
    Path(id): Path<RoomId>,
    body: Result<Json<RoomRequest>, JsonRejection>,
) -> Result<Json<Room>, ApiError> {
    let request = validated_room(&app, body).await?;
    let room = app
        .store
        .update_room(id, &request.name, &request.devices)?
        .ok_or(ApiError::NotFound("pièce inconnue"))?;
    app.notify(Topic::Rooms);
    Ok(Json(room))
}

/// Supprime la pièce et ses scènes (arrêtées si elles tournent), et la retire des couvre-feux, de
/// l'extinction au départ et des boutons.
async fn delete_room(
    State(app): State<AppState>,
    Path(id): Path<RoomId>,
) -> Result<Response, ApiError> {
    let scenes: Vec<SceneId> = app
        .store
        .scenes()?
        .into_iter()
        .filter(|s| s.definition.room_id == Some(id))
        .map(|s| s.id)
        .collect();
    if !app.store.delete_room(id)? {
        return Err(ApiError::NotFound("pièce inconnue"));
    }
    app.engine
        .stop_matching(move |source| matches!(source, RunSource::Scene { scene_id } if scenes.contains(scene_id)))
        .await;
    app.notify(Topic::Rooms);
    app.notify(Topic::Scenes);
    app.notify(Topic::Curfews);
    app.notify(Topic::Presence);
    app.notify(Topic::Accessories);
    Ok(no_content())
}

#[derive(Serialize)]
pub(crate) struct DeviceFailure {
    pub(crate) device: DeviceId,
    pub(crate) error: &'static str,
    message: String,
}

#[derive(Serialize)]
pub(crate) struct RoomStateResult {
    updated: Vec<DeviceSnapshot>,
    /// Appareils sans aucune des capacités demandées (une ampoule blanche pour une couleur…).
    skipped: Vec<DeviceId>,
    pub(crate) errors: Vec<DeviceFailure>,
}

/// Commande de groupe : chaque appareil reçoit la part de la demande qu'il sait exécuter.
async fn set_room_state(
    State(app): State<AppState>,
    Path(id): Path<RoomId>,
    headers: HeaderMap,
    body: Result<Json<StateRequest>, JsonRejection>,
) -> Result<Json<RoomStateResult>, ApiError> {
    let Json(request) = body?;
    let room = app
        .store
        .room(id)?
        .ok_or(ApiError::NotFound("pièce inconnue"))?;
    let key = crate::app::command_key(&headers)?;
    Ok(Json(
        apply_to_devices(&app, room.devices, &request, key.as_deref()).await,
    ))
}

pub(crate) async fn apply_to_devices(
    app: &AppState,
    devices: Vec<DeviceId>,
    request: &StateRequest,
    key: Option<&str>,
) -> RoomStateResult {
    let mut result = RoomStateResult {
        updated: Vec::new(),
        skipped: Vec::new(),
        errors: Vec::new(),
    };
    let mut jobs = Vec::new();
    for device in devices {
        let app = app.clone();
        let request = request.clone();
        let key = key.map(String::from);
        let target = device.clone();
        let job = tokio::spawn(async move {
            match app.backend.device(&target).await {
                Ok(snapshot) => match request.adapted_to(&snapshot.capabilities) {
                    Some(adapted) => app
                        .apply_request(&target, adapted, key.as_deref())
                        .await
                        .map(Some),
                    None => Ok(None),
                },
                Err(e) => Err(ApiError::from(e)),
            }
        });
        jobs.push((device, job));
    }
    for (device, job) in jobs {
        let outcome = job.await.unwrap_or(Err(ApiError::Backend(
            localux_matter::BackendError::Journal,
        )));
        match outcome {
            Ok(Some(snapshot)) => result.updated.push(snapshot),
            Ok(None) => result.skipped.push(device),
            Err(e) => {
                let (_, error, message) = e.parts();
                result.errors.push(DeviceFailure {
                    device,
                    error,
                    message,
                });
            }
        }
    }
    result
}

// ------------------------------------------------------------------ scènes

#[derive(Serialize)]
struct SceneView {
    id: SceneId,
    #[serde(flatten)]
    definition: SceneDefinition,
}

async fn list_scenes(State(app): State<AppState>) -> Result<Json<Vec<SceneView>>, ApiError> {
    let scenes = app.store.scenes()?;
    Ok(Json(
        scenes
            .into_iter()
            .map(|s| SceneView {
                id: s.id,
                definition: s.definition,
            })
            .collect(),
    ))
}

async fn validated_scene(
    app: &AppState,
    definition: SceneDefinition,
) -> Result<SceneDefinition, ApiError> {
    let caps = app.capabilities().await?;
    Ok(definition.validate(|d| caps.get(d).copied())?)
}

async fn get_scene(
    State(app): State<AppState>,
    Path(id): Path<SceneId>,
) -> Result<Json<SceneView>, ApiError> {
    let scene = app
        .store
        .scene(id)?
        .ok_or(ApiError::NotFound("scène inconnue"))?;
    Ok(Json(SceneView {
        id,
        definition: scene.definition,
    }))
}

async fn create_scene(
    State(app): State<AppState>,
    body: Result<Json<SceneDefinition>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(definition) = body?;
    let definition = validated_scene(&app, definition).await?;
    let scene = app.store.create_scene(&definition)?;
    app.notify(Topic::Scenes);
    Ok(created(SceneView {
        id: scene.id,
        definition: scene.definition,
    }))
}

fn is_scene(id: SceneId) -> impl Fn(&RunSource) -> bool + Send + 'static {
    move |source| matches!(source, RunSource::Scene { scene_id } if *scene_id == id)
}

/// Remplace une scène ; si elle tourne, elle s'arrête (à relancer dans sa nouvelle version).
async fn update_scene(
    State(app): State<AppState>,
    Path(id): Path<SceneId>,
    body: Result<Json<SceneDefinition>, JsonRejection>,
) -> Result<Json<SceneView>, ApiError> {
    let Json(definition) = body?;
    let definition = validated_scene(&app, definition).await?;
    let scene = app
        .store
        .update_scene(id, &definition)?
        .ok_or(ApiError::NotFound("scène inconnue"))?;
    app.engine.stop_matching(is_scene(id)).await;
    app.notify(Topic::Scenes);
    Ok(Json(SceneView {
        id,
        definition: scene.definition,
    }))
}

async fn delete_scene(
    State(app): State<AppState>,
    Path(id): Path<SceneId>,
) -> Result<Response, ApiError> {
    if !app.store.delete_scene(id)? {
        return Err(ApiError::NotFound("scène inconnue"));
    }
    app.engine.stop_matching(is_scene(id)).await;
    app.notify(Topic::Scenes);
    app.notify(Topic::Accessories);
    Ok(no_content())
}

async fn start_now(
    app: &AppState,
    name: String,
    source: RunSource,
    definition: &SceneDefinition,
) -> Result<Json<RunInfo>, ApiError> {
    let run = StartRun {
        name,
        source,
        plan: definition.plan(),
        origin_ms: app.clock.now().as_millisecond(),
        elapsed_ms: 0,
        stored_id: None,
    };
    let info = app
        .engine
        .start(run)
        .await
        .ok_or(ApiError::NotFound("moteur de scènes indisponible"))?;
    Ok(Json(info))
}

async fn activate_scene(
    State(app): State<AppState>,
    Path(id): Path<SceneId>,
) -> Result<Json<RunInfo>, ApiError> {
    activate(&app, id).await
}

/// Active une scène enregistrée, revalidée contre les appareils présents.
pub(crate) async fn activate(app: &AppState, id: SceneId) -> Result<Json<RunInfo>, ApiError> {
    let scene = app
        .store
        .scene(id)?
        .ok_or(ApiError::NotFound("scène inconnue"))?;
    let definition = validated_scene(app, scene.definition).await?;
    start_now(
        app,
        definition.name.clone(),
        RunSource::Scene { scene_id: id },
        &definition,
    )
    .await
}

/// Essaie sur les lampes une scène non enregistrée (éditeur). Jamais reprise après redémarrage.
async fn preview_scene(
    State(app): State<AppState>,
    body: Result<Json<SceneDefinition>, JsonRejection>,
) -> Result<Json<RunInfo>, ApiError> {
    let Json(definition) = body?;
    let definition = validated_scene(&app, definition).await?;
    start_now(
        &app,
        definition.name.clone(),
        RunSource::Preview,
        &definition,
    )
    .await
}

// -------------------------------------------------------- exécutions en cours

async fn list_runs(State(app): State<AppState>) -> Json<Vec<RunInfo>> {
    Json(app.engine.runs().to_vec())
}

/// Arrête une exécution et éteint ses lampes.
async fn stop_run(State(app): State<AppState>, Path(id): Path<u64>) -> Result<Response, ApiError> {
    if app.engine.stop(id).await {
        Ok(no_content())
    } else {
        Err(ApiError::NotFound("exécution inconnue ou terminée"))
    }
}

// ----------------------------------------------------------------- réveils

#[derive(Serialize)]
struct AlarmView {
    id: AlarmId,
    #[serde(flatten)]
    definition: AlarmDefinition,
    /// Prochain lever de soleil (ms Unix), si le réveil est actif.
    next_start_ms: Option<i64>,
    next_end_ms: Option<i64>,
}

fn alarm_view(app: &AppState, id: AlarmId, definition: AlarmDefinition) -> AlarmView {
    let next = definition
        .enabled
        .then(|| definition.occurrence_ending_after(app.clock.now(), &app.time_zone))
        .flatten();
    AlarmView {
        id,
        next_start_ms: next.map(|o| o.start.as_millisecond()),
        next_end_ms: next.map(|o| o.end.as_millisecond()),
        definition,
    }
}

async fn list_alarms(State(app): State<AppState>) -> Result<Json<Vec<AlarmView>>, ApiError> {
    let alarms = app.store.alarms()?;
    Ok(Json(
        alarms
            .into_iter()
            .map(|a| alarm_view(&app, a.id, a.definition))
            .collect(),
    ))
}

async fn validated_alarm(
    app: &AppState,
    body: Result<Json<AlarmDefinition>, JsonRejection>,
) -> Result<AlarmDefinition, ApiError> {
    let Json(definition) = body?;
    let caps = app.capabilities().await?;
    Ok(definition.validate(|d| caps.contains_key(d))?)
}

fn alarms_changed(app: &AppState) {
    app.schedule_changed.notify_one();
    app.notify(Topic::Alarms);
}

async fn create_alarm(
    State(app): State<AppState>,
    body: Result<Json<AlarmDefinition>, JsonRejection>,
) -> Result<Response, ApiError> {
    let definition = validated_alarm(&app, body).await?;
    let alarm = app.store.create_alarm(&definition)?;
    alarms_changed(&app);
    Ok(created(alarm_view(&app, alarm.id, alarm.definition)))
}

async fn stop_alarm_runs(app: &AppState, id: AlarmId) {
    app.engine
        .stop_matching(
            move |source| matches!(source, RunSource::Alarm { alarm_id, .. } if *alarm_id == id),
        )
        .await;
}

async fn update_alarm(
    State(app): State<AppState>,
    Path(id): Path<AlarmId>,
    body: Result<Json<AlarmDefinition>, JsonRejection>,
) -> Result<Json<AlarmView>, ApiError> {
    let definition = validated_alarm(&app, body).await?;
    let unknown = || ApiError::NotFound("réveil inconnu");
    let old = app.store.alarm(id)?.ok_or_else(unknown)?;
    let fired_ms =
        crate::alarms::moved_fired_start(&old, &definition, app.clock.now(), &app.time_zone);
    let alarm = app
        .store
        .update_alarm(id, &definition, fired_ms)?
        .ok_or_else(unknown)?;
    // Désactiver un réveil arrête son lever de soleil en cours, comme le supprimer. Un réveil unique
    // se désactive tout seul en se déclenchant : le modifier ensuite n'arrête rien.
    if old.definition.enabled && !alarm.definition.enabled {
        stop_alarm_runs(&app, id).await;
    }
    alarms_changed(&app);
    Ok(Json(alarm_view(&app, id, alarm.definition)))
}

async fn delete_alarm(
    State(app): State<AppState>,
    Path(id): Path<AlarmId>,
) -> Result<Response, ApiError> {
    if !app.store.delete_alarm(id)? {
        return Err(ApiError::NotFound("réveil inconnu"));
    }
    stop_alarm_runs(&app, id).await;
    alarms_changed(&app);
    Ok(no_content())
}

/// Joue le lever de soleil du réveil en 30 secondes, pour le régler.
async fn test_alarm(
    State(app): State<AppState>,
    Path(id): Path<AlarmId>,
) -> Result<Json<RunInfo>, ApiError> {
    let alarm = app
        .store
        .alarm(id)?
        .ok_or(ApiError::NotFound("réveil inconnu"))?;
    let scene =
        crate::alarms::sunrise(app.backend.as_ref(), &alarm.definition, ALARM_TEST_MS).await;
    if scene.tracks.is_empty() {
        return Err(ApiError::NotFound("aucun appareil du réveil n'est présent"));
    }
    start_now(
        &app,
        format!("Test : {}", alarm.definition.name),
        RunSource::Preview,
        &scene,
    )
    .await
}

// ------------------------------------------------------------- couvre-feux

#[derive(Serialize)]
struct CurfewView {
    id: CurfewId,
    #[serde(flatten)]
    definition: CurfewDefinition,
    /// Prochaine extinction (ms Unix), si le couvre-feu est actif.
    next_ms: Option<i64>,
}

fn curfew_view(app: &AppState, id: CurfewId, definition: CurfewDefinition) -> CurfewView {
    let next = definition
        .enabled
        .then(|| definition.next_after(app.clock.now(), &app.time_zone))
        .flatten();
    CurfewView {
        id,
        next_ms: next.map(|t| t.as_millisecond()),
        definition,
    }
}

async fn list_curfews(State(app): State<AppState>) -> Result<Json<Vec<CurfewView>>, ApiError> {
    let curfews = app.store.curfews()?;
    Ok(Json(
        curfews
            .into_iter()
            .map(|c| curfew_view(&app, c.id, c.definition))
            .collect(),
    ))
}

async fn validated_curfew(
    app: &AppState,
    body: Result<Json<CurfewDefinition>, JsonRejection>,
) -> Result<CurfewDefinition, ApiError> {
    let Json(definition) = body?;
    let rooms: Vec<RoomId> = app.store.rooms()?.into_iter().map(|r| r.id).collect();
    Ok(definition.validate(|id| rooms.contains(&id))?)
}

/// Extinction de la dernière demi-heure à écarter : créer, modifier ou réactiver un couvre-feu
/// n'éteint rien tout de suite (la prochaine extinction affichée est celle qui sera faite).
fn skipped_extinction(app: &AppState, definition: &CurfewDefinition) -> Option<i64> {
    definition
        .due_at(app.clock.now(), &app.time_zone)
        .map(|t| t.as_millisecond())
}

fn curfews_changed(app: &AppState) {
    app.schedule_changed.notify_one();
    app.notify(Topic::Curfews);
}

async fn create_curfew(
    State(app): State<AppState>,
    body: Result<Json<CurfewDefinition>, JsonRejection>,
) -> Result<Response, ApiError> {
    let definition = validated_curfew(&app, body).await?;
    let skip = skipped_extinction(&app, &definition);
    let curfew = app.store.create_curfew(&definition, skip)?;
    curfews_changed(&app);
    Ok(created(curfew_view(&app, curfew.id, curfew.definition)))
}

async fn update_curfew(
    State(app): State<AppState>,
    Path(id): Path<CurfewId>,
    body: Result<Json<CurfewDefinition>, JsonRejection>,
) -> Result<Json<CurfewView>, ApiError> {
    let definition = validated_curfew(&app, body).await?;
    let skip = skipped_extinction(&app, &definition);
    let curfew = app
        .store
        .update_curfew(id, &definition, skip)?
        .ok_or(ApiError::NotFound("couvre-feu inconnu"))?;
    curfews_changed(&app);
    Ok(Json(curfew_view(&app, id, curfew.definition)))
}

async fn delete_curfew(
    State(app): State<AppState>,
    Path(id): Path<CurfewId>,
) -> Result<Response, ApiError> {
    if !app.store.delete_curfew(id)? {
        return Err(ApiError::NotFound("couvre-feu inconnu"));
    }
    curfews_changed(&app);
    Ok(no_content())
}
