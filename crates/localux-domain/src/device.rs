use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{Capabilities, ColorXy};

/// Identifiant stable d'un appareil dans Localux (indépendant du protocole).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(String);

impl DeviceId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Famille de luminaire **déclarée** par l'appareil (pour Matter : le type d'appareil).
///
/// Elle prime sur les attributs exposés : une ampoule blanche peut exposer des
/// attributs de couleur XY sans savoir produire de couleur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    OnOff,
    Dimmable,
    ColorTemperature,
    ExtendedColor,
}

/// Description statique d'un appareil, relevée lors de la découverte.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceDescriptor {
    pub id: DeviceId,
    pub name: String,
    pub kind: LightKind,
    /// Plage de température de blanc supportée, en kelvins, si l'appareil la déclare.
    pub color_temperature_range_k: Option<(u16, u16)>,
    /// L'appareil expose des attributs de couleur XY (sans que cela prouve qu'il sait faire de la couleur).
    pub exposes_xy: bool,
}

/// Disponibilité d'un appareil, telle que présentée à l'utilisateur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Connected,
    Disconnected,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorMode {
    ColorTemperature,
    Color,
}

/// État utile d'un luminaire.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LightState {
    pub on: bool,
    pub brightness_pct: Option<u8>,
    pub color_temperature_k: Option<u16>,
    pub color: Option<ColorXy>,
    pub color_mode: Option<ColorMode>,
}

/// Vue complète d'un appareil à un instant donné.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceSnapshot {
    pub id: DeviceId,
    pub name: String,
    pub kind: LightKind,
    pub availability: Availability,
    pub capabilities: Capabilities,
    pub state: LightState,
    /// Dernière intention connue ; son ACK reste distinct de l'état rapporté par la lampe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<crate::CommandDelivery>,
}

impl DeviceSnapshot {
    pub fn new(
        descriptor: &DeviceDescriptor,
        availability: Availability,
        state: LightState,
    ) -> Self {
        Self {
            id: descriptor.id.clone(),
            name: descriptor.name.clone(),
            kind: descriptor.kind,
            availability,
            capabilities: Capabilities::from_descriptor(descriptor),
            state,
            delivery: None,
        }
    }
}

/// Événement émis par un backend lorsque l'état ou la disponibilité change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeviceEvent {
    Changed { device: DeviceSnapshot },
}
