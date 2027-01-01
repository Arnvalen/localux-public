use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use localux_domain::{
    AccessoryEvent, AccessorySnapshot, Availability, Capabilities, ColorMode, ColorXy,
    DeviceDescriptor, DeviceEvent, DeviceId, DeviceSnapshot, LightCommand, LightKind, LightState,
    Press, Readings,
};
use tokio::sync::broadcast;

use crate::{BackendError, MatterBackend};

/// Adaptateur simulé : applique les commandes **instantanément** (les durées de
/// transition sont acceptées mais ignorées) et ne mesure rien de réel.
pub struct SimBackend {
    devices: Mutex<BTreeMap<DeviceId, SimDevice>>,
    events: broadcast::Sender<DeviceEvent>,
    accessories: Mutex<BTreeMap<DeviceId, AccessorySnapshot>>,
    accessory_events: broadcast::Sender<AccessoryEvent>,
}

struct SimDevice {
    descriptor: DeviceDescriptor,
    availability: Availability,
    state: LightState,
    /// Délai avant la réponse à une commande (radio lente ou muette).
    delay: Duration,
}

impl SimDevice {
    fn new(descriptor: DeviceDescriptor) -> Self {
        let caps = Capabilities::from_descriptor(&descriptor);
        let state = LightState {
            on: false,
            brightness_pct: caps.brightness.then_some(100),
            color_temperature_k: caps.color_temperature.map(|r| 2700.clamp(r.min_k, r.max_k)),
            color: caps.color.then_some(ColorXy::D65),
            color_mode: caps.color_temperature.map(|_| ColorMode::ColorTemperature),
        };
        Self {
            descriptor,
            availability: Availability::Connected,
            state,
            delay: Duration::ZERO,
        }
    }

    fn snapshot(&self) -> DeviceSnapshot {
        DeviceSnapshot::new(&self.descriptor, self.availability, self.state.clone())
    }
}

impl SimBackend {
    pub fn new(descriptors: Vec<DeviceDescriptor>) -> Self {
        let devices = descriptors
            .into_iter()
            .map(|d| (d.id.clone(), SimDevice::new(d)))
            .collect();
        let (events, _) = broadcast::channel(64);
        Self {
            devices: Mutex::new(devices),
            events,
            accessories: Mutex::new(BTreeMap::new()),
            accessory_events: broadcast::channel(64).0,
        }
    }

    fn with_accessories(self, accessories: Vec<AccessorySnapshot>) -> Self {
        *self.lock_accessories() = accessories.into_iter().map(|a| (a.id.clone(), a)).collect();
        self
    }

    /// Deux ampoules simulées sur le modèle des KAJPLATS E14 (couleur) et E27 (blanc).
    ///
    /// Les plages de température de blanc sont des valeurs **de simulation**, à relever
    /// sur les appareils réels. L'E27 expose des attributs XY tout en restant blanche,
    /// comme les ampoules IKEA à spectre blanc signalées par la communauté.
    ///
    /// S'y ajoutent une télécommande à deux boutons et un capteur d'air, sur le modèle des IKEA
    /// BILRESA et ALPSTUGA ; leurs mesures sont inventées.
    pub fn kajplats_pair() -> Self {
        Self::new(vec![
            DeviceDescriptor {
                id: DeviceId::new("sim-e14"),
                name: "E14 couleur (simulée)".into(),
                kind: LightKind::ExtendedColor,
                color_temperature_range_k: Some((2200, 4000)),
                exposes_xy: true,
            },
            DeviceDescriptor {
                id: DeviceId::new("sim-e27"),
                name: "E27 blanche (simulée)".into(),
                kind: LightKind::ColorTemperature,
                color_temperature_range_k: Some((2200, 4000)),
                exposes_xy: true,
            },
        ])
        .with_accessories(vec![
            AccessorySnapshot {
                id: DeviceId::new("sim-bilresa"),
                name: "Télécommande (simulée)".into(),
                availability: Availability::Connected,
                buttons: 2,
                sensor: false,
                battery_pct: Some(90),
                readings: Readings::default(),
            },
            AccessorySnapshot {
                id: DeviceId::new("sim-alpstuga"),
                name: "Capteur d'air (simulé)".into(),
                availability: Availability::Connected,
                buttons: 0,
                sensor: true,
                battery_pct: None,
                readings: Readings {
                    co2_ppm: Some(850.0),
                    pm25_ugm3: Some(4.0),
                    temperature_c: Some(21.5),
                    humidity_pct: Some(45.0),
                },
            },
        ])
    }

