//! API HTTP de Localux : routeur, garde-fou par jeton, erreurs JSON, appareils et flux d'événements.
//! Pièces, scènes, exécutions et réveils : voir [`crate::catalog`].

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_SECURITY_POLICY, REFERRER_POLICY, WWW_AUTHENTICATE,
    X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use jiff::tz::TimeZone;
use localux_domain::{
    AccessoryEvent, AccessorySnapshot, AlarmError, Availability, BindingError, Capabilities,
    CommandError, CurfewError, DeviceEvent, DeviceId, DeviceSnapshot, NameError, PresenceError,
    RoomError, SceneError, StateRequest, normalize_name,
};
use localux_matter::{BackendError, MatterBackend, SimBackend};
use localux_store::{Store, StoreError, StoredRun};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{Notify, broadcast};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::{BroadcastStream, WatchStream};

use crate::alarms::Scheduler;
use crate::clock::{Clock, SystemClock};
use crate::commands::{self, CommandBus, QueueConfig};
use crate::engine::{Engine, RunSource, StartRun, restrict_plan};
use crate::notice::Topic;
use crate::{accessories, catalog, presence, web};

const CSP: &str = "default-src 'self'; img-src 'self' data:; connect-src 'self'; \
                   frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// Taille maximale d'un corps de requête (une scène compacte pèse quelques Kio).
const MAX_BODY_BYTES: usize = 64 * 1024;

/// Fuseau horaire par défaut des réveils.
pub const DEFAULT_TIME_ZONE: &str = "Europe/Zurich";

/// Persistance, fuseau et horloge du service.
pub struct Services {
    pub store: Arc<Store>,
    pub time_zone: TimeZone,
    pub clock: Arc<dyn Clock>,
}

