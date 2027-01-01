//! Boutons et capteurs réels : description, abonnement à leurs évènements et à leurs mesures.
//!
//! `accessories.json` garde leur description, à part de `devices.json` : une version précédente du
//! service, remise en place, relit la liste des lampes sans tomber sur un format inconnu. Un bouton
//! dort presque tout le temps ; le relire à chaque démarrage prendrait de longues secondes.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

use localux_domain::{AccessoryEvent, AccessorySnapshot, Availability, DeviceId, Readings};
use matter_codec::Tag;
use matter_controller::{
    AttributePath, EventPath, EventReport, EventReportItem, Node, ReadPath, SubscriptionEvent,
    Value,
};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::controller::{BASIC, DESCRIPTOR, PRODUCT_NAME, device_types};
use crate::convert::{co2_scale, is_button, is_sensor, pm25_scale, press_of};
use crate::press::PressFilter;
use crate::redact::redacted;

const SWITCH: u32 = 0x003B;
const FEATURE_MAP: u32 = 0xFFFC;
const POWER_SOURCE: u32 = 0x002F;
/// `BatPercentRemaining`, en demi-pour-cent.
const BATTERY: u32 = 0x000C;
const TEMPERATURE: u32 = 0x0402;
const HUMIDITY: u32 = 0x0405;
const CO2: u32 = 0x040D;
const PM25: u32 = 0x042A;
const MEASURED_VALUE: u32 = 0x0000;
const MEASUREMENT_UNIT: u32 = 0x0008;

/// Intervalles de rapport (secondes, minimum et maximum). Bouton : évènement envoyé aussitôt, mais
/// pas plus d'un signe de vie toutes les 10 min, pour la pile. Capteur branché au secteur : une
/// mesure qui bouge sans cesse ne charge pas le réseau Thread.
const BUTTON_INTERVALS: (u16, u16) = (0, 600);
const SENSOR_INTERVALS: (u16, u16) = (30, 120);

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Button {
    endpoint: u16,
    features: u32,
}

/// Description relevée sur l'appareil. L'ordre des boutons donne leur numéro.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Description {
    pub(crate) node_id: u64,
    name: String,
    buttons: Vec<Button>,
    sensor: bool,
    co2_unit: Option<u64>,
    pm25_unit: Option<u64>,
}

struct Entry {
    description: Description,
    availability: Availability,
    battery_pct: Option<u8>,
    readings: Readings,
}

impl Entry {
    fn new(description: Description) -> Self {
        Self {
            description,
            availability: Availability::Disconnected,
            battery_pct: None,
            readings: Readings::default(),
        }
    }

    fn snapshot(&self, id: &DeviceId) -> AccessorySnapshot {
        AccessorySnapshot {
            id: id.clone(),
            name: self.description.name.clone(),
            availability: self.availability,
            buttons: u8::try_from(self.description.buttons.len()).unwrap_or(u8::MAX),
            sensor: self.description.sensor,
            battery_pct: self.battery_pct,
            readings: self.readings,
        }
    }
}

pub(crate) struct Accessories {
    entries: RwLock<BTreeMap<DeviceId, Entry>>,
    events: broadcast::Sender<AccessoryEvent>,
    cache_path: PathBuf,
}

