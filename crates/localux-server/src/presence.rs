//! Extinction au départ : le Pi cherche le téléphone sur le réseau local toutes les 30 s et
//! éteint les pièces choisies quand il a disparu pendant tout le délai. Rien n'est jamais rallumé.
//!
//! La recherche est une connexion TCP vers un port fermé du téléphone : un refus prouve sa
//! présence ; « hôte injoignable » dit que personne n'a répondu à son adresse (ARP). Elle ne demande
//! aucun droit particulier au service. L'absence n'est retenue que si la box répond au même moment :
//! une panne du Wi-Fi du Pi n'est pas un départ.

use std::io::ErrorKind;
use std::net::Ipv4Addr;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::routing::{get, put};
use axum::{Json, Router};
use localux_domain::{
    DeviceId, Presence, PresenceSettings, PresenceTracker, Room, RoomId, Sighting,
};
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::app::{ApiError, AppState};
use crate::notice::Topic;

const LOOK_EVERY: Duration = Duration::from_secs(30);

/// Le noyau renonce à trouver une adresse muette en 3 s environ : au-delà, la réponse est lente.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);

/// Port « discard », fermé sur un téléphone : seul le refus de connexion est attendu.
const PHONE_PORT: u16 = 9;
const GATEWAY_PORT: u16 = 80;

/// Silence journalisé quand le téléphone répond de nouveau : sert à juger le délai choisi.
const NOTABLE_SILENCE: Duration = Duration::from_secs(120);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/presence", get(show).put(change))
        .route("/sim/presence", put(simulate))
}

enum Probe {
    Network,
    /// Téléphone simulé : résultat fixé par `/api/sim/presence`.
    Simulated(Mutex<Sighting>),
}

#[derive(Clone, Copy, Default)]
struct Status {
    presence: Presence,
    /// Dernier changement (ms Unix).
    since_ms: Option<i64>,
}

pub(crate) struct Monitor {
    probe: Probe,
    status: Mutex<Status>,
    /// Réglage modifié : le suivi repart de zéro.
    changed: Notify,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Monitor {
    pub(crate) fn new(simulated: bool) -> Self {
        Self {
            probe: if simulated {
                Probe::Simulated(Mutex::new(Sighting::Unsure))
            } else {
                Probe::Network
            },
            status: Mutex::default(),
            changed: Notify::new(),
        }
    }

    async fn look(&self, phone: Ipv4Addr) -> Sighting {
        match &self.probe {
            Probe::Network => look(phone).await,
            Probe::Simulated(sighting) => *lock(sighting),
        }
    }
}

pub(crate) fn spawn(app: &AppState) {
    tokio::spawn(watch(app.clone()));
}

async fn watch(app: AppState) {
    let origin = Instant::now();
    let mut tracker = PresenceTracker::default();
    let mut last_seen = None::<Instant>;
    loop {
        let settings = app.store.presence().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "réglage de l'extinction au départ illisible");
            PresenceSettings::default()
        });
        if let Some(phone) = settings.phone.filter(|_| settings.enabled) {
            let sighting = tokio::select! {
                sighting = app.presence.look(phone) => sighting,
                () = app.presence.changed.notified() => {
                    (tracker, last_seen) = Default::default();
                    continue;
                }
            };
            if sighting == Sighting::Seen {
                let silence = last_seen.replace(Instant::now()).map(|t| t.elapsed());
                if let Some(silence) = silence.filter(|s| *s >= NOTABLE_SILENCE) {
                    tracing::info!(silence_s = silence.as_secs(), "téléphone de nouveau vu");
                }
            }
            if tracker.observe(sighting, origin.elapsed(), settings.delay()) {
                leave(&app, &settings).await;
            }
        }
        publish(&app, tracker.presence());
        tokio::select! {
            () = tokio::time::sleep(LOOK_EVERY) => {}
            () = app.presence.changed.notified() => (tracker, last_seen) = Default::default(),
        }
    }
}

/// Éteint les pièces choisies, comme un bouton : la scène ou le réveil en cours les perd, et
/// l'extinction est renvoyée pendant une minute à une lampe qui ne répond pas.
async fn leave(app: &AppState, settings: &PresenceSettings) {
    let devices = match app.store.rooms() {
        Ok(rooms) => lamps(rooms, &settings.rooms),
        Err(e) => {
            tracing::warn!(error = %e, "départ : pièces illisibles, rien n'est éteint");
            return;
        }
    };
    let lamps = devices.len();
    app.engine.switch_off(devices, i64::MAX).await;
    tracing::info!(
        lamps,
        delay_min = settings.delay_min,
        "départ : lampes éteintes"
    );
}

fn lamps(rooms: Vec<Room>, chosen: &[RoomId]) -> Vec<DeviceId> {
    rooms
        .into_iter()
        .filter(|room| chosen.contains(&room.id))
        .flat_map(|room| room.devices)
        .collect()
}