impl Services {
    /// Base en mémoire, Europe/Zurich, horloge système (tests et essais).
    pub fn in_memory() -> Self {
        Self {
            store: Arc::new(Store::open_in_memory().expect("SQLite en mémoire")),
            time_zone: TimeZone::get(DEFAULT_TIME_ZONE).unwrap_or(TimeZone::UTC),
            clock: Arc::new(SystemClock::new(false)),
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub(crate) backend: Arc<dyn MatterBackend>,
    pub(crate) commands: Arc<CommandBus>,
    /// Présent seulement avec l'adaptateur simulé : sert aux scénarios de coupure.
    sim: Option<Arc<SimBackend>>,
    /// Jeton attendu dans `Authorization: Bearer`. `None` : API ouverte (boucle locale uniquement).
    token: Option<Arc<str>>,
    started: Instant,
    pub(crate) store: Arc<Store>,
    pub(crate) engine: Engine,
    pub(crate) time_zone: TimeZone,
    pub(crate) clock: Arc<dyn Clock>,
    /// Noms donnés par l'utilisateur, prioritaires sur ceux du backend.
    names: Arc<RwLock<HashMap<DeviceId, String>>>,
    pub(crate) notices: broadcast::Sender<Topic>,
    /// Réveils ou couvre-feux modifiés : l'ordonnanceur recalcule sa prochaine échéance.
    pub(crate) schedule_changed: Arc<Notify>,
    pub(crate) presence: Arc<presence::Monitor>,
}

impl AppState {
    pub async fn new(backend: Arc<dyn MatterBackend>, token: Option<String>) -> Self {
        Self::start(backend, None, token, Services::in_memory()).await
    }

    pub async fn simulated(sim: Arc<SimBackend>, token: Option<String>) -> Self {
        let backend: Arc<dyn MatterBackend> = sim.clone();
        Self::start(backend, Some(sim), token, Services::in_memory()).await
    }

    /// Démarre le moteur de scènes, reprend les exécutions interrompues par un redémarrage,
    /// puis lance l'ordonnanceur des réveils et des couvre-feux.
    pub async fn start(
        backend: Arc<dyn MatterBackend>,
        sim: Option<Arc<SimBackend>>,
        token: Option<String>,
        services: Services,
    ) -> Self {
        let Services {
            store,
            time_zone,
            clock,
        } = services;
        let names = store.device_names().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "noms d'appareils illisibles");
            HashMap::new()
        });
        let commands = CommandBus::new(backend, store.clone(), QueueConfig::default());
        if let Err(e) = commands.recover(clock.synchronized()).await {
            tracing::error!(error = %e, "reprise des commandes impossible");
        }
        let backend: Arc<dyn MatterBackend> = commands.clone();
        let (saved_alarms, saved_scenes): (Vec<_>, Vec<_>) = store
            .runs()
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "exécutions à reprendre illisibles");
                Vec::new()
            })
            .into_iter()
            .partition(|row| {
                matches!(
                    serde_json::from_str(&row.source),
                    Ok(RunSource::Alarm { .. })
                )
            });
        let state = Self {
            engine: Engine::spawn(backend.clone(), store.clone(), &saved_alarms),
            backend,
            commands,
            presence: Arc::new(presence::Monitor::new(sim.is_some())),
            sim,
            token: token.map(Arc::from),
            started: Instant::now(),
            store,
            time_zone,
            clock,
            names: Arc::new(RwLock::new(names)),
            notices: broadcast::channel(16).0,
            schedule_changed: Arc::new(Notify::new()),
        };
        state.resume_scenes(saved_scenes).await;
        Scheduler {
            store: state.store.clone(),
            engine: state.engine.clone(),
            backend: state.backend.clone(),
            time_zone: state.time_zone.clone(),
            clock: state.clock.clone(),
            changed: state.schedule_changed.clone(),
            notices: state.notices.clone(),
        }
        .spawn(saved_alarms);
        accessories::spawn(&state);
        presence::spawn(&state);
        state
    }

    async fn resume_scenes(&self, runs: Vec<StoredRun>) {
        let now_ms = self.clock.now().as_millisecond();
        for stored in runs {
            let Ok(source @ RunSource::Scene { scene_id }) = serde_json::from_str(&stored.source)
            else {
                let _ = self.store.delete_run(stored.id);
                continue;
            };
            let Some(scene) = self.store.scene(scene_id).ok().flatten() else {
                let _ = self.store.delete_run(stored.id);
                continue;
            };
            let elapsed_ms = u64::try_from(now_ms - stored.origin_ms).unwrap_or(0);
            let resumed = self
                .engine
                .start(StartRun {
                    name: scene.definition.name.clone(),
                    source,
                    plan: restrict_plan(scene.definition.plan(), &stored.devices),
                    origin_ms: stored.origin_ms,
                    elapsed_ms,
                    stored_id: Some(stored.id),
                })
                .await;
            tracing::info!(
                run = stored.id,
                elapsed_ms,
                resumed = resumed.is_some(),
                "reprise après redémarrage"
            );
        }
    }

    pub(crate) fn named(&self, mut snapshot: DeviceSnapshot) -> DeviceSnapshot {
        if let Ok(Some(command)) = self.store.last_command(&snapshot.id)
            && delivery_is_current(&command, commands::now_ms())
        {
            snapshot.delivery = Some(localux_domain::CommandDelivery {
                id: command.id,
                phase: command.phase,
                state_read: command.state_read,
            });
        }
        self.rename(&snapshot.id, &mut snapshot.name);
        snapshot
    }

    pub(crate) fn named_accessory(&self, mut accessory: AccessorySnapshot) -> AccessorySnapshot {
        self.rename(&accessory.id, &mut accessory.name);
        accessory
    }

    /// Remplace le nom relevé sur l'appareil par celui qu'a donné l'utilisateur.
    fn rename(&self, id: &DeviceId, name: &mut String) {
        let names = self.names.read().unwrap_or_else(|e| e.into_inner());
        if let Some(chosen) = names.get(id) {
            name.clone_from(chosen);
        }
    }

    /// Enregistre le nom donné par l'utilisateur ; `None` rétablit celui de l'appareil.
    pub(crate) fn set_name(&self, id: &DeviceId, name: Option<String>) -> Result<(), ApiError> {
        self.store.set_device_name(id, name.as_deref())?;
        let mut names = self.names.write().unwrap_or_else(|e| e.into_inner());
        match name {
            Some(name) => names.insert(id.clone(), name),
            None => names.remove(id),
        };
        Ok(())
    }

    pub(crate) fn simulator(&self) -> Result<&SimBackend, ApiError> {
        self.sim.as_deref().ok_or(ApiError::NotFound(
            "disponible uniquement avec le backend simulé",
        ))
    }

    pub(crate) fn notify(&self, topic: Topic) {
        let _ = self.notices.send(topic);
    }

    /// Capacités des appareils connus du backend.
    pub(crate) async fn capabilities(&self) -> Result<HashMap<DeviceId, Capabilities>, ApiError> {
        Ok(self
            .backend
            .devices()
            .await?
            .into_iter()
            .map(|d| (d.id, d.capabilities))
            .collect())
    }

    /// Applique une demande à un appareil, après validation contre ses capacités.
    pub(crate) async fn apply_request(
        &self,
        id: &DeviceId,
        request: StateRequest,
        keys: &CommandKeys,
    ) -> Result<DeviceSnapshot, ApiError> {
        let snapshot = self.backend.device(id).await?;
        // Validation contre les capacités réelles de l'appareil : aucune commande n'est simulée.
        let commands = request.into_commands(&snapshot.capabilities)?;
        let prepared = self
            .commands
            .prepare(id, commands, keys.own.as_deref())
            .await?
            .replacing(keys.replaced.clone());
        if !prepared.is_replay() {
            self.engine.release(vec![id.clone()]).await;
        }
        let snapshot = self.commands.submit_prepared(prepared).await?;
        Ok(self.named(snapshot))
    }
}

