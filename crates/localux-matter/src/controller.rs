//! Adaptateur réel : la bibliothèque `matter-controller` dans le processus Localux.
//! Un seul contrôleur par identité opérationnelle : le magasin ne doit pas être ouvert par
//! un autre processus pendant que le service tourne.
//!
//! Répertoire (`LOCALUX_MATTER_DIR`, par défaut `<data_dir>/matter`) :
//! - `controller.bin` : fabric et appareils appairés (secret, droits 0600) ;
//! - `paa/`, `cd/` : certificats racines publics de l'attestation (utiles pour l'appairage) ;
//! - `devices.json` : descriptions relevées sur les lampes, pour démarrer sans attendre le réseau ;
//! - `accessories.json` : de même pour les boutons et capteurs (`crate::accessory`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use async_trait::async_trait;
use localux_domain::{
    AccessoryEvent, AccessorySnapshot, Availability, Capabilities, ColorMode, ColorXy,
    DeviceDescriptor, DeviceEvent, DeviceId, DeviceSnapshot, LightCommand, LightKind, LightState,
};
use matter_codec::Tag;
use matter_controller::{
    AttestationTrust, AttributePath, CommandPath, FabricConfig, FileStore, ImStatus, InvokeResult,
    MatterController, MatterTime, Node, ReadPath, SubscriptionEvent, Value,
};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::accessory::{self, Accessories};
use crate::convert::{
    is_button, is_sensor, kelvin_range, kelvin_to_mireds, level_to_pct, light_kind, matter_to_xy,
    mireds_to_kelvin, ms_to_tenths, pct_to_level, xy_to_matter,
};
use crate::redact::redacted;
use crate::{BackendError, MatterBackend};

/// Endpoint de la lampe (vérifié sur les KAJPLATS E14 et E27).
const EP: u16 = 1;
pub(crate) const DESCRIPTOR: u32 = 0x001D;
pub(crate) const BASIC: u32 = 0x0028;
pub(crate) const PRODUCT_NAME: u32 = 0x0003;
const ON_OFF: u32 = 0x0006;
const START_UP_ON_OFF: u32 = 0x4003;
const LEVEL: u32 = 0x0008;
const COLOR: u32 = 0x0300;
const CURRENT_X: u32 = 0x0003;
const CURRENT_Y: u32 = 0x0004;
const COLOR_TEMP: u32 = 0x0007;
const COLOR_MODE: u32 = 0x0008;
/// `RemainingTime` (Color Control) : dixièmes de seconde avant la fin de la transition en cours.
const COLOR_REMAINING: u32 = 0x0002;
const COLOR_CAPABILITIES: u32 = 0x400A;
const CT_MIN: u32 = 0x400B;
const CT_MAX: u32 = 0x400C;
/// `ColorCapabilities`, bit 3 : attributs XY présents.
const XY_ATTRIBUTES: u64 = 0x08;
/// Bit 0 des options : appliquer la commande même lampe éteinte (`ExecuteIfOff`).
const EXECUTE_IF_OFF: u64 = 0x01;
/// Attente maximale d'une commande (la première après un redémarrage du Pi prend ~15 s).
const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
/// Attente maximale avant une extinction pour terminer un changement de couleur. Une étape de scène
/// n'a que 5 s en tout (`QueueConfig`) : l'extinction doit garder le temps de partir.
const FINISH_COLOR_TIMEOUT: Duration = Duration::from_secs(2);
/// Nouvel essai de description tant qu'une lampe abonnée n'a pas pu être décrite.
const DESCRIBE_RETRY: Duration = Duration::from_secs(30);

/// Comportement d'une lampe au retour du courant (`StartUpOnOff`), imposé par Localux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartUpPolicy {
    /// Ne rien écrire : réglage de l'ampoule conservé.
    Keep,
    Off,
    On,
    /// État d'avant la coupure.
    Previous,
}

