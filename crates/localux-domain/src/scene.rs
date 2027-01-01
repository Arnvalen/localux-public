//! Scènes compactes : quelques points clés par appareil, rejoués par le Pi avec les transitions
//! natives des ampoules (une commande par changement de segment, jamais une image par seconde).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{
    Capabilities, ColorXy, DeviceId, MAX_TRANSITION_MS, NameError, RoomId, StateRequest,
    normalize_name,
};

/// Version du format de scène acceptée par le service.
pub const SCENE_SCHEMA: u32 = 1;
/// Nombre maximal d'appareils dans une scène.
pub const MAX_TRACKS: usize = 20;
/// Nombre maximal de points clés par appareil.
pub const MAX_KEYFRAMES: usize = 16;
/// Écart minimal entre deux points clés : pas d'effet stroboscopique.
pub const MIN_SEGMENT_MS: u32 = 1_000;
/// Durée maximale d'un cycle (24 h).
pub const MAX_CYCLE_MS: u32 = 86_400_000;
/// Durée maximale du fondu d'entrée (10 min).
pub const MAX_FADE_MS: u32 = 600_000;
/// Taille maximale des réglages de l'éditeur conservés avec la scène.
pub const MAX_EDITOR_BYTES: usize = 4_096;
/// Fondu d'entrée par défaut.
pub const DEFAULT_FADE_MS: u32 = 800;

/// Repos laissé à la lampe entre deux fondus qui se suivent. Sans lui, chaque fondu remplace le
/// précédent à l'instant où il finit : la KAJPLATS E14 (micrologiciel 1.2.0) se met alors à
/// scintiller, puis reste allumée après « éteindre ».
const FADE_GAP_MS: u32 = 1_000;

/// Après un redémarrage, un point clé déjà atteint est réappliqué avec ce fondu.
const RESTORE_MS: u32 = 1_000;

pub type SceneId = i64;

const fn default_fade_ms() -> u32 {
    DEFAULT_FADE_MS
}

/// Définition d'une scène telle que l'interface la prépare et que le service la conserve.
///
/// Statique si `duration_ms` vaut 0 (un seul point clé par appareil) ; dynamique sinon, les
/// points clés se succédant sur `duration_ms`, éventuellement en boucle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneDefinition {
    pub schema: u32,
    pub name: String,
    #[serde(default)]
    pub room_id: Option<RoomId>,
    /// Fondu vers le premier point clé lors de l'activation.
    #[serde(default = "default_fade_ms")]
    pub fade_ms: u32,
    /// Durée d'un cycle ; 0 pour une scène statique.
    #[serde(default)]
    pub duration_ms: u32,
    #[serde(default, rename = "loop")]
    pub repeat: bool,
    pub tracks: Vec<Track>,
    /// Réglages de l'éditeur (palette, courbe…), conservés pour la réédition et jamais
    /// interprétés par le service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<serde_json::Value>,
}

/// Points clés d'un appareil.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub device: DeviceId,
    pub keyframes: Vec<Keyframe>,
}