/// Durée d'affichage du résultat d'une demande après son échéance. Au-delà, il ne dit plus rien de
/// l'état de la lampe, qu'une scène ou un réveil a pu changer depuis.
const DELIVERY_SHOWN_MS: i64 = 60_000;

fn delivery_is_current(command: &localux_store::StoredCommand, now_ms: i64) -> bool {
    use localux_store::CommandPhase::{Queued, Retrying, Sending};
    matches!(command.phase, Queued | Sending | Retrying)
        || now_ms <= command.expires_ms.saturating_add(DELIVERY_SHOWN_MS)
}

pub fn router(state: AppState) -> Router {
    let protected = Router::new()
        .route("/status", get(status))
        .route("/commands", get(list_commands))
        .route("/commands/{id}", get(get_command))
        .route("/devices", get(list_devices))
        .route("/devices/{id}", get(get_device).patch(rename_device))
        .route("/devices/{id}/inspect", get(inspect_device))
        .route("/devices/{id}/state", put(set_state))
        .route("/events", get(events))
        .route("/sim/devices/{id}/availability", put(sim_availability))
        .merge(catalog::routes())
        .merge(accessories::routes())
        .merge(presence::routes())
        .route_layer(middleware::from_fn_with_state(state.clone(), require_token));

    Router::new()
        .route("/api/health", get(health))
        .nest("/api", protected)
        .merge(web::router())
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

// ---------------------------------------------------------------- erreurs

#[derive(Debug)]
pub enum ApiError {
    Unauthorized,
    BadRequest(String),
    TooLarge,
    NotFound(&'static str),
    Command(CommandError),
    Backend(BackendError),
    /// Pièce, scène, réveil ou nom invalide.
    Invalid {
        code: &'static str,
        message: String,
    },
    Store(StoreError),
}

impl From<CommandError> for ApiError {
    fn from(e: CommandError) -> Self {
        Self::Command(e)
    }
}

impl From<BackendError> for ApiError {
    fn from(e: BackendError) -> Self {
        Self::Backend(e)
    }
}

impl From<JsonRejection> for ApiError {
    fn from(e: JsonRejection) -> Self {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            Self::TooLarge
        } else {
            Self::BadRequest(e.body_text())
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

impl From<NameError> for ApiError {
    fn from(e: NameError) -> Self {
        Self::Invalid {
            code: "invalid_name",
            message: e.to_string(),
        }
    }
}

impl From<RoomError> for ApiError {
    fn from(e: RoomError) -> Self {
        Self::Invalid {
            code: "invalid_room",
            message: e.to_string(),
        }
    }
}

impl From<SceneError> for ApiError {
    fn from(e: SceneError) -> Self {
        Self::Invalid {
            code: "invalid_scene",
            message: e.to_string(),
        }
    }
}

impl From<AlarmError> for ApiError {
    fn from(e: AlarmError) -> Self {
        Self::Invalid {
            code: "invalid_alarm",
            message: e.to_string(),
        }
    }
}

impl From<BindingError> for ApiError {
    fn from(e: BindingError) -> Self {
        Self::Invalid {
            code: "invalid_action",
            message: e.to_string(),
        }
    }
}

impl From<PresenceError> for ApiError {
    fn from(e: PresenceError) -> Self {
        Self::Invalid {
            code: "invalid_presence",
            message: e.to_string(),
        }
    }
}

impl From<CurfewError> for ApiError {
    fn from(e: CurfewError) -> Self {
        Self::Invalid {
            code: "invalid_curfew",
            message: e.to_string(),
        }
    }
}

impl ApiError {
    /// Code et message d'erreur stables, aussi utilisés pour les erreurs par appareil.
    pub(crate) fn parts(&self) -> (StatusCode, &'static str, String) {
        match self {
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "jeton manquant ou invalide".to_string(),
            ),
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, "bad_request", m.clone()),
            Self::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                format!("requête de plus de {} Kio", MAX_BODY_BYTES / 1024),
            ),
            Self::NotFound(what) => (StatusCode::NOT_FOUND, "not_found", (*what).to_string()),
            Self::Command(e) => {
                let code = match e {
                    CommandError::Unsupported(_) => "unsupported_capability",
                    CommandError::OutOfRange { .. } => "out_of_range",
                    CommandError::Empty => "empty_request",
                };
                (StatusCode::UNPROCESSABLE_ENTITY, code, e.to_string())
            }
            Self::Backend(e) => match e {
                BackendError::UnknownDevice(_) => {
                    (StatusCode::NOT_FOUND, "unknown_device", e.to_string())
                }
                BackendError::Unavailable { .. } => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "device_unavailable",
                    e.to_string(),
                ),
                BackendError::Rejected(_) => {
                    (StatusCode::UNPROCESSABLE_ENTITY, "rejected", e.to_string())
                }
                BackendError::Busy => {
                    (StatusCode::SERVICE_UNAVAILABLE, "queue_full", e.to_string())
                }
                BackendError::Expired => (
                    StatusCode::GATEWAY_TIMEOUT,
                    "command_expired",
                    e.to_string(),
                ),
                BackendError::Conflict => {
                    (StatusCode::CONFLICT, "idempotency_conflict", e.to_string())
                }
                BackendError::Superseded => {
                    (StatusCode::CONFLICT, "command_superseded", e.to_string())
                }
                BackendError::Journal => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "command_journal",
                    e.to_string(),
                ),
            },
            Self::Invalid { code, message } => {
                (StatusCode::UNPROCESSABLE_ENTITY, code, message.clone())
            }
            Self::Store(StoreError::UnknownRoom(_)) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "unknown_room",
                "pièce inconnue".to_string(),
            ),
            Self::Store(e) => {
                tracing::error!(error = %e, "erreur de persistance");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage",
                    "erreur d'enregistrement".to_string(),
                )
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = self.parts();
        let mut response =
            (status, Json(json!({ "error": code, "message": message }))).into_response();
        if matches!(self, Self::Unauthorized) {
            response
                .headers_mut()
                .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if matches!(self, Self::Backend(BackendError::Busy)) {
            response
                .headers_mut()
                .insert("Retry-After", HeaderValue::from_static("1"));
        }
        response
    }
}