    /// Simule un appui, comme si l'on venait d'appuyer sur la télécommande.
    pub fn press(&self, id: &DeviceId, button: u8, press: Press) -> Result<(), BackendError> {
        let buttons = self
            .lock_accessories()
            .get(id)
            .ok_or_else(|| BackendError::UnknownDevice(id.clone()))?
            .buttons;
        if !(1..=buttons).contains(&button) {
            return Err(BackendError::Rejected(format!("bouton {button}")));
        }
        let _ = self.accessory_events.send(AccessoryEvent::Pressed {
            id: id.clone(),
            button,
            press,
        });
        Ok(())
    }

    pub fn set_readings(
        &self,
        id: &DeviceId,
        readings: Readings,
    ) -> Result<AccessorySnapshot, BackendError> {
        self.change_accessory(id, |a| a.readings = readings)
    }

    pub fn set_accessory_availability(
        &self,
        id: &DeviceId,
        availability: Availability,
    ) -> Result<AccessorySnapshot, BackendError> {
        self.change_accessory(id, |a| a.availability = availability)
    }

    fn change_accessory(
        &self,
        id: &DeviceId,
        change: impl FnOnce(&mut AccessorySnapshot),
    ) -> Result<AccessorySnapshot, BackendError> {
        let accessory = {
            let mut accessories = self.lock_accessories();
            let accessory = accessories
                .get_mut(id)
                .ok_or_else(|| BackendError::UnknownDevice(id.clone()))?;
            change(accessory);
            accessory.clone()
        };
        let _ = self.accessory_events.send(AccessoryEvent::Changed {
            accessory: accessory.clone(),
        });
        Ok(accessory)
    }

    /// Force la disponibilité d'un appareil (scénarios de coupure et de reconnexion).
    pub fn set_availability(
        &self,
        id: &DeviceId,
        availability: Availability,
    ) -> Result<DeviceSnapshot, BackendError> {
        let snapshot = {
            let mut devices = self.lock();
            let device = devices
                .get_mut(id)
                .ok_or_else(|| BackendError::UnknownDevice(id.clone()))?;
            device.availability = availability;
            device.snapshot()
        };
        self.publish(&snapshot);
        Ok(snapshot)
    }

    /// Fait attendre chaque commande de l'appareil (clé Thread qui ne répond plus, par exemple).
    pub fn set_delay(&self, id: &DeviceId, delay: Duration) -> Result<(), BackendError> {
        self.lock()
            .get_mut(id)
            .ok_or_else(|| BackendError::UnknownDevice(id.clone()))?
            .delay = delay;
        Ok(())
    }