/// État visé à l'instant `t_ms` du cycle. Luminosité 0 : éteint.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keyframe {
    pub t_ms: u32,
    pub brightness_pct: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_temperature_k: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorXy>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SceneError {
    #[error("version de format {0} non prise en charge (attendue : {SCENE_SCHEMA})")]
    Schema(u32),
    #[error(transparent)]
    Name(#[from] NameError),
    #[error("scène invalide : {0}")]
    Invalid(String),
    #[error("appareil inconnu : {0}")]
    UnknownDevice(DeviceId),
    #[error("{device} ne supporte pas {capability}")]
    Unsupported {
        device: DeviceId,
        capability: &'static str,
    },
}

fn invalid(message: impl Into<String>) -> SceneError {
    SceneError::Invalid(message.into())
}

impl Keyframe {
    /// Demande d'état qui amène l'appareil à ce point clé en `transition_ms`, limitée à ce que
    /// l'appareil sait faire (défense en profondeur : la scène a déjà été validée).
    pub fn request(&self, caps: &Capabilities, transition_ms: u32) -> StateRequest {
        if self.brightness_pct == 0 {
            return if caps.brightness {
                StateRequest {
                    brightness_pct: Some(0),
                    transition_ms: Some(transition_ms),
                    ..StateRequest::default()
                }
            } else {
                StateRequest {
                    on: Some(false),
                    ..StateRequest::default()
                }
            };
        }
        StateRequest {
            // Une luminosité > 0 allume la lampe pendant la transition ; sans gradation, on allume.
            on: (!caps.brightness).then_some(true),
            brightness_pct: caps.brightness.then_some(self.brightness_pct),
            color_temperature_k: self.color_temperature_k.and_then(|k| {
                caps.color_temperature
                    .map(|range| k.clamp(range.min_k, range.max_k))
            }),
            color: self.color.filter(|_| caps.color),
            transition_ms: Some(transition_ms),
            ..StateRequest::default()
        }
    }

    fn check(&self, device: &DeviceId, caps: &Capabilities) -> Result<(), SceneError> {
        let unsupported = |capability| SceneError::Unsupported {
            device: device.clone(),
            capability,
        };
        if self.brightness_pct > 100 {
            return Err(invalid(format!(
                "{device} : luminosité {} > 100",
                self.brightness_pct
            )));
        }
        if !caps.brightness && !matches!(self.brightness_pct, 0 | 100) {
            return Err(unsupported("la gradation"));
        }
        if self.color_temperature_k.is_some() && self.color.is_some() {
            return Err(invalid(format!(
                "{device} : un point clé est soit blanc, soit coloré"
            )));
        }
        if let Some(kelvin) = self.color_temperature_k {
            let range = caps
                .color_temperature
                .ok_or_else(|| unsupported("la température de blanc"))?;
            if !range.contains(kelvin) {
                return Err(invalid(format!(
                    "{device} : {kelvin} K hors de {}..={} K",
                    range.min_k, range.max_k
                )));
            }
        }
        if let Some(color) = self.color {
            if !caps.color {
                return Err(unsupported("la couleur"));
            }
            ColorXy::new(color.x, color.y).map_err(|e| invalid(format!("{device} : {e}")))?;
        }
        Ok(())
    }
}

impl SceneDefinition {
    pub fn is_static(&self) -> bool {
        self.duration_ms == 0
    }

    /// Valide la scène contre les appareils connus et leurs capacités, et normalise son nom.
    pub fn validate(
        mut self,
        capabilities_of: impl Fn(&DeviceId) -> Option<Capabilities>,
    ) -> Result<Self, SceneError> {
        if self.schema != SCENE_SCHEMA {
            return Err(SceneError::Schema(self.schema));
        }
        self.name = normalize_name(&self.name)?;
        if self.fade_ms > MAX_FADE_MS {
            return Err(invalid(format!("fondu > {MAX_FADE_MS} ms")));
        }
        if self.duration_ms > MAX_CYCLE_MS {
            return Err(invalid(format!("durée > {MAX_CYCLE_MS} ms")));
        }
        if self.is_static() && self.repeat {
            return Err(invalid("une scène statique ne peut pas boucler"));
        }
        if self.tracks.is_empty() || self.tracks.len() > MAX_TRACKS {
            return Err(invalid(format!("1 à {MAX_TRACKS} appareils")));
        }
        if let Some(editor) = &self.editor {
            let size = serde_json::to_vec(editor).map_or(usize::MAX, |v| v.len());
            if size > MAX_EDITOR_BYTES {
                return Err(invalid(format!(
                    "réglages de l'éditeur > {MAX_EDITOR_BYTES} octets"
                )));
            }
        }

        let mut seen = BTreeSet::new();
        for track in &self.tracks {
            if !seen.insert(&track.device) {
                return Err(invalid(format!("{} apparaît deux fois", track.device)));
            }
            let caps = capabilities_of(&track.device)
                .ok_or_else(|| SceneError::UnknownDevice(track.device.clone()))?;
            self.check_track(track, &caps)?;
        }
        Ok(self)
    }

    fn check_track(&self, track: &Track, caps: &Capabilities) -> Result<(), SceneError> {
        let device = &track.device;
        let frames = &track.keyframes;
        if self.is_static() {
            if frames.len() != 1 || frames[0].t_ms != 0 {
                return Err(invalid(format!(
                    "{device} : une scène statique a un seul point clé, à 0 ms"
                )));
            }
        } else {
            if frames.is_empty() || frames.len() > MAX_KEYFRAMES {
                return Err(invalid(format!(
                    "{device} : 1 à {MAX_KEYFRAMES} points clés"
                )));
            }
            if frames[0].t_ms != 0 {
                return Err(invalid(format!(
                    "{device} : le premier point clé est à 0 ms"
                )));
            }
            for pair in frames.windows(2) {
                if pair[1].t_ms < pair[0].t_ms.saturating_add(MIN_SEGMENT_MS) {
                    return Err(invalid(format!(
                        "{device} : points clés croissants et espacés d'au moins {MIN_SEGMENT_MS} ms"
                    )));
                }
                check_segment(device, pair[1].t_ms - pair[0].t_ms)?;
            }
            let last = frames[frames.len() - 1].t_ms;
            if last > self.duration_ms {
                return Err(invalid(format!(
                    "{device} : point clé à {last} ms au-delà de la durée"
                )));
            }
            let wrap = self.duration_ms - last;
            if self.repeat && wrap != 0 && wrap < MIN_SEGMENT_MS {
                return Err(invalid(format!(
                    "{device} : retour au début trop court ({wrap} ms)"
                )));
            }
            if self.repeat && frames.len() > 1 {
                check_segment(device, wrap)?;
            }
        }
        frames.iter().try_for_each(|f| f.check(device, caps))
    }

    /// Appareils concernés, dans l'ordre des pistes.
    pub fn devices(&self) -> Vec<DeviceId> {
        self.tracks.iter().map(|t| t.device.clone()).collect()
    }

    /// Calendrier d'exécution de la scène.
    pub fn plan(&self) -> Plan {
        let intro = self
            .tracks
            .iter()
            .filter_map(|t| {
                t.keyframes.first().map(|k| PlanStep {
                    at_ms: 0,
                    device: t.device.clone(),
                    target: *k,
                    transition_ms: if self.is_static() {
                        self.fade_ms
                    } else {
                        spaced(self.fade_ms)
                    },
                })
            })
            .collect();
        let mut steps = Vec::new();
        if !self.is_static() {
            for track in &self.tracks {
                let frames = &track.keyframes;
                for pair in frames.windows(2) {
                    steps.extend(segment(
                        &track.device,
                        pair[0].t_ms,
                        pair[1],
                        pair[1].t_ms - pair[0].t_ms,
                    ));
                }
                if self.repeat && frames.len() > 1 {
                    let (first, last) = (frames[0], frames[frames.len() - 1]);
                    steps.extend(segment(
                        &track.device,
                        last.t_ms,
                        first,
                        self.duration_ms - last.t_ms,
                    ));
                }
            }
        }
        // Tri stable : à instant égal, l'ordre des pistes est conservé.
        steps.sort_by_key(|s| s.at_ms);
        Plan {
            intro,
            intro_ms: u64::from(self.fade_ms),
            steps,
            cycle_ms: u64::from(self.duration_ms),
            repeat: self.repeat,
        }
    }
}

/// Une lampe refuse une transition de plus de `MAX_TRANSITION_MS` : un segment plus long serait
/// accepté ici puis jamais envoyé.
fn check_segment(device: &DeviceId, duration_ms: u32) -> Result<(), SceneError> {
    if duration_ms > MAX_TRANSITION_MS {
        return Err(invalid(format!(
            "{device} : plus de {} minutes entre deux points clés ; ajoutez un point intermédiaire",
            MAX_TRANSITION_MS / 60_000
        )));
    }
    Ok(())
}

/// Durée d'un fondu suivi d'un autre : le repos est pris sur sa fin, au plus la moitié.
fn spaced(duration_ms: u32) -> u32 {
    duration_ms - FADE_GAP_MS.min(duration_ms / 2)
}

/// Étapes d'un segment qui part à `at_ms` vers `target` et dure `duration_ms`, repos compris.
///
/// Éteindre une lampe est immédiat : un segment qui finit éteint descend d'abord au minimum
/// pendant toute sa durée, puis éteint la lampe à son terme.
fn segment(device: &DeviceId, at_ms: u32, target: Keyframe, duration_ms: u32) -> Vec<PlanStep> {
    let at_ms = u64::from(at_ms);
    let transition_ms = spaced(duration_ms);
    if target.brightness_pct > 0 || duration_ms == 0 {
        return vec![PlanStep {
            at_ms,
            device: device.clone(),
            target,
            transition_ms,
        }];
    }
    vec![
        PlanStep {
            at_ms,
            device: device.clone(),
            target: Keyframe {
                brightness_pct: 1,
                ..target
            },
            transition_ms,
        },
        PlanStep {
            at_ms: at_ms + u64::from(duration_ms),
            device: device.clone(),
            target,
            transition_ms: 0,
        },
    ]
}

/// Une commande planifiée : à `at_ms` (depuis l'origine du cycle), amener `device` vers
/// `target` en `transition_ms`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanStep {
    pub at_ms: u64,
    pub device: DeviceId,
    pub target: Keyframe,
    pub transition_ms: u32,
}