fn publish(app: &AppState, presence: Presence) {
    {
        let mut status = lock(&app.presence.status);
        if status.presence == presence {
            return;
        }
        *status = Status {
            presence,
            since_ms: Some(app.clock.now().as_millisecond()),
        };
    }
    app.notify(Topic::Presence);
}

// ------------------------------------------------------------- recherche

async fn look(phone: Ipv4Addr) -> Sighting {
    match answers(phone, PHONE_PORT).await {
        Some(true) => Sighting::Seen,
        None => Sighting::Unsure,
        Some(false) => {
            let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
            match gateway(&routes) {
                Some(box_ip) if answers(box_ip, GATEWAY_PORT).await == Some(true) => Sighting::Gone,
                _ => Sighting::Unsure,
            }
        }
    }
}

/// Quelqu'un répond-il à cette adresse ? `None` : pas de réponse claire.
async fn answers(ip: Ipv4Addr, port: u16) -> Option<bool> {
    match tokio::time::timeout(ANSWER_LIMIT, TcpStream::connect((ip, port))).await {
        Ok(Ok(_)) => Some(true),
        Ok(Err(e)) => match e.kind() {
            ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset => Some(true),
            ErrorKind::HostUnreachable => Some(false),
            _ => None,
        },
        Err(_) => None,
    }
}

/// Passerelle par défaut, d'après `/proc/net/route` (adresses en hexadécimal, ordre de la machine).
fn gateway(routes: &str) -> Option<Ipv4Addr> {
    routes.lines().skip(1).find_map(|line| {
        let mut fields = line.split_whitespace().skip(1);
        let (destination, gateway) = (fields.next()?, fields.next()?);
        let ip = Ipv4Addr::from(u32::from_str_radix(gateway, 16).ok()?.to_ne_bytes());
        (destination == "00000000" && !ip.is_unspecified()).then_some(ip)
    })
}

// ------------------------------------------------------------------- API

#[derive(Serialize)]
struct PresenceView {
    #[serde(flatten)]
    settings: PresenceSettings,
    presence: Presence,
    since_ms: Option<i64>,
}

fn view(app: &AppState, settings: PresenceSettings) -> Json<PresenceView> {
    let status = *lock(&app.presence.status);
    Json(PresenceView {
        settings,
        presence: status.presence,
        since_ms: status.since_ms,
    })
}

async fn show(State(app): State<AppState>) -> Result<Json<PresenceView>, ApiError> {
    Ok(view(&app, app.store.presence()?))
}

/// Enregistre le réglage. Il n'éteint rien tout de suite : le téléphone doit d'abord être revu.
async fn change(
    State(app): State<AppState>,
    body: Result<Json<PresenceSettings>, JsonRejection>,
) -> Result<Json<PresenceView>, ApiError> {
    let Json(settings) = body?;
    let rooms: Vec<RoomId> = app.store.rooms()?.into_iter().map(|r| r.id).collect();
    let settings = settings.validate(|id| rooms.contains(&id))?;
    app.store.set_presence(&settings)?;
    *lock(&app.presence.status) = Status::default();
    app.presence.changed.notify_one();
    app.notify(Topic::Presence);
    Ok(view(&app, settings))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SimPresence {
    sighting: Sighting,
}

async fn simulate(
    State(app): State<AppState>,
    body: Result<Json<SimPresence>, JsonRejection>,
) -> Result<Json<PresenceView>, ApiError> {
    app.simulator()?;
    let Json(request) = body?;
    if let Probe::Simulated(sighting) = &app.presence.probe {
        *lock(sighting) = request.sighting;
    }
    show(State(app)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_endian = "little")]
    #[test]
    fn the_default_gateway_is_read_from_the_route_table() {
        let routes = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
                      wlan0\t0001A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\n\
                      wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\n";
        assert_eq!(gateway(routes), Some(Ipv4Addr::new(192, 168, 1, 1)));
        assert_eq!(gateway("Iface\tDestination\tGateway\n"), None);
        assert_eq!(gateway(""), None);
    }

    #[tokio::test]
    async fn a_closed_or_open_port_proves_that_someone_is_there() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_eq!(answers(Ipv4Addr::LOCALHOST, port).await, Some(true));
        drop(listener);
        assert_eq!(answers(Ipv4Addr::LOCALHOST, port).await, Some(true));
    }

    /// Essai sur un vrai réseau, à lancer à la main sur le Pi (voir docs/DEV.md).
    #[tokio::test]
    #[ignore = "demande un téléphone présent et une adresse libre"]
    async fn a_real_phone_is_seen_and_a_free_address_is_gone() {
        let ip = |name| std::env::var(name).unwrap().parse::<Ipv4Addr>().unwrap();
        assert_eq!(look(ip("LOCALUX_TEST_PHONE")).await, Sighting::Seen);
        assert_eq!(look(ip("LOCALUX_TEST_FREE")).await, Sighting::Gone);
    }
}