    /// Attend le délai de l'appareil, puis vérifie qu'il répond.
    async fn reach(&self, id: &DeviceId) -> Result<(), BackendError> {
        let delay = self
            .lock()
            .get(id)
            .map_or(Duration::ZERO, |device| device.delay);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let devices = self.lock();
        let device = devices
            .get(id)
            .ok_or_else(|| BackendError::UnknownDevice(id.clone()))?;
        if device.availability != Availability::Connected {
            return Err(BackendError::Unavailable {
                id: id.clone(),
                availability: device.availability,
            });
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<DeviceId, SimDevice>> {
        // Section critique courte et sans panique : un verrou empoisonné reste utilisable.
        self.devices.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_accessories(&self) -> std::sync::MutexGuard<'_, BTreeMap<DeviceId, AccessorySnapshot>> {
        self.accessories.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn publish(&self, snapshot: &DeviceSnapshot) {
        // Aucun abonné n'est une situation normale.
        let _ = self.events.send(DeviceEvent::Changed {
            device: snapshot.clone(),
        });
    }
}

fn apply_to_state(
    state: &mut LightState,
    caps: &Capabilities,
    command: LightCommand,
) -> Result<(), BackendError> {
    match command {
        LightCommand::SetOn(on) => state.on = on,
        LightCommand::SetBrightness { pct, .. } => {
            if !caps.brightness {
                return Err(BackendError::Rejected("brightness".into()));
            }
            if pct == 0 {
                state.on = false;
            } else {
                state.on = true;
                state.brightness_pct = Some(pct);
            }
        }
        LightCommand::SetColorTemperature { kelvin, .. } => {
            let range = caps
                .color_temperature
                .ok_or_else(|| BackendError::Rejected("color_temperature".into()))?;
            if !range.contains(kelvin) {
                return Err(BackendError::Rejected(format!(
                    "color_temperature {kelvin} K hors plage"
                )));
            }
            state.color_temperature_k = Some(kelvin);
            state.color_mode = Some(ColorMode::ColorTemperature);
        }
        LightCommand::SetColor { color, .. } => {
            if !caps.color {
                return Err(BackendError::Rejected("color".into()));
            }
            state.color = Some(color);
            state.color_mode = Some(ColorMode::Color);
        }
    }
    Ok(())
}

#[async_trait]
impl MatterBackend for SimBackend {
    async fn devices(&self) -> Result<Vec<DeviceSnapshot>, BackendError> {
        Ok(self.lock().values().map(SimDevice::snapshot).collect())
    }

    async fn device(&self, id: &DeviceId) -> Result<DeviceSnapshot, BackendError> {
        self.lock()
            .get(id)
            .map(SimDevice::snapshot)
            .ok_or_else(|| BackendError::UnknownDevice(id.clone()))
    }

    async fn apply(
        &self,
        id: &DeviceId,
        command: LightCommand,
    ) -> Result<DeviceSnapshot, BackendError> {
        self.reach(id).await?;
        let snapshot = {
            let mut devices = self.lock();
            let device = devices
                .get_mut(id)
                .ok_or_else(|| BackendError::UnknownDevice(id.clone()))?;
            let caps = Capabilities::from_descriptor(&device.descriptor);
            apply_to_state(&mut device.state, &caps, command)?;
            device.snapshot()
        };
        self.publish(&snapshot);
        Ok(snapshot)
    }

    fn subscribe(&self) -> broadcast::Receiver<DeviceEvent> {
        self.events.subscribe()
    }

    async fn accessories(&self) -> Result<Vec<AccessorySnapshot>, BackendError> {
        Ok(self.lock_accessories().values().cloned().collect())
    }

    fn subscribe_accessories(&self) -> broadcast::Receiver<AccessoryEvent> {
        self.accessory_events.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> DeviceId {
        DeviceId::new(s)
    }

    #[tokio::test]
    async fn pair_exposes_two_devices_with_distinct_capabilities() {
        let sim = SimBackend::kajplats_pair();
        let devices = sim.devices().await.unwrap();
        assert_eq!(devices.len(), 2);
        let e14 = sim.device(&id("sim-e14")).await.unwrap();
        let e27 = sim.device(&id("sim-e27")).await.unwrap();
        assert!(e14.capabilities.color);
        assert!(
            !e27.capabilities.color,
            "l'E27 ne doit pas avoir la couleur malgré ses attributs XY"
        );
        assert!(e27.capabilities.color_temperature.is_some());
    }

    #[tokio::test]
    async fn on_off_and_brightness_update_state() {
        let sim = SimBackend::kajplats_pair();
        let s = sim
            .apply(&id("sim-e14"), LightCommand::SetOn(true))
            .await
            .unwrap();
        assert!(s.state.on);
        let s = sim
            .apply(
                &id("sim-e14"),
                LightCommand::SetBrightness {
                    pct: 35,
                    transition_ms: 500,
                },
            )
            .await
            .unwrap();
        assert_eq!(s.state.brightness_pct, Some(35));
        let s = sim
            .apply(
                &id("sim-e14"),
                LightCommand::SetBrightness {
                    pct: 0,
                    transition_ms: 0,
                },
            )
            .await
            .unwrap();
        assert!(!s.state.on, "0 % éteint la lampe");
        assert_eq!(
            s.state.brightness_pct,
            Some(35),
            "la luminosité précédente est conservée"
        );
    }

    #[tokio::test]
    async fn white_bulb_refuses_color_commands() {
        let sim = SimBackend::kajplats_pair();
        let err = sim
            .apply(
                &id("sim-e27"),
                LightCommand::SetColor {
                    color: ColorXy::D65,
                    transition_ms: 0,
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, BackendError::Rejected(_)));
        // L'état n'a pas changé.
        let e27 = sim.device(&id("sim-e27")).await.unwrap();
        assert_eq!(e27.state.color, None);
        assert_eq!(e27.state.color_mode, Some(ColorMode::ColorTemperature));
    }

    #[tokio::test]
    async fn color_and_temperature_switch_the_color_mode() {
        let sim = SimBackend::kajplats_pair();
        let c = ColorXy::from_srgb(255, 0, 0);
        let s = sim
            .apply(
                &id("sim-e14"),
                LightCommand::SetColor {
                    color: c,
                    transition_ms: 0,
                },
            )
            .await
            .unwrap();
        assert_eq!(s.state.color_mode, Some(ColorMode::Color));
        let s = sim
            .apply(
                &id("sim-e14"),
                LightCommand::SetColorTemperature {
                    kelvin: 3000,
                    transition_ms: 0,
                },
            )
            .await
            .unwrap();
        assert_eq!(s.state.color_mode, Some(ColorMode::ColorTemperature));
        assert_eq!(s.state.color_temperature_k, Some(3000));
    }

    #[tokio::test]
    async fn disconnected_device_rejects_commands_until_reconnected() {
        let sim = SimBackend::kajplats_pair();
        sim.set_availability(&id("sim-e27"), Availability::Disconnected)
            .unwrap();
        let err = sim
            .apply(&id("sim-e27"), LightCommand::SetOn(true))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            BackendError::Unavailable {
                availability: Availability::Disconnected,
                ..
            }
        ));
        sim.set_availability(&id("sim-e27"), Availability::Connected)
            .unwrap();
        assert!(
            sim.apply(&id("sim-e27"), LightCommand::SetOn(true))
                .await
                .unwrap()
                .state
                .on
        );
    }

    #[tokio::test]
    async fn unknown_device_is_reported() {
        let sim = SimBackend::kajplats_pair();
        let err = sim.device(&id("nope")).await.unwrap_err();
        assert!(matches!(err, BackendError::UnknownDevice(_)));
    }

    #[tokio::test]
    async fn presses_and_readings_are_broadcast() {
        let sim = SimBackend::kajplats_pair();
        assert_eq!(sim.accessories().await.unwrap().len(), 2);
        let mut rx = sim.subscribe_accessories();
        let remote = id("sim-bilresa");
        sim.press(&remote, 2, Press::Long).unwrap();
        assert_eq!(
            rx.recv().await.unwrap(),
            AccessoryEvent::Pressed {
                id: remote.clone(),
                button: 2,
                press: Press::Long
            }
        );
        assert!(sim.press(&remote, 3, Press::Short).is_err(), "deux boutons");
        assert!(sim.press(&id("sim-alpstuga"), 1, Press::Short).is_err());
        let readings = Readings {
            co2_ppm: Some(1500.0),
            ..Readings::default()
        };
        sim.set_readings(&id("sim-alpstuga"), readings).unwrap();
        let AccessoryEvent::Changed { accessory } = rx.recv().await.unwrap() else {
            panic!("mesure attendue");
        };
        assert_eq!(accessory.readings, readings);
    }

    #[tokio::test]
    async fn changes_are_broadcast_to_subscribers() {
        let sim = SimBackend::kajplats_pair();
        let mut rx = sim.subscribe();
        sim.apply(&id("sim-e14"), LightCommand::SetOn(true))
            .await
            .unwrap();
        let DeviceEvent::Changed { device } = rx.recv().await.unwrap();
        assert_eq!(device.id, id("sim-e14"));
        assert!(device.state.on);
    }
}
