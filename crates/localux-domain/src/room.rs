use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{DeviceId, NameError, normalize_name};

/// Nombre maximal d'appareils dans une pièce (objectif d'évolutivité : 20 appareils).
pub const MAX_ROOM_DEVICES: usize = 20;

pub type RoomId = i64;

/// Pièce : un nom et ses appareils. Un appareil appartient au plus à une pièce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub id: RoomId,
    pub name: String,
    pub devices: Vec<DeviceId>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RoomError {
    #[error(transparent)]
    Name(#[from] NameError),
    #[error("une pièce compte au plus {MAX_ROOM_DEVICES} appareils")]
    TooManyDevices,
    #[error("appareil inconnu : {0}")]
    UnknownDevice(DeviceId),
}

/// Création ou modification d'une pièce, telle que reçue de l'interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomRequest {
    pub name: String,
    #[serde(default)]
    pub devices: Vec<DeviceId>,
}

impl RoomRequest {
    /// Normalise le nom, retire les doublons (en gardant l'ordre) et refuse les appareils inconnus.
    pub fn validate(self, known: impl Fn(&DeviceId) -> bool) -> Result<Self, RoomError> {
        let name = normalize_name(&self.name)?;
        let mut seen = BTreeSet::new();
        let devices: Vec<DeviceId> = self
            .devices
            .into_iter()
            .filter(|d| seen.insert(d.clone()))
            .collect();
        if devices.len() > MAX_ROOM_DEVICES {
            return Err(RoomError::TooManyDevices);
        }
        if let Some(unknown) = devices.iter().find(|d| !known(d)) {
            return Err(RoomError::UnknownDevice(unknown.clone()));
        }
        Ok(Self { name, devices })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> DeviceId {
        DeviceId::new(s)
    }

    #[test]
    fn duplicates_are_removed_and_order_kept() {
        let req = RoomRequest {
            name: " Salon ".into(),
            devices: vec![id("b"), id("a"), id("b")],
        };
        let req = req.validate(|_| true).unwrap();
        assert_eq!(req.name, "Salon");
        assert_eq!(req.devices, vec![id("b"), id("a")]);
    }

    #[test]
    fn unknown_devices_and_bad_names_are_rejected() {
        let req = RoomRequest {
            name: "Salon".into(),
            devices: vec![id("a"), id("x")],
        };
        assert_eq!(
            req.validate(|d| d.as_str() == "a"),
            Err(RoomError::UnknownDevice(id("x")))
        );
        let req = RoomRequest {
            name: " ".into(),
            devices: vec![],
        };
        assert!(matches!(req.validate(|_| true), Err(RoomError::Name(_))));
    }

    #[test]
    fn room_size_is_bounded() {
        let req = RoomRequest {
            name: "Grande".into(),
            devices: (0..=MAX_ROOM_DEVICES).map(|i| id(&i.to_string())).collect(),
        };
        assert_eq!(req.validate(|_| true), Err(RoomError::TooManyDevices));
    }
}