/// Calendrier compact d'une scène : un fondu d'entrée, puis les étapes d'un cycle.
///
/// Le cycle commence à la fin du fondu. Le moteur ne garde que l'indice de la prochaine étape.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub intro: Vec<PlanStep>,
    pub intro_ms: u64,
    pub steps: Vec<PlanStep>,
    pub cycle_ms: u64,
    pub repeat: bool,
}

/// Position dans un plan : numéro de cycle et indice de la prochaine étape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanPosition {
    pub cycle: u64,
    pub cursor: usize,
}

impl Plan {
    /// Durée totale depuis l'activation, `None` si la scène boucle sans fin.
    pub fn total_ms(&self) -> Option<u64> {
        (!self.repeat).then_some(self.intro_ms + self.cycle_ms)
    }

    /// Reprise `elapsed_ms` après l'activation (redémarrage du service, réveil démarré en
    /// retard) : commandes à envoyer tout de suite, puis position dans le plan. `None` si la
    /// scène est déjà terminée.
    ///
    /// Chaque appareil repart vers le point clé du segment en cours, avec le temps restant
    /// de ce segment : l'ampoule rejoint la trajectoire sans à-coup inutile.
    pub fn resume_at(&self, elapsed_ms: u64) -> Option<(Vec<PlanStep>, PlanPosition)> {
        let start = PlanPosition {
            cycle: 0,
            cursor: 0,
        };
        // À l'activation, le fondu est toujours envoyé, même de durée nulle.
        if elapsed_ms == 0 || elapsed_ms < self.intro_ms {
            let steps = self
                .intro
                .iter()
                .map(|s| PlanStep {
                    transition_ms: remaining(u64::from(s.transition_ms), elapsed_ms),
                    ..s.clone()
                })
                .collect();
            return Some((steps, start));
        }
        let e = elapsed_ms - self.intro_ms;
        if self.cycle_ms == 0 || (!self.repeat && e >= self.cycle_ms) {
            return None;
        }
        let cycle = if self.repeat { e / self.cycle_ms } else { 0 };
        let in_cycle = e - cycle * self.cycle_ms;
        let cursor = self.steps.partition_point(|s| s.at_ms <= in_cycle);

        let mut steps = Vec::new();
        for first in &self.intro {
            // Dernière étape déjà passée pour cet appareil dans ce cycle, sinon son point de départ.
            let current = self.steps[..cursor]
                .iter()
                .rev()
                .find(|s| s.device == first.device);
            // Un point clé réappliqué finit son fondu avant l'étape suivante de la lampe.
            let restore_ms = self.steps[cursor..]
                .iter()
                .find(|s| s.device == first.device)
                .map_or(RESTORE_MS, |next| {
                    RESTORE_MS.min(spaced(remaining(next.at_ms, in_cycle)))
                });
            let step = match current {
                Some(s) => {
                    let end = s.at_ms + u64::from(s.transition_ms);
                    let left = if end > in_cycle {
                        remaining(end, in_cycle)
                    } else {
                        restore_ms
                    };
                    PlanStep {
                        transition_ms: left,
                        ..s.clone()
                    }
                }
                None => PlanStep {
                    transition_ms: restore_ms,
                    ..first.clone()
                },
            };
            steps.push(step);
        }
        // Reprise pendant le dernier segment d'une boucle : la prochaine étape est la première du
        // cycle suivant. Sans cela, plus rien ne serait planifié et la boucle resterait figée.
        let position = if self.repeat && cursor >= self.steps.len() {
            PlanPosition {
                cycle: cycle + 1,
                cursor: 0,
            }
        } else {
            PlanPosition { cycle, cursor }
        };
        Some((steps, position))
    }
}

