use serde::{Deserialize, Serialize};

use crate::{Capabilities, ColorXy};

/// Durée maximale d'une transition acceptée par le domaine (1 heure).
pub const MAX_TRANSITION_MS: u32 = 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandPhase {
    Queued,
    Sending,
    Retrying,
    Acknowledged,
    Failed,
    Expired,
    Superseded,
}

impl CommandPhase {
    pub fn terminal(self) -> bool {
        matches!(
            self,
            Self::Acknowledged | Self::Failed | Self::Expired | Self::Superseded
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandDelivery {
    pub id: i64,
    pub phase: CommandPhase,
    pub state_read: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    #[error("capacité non supportée par cet appareil : {0}")]
    Unsupported(&'static str),
    #[error("valeur hors limites pour {field} : {detail}")]
    OutOfRange { field: &'static str, detail: String },
    #[error("aucun changement demandé")]
    Empty,
}

/// Commande élémentaire envoyée à un backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum LightCommand {
    SetOn(bool),
    /// Luminosité en pourcentage. 0 éteint la lampe, une valeur > 0 l'allume.
    SetBrightness {
        pct: u8,
        transition_ms: u32,
    },
    SetColorTemperature {
        kelvin: u16,
        transition_ms: u32,
    },
    SetColor {
        color: ColorXy,
        transition_ms: u32,
    },
}

/// Ensemble d'attributs d'une lampe : marche, luminosité, couleur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Scope(u8);

impl Scope {
    pub const NONE: Self = Self(0);
    pub const ON: Self = Self(1);
    pub const LEVEL: Self = Self(2);
    /// Couleur ou blanc : une lampe n'affiche que l'un des deux.
    pub const COLOR: Self = Self(4);
    pub const ALL: Self = Self(7);

    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub fn covers(self, other: Self) -> bool {
        other.0 & !self.0 == 0
    }
    pub fn meets(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

impl LightCommand {
    pub fn is_off(&self) -> bool {
        matches!(
            self,
            Self::SetOn(false) | Self::SetBrightness { pct: 0, .. }
        )
    }

    /// Attributs que la commande fixe sur la lampe.
    pub fn writes(&self) -> Scope {
        match self {
            Self::SetOn(_) | Self::SetBrightness { pct: 0, .. } => Scope::ON,
            Self::SetBrightness { .. } => Scope::ON.union(Scope::LEVEL),
            Self::SetColorTemperature { .. } | Self::SetColor { .. } => Scope::COLOR,
        }
    }

    /// Attributs sur lesquels la commande annule les demandes plus anciennes. Une extinction les
    /// annule toutes : un réglage périmé ne doit ni la retarder ni rallumer la lampe.
    pub fn claims(&self) -> Scope {
        if self.is_off() {
            Scope::ALL
        } else {
            self.writes()
        }
    }
}

/// Changement d'état partiel demandé par l'interface (tous les champs sont optionnels).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateRequest {
    pub on: Option<bool>,
    pub brightness_pct: Option<u8>,
    pub color_temperature_k: Option<u16>,
    pub color: Option<ColorXy>,
    /// Couleur sRGB (0–255 par canal), convertie en chromaticité par le domaine.
    /// Exclusive avec `color`.
    pub color_srgb: Option<[u8; 3]>,
    pub transition_ms: Option<u32>,
}

impl StateRequest {
    /// Version de la demande limitée à ce que l'appareil sait faire, pour une commande de pièce :
    /// la couleur n'est pas envoyée à une ampoule blanche, le blanc est ramené dans la plage de
    /// l'ampoule, et une luminosité devient marche/arrêt sans gradation. `None` s'il ne reste rien.
    pub fn adapted_to(&self, caps: &Capabilities) -> Option<StateRequest> {
        let mut request = self.clone();
        if !caps.brightness
            && let Some(pct) = request.brightness_pct.take()
        {
            request.on = request.on.or(Some(pct > 0));
        }
        request.color_temperature_k = match caps.color_temperature {
            Some(range) => request
                .color_temperature_k
                .map(|k| k.clamp(range.min_k, range.max_k)),
            None => None,
        };
        if !caps.color {
            request.color = None;
            request.color_srgb = None;
        }
        let changes = request.on.is_some()
            || request.brightness_pct.is_some()
            || request.color_temperature_k.is_some()
            || request.color.is_some()
            || request.color_srgb.is_some();
        changes.then_some(request)
    }

    /// Valide la demande contre les capacités de l'appareil et la décompose en
    /// commandes ordonnées. Toute capacité absente est refusée.
    pub fn into_commands(self, caps: &Capabilities) -> Result<Vec<LightCommand>, CommandError> {
        let transition_ms = self.transition_ms.unwrap_or(0);
        if transition_ms > MAX_TRANSITION_MS {
            return Err(CommandError::OutOfRange {
                field: "transition_ms",
                detail: format!("{transition_ms} > {MAX_TRANSITION_MS}"),
            });
        }

        let mut commands = Vec::new();

        if let Some(pct) = self.brightness_pct {
            if !caps.brightness {
                return Err(CommandError::Unsupported("brightness"));
            }
            if pct > 100 {
                return Err(CommandError::OutOfRange {
                    field: "brightness_pct",
                    detail: format!("{pct} > 100"),
                });
            }
        }
        if let Some(kelvin) = self.color_temperature_k {
            let range = caps
                .color_temperature
                .ok_or(CommandError::Unsupported("color_temperature"))?;
            if !range.contains(kelvin) {
                return Err(CommandError::OutOfRange {
                    field: "color_temperature_k",
                    detail: format!("{kelvin} hors de {}..={}", range.min_k, range.max_k),
                });
            }
        }
        let color = match (self.color, self.color_srgb) {
            (Some(_), Some(_)) => {
                return Err(CommandError::OutOfRange {
                    field: "color",
                    detail: "color et color_srgb sont exclusifs".into(),
                });
            }
            (Some(color), None) => Some(color),
            (None, Some([r, g, b])) => Some(ColorXy::from_srgb(r, g, b)),
            (None, None) => None,
        };
        if let Some(color) = color {
            if !caps.color {
                return Err(CommandError::Unsupported("color"));
            }
            ColorXy::new(color.x, color.y).map_err(|e| CommandError::OutOfRange {
                field: "color",
                detail: e.to_string(),
            })?;
        }
        if self.on.is_some() && !caps.on_off {
            return Err(CommandError::Unsupported("on_off"));
        }

        // Ordre : allumer d'abord, régler ensuite, éteindre en dernier.
        if self.on == Some(true) {
            commands.push(LightCommand::SetOn(true));
        }
        if let Some(kelvin) = self.color_temperature_k {
            commands.push(LightCommand::SetColorTemperature {
                kelvin,
                transition_ms,
            });
        }
        if let Some(color) = color {
            commands.push(LightCommand::SetColor {
                color,
                transition_ms,
            });
        }
        if let Some(pct) = self.brightness_pct {
            commands.push(LightCommand::SetBrightness { pct, transition_ms });
        }
        if self.on == Some(false) {
            commands.push(LightCommand::SetOn(false));
        }

        if commands.is_empty() {
            Err(CommandError::Empty)
        } else {
            Ok(commands)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceDescriptor, DeviceId, LightKind};

    fn caps(kind: LightKind, exposes_xy: bool) -> Capabilities {
        Capabilities::from_descriptor(&DeviceDescriptor {
            id: DeviceId::new("d"),
            name: "d".into(),
            kind,
            color_temperature_range_k: Some((2200, 4000)),
            exposes_xy,
        })
    }

    #[test]
    fn on_with_brightness_orders_commands() {
        let req = StateRequest {
            on: Some(true),
            brightness_pct: Some(40),
            ..Default::default()
        };
        let cmds = req
            .into_commands(&caps(LightKind::ExtendedColor, true))
            .unwrap();
        assert_eq!(
            cmds,
            vec![
                LightCommand::SetOn(true),
                LightCommand::SetBrightness {
                    pct: 40,
                    transition_ms: 0
                }
            ]
        );
    }

    #[test]
    fn off_is_sent_last() {
        let req = StateRequest {
            on: Some(false),
            brightness_pct: Some(10),
            ..Default::default()
        };
        let cmds = req
            .into_commands(&caps(LightKind::Dimmable, false))
            .unwrap();
        assert_eq!(cmds.last(), Some(&LightCommand::SetOn(false)));
    }

    #[test]
    fn white_spectrum_light_refuses_color_even_with_xy() {
        let req = StateRequest {
            color: Some(ColorXy::D65),
            ..Default::default()
        };
        let err = req
            .into_commands(&caps(LightKind::ColorTemperature, true))
            .unwrap_err();
        assert_eq!(err, CommandError::Unsupported("color"));
    }

    #[test]
    fn dimmable_light_refuses_color_temperature() {
        let req = StateRequest {
            color_temperature_k: Some(3000),
            ..Default::default()
        };
        let err = req
            .into_commands(&caps(LightKind::Dimmable, false))
            .unwrap_err();
        assert_eq!(err, CommandError::Unsupported("color_temperature"));
    }

    #[test]
    fn out_of_range_values_are_rejected() {
        let c = caps(LightKind::ExtendedColor, true);
        let too_bright = StateRequest {
            brightness_pct: Some(101),
            ..Default::default()
        };
        assert!(matches!(
            too_bright.into_commands(&c),
            Err(CommandError::OutOfRange {
                field: "brightness_pct",
                ..
            })
        ));
        let too_warm = StateRequest {
            color_temperature_k: Some(1500),
            ..Default::default()
        };
        assert!(matches!(
            too_warm.into_commands(&c),
            Err(CommandError::OutOfRange {
                field: "color_temperature_k",
                ..
            })
        ));
        let too_long = StateRequest {
            on: Some(true),
            transition_ms: Some(MAX_TRANSITION_MS + 1),
            ..Default::default()
        };
        assert!(matches!(
            too_long.into_commands(&c),
            Err(CommandError::OutOfRange {
                field: "transition_ms",
                ..
            })
        ));
    }

    #[test]
    fn srgb_color_is_converted_and_checked_against_capabilities() {
        let req = StateRequest {
            color_srgb: Some([255, 0, 0]),
            ..Default::default()
        };
        let cmds = req
            .clone()
            .into_commands(&caps(LightKind::ExtendedColor, true))
            .unwrap();
        assert!(
            matches!(cmds.as_slice(), [LightCommand::SetColor { color, .. }] if (color.x - 0.64).abs() < 0.005)
        );
        assert_eq!(
            req.into_commands(&caps(LightKind::ColorTemperature, true))
                .unwrap_err(),
            CommandError::Unsupported("color")
        );
    }

    #[test]
    fn color_and_srgb_are_mutually_exclusive() {
        let req = StateRequest {
            color: Some(ColorXy::D65),
            color_srgb: Some([1, 2, 3]),
            ..Default::default()
        };
        assert!(matches!(
            req.into_commands(&caps(LightKind::ExtendedColor, true)),
            Err(CommandError::OutOfRange { field: "color", .. })
        ));
    }

    #[test]
    fn empty_request_is_rejected() {
        let err = StateRequest::default()
            .into_commands(&caps(LightKind::OnOff, false))
            .unwrap_err();
        assert_eq!(err, CommandError::Empty);
    }

    #[test]
    fn room_request_is_adapted_to_each_bulb() {
        let req = StateRequest {
            on: Some(true),
            color_srgb: Some([255, 0, 0]),
            color_temperature_k: Some(6500),
            brightness_pct: Some(30),
            ..Default::default()
        };
        let white = req
            .adapted_to(&caps(LightKind::ColorTemperature, true))
            .unwrap();
        assert_eq!(
            white.color_srgb, None,
            "pas de couleur pour une ampoule blanche"
        );
        assert_eq!(
            white.color_temperature_k,
            Some(4000),
            "ramené dans la plage"
        );
        assert_eq!(white.brightness_pct, Some(30));
        let color = req
            .adapted_to(&caps(LightKind::ExtendedColor, true))
            .unwrap();
        assert_eq!(color.color_srgb, Some([255, 0, 0]));
        let plug = req.adapted_to(&caps(LightKind::OnOff, false)).unwrap();
        assert_eq!((plug.on, plug.brightness_pct), (Some(true), None));
        // Chaque version adaptée passe la validation de l'appareil visé.
        for kind in [
            LightKind::ExtendedColor,
            LightKind::ColorTemperature,
            LightKind::Dimmable,
            LightKind::OnOff,
        ] {
            let c = caps(kind, true);
            let adapted = StateRequest {
                color_srgb: None,
                ..req.clone()
            }
            .adapted_to(&c)
            .unwrap();
            adapted.into_commands(&c).unwrap();
        }
        let only_color = StateRequest {
            color_srgb: Some([0, 0, 255]),
            ..Default::default()
        };
        assert_eq!(
            only_color.adapted_to(&caps(LightKind::ColorTemperature, true)),
            None
        );
        let dim_off = StateRequest {
            brightness_pct: Some(0),
            ..Default::default()
        };
        assert_eq!(
            dim_off
                .adapted_to(&caps(LightKind::OnOff, false))
                .unwrap()
                .on,
            Some(false)
        );
    }

    #[test]
    fn unknown_json_fields_are_rejected() {
        let parsed: Result<StateRequest, _> =
            serde_json::from_str(r##"{"on":true,"rgb":"#ff0000"}"##);
        assert!(parsed.is_err());
    }

    /// Hypothèses de `docs/preuve/File.lean` : une commande écrit toujours quelque chose, et annule
    /// au moins ce qu'elle écrit.
    #[test]
    fn a_command_claims_at_least_what_it_writes() {
        let level = |pct| LightCommand::SetBrightness {
            pct,
            transition_ms: 0,
        };
        let white = LightCommand::SetColorTemperature {
            kelvin: 2700,
            transition_ms: 0,
        };
        let color = LightCommand::SetColor {
            color: ColorXy::D65,
            transition_ms: 0,
        };
        let lit = Scope::ON.union(Scope::LEVEL);
        for (command, writes, claims) in [
            (LightCommand::SetOn(true), Scope::ON, Scope::ON),
            (LightCommand::SetOn(false), Scope::ON, Scope::ALL),
            (level(0), Scope::ON, Scope::ALL),
            (level(40), lit, lit),
            (white, Scope::COLOR, Scope::COLOR),
            (color, Scope::COLOR, Scope::COLOR),
        ] {
            assert_eq!((command.writes(), command.claims()), (writes, claims));
            assert!(claims.covers(writes) && writes != Scope::NONE);
        }
    }
}