// ---------------------------------------------------------- intergiciels

async fn require_token(State(app): State<AppState>, req: Request, next: Next) -> Response {
    if let Some(expected) = &app.token {
        let provided = req
            .headers()
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        if !provided.is_some_and(|t| constant_time_eq(t.as_bytes(), expected.as_bytes())) {
            return ApiError::Unauthorized.into_response();
        }
    }
    next.run(req).await
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn security_headers(req: Request, next: Next) -> Response {
    let is_api = req.uri().path().starts_with("/api/");
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    if is_api {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

// ------------------------------------------------------------- handlers

async fn status(State(app): State<AppState>) -> Json<serde_json::Value> {
    let now = app.clock.now();
    Json(json!({
        "version": crate::VERSION,
        "backend": if app.sim.is_some() { "sim" } else { "matter" },
        "uptime_s": app.started.elapsed().as_secs(),
        "rss_kib": crate::proc::rss_kib(),
        "time_zone": app.time_zone.iana_name(),
        "now_ms": now.as_millisecond(),
        "utc_offset_s": app.time_zone.to_offset(now).seconds(),
        "time_synchronized": app.clock.synchronized(),
    }))
}

async fn list_devices(State(app): State<AppState>) -> Result<Json<Vec<DeviceSnapshot>>, ApiError> {
    let devices = app.backend.devices().await?;
    Ok(Json(devices.into_iter().map(|d| app.named(d)).collect()))
}

async fn get_device(
    State(app): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<DeviceSnapshot>, ApiError> {
    Ok(Json(
        app.named(app.backend.device(&DeviceId::new(id)).await?),
    ))
}

/// Diagnostic : attributs relus à l'instant sur l'appareil, sans passer par l'état signalé.
async fn inspect_device(
    State(app): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<(String, String)>>, ApiError> {
    Ok(Json(app.backend.inspect(&DeviceId::new(id)).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenameRequest {
    /// Nouveau nom ; `null` rétablit le nom d'origine.
    pub(crate) name: Option<String>,
}

async fn rename_device(
    State(app): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<RenameRequest>, JsonRejection>,
) -> Result<Json<DeviceSnapshot>, ApiError> {
    let Json(request) = body?;
    let id = DeviceId::new(id);
    let snapshot = app.backend.device(&id).await?;
    let name = request.name.as_deref().map(normalize_name).transpose()?;
    app.set_name(&id, name)?;
    app.notify(Topic::Devices);
    Ok(Json(app.named(snapshot)))
}

/// Commande manuelle : l'appareil quitte d'abord toute scène ou tout réveil en cours.
async fn set_state(
    State(app): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<StateRequest>, JsonRejection>,
) -> Result<Json<DeviceSnapshot>, ApiError> {
    let Json(request) = body?;
    let id = DeviceId::new(id);
    let keys = command_keys(&headers)?;
    Ok(Json(app.apply_request(&id, request, &keys).await?))
}

/// Identifiants d'une demande : le sien, et ceux des demandes que le client a doublées.
#[derive(Clone, Default)]
pub(crate) struct CommandKeys {
    own: Option<String>,
    replaced: Vec<String>,
}

/// Demandes qu'une seule requête peut remplacer : bien plus qu'un téléphone n'en laisse sans réponse.
const MAX_REPLACED: usize = 64;

pub(crate) fn command_keys(headers: &HeaderMap) -> Result<CommandKeys, ApiError> {
    let read = |name: &'static str| {
        let invalid = || ApiError::BadRequest(format!("{name} invalide"));
        let Some(value) = headers.get(name) else {
            return Ok(Vec::new());
        };
        let keys: Vec<String> = value
            .to_str()
            .map_err(|_| invalid())?
            .split(',')
            .map(|key| key.trim().to_string())
            .collect();
        if keys.len() > MAX_REPLACED || !keys.iter().all(|key| commands::valid_key(key)) {
            return Err(invalid());
        }
        Ok(keys)
    };
    let mut own = read("Idempotency-Key")?;
    if own.len() > 1 {
        return Err(ApiError::BadRequest("Idempotency-Key invalide".into()));
    }
    Ok(CommandKeys {
        own: own.pop(),
        replaced: read("Replaces-Keys")?,
    })
}

/// Service en état de commander les lampes. Sans journal utilisable, toute commande est refusée :
/// l'installation doit alors revenir à la version précédente.
async fn health(State(app): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    if app.commands.healthy() {
        (StatusCode::OK, Json(json!({ "status": "ok" })))
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "command_journal" })),
        )
    }
}

async fn list_commands(
    State(app): State<AppState>,
) -> Result<Json<Vec<localux_store::StoredCommand>>, ApiError> {
    Ok(Json(app.store.recent_commands()?))
}

async fn get_command(
    State(app): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<localux_store::StoredCommand>, ApiError> {
    Ok(Json(
        app.store
            .command(id)?
            .ok_or(ApiError::NotFound("commande inconnue"))?,
    ))
}

/// Flux d'événements : état des appareils, appuis et mesures, exécutions en cours et changements du catalogue.
async fn events(
    State(app): State<AppState>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>> {
    let resync = || Some(Ok(Event::default().event("resync").data("lagged")));
    let named = app.clone();
    let devices =
        BroadcastStream::new(app.backend.subscribe()).filter_map(move |item| match item {
            Ok(DeviceEvent::Changed { device }) => Event::default()
                .event("device")
                .json_data(DeviceEvent::Changed {
                    device: named.named(device),
                })
                .ok()
                .map(Ok),
            // Des événements ont été perdus : le client doit recharger la liste.
            Err(BroadcastStreamRecvError::Lagged(_)) => resync(),
        });
    let named = app.clone();
    let accessories = BroadcastStream::new(app.backend.subscribe_accessories()).filter_map(
        move |item| match item {
            Ok(AccessoryEvent::Changed { accessory }) => Event::default()
                .event("accessory")
                .json_data(json!({ "accessory": named.named_accessory(accessory) }))
                .ok()
                .map(Ok),
            Ok(AccessoryEvent::Pressed { id, button, press }) => Event::default()
                .event("press")
                .json_data(json!({ "id": id, "button": button, "press": press }))
                .ok()
                .map(Ok),
            Err(BroadcastStreamRecvError::Lagged(_)) => resync(),
        },
    );
    let notices =
        BroadcastStream::new(app.notices.subscribe()).filter_map(move |item| match item {
            Ok(topic) => Event::default()
                .event("catalog")
                .json_data(json!({ "topic": topic }))
                .ok()
                .map(Ok),
            Err(BroadcastStreamRecvError::Lagged(_)) => resync(),
        });
    // Le premier élément est l'état courant : le client le reçoit dès la connexion.
    let runs = WatchStream::new(app.engine.subscribe()).filter_map(|runs| {
        Event::default()
            .event("runs")
            .json_data(&*runs)
            .ok()
            .map(Ok)
    });
    Sse::new(devices.merge(accessories).merge(notices).merge(runs)).keep_alive(KeepAlive::default())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AvailabilityRequest {
    availability: Availability,
}

async fn sim_availability(
    State(app): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<AvailabilityRequest>, JsonRejection>,
) -> Result<Json<DeviceSnapshot>, ApiError> {
    let sim = app.simulator()?;
    let Json(request) = body?;
    Ok(Json(app.named(sim.set_availability(
        &DeviceId::new(id),
        request.availability,
    )?)))
}

/// Réponse vide 204.
pub(crate) fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}