fn remaining(end: u64, now: u64) -> u32 {
    u32::try_from(end.saturating_sub(now)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceDescriptor, LightKind};

    fn id(s: &str) -> DeviceId {
        DeviceId::new(s)
    }

    fn caps(device: &DeviceId) -> Option<Capabilities> {
        let kind = match device.as_str() {
            "color" => LightKind::ExtendedColor,
            "white" => LightKind::ColorTemperature,
            "plug" => LightKind::OnOff,
            _ => return None,
        };
        Some(Capabilities::from_descriptor(&DeviceDescriptor {
            id: device.clone(),
            name: String::new(),
            kind,
            color_temperature_range_k: Some((2200, 4000)),
            exposes_xy: true,
        }))
    }

    fn kf(t_ms: u32, brightness_pct: u8) -> Keyframe {
        Keyframe {
            t_ms,
            brightness_pct,
            color_temperature_k: None,
            color: None,
        }
    }

    fn ct(t_ms: u32, brightness_pct: u8, kelvin: u16) -> Keyframe {
        Keyframe {
            color_temperature_k: Some(kelvin),
            ..kf(t_ms, brightness_pct)
        }
    }

    fn xy(t_ms: u32, brightness_pct: u8, x: f32, y: f32) -> Keyframe {
        Keyframe {
            color: Some(ColorXy { x, y }),
            ..kf(t_ms, brightness_pct)
        }
    }

    fn scene(
        duration_ms: u32,
        repeat: bool,
        tracks: Vec<(&str, Vec<Keyframe>)>,
    ) -> SceneDefinition {
        SceneDefinition {
            schema: SCENE_SCHEMA,
            name: "Test".into(),
            room_id: None,
            fade_ms: 1_000,
            duration_ms,
            repeat,
            tracks: tracks
                .into_iter()
                .map(|(d, keyframes)| Track {
                    device: id(d),
                    keyframes,
                })
                .collect(),
            editor: None,
        }
    }

    /// « Coucher de soleil » sur 20 minutes : couleur sur la E14, blanc seul sur la E27.
    fn sunset() -> SceneDefinition {
        scene(
            1_200_000,
            false,
            vec![
                (
                    "color",
                    vec![
                        ct(0, 90, 2700),
                        xy(600_000, 50, 0.6, 0.38),
                        xy(1_200_000, 5, 0.68, 0.31),
                    ],
                ),
                ("white", vec![ct(0, 90, 2700), ct(1_200_000, 5, 2200)]),
            ],
        )
    }

    #[test]
    fn valid_scenes_pass_and_names_are_normalized() {
        let mut s = sunset();
        s.name = "  Coucher de soleil ".into();
        let s = s.validate(caps).unwrap();
        assert_eq!(s.name, "Coucher de soleil");
        let fixed = scene(0, false, vec![("white", vec![ct(0, 100, 4000)])]);
        assert!(fixed.validate(caps).is_ok());
    }

    #[test]
    fn white_bulb_cannot_receive_a_color_keyframe() {
        let s = scene(
            60_000,
            false,
            vec![("white", vec![ct(0, 50, 3000), xy(30_000, 50, 0.6, 0.38)])],
        );
        assert_eq!(
            s.validate(caps),
            Err(SceneError::Unsupported {
                device: id("white"),
                capability: "la couleur"
            })
        );
    }

    #[test]
    fn invalid_timelines_are_rejected() {
        let cases = [
            // Statique avec deux points clés.
            scene(0, false, vec![("white", vec![kf(0, 10), kf(1_000, 20)])]),
            // Statique en boucle.
            scene(0, true, vec![("white", vec![kf(0, 10)])]),
            // Premier point clé décalé.
            scene(
                10_000,
                false,
                vec![("white", vec![kf(500, 10), kf(5_000, 20)])],
            ),
            // Segment trop court.
            scene(10_000, false, vec![("white", vec![kf(0, 10), kf(500, 20)])]),
            // Point clé au-delà de la durée.
            scene(
                10_000,
                false,
                vec![("white", vec![kf(0, 10), kf(12_000, 20)])],
            ),
            // Retour au début trop court.
            scene(
                10_000,
                true,
                vec![("white", vec![kf(0, 10), kf(9_500, 20)])],
            ),
            // Hors plage de blanc.
            scene(0, false, vec![("white", vec![ct(0, 10, 6500)])]),
            // Blanc et couleur à la fois.
            scene(
                0,
                false,
                vec![(
                    "color",
                    vec![Keyframe {
                        color_temperature_k: Some(3000),
                        ..xy(0, 10, 0.5, 0.4)
                    }],
                )],
            ),
            // Luminosité > 100.
            scene(0, false, vec![("white", vec![kf(0, 120)])]),
            // Appareil en double.
            scene(
                0,
                false,
                vec![("white", vec![kf(0, 10)]), ("white", vec![kf(0, 20)])],
            ),
            // Aucun appareil.
            scene(0, false, vec![]),
        ];
        for case in cases {
            assert!(
                matches!(
                    case.clone().validate(caps),
                    Err(SceneError::Invalid(_)) | Err(SceneError::Unsupported { .. })
                ),
                "{case:?}"
            );
        }
        assert_eq!(
            scene(0, false, vec![("ghost", vec![kf(0, 10)])]).validate(caps),
            Err(SceneError::UnknownDevice(id("ghost")))
        );
        let mut s = sunset();
        s.schema = 2;
        assert_eq!(s.validate(caps), Err(SceneError::Schema(2)));
    }

    #[test]
    fn plug_without_dimming_accepts_only_on_or_off() {
        assert!(
            scene(0, false, vec![("plug", vec![kf(0, 100)])])
                .validate(caps)
                .is_ok()
        );
        assert!(matches!(
            scene(0, false, vec![("plug", vec![kf(0, 40)])]).validate(caps),
            Err(SceneError::Unsupported { .. })
        ));
    }

    #[test]
    fn oversized_editor_settings_are_rejected() {
        let mut s = sunset();
        s.editor = Some(serde_json::Value::String("x".repeat(MAX_EDITOR_BYTES)));
        assert!(matches!(s.validate(caps), Err(SceneError::Invalid(_))));
    }

    #[test]
    fn unknown_fields_and_keyframe_fields_are_rejected() {
        let raw = r#"{"schema":1,"name":"x","tracks":[{"device":"white","keyframes":[{"t_ms":0,"brightness_pct":5,"rgb":"red"}]}]}"#;
        assert!(serde_json::from_str::<SceneDefinition>(raw).is_err());
        let raw = r#"{"schema":1,"name":"x","tracks":[],"frames":1}"#;
        assert!(serde_json::from_str::<SceneDefinition>(raw).is_err());
        let raw = r#"{"schema":1,"name":"x","loop":true,"duration_ms":60000,"tracks":[]}"#;
        let s: SceneDefinition = serde_json::from_str(raw).unwrap();
        assert!(s.repeat);
        assert_eq!(s.fade_ms, DEFAULT_FADE_MS);
    }

    #[test]
    fn sunset_plan_has_one_command_per_segment() {
        let plan = sunset().plan();
        assert_eq!(plan.intro.len(), 2);
        assert!(plan.intro.iter().all(|s| s.transition_ms == 500));
        // E14 : 2 segments, E27 : 1 segment. Aucune image intermédiaire.
        let at: Vec<_> = plan
            .steps
            .iter()
            .map(|s| (s.at_ms, s.device.as_str(), s.transition_ms))
            .collect();
        assert_eq!(
            at,
            vec![
                (0, "color", 599_000),
                (0, "white", 1_199_000),
                (600_000, "color", 599_000)
            ]
        );
        assert_eq!(plan.total_ms(), Some(1_201_000));
    }

    #[test]
    fn a_segment_ending_off_dims_first_then_switches_off_at_its_end() {
        let s = scene(
            20_000,
            false,
            vec![(
                "white",
                vec![ct(0, 60, 2700), ct(10_000, 0, 2200), ct(20_000, 40, 2700)],
            )],
        );
        let at: Vec<_> = s
            .plan()
            .steps
            .iter()
            .map(|s| (s.at_ms, s.target.brightness_pct, s.transition_ms))
            .collect();
        // Au minimum pendant 10 s, éteinte à 10 s, puis rallumée progressivement.
        assert_eq!(at, vec![(0, 1, 9_000), (10_000, 0, 0), (10_000, 40, 9_000)]);

        // Reprise après l'extinction : la lampe reste éteinte jusqu'au segment suivant.
        let mut off = s.clone();
        off.tracks[0].keyframes.pop();
        off.duration_ms = 10_000;
        let plan = off.plan();
        let (steps, _) = plan.resume_at(1_000 + 4_000).unwrap();
        assert_eq!(
            (steps[0].target.brightness_pct, steps[0].transition_ms),
            (1, 5_000)
        );
        assert_eq!(plan.resume_at(1_000 + 10_000), None);
    }

    #[test]
    fn looping_plan_returns_to_the_first_keyframe() {
        let s = scene(
            60_000,
            true,
            vec![(
                "color",
                vec![
                    xy(0, 80, 0.6, 0.38),
                    xy(20_000, 80, 0.2, 0.5),
                    xy(40_000, 80, 0.15, 0.1),
                ],
            )],
        );
        let plan = s.plan();
        let wrap = plan.steps.last().unwrap();
        assert_eq!((wrap.at_ms, wrap.transition_ms), (40_000, 19_000));
        assert_eq!(wrap.target, s.tracks[0].keyframes[0]);
        assert_eq!(plan.total_ms(), None);
    }

    #[test]
    fn static_plan_is_only_a_fade() {
        let plan = scene(0, false, vec![("white", vec![ct(0, 100, 4000)])]).plan();
        assert!(plan.steps.is_empty());
        assert_eq!(plan.total_ms(), Some(1_000));
        assert_eq!(plan.resume_at(5_000), None);

        // Sans fondu, l'activation applique quand même le point clé, immédiatement.
        let mut instant = scene(0, false, vec![("white", vec![ct(0, 100, 4000)])]);
        instant.fade_ms = 0;
        let (steps, _) = instant.plan().resume_at(0).unwrap();
        assert_eq!((steps.len(), steps[0].transition_ms), (1, 0));
    }

    #[test]
    fn resume_continues_each_segment_with_its_remaining_time() {
        let plan = sunset().plan();
        // Pendant le fondu : on termine le fondu.
        let (steps, pos) = plan.resume_at(200).unwrap();
        assert_eq!(
            pos,
            PlanPosition {
                cycle: 0,
                cursor: 0
            }
        );
        assert!(steps.iter().all(|s| s.transition_ms == 300));

        // 15 min après le début du cycle : E14 dans son 2e segment, E27 dans son unique segment.
        let (steps, pos) = plan.resume_at(1_000 + 900_000).unwrap();
        assert_eq!(pos.cursor, 3);
        let color = steps.iter().find(|s| s.device.as_str() == "color").unwrap();
        assert_eq!(
            (color.target.brightness_pct, color.transition_ms),
            (5, 299_000)
        );
        let white = steps.iter().find(|s| s.device.as_str() == "white").unwrap();
        assert_eq!(
            (white.target.color_temperature_k, white.transition_ms),
            (Some(2200), 299_000)
        );

        // Après la fin : rien à reprendre.
        assert_eq!(plan.resume_at(1_201_000), None);
    }

    #[test]
    fn resume_of_a_loop_uses_the_position_in_the_current_cycle() {
        let s = scene(
            60_000,
            true,
            vec![(
                "color",
                vec![xy(0, 80, 0.6, 0.38), xy(30_000, 40, 0.2, 0.5)],
            )],
        );
        let plan = s.plan();
        // 2 cycles et 45 s après la fin du fondu : retour vers le premier point clé, 15 s restantes.
        let (steps, pos) = plan.resume_at(1_000 + 2 * 60_000 + 45_000).unwrap();
        assert_eq!(
            pos,
            PlanPosition {
                cycle: 3,
                cursor: 0
            },
            "prochaine étape : la première du cycle suivant"
        );
        assert_eq!(steps[0].target, s.tracks[0].keyframes[0]);
        assert_eq!(steps[0].transition_ms, 14_000);
    }

    /// Fins de fondu et départs d'une lampe : chaque fondu se repose avant le départ suivant.
    fn assert_rests(plan: &Plan, device: &str) {
        let mut ends = plan
            .intro
            .iter()
            .find(|s| s.device.as_str() == device)
            .map(|s| u64::from(s.transition_ms))
            .unwrap();
        for s in plan.steps.iter().filter(|s| s.device.as_str() == device) {
            let at = plan.intro_ms + s.at_ms;
            assert!(
                ends < at,
                "{device} : fondu fini à {ends} ms, suivant à {at} ms"
            );
            ends = at + u64::from(s.transition_ms);
        }
        if plan.repeat {
            assert!(
                ends < plan.intro_ms + plan.cycle_ms,
                "{device} : retour de boucle"
            );
        }
    }

    #[test]
    fn a_fade_always_ends_before_the_next_one_starts() {
        let plan = sunset().plan();
        assert_rests(&plan, "color");
        assert_rests(&plan, "white");
        // Segments les plus courts permis, en boucle.
        let quick = scene(
            3_000,
            true,
            vec![(
                "color",
                vec![
                    xy(0, 80, 0.6, 0.38),
                    xy(1_000, 40, 0.2, 0.5),
                    xy(2_000, 80, 0.15, 0.1),
                ],
            )],
        );
        quick.clone().validate(caps).unwrap();
        assert_rests(&quick.plan(), "color");
    }

    #[test]
    fn resume_during_the_rest_ends_before_the_next_step() {
        // 400 ms avant le deuxième segment de l'E14, pendant le repos du premier.
        let (steps, pos) = sunset().plan().resume_at(1_000 + 599_600).unwrap();
        assert_eq!(pos.cursor, 2);
        let color = steps.iter().find(|s| s.device.as_str() == "color").unwrap();
        assert_eq!(
            (color.target.brightness_pct, color.transition_ms),
            (50, 200)
        );
    }

    #[test]
    fn a_segment_longer_than_a_transition_is_refused() {
        let long = MAX_TRANSITION_MS + 1;
        let one_way = |t| scene(t, false, vec![("white", vec![kf(0, 80), kf(t, 5)])]);
        assert!(one_way(MAX_TRANSITION_MS).validate(caps).is_ok());
        assert!(one_way(long).validate(caps).is_err());
        // Retour au début d'une boucle.
        let back = scene(
            long + 1_000,
            true,
            vec![("white", vec![kf(0, 80), kf(1_000, 5)])],
        );
        assert!(back.validate(caps).is_err());
        // Un seul point clé : aucune transition, la durée reste libre.
        let still = scene(MAX_CYCLE_MS, false, vec![("white", vec![kf(0, 80)])]);
        assert!(still.validate(caps).is_ok());
    }

    #[test]
    fn keyframe_request_respects_capabilities() {
        let white = caps(&id("white")).unwrap();
        let color = caps(&id("color")).unwrap();
        let plug = caps(&id("plug")).unwrap();
        let k = xy(0, 60, 0.6, 0.38);
        let r = k.request(&white, 2_000);
        assert_eq!((r.color, r.brightness_pct, r.on), (None, Some(60), None));
        let r = k.request(&color, 2_000);
        assert!(r.color.is_some());
        assert_eq!(r.transition_ms, Some(2_000));
        let r = ct(0, 60, 5000).request(&white, 0);
        assert_eq!(r.color_temperature_k, Some(4000), "ramené dans la plage");
        let r = kf(0, 60).request(&plug, 500);
        assert_eq!((r.on, r.brightness_pct), (Some(true), None));
        let r = kf(0, 0).request(&white, 500);
        assert_eq!((r.on, r.brightness_pct), (None, Some(0)));
        let r = kf(0, 0).request(&plug, 500);
        assert_eq!(r.on, Some(false));
        // Toute demande produite passe la validation des commandes.
        for caps in [white, color, plug] {
            for k in [k, ct(0, 60, 3000), kf(0, 0), kf(0, 100)] {
                k.request(&caps, 100).into_commands(&caps).unwrap();
            }
        }
    }
}