impl Accessories {
    /// Relit les descriptions gardées ; `id_of` donne l'identifiant d'un nœud encore appairé.
    pub(crate) fn load(cache_path: PathBuf, id_of: impl Fn(u64) -> Option<DeviceId>) -> Self {
        let cached: Vec<Description> = std::fs::read(&cache_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let entries = cached
            .into_iter()
            .filter_map(|d| Some((id_of(d.node_id)?, Entry::new(d))))
            .collect();
        Self {
            entries: RwLock::new(entries),
            events: broadcast::channel(64).0,
            cache_path,
        }
    }

    fn read(&self) -> RwLockReadGuard<'_, BTreeMap<DeviceId, Entry>> {
        self.entries.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, BTreeMap<DeviceId, Entry>> {
        self.entries.write().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn contains(&self, id: &DeviceId) -> bool {
        self.read().contains_key(id)
    }

    pub(crate) fn len(&self) -> usize {
        self.read().len()
    }

    pub(crate) fn snapshots(&self) -> Vec<AccessorySnapshot> {
        self.read().iter().map(|(id, e)| e.snapshot(id)).collect()
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<AccessoryEvent> {
        self.events.subscribe()
    }

    pub(crate) fn add(&self, id: DeviceId, description: Description) {
        tracing::info!(%id, nom = %description.name, boutons = description.buttons.len(), capteur = description.sensor, "accessoire décrit");
        let entry = Entry::new(description);
        let accessory = entry.snapshot(&id);
        self.write().insert(id, entry);
        let json = {
            let entries = self.read();
            let all: Vec<&Description> = entries.values().map(|e| &e.description).collect();
            serde_json::to_vec_pretty(&all)
        };
        if let Ok(json) = json
            && let Err(e) = crate::write_atomic(&self.cache_path, &json, false)
        {
            tracing::warn!(error = %redacted(&e), "cache des accessoires non écrit");
        }
        let _ = self.events.send(AccessoryEvent::Changed { accessory });
    }

    /// Modifie une entrée et publie son nouvel état s'il a changé.
    fn update(&self, id: &DeviceId, change: impl FnOnce(&mut Entry)) {
        let accessory = {
            let mut entries = self.write();
            let Some(entry) = entries.get_mut(id) else {
                return;
            };
            let before = entry.snapshot(id);
            change(entry);
            let after = entry.snapshot(id);
            if after == before {
                return;
            }
            after
        };
        let _ = self.events.send(AccessoryEvent::Changed { accessory });
    }

    fn set_availability(&self, id: &DeviceId, availability: Availability) {
        self.update(id, |e| e.availability = availability);
    }

    fn apply_report(&self, id: &DeviceId, path: &AttributePath, value: &Value) {
        let round = |v: f32, step: f32| (v / step).round() * step;
        self.update(id, |e| {
            let (r, d) = (&mut e.readings, &e.description);
            // Une valeur nulle (capteur qui chauffe, par exemple) efface la mesure précédente.
            match (path.cluster, path.attribute) {
                (CO2, MEASURED_VALUE) => {
                    r.co2_ppm = float(value)
                        .zip(co2_scale(d.co2_unit))
                        .map(|(v, k)| (v * k).round());
                }
                (PM25, MEASURED_VALUE) => {
                    r.pm25_ugm3 = float(value)
                        .zip(pm25_scale(d.pm25_unit))
                        .map(|(v, k)| round(v * k, 0.1));
                }
                // Centièmes de degré et de pour cent.
                (TEMPERATURE, MEASURED_VALUE) => {
                    r.temperature_c = float(value).map(|v| round(v / 100.0, 0.1));
                }
                (HUMIDITY, MEASURED_VALUE) => {
                    r.humidity_pct = float(value).map(|v| (v / 100.0).round());
                }
                (POWER_SOURCE, BATTERY) => {
                    e.battery_pct = float(value).map(|v| (v / 2.0).round().clamp(0.0, 100.0) as u8);
                }
                _ => {}
            }
        });
    }

    fn apply_event(&self, id: &DeviceId, item: &EventReportItem, accepted: bool) {
        let (Some(endpoint), Some(SWITCH), Some(event)) =
            (item.path.endpoint, item.path.cluster, item.path.event)
        else {
            return;
        };
        let found = {
            let entries = self.read();
            entries.get(id).and_then(|e| {
                let buttons = &e.description.buttons;
                let index = buttons.iter().position(|b| b.endpoint == endpoint)?;
                let press = press_of(buttons[index].features, event, press_count(&item.value))?;
                Some((u8::try_from(index + 1).ok()?, press))
            })
        };
        let Some((button, press)) = found else {
            return;
        };
        if accepted {
            tracing::info!(%id, button, press = press.as_str(), "appui");
            let _ = self.events.send(AccessoryEvent::Pressed {
                id: id.clone(),
                button,
                press,
            });
        } else {
            tracing::info!(%id, button, press = press.as_str(), "appui ancien ou en double, ignoré");
        }
    }
}

fn float(value: &Value) -> Option<f32> {
    match value {
        Value::Float(v) => Some(*v),
        Value::Double(v) => Some(*v as f32),
        Value::Int(v) => Some(*v as f32),
        Value::Uint(v) => Some(*v as f32),
        _ => None,
    }
    .filter(|v| v.is_finite())
}

/// Champ 1 de `MultiPressComplete` : nombre d'appuis de la série.
fn press_count(value: &Value) -> u64 {
    match value {
        Value::Structure(fields) => fields.iter().find_map(|(tag, v)| match (tag, v) {
            (Tag::Context(1), Value::Uint(n)) => Some(*n),
            _ => None,
        }),
        _ => None,
    }
    .unwrap_or(0)
}

/// Relève les boutons et capteurs d'un nœud ; `None` s'il n'en déclare aucun.
pub(crate) async fn describe(
    node: &Node,
    id: &DeviceId,
) -> Result<Option<Description>, matter_controller::Error> {
    let everywhere = |cluster, attribute| ReadPath::new(None, Some(cluster), Some(attribute));
    let report = node
        .read(&[
            everywhere(DESCRIPTOR, 0),
            ReadPath::concrete(0, BASIC, PRODUCT_NAME),
            everywhere(SWITCH, FEATURE_MAP),
            everywhere(CO2, MEASUREMENT_UNIT),
            everywhere(PM25, MEASUREMENT_UNIT),
        ])
        .await?;
    Ok(described(node.node_id(), id, &report))
}

fn described(
    node_id: u64,
    id: &DeviceId,
    report: &[(AttributePath, Value)],
) -> Option<Description> {
    let find = |cluster: u32, attribute: u32| {
        report
            .iter()
            .filter(move |(p, _)| p.cluster == cluster && p.attribute == attribute)
    };
    let uint = |value: &Value| match value {
        Value::Uint(v) => Some(*v),
        _ => None,
    };
    let mut buttons: Vec<Button> = find(DESCRIPTOR, 0)
        .filter(|(_, types)| is_button(&device_types(types)))
        .map(|(path, _)| Button {
            endpoint: path.endpoint,
            features: find(SWITCH, FEATURE_MAP)
                .find(|(p, _)| p.endpoint == path.endpoint)
                .and_then(|(_, v)| uint(v))
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(0),
        })
        .collect();
    buttons.sort_by_key(|b| b.endpoint);
    let sensor = find(DESCRIPTOR, 0).any(|(_, types)| is_sensor(&device_types(types)));
    if buttons.is_empty() && !sensor {
        return None;
    }
    let name = match find(BASIC, PRODUCT_NAME).next() {
        Some((_, Value::Utf8(name))) if !name.trim().is_empty() => name.trim().to_string(),
        _ => id.to_string(),
    };
    let mut units = [CO2, PM25].map(|c| find(c, MEASUREMENT_UNIT).find_map(|(_, v)| uint(v)));
    Some(Description {
        node_id,
        name,
        buttons,
        sensor,
        co2_unit: units[0].take(),
        pm25_unit: units[1].take(),
    })
}

/// Suit un accessoire décrit tant que le service tourne.
pub(crate) async fn follow(node: Node, id: DeviceId, accessories: &Accessories) {
    let (endpoints, sensor) = match accessories.read().get(&id) {
        Some(e) => (
            e.description
                .buttons
                .iter()
                .map(|b| b.endpoint)
                .collect::<Vec<_>>(),
            e.description.sensor,
        ),
        None => return,
    };
    let everywhere = |cluster, attribute| ReadPath::new(None, Some(cluster), Some(attribute));
    let mut attributes = vec![everywhere(POWER_SOURCE, BATTERY)];
    if sensor {
        attributes
            .extend([CO2, PM25, TEMPERATURE, HUMIDITY].map(|c| everywhere(c, MEASURED_VALUE)));
    }
    let events: Vec<EventPath> = endpoints
        .iter()
        .map(|&endpoint| {
            let mut path = EventPath::cluster(endpoint, SWITCH);
            // Sans cette marque, l'appareil peut garder l'appui jusqu'au prochain rapport.
            path.is_urgent = Some(true);
            path
        })
        .collect();
    let (min, max) = if events.is_empty() {
        SENSOR_INTERVALS
    } else {
        BUTTON_INTERVALS
    };

    let origin = Instant::now();
    let mut filter = PressFilter::default();
    let mut delay = Duration::from_secs(2);
    loop {
        match node.subscribe(&attributes, &events, min, max).await {
            Ok(mut subscription) => {
                delay = Duration::from_secs(2);
                while let Some(event) = subscription.next().await {
                    match event {
                        SubscriptionEvent::Report(report) => {
                            accessories.apply_report(&id, &report.path, &report.value);
                        }
                        SubscriptionEvent::Event(EventReport::Data(item)) => {
                            let accepted = filter.accept(item.event_number, origin.elapsed());
                            accessories.apply_event(&id, &item, accepted);
                        }
                        SubscriptionEvent::Established { max_interval, .. } => {
                            filter.established(origin.elapsed());
                            tracing::info!(%id, max_interval, "accessoire suivi");
                            accessories.set_availability(&id, Availability::Connected);
                        }
                        SubscriptionEvent::Resubscribing { cause } => {
                            filter.lost();
                            tracing::info!(%id, cause = %redacted(&cause), "réabonnement");
                            accessories.set_availability(&id, Availability::Disconnected);
                        }
                        SubscriptionEvent::Lagged { dropped } => {
                            tracing::warn!(%id, dropped, "évènements perdus");
                        }
                        _ => {}
                    }
                }
                filter.lost();
            }
            Err(e) => tracing::warn!(%id, error = %redacted(&e), "abonnement impossible"),
        }
        accessories.set_availability(&id, Availability::Disconnected);
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(60));
    }
}

#[cfg(test)]
mod tests {
    use localux_domain::Press;

    use super::*;

    fn at(endpoint: u16, cluster: u32, attribute: u32, value: Value) -> (AttributePath, Value) {
        let path = AttributePath {
            endpoint,
            cluster,
            attribute,
        };
        (path, value)
    }

    fn types(endpoint: u16, device_type: u64) -> (AttributePath, Value) {
        let entry = Value::Structure(vec![
            (Tag::Context(0), Value::Uint(device_type)),
            (Tag::Context(1), Value::Uint(1)),
        ]);
        at(endpoint, DESCRIPTOR, 0, Value::Array(vec![entry]))
    }

    fn accessories(report: &[(AttributePath, Value)]) -> (Accessories, DeviceId) {
        let id = DeviceId::new("matter-9");
        let dir = std::env::temp_dir().join(format!(
            "localux-accessories-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let all = Accessories::load(dir.join("accessories.json"), |_| None);
        all.add(id.clone(), described(9, &id, report).unwrap());
        (all, id)
    }

    #[test]
    fn a_two_button_remote_is_described_and_kept() {
        let (all, id) = accessories(&[
            types(0, 0x0016),
            types(2, 0x000F),
            types(1, 0x000F),
            at(0, BASIC, PRODUCT_NAME, Value::Utf8("BILRESA".into())),
            at(1, SWITCH, FEATURE_MAP, Value::Uint(0b1_1110)),
            at(2, SWITCH, FEATURE_MAP, Value::Uint(0b1_1110)),
        ]);
        let seen = all.snapshots();
        assert_eq!((seen[0].buttons, seen[0].sensor), (2, false));
        assert_eq!(seen[0].name, "BILRESA");
        // Relue au démarrage suivant, sauf si le nœud n'est plus appairé.
        let again = Accessories::load(all.cache_path.clone(), |n| (n == 9).then(|| id.clone()));
        assert_eq!(again.snapshots(), seen);
        assert_eq!(Accessories::load(all.cache_path.clone(), |_| None).len(), 0);
        std::fs::remove_dir_all(all.cache_path.parent().unwrap()).ok();
    }

    #[test]
    fn measures_are_converted_and_a_null_clears_them() {
        let (all, id) = accessories(&[
            types(1, 0x002C),
            at(1, CO2, MEASUREMENT_UNIT, Value::Uint(0)),
        ]);
        for (path, value) in [
            at(1, CO2, 0, Value::Float(812.4)),
            at(1, PM25, 0, Value::Float(3.0)),
            at(1, TEMPERATURE, 0, Value::Int(2137)),
            at(1, HUMIDITY, 0, Value::Uint(4460)),
            at(0, POWER_SOURCE, BATTERY, Value::Uint(181)),
        ] {
            all.apply_report(&id, &path, &value);
        }
        let seen = all.snapshots().remove(0);
        assert_eq!(seen.readings.co2_ppm, Some(812.0));
        assert_eq!(seen.readings.pm25_ugm3, Some(3.0));
        assert!((seen.readings.temperature_c.unwrap() - 21.4).abs() < 1e-3);
        assert_eq!(seen.readings.humidity_pct, Some(45.0));
        assert_eq!(seen.battery_pct, Some(91));
        let (path, value) = at(1, CO2, 0, Value::Null);
        all.apply_report(&id, &path, &value);
        assert_eq!(all.snapshots()[0].readings.co2_ppm, None);
        std::fs::remove_dir_all(all.cache_path.parent().unwrap()).ok();
    }

    #[test]
    fn a_lamp_or_a_plug_is_not_an_accessory() {
        let id = DeviceId::new("matter-9");
        for device_type in [0x010D, 0x010A] {
            assert!(described(9, &id, &[types(1, device_type)]).is_none());
        }
    }

    #[test]
    fn press_count_reads_the_multi_press_total() {
        let complete = Value::Structure(vec![
            (Tag::Context(0), Value::Uint(1)),
            (Tag::Context(1), Value::Uint(2)),
        ]);
        assert_eq!(
            press_of(0b1_1110, 6, press_count(&complete)),
            Some(Press::Double)
        );
        assert_eq!(press_count(&Value::Null), 0);
    }
}