impl StartUpPolicy {
    fn value(self) -> Option<Value> {
        match self {
            Self::Keep => None,
            Self::Off => Some(Value::Uint(0)),
            Self::On => Some(Value::Uint(1)),
            Self::Previous => Some(Value::Null),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("contrôleur Matter : {0}")]
pub struct ControllerError(String);

impl ControllerError {
    /// Message sans identifiant de fabric (`crate::redact`) : il finit dans le journal ou sur le terminal.
    fn new(message: String) -> Self {
        Self(crate::redact::redact_text(&message))
    }
}

/// Ouvre le contrôleur sur son magasin ; crée la fabric au premier lancement.
pub async fn open_controller(dir: &Path) -> Result<MatterController, ControllerError> {
    std::fs::create_dir_all(dir)
        .map_err(|e| ControllerError::new(format!("{}: {e}", dir.display())))?;
    let trust = match AttestationTrust::from_dirs(&dir.join("paa"), &dir.join("cd")) {
        Ok(trust) => trust,
        Err(e) => {
            // Sans racines, l'appairage d'un appareil du commerce échouera ; le pilotage, non.
            tracing::warn!(error = %redacted(&e), "racines d'attestation absentes : appairage impossible");
            AttestationTrust::example_device_roots()
        }
    };
    let store_path = dir.join("controller.bin");
    let fresh = !store_path.exists();
    let controller = MatterController::builder(Arc::new(FileStore::new(&store_path)))
        .attestation_trust(trust)
        .build()
        .await
        .map_err(|e| ControllerError::new(format!("ouverture : {e}")))?;
    if fresh {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let validity = (
            MatterTime::from_unix_secs(now.saturating_sub(3600)),
            MatterTime::NO_EXPIRY,
        );
        controller
            .create_fabric(FabricConfig::new(1, 1, 1, validity))
            .await
            .map_err(|e| ControllerError::new(format!("création de la fabric : {e}")))?;
        tracing::info!("nouvelle fabric Matter créée");
    }
    Ok(controller)
}

/// Appaire un appareil Matter-over-Thread par BLE et le rattache au réseau Thread décrit par
/// `dataset` (sortie de `ot-ctl dataset active -x`). Service arrêté : un seul contrôleur par identité.
#[cfg(feature = "ble")]
pub async fn commission_ble_thread(
    dir: &Path,
    code: &str,
    dataset: Vec<u8>,
    label: Option<String>,
) -> Result<matter_controller::NodeInfo, ControllerError> {
    let controller = open_controller(dir).await?;
    let dataset = matter_controller::ThreadDataset::new(dataset)
        .map_err(|e| ControllerError::new(format!("jeu de données Thread invalide : {e}")))?;
    controller
        .commission_ble(
            code,
            matter_controller::NetworkCredentials::Thread(dataset),
            label,
        )
        .await
        .map_err(|e| ControllerError::new(format!("appairage BLE → Thread : {e}")))
}

pub struct MatterRustBackend {
    controller: MatterController,
    shared: Arc<Shared>,
}

struct Shared {
    devices: RwLock<BTreeMap<DeviceId, Entry>>,
    events: broadcast::Sender<DeviceEvent>,
    cache_path: PathBuf,
    accessories: Accessories,
}

#[derive(Clone)]
struct Entry {
    node_id: u64,
    descriptor: DeviceDescriptor,
    availability: Availability,
    state: LightState,
}

impl Entry {
    fn snapshot(&self) -> DeviceSnapshot {
        DeviceSnapshot::new(&self.descriptor, self.availability, self.state.clone())
    }
}

#[derive(Serialize, Deserialize)]
struct CachedDevice {
    node_id: u64,
    descriptor: DeviceDescriptor,
}

fn device_id(node_id: u64) -> DeviceId {
    DeviceId::new(format!("matter-{node_id}"))
}

impl MatterRustBackend {
    /// Ouvre le contrôleur et suit chaque appareil appairé (description, abonnement, disponibilité).
    pub async fn open(dir: &Path, startup: StartUpPolicy) -> Result<Self, ControllerError> {
        let controller = open_controller(dir).await?;
        let nodes = controller
            .nodes()
            .await
            .map_err(|e| ControllerError::new(format!("liste des appareils : {e}")))?;
        let cache_path = dir.join("devices.json");
        let cached: Vec<CachedDevice> = std::fs::read(&cache_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();

        let accessories = Accessories::load(dir.join("accessories.json"), |node_id| {
            nodes
                .iter()
                .any(|n| n.node_id == node_id)
                .then(|| device_id(node_id))
        });
        let mut devices = BTreeMap::new();
        for info in &nodes {
            let id = device_id(info.node_id);
            if accessories.contains(&id) {
                continue;
            }
            let descriptor = cached
                .iter()
                .find(|c| c.node_id == info.node_id)
                .map(|c| DeviceDescriptor {
                    id: id.clone(),
                    ..c.descriptor.clone()
                })
                .unwrap_or_else(|| DeviceDescriptor {
                    id: id.clone(),
                    name: info
                        .label
                        .clone()
                        .unwrap_or_else(|| format!("Lampe Matter {}", info.node_id)),
                    kind: LightKind::OnOff,
                    color_temperature_range_k: None,
                    exposes_xy: false,
                });
            let entry = Entry {
                node_id: info.node_id,
                descriptor,
                availability: Availability::Disconnected,
                state: LightState::default(),
            };
            devices.insert(id, entry);
        }
        let (events, _) = broadcast::channel(64);
        let shared = Arc::new(Shared {
            devices: RwLock::new(devices),
            events,
            cache_path,
            accessories,
        });
        for info in nodes {
            let node = controller.node(info.node_id);
            tokio::spawn(follow(
                node,
                device_id(info.node_id),
                shared.clone(),
                startup,
            ));
        }
        tracing::info!(
            lampes = shared.read().len(),
            accessoires = shared.accessories.len(),
            "contrôleur Matter prêt"
        );
        Ok(Self { controller, shared })
    }
}

impl Shared {
    fn read(&self) -> RwLockReadGuard<'_, BTreeMap<DeviceId, Entry>> {
        self.devices.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, BTreeMap<DeviceId, Entry>> {
        self.devices.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Modifie une entrée et publie le nouvel état s'il a changé.
    fn update(&self, id: &DeviceId, change: impl FnOnce(&mut Entry)) {
        let snapshot = {
            let mut devices = self.write();
            let Some(entry) = devices.get_mut(id) else {
                return;
            };
            let before = entry.snapshot();
            change(entry);
            let after = entry.snapshot();
            if after == before {
                return;
            }
            after
        };
        let _ = self.events.send(DeviceEvent::Changed { device: snapshot });
    }

    fn set_descriptor(&self, id: &DeviceId, descriptor: DeviceDescriptor) {
        self.update(id, |e| {
            // Les capacités changent : on retire ce que la lampe ne sait pas faire.
            let caps = Capabilities::from_descriptor(&descriptor);
            if caps.color_temperature.is_none() {
                e.state.color_temperature_k = None;
            }
            if !caps.color {
                e.state.color = None;
            }
            e.descriptor = descriptor;
        });
        self.write_cache();
    }

    /// Un nœud jamais décrit est d'abord pris pour une lampe : celui-ci n'en est pas une.
    fn becomes_accessory(&self, id: &DeviceId, description: accessory::Description) {
        self.write().remove(id);
        self.write_cache();
        self.accessories.add(id.clone(), description);
    }

    fn write_cache(&self) {
        let cache: Vec<CachedDevice> = self
            .read()
            .values()
            .map(|e| CachedDevice {
                node_id: e.node_id,
                descriptor: e.descriptor.clone(),
            })
            .collect();
        if let Ok(json) = serde_json::to_vec_pretty(&cache)
            && let Err(e) = crate::write_atomic(&self.cache_path, &json, false)
        {
            tracing::warn!(error = %redacted(&e), "cache des appareils non écrit");
        }
    }

    fn set_availability(&self, id: &DeviceId, availability: Availability) {
        self.update(id, |e| e.availability = availability);
    }

    fn apply_report(&self, id: &DeviceId, path: &AttributePath, value: &Value) {
        self.update(id, |e| {
            e.availability = Availability::Connected;
            let caps = Capabilities::from_descriptor(&e.descriptor);
            let s = &mut e.state;
            match (path.cluster, path.attribute, value) {
                (ON_OFF, 0, Value::Bool(on)) => s.on = *on,
                (LEVEL, 0, Value::Uint(level)) if caps.brightness => {
                    s.brightness_pct = Some(level_to_pct(u8::try_from(*level).unwrap_or(u8::MAX)));
                }
                (COLOR, COLOR_TEMP, Value::Uint(m)) if caps.color_temperature.is_some() => {
                    s.color_temperature_k =
                        Some(mireds_to_kelvin(u16::try_from(*m).unwrap_or(u16::MAX)));
                }
                (COLOR, CURRENT_X | CURRENT_Y, Value::Uint(v)) if caps.color => {
                    let v = matter_to_xy(u16::try_from(*v).unwrap_or(u16::MAX));
                    let mut xy = s.color.unwrap_or(ColorXy::D65);
                    if path.attribute == CURRENT_X {
                        xy.x = v;
                    } else {
                        xy.y = v;
                    }
                    s.color = Some(xy);
                }
                (COLOR, COLOR_MODE, Value::Uint(mode))
                    if caps.color_temperature.is_some() || caps.color =>
                {
                    s.color_mode = Some(if *mode == 2 {
                        ColorMode::ColorTemperature
                    } else {
                        ColorMode::Color
                    });
                }
                _ => {}
            }
        });
    }
}

/// Attributs d'état suivis sur chaque lampe.
fn state_paths() -> [ReadPath; 6] {
    [
        ReadPath::concrete(EP, ON_OFF, 0),
        ReadPath::concrete(EP, LEVEL, 0),
        ReadPath::concrete(EP, COLOR, COLOR_MODE),
        ReadPath::concrete(EP, COLOR, COLOR_TEMP),
        ReadPath::concrete(EP, COLOR, CURRENT_X),
        ReadPath::concrete(EP, COLOR, CURRENT_Y),
    ]
}

/// Suit un appareil tant que le service tourne : description, réglage au retour du courant,
/// abonnement à son état (la bibliothèque se réabonne seule après une perte de session).
async fn follow(node: Node, id: DeviceId, shared: Arc<Shared>, startup: StartUpPolicy) {
    if !shared.accessories.contains(&id) {
        follow_lamp(&node, &id, &shared, startup).await;
    }
    accessory::follow(node, id, &shared.accessories).await;
}

/// Ce qui reste à faire une fois sur une lampe après le démarrage du service.
struct SetUp {
    startup: StartUpPolicy,
    described: bool,
    startup_done: bool,
}

impl SetUp {
    /// Fait ce qui peut l'être ; `false` si le nœud n'est pas une lampe. Rien n'y est écrit avant de
    /// le savoir : un capteur peut avoir un cluster On/Off, qui commande son écran.
    async fn advance(&mut self, node: &Node, id: &DeviceId, shared: &Shared) -> bool {
        if !self.described {
            match describe_into(node, id, shared).await {
                Described::Lamp => self.described = true,
                Described::NotYet => return true,
                Described::Accessory => return false,
            }
        }
        if !self.startup_done {
            self.startup_done = write_startup(node, id, self.startup).await;
        }
        true
    }
}

/// Suit une lampe ; ne rend la main que si le nœud se révèle être un accessoire.
async fn follow_lamp(node: &Node, id: &DeviceId, shared: &Shared, startup: StartUpPolicy) {
    let paths = state_paths();
    let mut set_up = SetUp {
        startup,
        described: false,
        startup_done: startup == StartUpPolicy::Keep,
    };
    let mut delay = Duration::from_secs(2);
    loop {
        // Tentatives avant l'abonnement, puis à chaque (ré)abonnement tant que ce n'est pas fait.
        if !set_up.advance(node, id, shared).await {
            return;
        }
        match node.subscribe(&paths, &[], 0, 60).await {
            Ok(mut subscription) => {
                delay = Duration::from_secs(2);
                loop {
                    // `next` peut être abandonné sans perdre d'évènement (simples files).
                    let event = tokio::select! {
                        event = subscription.next() => event,
                        () = tokio::time::sleep(DESCRIBE_RETRY), if !set_up.described => {
                            if !set_up.advance(node, id, shared).await {
                                return;
                            }
                            continue;
                        }
                    };
                    let Some(event) = event else { break };
                    match event {
                        SubscriptionEvent::Report(report) => {
                            shared.apply_report(id, &report.path, &report.value);
                        }
                        SubscriptionEvent::Established { .. } => {
                            shared.set_availability(id, Availability::Connected);
                            if !set_up.advance(node, id, shared).await {
                                return;
                            }
                        }
                        SubscriptionEvent::Resubscribing { cause } => {
                            tracing::info!(%id, cause = %cause, "réabonnement");
                            shared.set_availability(id, Availability::Disconnected);
                        }
                        _ => {}
                    }
                }
                shared.set_availability(id, Availability::Disconnected);
            }
            Err(e) => {
                tracing::warn!(%id, error = %redacted(&e), "abonnement impossible");
                shared.set_availability(id, Availability::Disconnected);
            }
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(60));
    }
}

enum Described {
    Lamp,
    Accessory,
    NotYet,
}

/// Relève la description de l'appareil et la range parmi les lampes ou les accessoires.
async fn describe_into(node: &Node, id: &DeviceId, shared: &Shared) -> Described {
    match describe(node, id).await {
        Ok(Description::Accessory(description)) => {
            shared.becomes_accessory(id, description);
            Described::Accessory
        }
        Ok(Description::Lamp(descriptor)) => {
            tracing::info!(%id, nom = %descriptor.name, famille = ?descriptor.kind, "appareil décrit");
            shared.set_descriptor(id, descriptor);
            Described::Lamp
        }
        Err(e) => {
            tracing::warn!(%id, error = %redacted(&e), "description impossible pour l'instant");
            Described::NotYet
        }
    }
}

/// Écrit `StartUpOnOff` selon la politique ; `true` si c'est fait ou définitivement refusé.
async fn write_startup(node: &Node, id: &DeviceId, startup: StartUpPolicy) -> bool {
    let Some(value) = startup.value() else {
        return true;
    };
    let path = AttributePath {
        endpoint: EP,
        cluster: ON_OFF,
        attribute: START_UP_ON_OFF,
    };
    match node.write(&[(path, value)]).await {
        Ok(status) if status.iter().all(|(_, s)| *s == ImStatus::Success) => {
            tracing::info!(%id, réglage = ?startup, "comportement au retour du courant appliqué");
            true
        }
        Ok(status) => {
            tracing::warn!(%id, ?status, "StartUpOnOff refusé par l'appareil");
            true
        }
        Err(e) => {
            tracing::warn!(%id, error = %redacted(&e), "StartUpOnOff non écrit pour l'instant");
            false
        }
    }
}

enum Description {
    Lamp(DeviceDescriptor),
    Accessory(accessory::Description),
}

/// Lit la famille déclarée (types d'appareil), le nom du produit et les capacités de couleur.
async fn describe(node: &Node, id: &DeviceId) -> Result<Description, matter_controller::Error> {
    let main = node
        .read(&[
            ReadPath::concrete(EP, DESCRIPTOR, 0),
            ReadPath::concrete(0, BASIC, PRODUCT_NAME),
        ])
        .await?;
    let find = |report: &[(AttributePath, Value)], cluster: u32, attribute: u32| {
        report
            .iter()
            .find(|(p, _)| p.cluster == cluster && p.attribute == attribute)
            .map(|(_, v)| v.clone())
    };
    let device_types = find(&main, DESCRIPTOR, 0)
        .map(|v| device_types(&v))
        .unwrap_or_default();
    let kind = light_kind(&device_types);
    if (kind.is_none() || is_button(&device_types) || is_sensor(&device_types))
        && let Some(description) = accessory::describe(node, id).await?
    {
        return Ok(Description::Accessory(description));
    }
    let kind = kind.unwrap_or(LightKind::OnOff);
    let name = match find(&main, BASIC, PRODUCT_NAME) {
        Some(Value::Utf8(name)) if !name.trim().is_empty() => name.trim().to_string(),
        _ => id.to_string(),
    };
    let (mut range, mut exposes_xy) = (None, false);
    if matches!(kind, LightKind::ColorTemperature | LightKind::ExtendedColor) {
        // Une lampe sans Color Control répond sans ces valeurs (statut par attribut, écarté par la
        // bibliothèque) : ce n'est pas une erreur. Une erreur est donc une panne de liaison ; elle fait
        // échouer la description, réessayée plus tard, au lieu de faire perdre ses couleurs à la lampe.
        let color = node
            .read(&[
                ReadPath::concrete(EP, COLOR, COLOR_CAPABILITIES),
                ReadPath::concrete(EP, COLOR, CT_MIN),
                ReadPath::concrete(EP, COLOR, CT_MAX),
            ])
            .await?;
        let uint = |attribute| match find(&color, COLOR, attribute) {
            Some(Value::Uint(v)) => Some(v),
            _ => None,
        };
        exposes_xy = uint(COLOR_CAPABILITIES).is_some_and(|c| c & XY_ATTRIBUTES != 0);
        if let (Some(min), Some(max)) = (uint(CT_MIN), uint(CT_MAX)) {
            range = kelvin_range(
                u16::try_from(min).unwrap_or(0),
                u16::try_from(max).unwrap_or(0),
            );
        }
    }
    Ok(Description::Lamp(DeviceDescriptor {
        id: id.clone(),
        name,
        kind,
        color_temperature_range_k: range,
        exposes_xy,
    }))
}

/// `DeviceTypeList` : liste de structures dont le champ 0 est le type d'appareil.
pub(crate) fn device_types(value: &Value) -> Vec<u32> {
    let items: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        Value::List(items) => items.iter().map(|(_, v)| v).collect(),
        _ => Vec::new(),
    };
    items
        .into_iter()
        .filter_map(|item| match item {
            Value::Structure(fields) => fields.iter().find_map(|(tag, v)| match (tag, v) {
                (Tag::Context(0), Value::Uint(t)) => u32::try_from(*t).ok(),
                _ => None,
            }),
            _ => None,
        })
        .collect()
}

fn fields(values: &[u64]) -> Value {
    Value::Structure(
        values
            .iter()
            .enumerate()
            .map(|(i, v)| (Tag::Context(i as u8), Value::Uint(*v)))
            .collect(),
    )
}

impl MatterRustBackend {
    /// Nœud et capacités d'un appareil connu.
    fn target(&self, id: &DeviceId) -> Result<(u64, Capabilities), BackendError> {
        let devices = self.shared.read();
        let entry = devices
            .get(id)
            .ok_or_else(|| BackendError::UnknownDevice(id.clone()))?;
        Ok((
            entry.node_id,
            Capabilities::from_descriptor(&entry.descriptor),
        ))
    }

    /// Défaut constaté sur la KAJPLATS E14 (micrologiciel 1.2.0) : éteinte pendant
    /// un changement de couleur, elle se dit éteinte mais reste allumée, et n'obéit plus à « éteindre »
    /// ensuite. Avant une extinction, un changement en cours est donc terminé sur place : couleur (ou
    /// blanc) du moment, sans transition. Au mieux : en cas d'échec, l'extinction part quand même.
    async fn finish_color_transition(&self, id: &DeviceId, node_id: u64) {
        let node = self.controller.node(node_id);
        let paths = [
            ReadPath::concrete(EP, COLOR, COLOR_REMAINING),
            ReadPath::concrete(EP, COLOR, COLOR_MODE),
            ReadPath::concrete(EP, COLOR, CURRENT_X),
            ReadPath::concrete(EP, COLOR, CURRENT_Y),
            ReadPath::concrete(EP, COLOR, COLOR_TEMP),
        ];
        let values = match node.read(&paths).await {
            Ok(values) => values,
            Err(e) => {
                tracing::warn!(%id, error = %redacted(&e), "couleur non relue avant l'extinction");
                return;
            }
        };
        let uint = |attribute| {
            values
                .iter()
                .find(|(p, _)| p.cluster == COLOR && p.attribute == attribute)
                .and_then(|(_, v)| match v {
                    Value::Uint(n) => Some(*n),
                    _ => None,
                })
        };
        if uint(COLOR_REMAINING).unwrap_or(0) == 0 {
            return;
        }
        // ColorMode 2 : blanc (mireds) ; sinon xy.
        let (command, payload) = match (
            uint(COLOR_MODE),
            uint(CURRENT_X),
            uint(CURRENT_Y),
            uint(COLOR_TEMP),
        ) {
            (Some(2), _, _, Some(mireds)) => {
                (0x0A, fields(&[mireds, 0, EXECUTE_IF_OFF, EXECUTE_IF_OFF]))
            }
            (_, Some(x), Some(y), _) => (0x07, fields(&[x, y, 0, EXECUTE_IF_OFF, EXECUTE_IF_OFF])),
            _ => return,
        };
        match self.invoke(id, node_id, COLOR, command, payload).await {
            Ok(()) => tracing::info!(%id, "changement de couleur terminé avant l'extinction"),
            Err(e) => {
                tracing::warn!(%id, error = %redacted(&e), "changement de couleur non terminé avant l'extinction");
            }
        }
    }

    /// Envoie une commande Matter à la lampe et attend son accusé.
    async fn invoke(
        &self,
        id: &DeviceId,
        node_id: u64,
        cluster: u32,
        command: u32,
        payload: Value,
    ) -> Result<(), BackendError> {
        let node = self.controller.node(node_id);
        let path = CommandPath {
            endpoint: EP,
            cluster,
            command,
        };
        let unavailable = || BackendError::Unavailable {
            id: id.clone(),
            availability: Availability::Disconnected,
        };
        match tokio::time::timeout(COMMAND_TIMEOUT, node.invoke(path, payload)).await {
            Err(_) => {
                tracing::warn!(%id, "commande sans réponse");
                self.shared.set_availability(id, Availability::Disconnected);
                Err(unavailable())
            }
            Ok(Err(e)) => {
                tracing::warn!(%id, error = %redacted(&e), "commande non transmise");
                Err(unavailable())
            }
            Ok(Ok(InvokeResult::Status(status))) if status != ImStatus::Success => {
                Err(BackendError::Rejected(format!("{status:?}")))
            }
            Ok(Ok(_)) => Ok(()),
        }
    }
}

#[async_trait]
impl MatterBackend for MatterRustBackend {
    async fn devices(&self) -> Result<Vec<DeviceSnapshot>, BackendError> {
        Ok(self.shared.read().values().map(Entry::snapshot).collect())
    }

    async fn device(&self, id: &DeviceId) -> Result<DeviceSnapshot, BackendError> {
        self.shared
            .read()
            .get(id)
            .map(Entry::snapshot)
            .ok_or_else(|| BackendError::UnknownDevice(id.clone()))
    }

    async fn refresh(&self, id: &DeviceId) -> Result<DeviceSnapshot, BackendError> {
        let (node_id, _) = self.target(id)?;
        let reports = self
            .controller
            .node(node_id)
            .read(&state_paths())
            .await
            .map_err(|_| BackendError::Unavailable {
                id: id.clone(),
                availability: Availability::Disconnected,
            })?;
        for (path, value) in reports {
            self.shared.apply_report(id, &path, &value);
        }
        self.device(id).await
    }

    async fn apply(
        &self,
        id: &DeviceId,
        command: LightCommand,
    ) -> Result<DeviceSnapshot, BackendError> {
        let (node_id, caps) = self.target(id)?;
        let unsupported =
            |what: &str| BackendError::Rejected(format!("{what} non supporté par {id}"));
        let empty = || Value::Structure(Vec::new());
        let (cluster, command_id, payload) = match &command {
            LightCommand::SetOn(true) => (ON_OFF, 0x01, empty()),
            LightCommand::SetOn(false) | LightCommand::SetBrightness { pct: 0, .. } => {
                (ON_OFF, 0x00, empty())
            }
            LightCommand::SetBrightness { pct, transition_ms } => {
                if !caps.brightness {
                    return Err(unsupported("la variation"));
                }
                // MoveToLevelWithOnOff : allume la lampe si besoin.
                let level = u64::from(pct_to_level(*pct));
                (
                    LEVEL,
                    0x04,
                    fields(&[level, u64::from(ms_to_tenths(*transition_ms)), 0, 0]),
                )
            }
            LightCommand::SetColorTemperature {
                kelvin,
                transition_ms,
            } => {
                if caps.color_temperature.is_none() {
                    return Err(unsupported("la température de blanc"));
                }
                // MoveToColorTemperature, appliqué même lampe éteinte (préparation d'une scène).
                let mireds = u64::from(kelvin_to_mireds(*kelvin));
                let tt = u64::from(ms_to_tenths(*transition_ms));
                (
                    COLOR,
                    0x0A,
                    fields(&[mireds, tt, EXECUTE_IF_OFF, EXECUTE_IF_OFF]),
                )
            }
            LightCommand::SetColor {
                color,
                transition_ms,
            } => {
                if !caps.color {
                    return Err(unsupported("la couleur"));
                }
                // MoveToColor (xy), même lampe éteinte.
                let (x, y) = (
                    u64::from(xy_to_matter(color.x)),
                    u64::from(xy_to_matter(color.y)),
                );
                let tt = u64::from(ms_to_tenths(*transition_ms));
                (
                    COLOR,
                    0x07,
                    fields(&[x, y, tt, EXECUTE_IF_OFF, EXECUTE_IF_OFF]),
                )
            }
        };
        if cluster == ON_OFF
            && command_id == 0x00
            && (caps.color || caps.color_temperature.is_some())
        {
            let finish = self.finish_color_transition(id, node_id);
            if tokio::time::timeout(FINISH_COLOR_TIMEOUT, finish)
                .await
                .is_err()
            {
                tracing::warn!(%id, "changement de couleur non terminé avant l'extinction : sans réponse");
            }
        }
        self.invoke(id, node_id, cluster, command_id, payload)
            .await?;
        // Un ACK n'est pas un état observé. La lecture après le lot et les abonnements
        // mettent seuls à jour la lumière affichée ; aucun état cible n'est inventé ici.
        self.shared.set_availability(id, Availability::Connected);
        self.device(id).await
    }

    async fn inspect(&self, id: &DeviceId) -> Result<Vec<(String, String)>, BackendError> {
        // Un attribut par lecture : un attribut absent ne masque pas les autres.
        const PATHS: &[(u16, u32, u32, &str)] = &[
            (EP, ON_OFF, 0x0000, "OnOff"),
            (EP, ON_OFF, 0x4000, "GlobalSceneControl"),
            (EP, ON_OFF, 0x4001, "OnTime"),
            (EP, ON_OFF, 0x4002, "OffWaitTime"),
            (EP, ON_OFF, START_UP_ON_OFF, "StartUpOnOff"),
            (EP, ON_OFF, 0xFFF9, "OnOff.AcceptedCommandList"),
            (EP, LEVEL, 0x0000, "CurrentLevel"),
            (EP, LEVEL, 0x0001, "Level.RemainingTime"),
            (EP, LEVEL, 0x0002, "MinLevel"),
            (EP, LEVEL, 0x000F, "Level.Options"),
            (EP, LEVEL, 0x0010, "OnOffTransitionTime"),
            (EP, LEVEL, 0x0011, "OnLevel"),
            (EP, COLOR, 0x0002, "Color.RemainingTime"),
            (EP, COLOR, CURRENT_X, "CurrentX"),
            (EP, COLOR, CURRENT_Y, "CurrentY"),
            (EP, COLOR, COLOR_TEMP, "ColorTemperatureMireds"),
            (EP, COLOR, COLOR_MODE, "ColorMode"),
            (EP, COLOR, 0x000F, "Color.Options"),
            (EP, COLOR, 0x4002, "ColorLoopActive"),
            (EP, 0x0003, 0x0000, "IdentifyTime"),
            (0, BASIC, 0x000A, "SoftwareVersionString"),
        ];
        let (node_id, _) = self.target(id)?;
        let node = self.controller.node(node_id);
        let mut out = Vec::new();
        for &(endpoint, cluster, attribute, name) in PATHS {
            let read = tokio::time::timeout(
                COMMAND_TIMEOUT,
                node.read(&[ReadPath::concrete(endpoint, cluster, attribute)]),
            )
            .await;
            let value = match read {
                Ok(Ok(values)) => values
                    .first()
                    .map_or_else(|| "absent".to_string(), |(_, v)| format!("{v:?}")),
                Ok(Err(e)) => format!("erreur : {}", redacted(&e)),
                Err(_) => "sans réponse".to_string(),
            };
            out.push((name.to_string(), value));
        }
        Ok(out)
    }

    fn subscribe(&self) -> broadcast::Receiver<DeviceEvent> {
        self.shared.events.subscribe()
    }

    async fn accessories(&self) -> Result<Vec<AccessorySnapshot>, BackendError> {
        Ok(self.shared.accessories.snapshots())
    }

    fn subscribe_accessories(&self) -> broadcast::Receiver<AccessoryEvent> {
        self.shared.accessories.subscribe()
    }
}
