//! Accessoires : boutons sans fil et capteurs d'air. Ils ne reçoivent aucune commande, à la
//! différence des lampes ([`crate::DeviceSnapshot`]) : un bouton signale des appuis, un capteur des
//! mesures.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Availability, DeviceId, RoomId, SceneId};

/// Dernières mesures d'un capteur ; une grandeur absente n'est pas mesurée ou pas encore reçue.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Readings {
    pub co2_ppm: Option<f32>,
    pub pm25_ugm3: Option<f32>,
    pub temperature_c: Option<f32>,
    pub humidity_pct: Option<f32>,
}

impl Readings {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Vue complète d'un accessoire à un instant donné.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AccessorySnapshot {
    pub id: DeviceId,
    pub name: String,
    pub availability: Availability,
    /// Nombre de boutons, numérotés à partir de 1 ; 0 pour un simple capteur.
    pub buttons: u8,
    pub sensor: bool,
    pub battery_pct: Option<u8>,
    pub readings: Readings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Press {
    Short,
    Double,
    Long,
}

impl Press {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Short => "short",
            Self::Double => "double",
            Self::Long => "long",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AccessoryEvent {
    Changed {
        accessory: AccessorySnapshot,
    },
    /// Appui fait à l'instant. Un appui ancien, rejoué par l'appareil à la reconnexion, n'est
    /// jamais publié : il éteindrait ou allumerait les lampes sans raison visible.
    Pressed {
        id: DeviceId,
        button: u8,
        press: Press,
    },
}

/// Ce que fait un appui. `room_id` absent : tout l'appartement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ButtonAction {
    Off {
        #[serde(default)]
        room_id: Option<RoomId>,
    },
    On {
        #[serde(default)]
        room_id: Option<RoomId>,
    },
    /// Éteint si une lampe visée est allumée, allume sinon.
    Toggle {
        #[serde(default)]
        room_id: Option<RoomId>,
    },
    Scene {
        scene_id: SceneId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ButtonBinding {
    /// Numéro du bouton, à partir de 1.
    pub button: u8,
    pub press: Press,
    pub action: ButtonAction,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BindingError {
    #[error("cet accessoire n'a pas de bouton {0}")]
    UnknownButton(u8),
    #[error("deux actions pour le même appui du bouton {0}")]
    Duplicate(u8),
    #[error("pièce inconnue : {0}")]
    UnknownRoom(RoomId),
    #[error("scène inconnue : {0}")]
    UnknownScene(SceneId),
}

/// Vérifie les actions d'un accessoire à `buttons` boutons.
pub fn validate_bindings(
    bindings: &[ButtonBinding],
    buttons: u8,
    known_room: impl Fn(RoomId) -> bool,
    known_scene: impl Fn(SceneId) -> bool,
) -> Result<(), BindingError> {
    let mut seen = BTreeSet::new();
    for binding in bindings {
        if !(1..=buttons).contains(&binding.button) {
            return Err(BindingError::UnknownButton(binding.button));
        }
        if !seen.insert((binding.button, binding.press)) {
            return Err(BindingError::Duplicate(binding.button));
        }
        match binding.action {
            ButtonAction::Off { room_id: Some(id) }
            | ButtonAction::On { room_id: Some(id) }
            | ButtonAction::Toggle { room_id: Some(id) }
                if !known_room(id) =>
            {
                return Err(BindingError::UnknownRoom(id));
            }
            ButtonAction::Scene { scene_id } if !known_scene(scene_id) => {
                return Err(BindingError::UnknownScene(scene_id));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn off(button: u8, press: Press, room_id: Option<RoomId>) -> ButtonBinding {
        ButtonBinding {
            button,
            press,
            action: ButtonAction::Off { room_id },
        }
    }

    #[test]
    fn bindings_are_checked_against_the_buttons_rooms_and_scenes() {
        let check = |b: &[ButtonBinding]| validate_bindings(b, 2, |r| r == 1, |s| s == 7);
        let scene = |scene_id| ButtonBinding {
            button: 2,
            press: Press::Long,
            action: ButtonAction::Scene { scene_id },
        };
        assert_eq!(
            check(&[
                off(1, Press::Short, None),
                off(1, Press::Double, Some(1)),
                scene(7)
            ]),
            Ok(())
        );
        for button in [0, 3] {
            assert_eq!(
                check(&[off(button, Press::Short, None)]),
                Err(BindingError::UnknownButton(button))
            );
        }
        assert_eq!(
            check(&[off(1, Press::Short, None), off(1, Press::Short, Some(1))]),
            Err(BindingError::Duplicate(1))
        );
        assert_eq!(
            check(&[off(1, Press::Short, Some(9))]),
            Err(BindingError::UnknownRoom(9))
        );
        assert_eq!(check(&[scene(8)]), Err(BindingError::UnknownScene(8)));
    }

    #[test]
    fn a_misspelled_room_is_refused_instead_of_meaning_the_whole_flat() {
        let parse = |s| serde_json::from_str::<ButtonAction>(s);
        assert_eq!(
            parse(r#"{"kind":"off"}"#).unwrap(),
            ButtonAction::Off { room_id: None }
        );
        assert!(parse(r#"{"kind":"off","room":1}"#).is_err());
    }
}
