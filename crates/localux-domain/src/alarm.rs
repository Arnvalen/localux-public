//! Réveil lumineux : un lever de soleil progressif qui atteint son niveau final à l'heure choisie.

use std::collections::BTreeSet;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::schedule::{next_local_time, normalize_days, parse_clock_time};
use crate::{
    Capabilities, ColorXy, DeviceId, Keyframe, NameError, SCENE_SCHEMA, SceneDefinition, Track,
    normalize_name,
};

/// Durée maximale d'un lever de soleil.
pub const MAX_ALARM_MINUTES: u16 = 120;
/// Délai maximal d'extinction après la pleine lumière.
pub const MAX_ALARM_AUTO_OFF_MINUTES: u16 = 180;
/// Nombre maximal d'appareils par réveil.
pub const MAX_ALARM_DEVICES: usize = 20;
/// Fondu d'allumage au début du réveil.
const ALARM_FADE_MS: u32 = 2_000;
/// Fin du lever de soleil par défaut : blanc neutre, borné par l'appareil.
const DEFAULT_END_KELVIN: u16 = 4_000;

// Teintes d'aube pour les ampoules couleur (chromaticité CIE 1931).
const DAWN_RED: ColorXy = ColorXy { x: 0.675, y: 0.32 };
const DAWN_ORANGE: ColorXy = ColorXy { x: 0.6, y: 0.39 };
const DAWN_AMBER: ColorXy = ColorXy { x: 0.52, y: 0.41 };
const WARM_WHITE: ColorXy = ColorXy { x: 0.46, y: 0.41 };

pub type AlarmId = i64;

const fn yes() -> bool {
    true
}
const fn one() -> u8 {
    1
}
const fn hundred() -> u8 {
    100
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlarmDefinition {
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Heure locale (« HH:MM ») à laquelle la lumière atteint son niveau final.
    pub time: String,
    /// Jours ISO (1 = lundi … 7 = dimanche). Vide : une seule fois, à la prochaine occurrence.
    #[serde(default)]
    pub days: Vec<u8>,
    /// Durée du lever de soleil, qui commence donc `duration_min` avant `time`.
    pub duration_min: u16,
    /// Minutes à pleine lumière avant l'extinction automatique.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_off_min: Option<u16>,
    pub devices: Vec<DeviceId>,
    #[serde(default = "one")]
    pub start_brightness_pct: u8,
    #[serde(default = "hundred")]
    pub end_brightness_pct: u8,
    /// Blanc final (ramené dans la plage de chaque ampoule) ; par défaut 4000 K ou le plus froid possible.
    #[serde(default)]
    pub end_color_temperature_k: Option<u16>,
    /// Les ampoules couleur passent par le rouge et l'orange avant le blanc.
    #[serde(default = "yes")]
    pub sunrise_colors: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AlarmError {
    #[error(transparent)]
    Name(#[from] NameError),
    #[error("réveil invalide : {0}")]
    Invalid(String),
    #[error("appareil inconnu : {0}")]
    UnknownDevice(DeviceId),
}

fn invalid(message: impl Into<String>) -> AlarmError {
    AlarmError::Invalid(message.into())
}

/// Une occurrence du réveil : début du lever de soleil et heure de fin (l'heure choisie).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Occurrence {
    pub start: Timestamp,
    pub end: Timestamp,
}

impl AlarmDefinition {
    /// Valide le réveil, normalise son nom et trie ses jours.
    pub fn validate(mut self, known: impl Fn(&DeviceId) -> bool) -> Result<Self, AlarmError> {
        self.name = normalize_name(&self.name)?;
        self.clock_time()
            .ok_or_else(|| invalid("heure attendue au format HH:MM"))?;
        self.days = normalize_days(&self.days)
            .ok_or_else(|| invalid("jours de 1 (lundi) à 7 (dimanche)"))?;
        if !(1..=MAX_ALARM_MINUTES).contains(&self.duration_min) {
            return Err(invalid(format!("durée de 1 à {MAX_ALARM_MINUTES} minutes")));
        }
        if self
            .auto_off_min
            .is_some_and(|min| !(1..=MAX_ALARM_AUTO_OFF_MINUTES).contains(&min))
        {
            return Err(invalid(format!(
                "délai d'extinction de 1 à {MAX_ALARM_AUTO_OFF_MINUTES} minutes"
            )));
        }
        let unique: BTreeSet<&DeviceId> = self.devices.iter().collect();
        if self.devices.is_empty()
            || self.devices.len() > MAX_ALARM_DEVICES
            || unique.len() != self.devices.len()
        {
            return Err(invalid(format!(
                "1 à {MAX_ALARM_DEVICES} appareils distincts"
            )));
        }
        if let Some(unknown) = self.devices.iter().find(|d| !known(d)) {
            return Err(AlarmError::UnknownDevice(unknown.clone()));
        }
        for pct in [self.start_brightness_pct, self.end_brightness_pct] {
            if !(1..=100).contains(&pct) {
                return Err(invalid("luminosités de 1 à 100 %"));
            }
        }
        if self
            .end_color_temperature_k
            .is_some_and(|k| !(1_000..=10_000).contains(&k))
        {
            return Err(invalid("blanc final de 1000 à 10000 K"));
        }
        Ok(self)
    }

    /// Heure et minute de `time`, si le format est correct.
    pub fn clock_time(&self) -> Option<(i8, i8)> {
        parse_clock_time(&self.time)
    }

    /// Première occurrence dont la fin est postérieure à `after`, dans le fuseau `tz`.
    ///
    /// Une occurrence en cours (début passé, fin à venir) est donc renvoyée. Changements d'heure :
    /// une heure qui n'existe pas (passage à l'heure d'été) est décalée de la durée du saut, une
    /// heure qui existe deux fois (retour à l'heure d'hiver) désigne la première.
    pub fn occurrence_ending_after(&self, after: Timestamp, tz: &TimeZone) -> Option<Occurrence> {
        let (hour, minute) = self.clock_time()?;
        let end = next_local_time(hour, minute, &self.days, after, tz)?;
        let start = end
            .checked_sub(SignedDuration::from_mins(i64::from(self.duration_min)))
            .ok()?;
        Some(Occurrence { start, end })
    }

    /// Scène de lever de soleil adaptée à chaque ampoule, qui atteint son état final
    /// `total_ms` après son activation (fondu d'allumage compris).
    ///
    /// Couleur : rouge, orange, ambre puis blanc ; blanc seul : du plus chaud au blanc final ;
    /// gradation seule : luminosité ; sans gradation : allumée dès le début. Les appareils dont
    /// les capacités sont inconnues sont ignorés.
    pub fn sunrise(
        &self,
        total_ms: u32,
        capabilities_of: impl Fn(&DeviceId) -> Option<Capabilities>,
    ) -> SceneDefinition {
        let duration_ms = total_ms.saturating_sub(ALARM_FADE_MS);
        let (s, e) = (self.start_brightness_pct, self.end_brightness_pct);
        // La lumière monte d'abord lentement, puis plus vite (perception logarithmique).
        let bri = |share: f32| -> u8 {
            let value = f32::from(s) + (f32::from(e) - f32::from(s)) * share;
            value.round().clamp(1.0, 100.0) as u8
        };
        let at = |fraction: f32| -> u32 { (duration_ms as f32 * fraction).round() as u32 };
        let frame = |t_ms, brightness_pct, color_temperature_k, color| Keyframe {
            t_ms,
            brightness_pct,
            color_temperature_k,
            color,
        };

        let tracks = self
            .devices
            .iter()
            .filter_map(|device| {
                let caps = capabilities_of(device)?;
                let warm = caps.color_temperature.map(|r| r.min_k);
                let final_k = caps.color_temperature.map(|r| {
                    self.end_color_temperature_k
                        .unwrap_or(DEFAULT_END_KELVIN)
                        .clamp(r.min_k, r.max_k)
                });
                let keyframes = if caps.color && self.sunrise_colors {
                    let last = match final_k {
                        Some(k) => frame(duration_ms, e, Some(k), None),
                        None => frame(duration_ms, e, None, Some(WARM_WHITE)),
                    };
                    vec![
                        frame(0, s, None, Some(DAWN_RED)),
                        frame(at(0.35), bri(0.12), None, Some(DAWN_ORANGE)),
                        frame(at(0.7), bri(0.45), None, Some(DAWN_AMBER)),
                        last,
                    ]
                } else if caps.color_temperature.is_some() {
                    let mid = match (warm, final_k) {
                        (Some(w), Some(f)) => Some(w + (f.saturating_sub(w)) / 3),
                        _ => None,
                    };
                    vec![
                        frame(0, s, warm, None),
                        frame(at(0.5), bri(0.3), mid, None),
                        frame(duration_ms, e, final_k, None),
                    ]
                } else if caps.brightness {
                    vec![
                        frame(0, s, None, None),
                        frame(at(0.5), bri(0.3), None, None),
                        frame(duration_ms, e, None, None),
                    ]
                } else {
                    vec![frame(0, 100, None, None)]
                };
                Some(Track {
                    device: device.clone(),
                    keyframes,
                })
            })
            .collect();

        SceneDefinition {
            schema: SCENE_SCHEMA,
            name: self.name.clone(),
            room_id: None,
            fade_ms: ALARM_FADE_MS,
            duration_ms,
            repeat: false,
            tracks,
            editor: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil;

    use super::*;
    use crate::{DeviceDescriptor, LightKind};

    fn zurich() -> TimeZone {
        TimeZone::get("Europe/Zurich").unwrap()
    }

    /// Instant à partir d'une heure locale de Zurich (sans ambiguïté).
    fn local(s: &str) -> Timestamp {
        let dt: civil::DateTime = s.parse().unwrap();
        dt.to_zoned(zurich()).unwrap().timestamp()
    }

    fn utc(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn alarm(time: &str, days: Vec<u8>, duration_min: u16) -> AlarmDefinition {
        AlarmDefinition {
            name: "Réveil".into(),
            enabled: true,
            time: time.into(),
            days,
            duration_min,
            auto_off_min: None,
            devices: vec![DeviceId::new("color"), DeviceId::new("white")],
            start_brightness_pct: 1,
            end_brightness_pct: 100,
            end_color_temperature_k: None,
            sunrise_colors: true,
        }
    }

    fn caps(device: &DeviceId) -> Option<Capabilities> {
        let kind = match device.as_str() {
            "color" => LightKind::ExtendedColor,
            "white" => LightKind::ColorTemperature,
            "dim" => LightKind::Dimmable,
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

    #[test]
    fn validation_normalizes_and_rejects() {
        let a = alarm("06:45", vec![5, 1, 1, 3], 30)
            .validate(|_| true)
            .unwrap();
        assert_eq!(a.days, vec![1, 3, 5]);
        for bad in [
            alarm("6:45", vec![], 30),
            alarm("24:00", vec![], 30),
            alarm("07:60", vec![], 30),
            alarm("07:00", vec![0], 30),
            alarm("07:00", vec![8], 30),
            alarm("07:00", vec![], 0),
            alarm("07:00", vec![], MAX_ALARM_MINUTES + 1),
            AlarmDefinition {
                devices: vec![],
                ..alarm("07:00", vec![], 30)
            },
            AlarmDefinition {
                start_brightness_pct: 0,
                ..alarm("07:00", vec![], 30)
            },
            AlarmDefinition {
                end_color_temperature_k: Some(20_000),
                ..alarm("07:00", vec![], 30)
            },
        ] {
            assert!(bad.clone().validate(|_| true).is_err(), "{bad:?}");
        }
        assert_eq!(
            alarm("07:00", vec![], 30).validate(|d| d.as_str() == "color"),
            Err(AlarmError::UnknownDevice(DeviceId::new("white")))
        );
    }

    #[test]
    fn next_occurrence_respects_weekdays() {
        // Vendredi 2026-11-06, 08:00 : le prochain réveil de semaine est le lundi 9.
        let a = alarm("07:00", vec![1, 2, 3, 4, 5], 30);
        let o = a
            .occurrence_ending_after(local("2026-11-06T08:00"), &zurich())
            .unwrap();
        assert_eq!(o.end, local("2026-11-09T07:00"));
        assert_eq!(o.start, local("2026-11-09T06:30"));
        // Le même vendredi à 05:00 : celui du jour.
        let o = a
            .occurrence_ending_after(local("2026-11-06T05:00"), &zurich())
            .unwrap();
        assert_eq!(o.end, local("2026-11-06T07:00"));
    }

    #[test]
    fn occurrence_in_progress_is_returned() {
        let a = alarm("07:00", vec![], 30);
        let o = a
            .occurrence_ending_after(local("2026-11-06T06:40"), &zurich())
            .unwrap();
        assert_eq!(o.start, local("2026-11-06T06:30"));
        assert!(o.start < local("2026-11-06T06:40"));
    }

    #[test]
    fn spring_forward_shifts_a_missing_time() {
        // 2026-03-29 : à 02:00 les horloges de Zurich passent à 03:00. 02:30 n'existe pas.
        let a = alarm("02:30", vec![7], 20);
        let o = a
            .occurrence_ending_after(local("2026-03-28T12:00"), &zurich())
            .unwrap();
        assert_eq!(o.end, utc("2026-03-29T01:30Z"), "03:30 CEST");
        assert_eq!(o.start, utc("2026-03-29T01:10Z"));
    }

    #[test]
    fn fall_back_uses_the_first_of_two_identical_times() {
        // 2026-10-25 : à 03:00 les horloges reviennent à 02:00. 02:30 existe deux fois.
        let a = alarm("02:30", vec![7], 20);
        let o = a
            .occurrence_ending_after(local("2026-10-24T12:00"), &zurich())
            .unwrap();
        assert_eq!(o.end, utc("2026-10-25T00:30Z"), "02:30 CEST, la première");
    }

    #[test]
    fn sunrise_spanning_the_change_keeps_its_real_duration() {
        // Fin 03:30 CEST le jour du passage à l'heure d'été, 60 min : début 01:30 CET.
        let a = alarm("03:30", vec![7], 60);
        let o = a
            .occurrence_ending_after(local("2026-03-28T12:00"), &zurich())
            .unwrap();
        assert_eq!(o.end, utc("2026-03-29T01:30Z"));
        assert_eq!(o.start, utc("2026-03-29T00:30Z"));
        assert_eq!(o.end.duration_since(o.start), SignedDuration::from_mins(60));
    }

    #[test]
    fn ordinary_days_follow_local_time_across_the_change() {
        // 07:00 tous les jours : 06:00 UTC en hiver, 05:00 UTC en été.
        let a = alarm("07:00", vec![], 30);
        let winter = a
            .occurrence_ending_after(local("2026-03-28T08:00"), &zurich())
            .unwrap();
        assert_eq!(winter.end, utc("2026-03-29T05:00Z"));
        let summer = a
            .occurrence_ending_after(local("2026-10-24T08:00"), &zurich())
            .unwrap();
        assert_eq!(summer.end, utc("2026-10-25T06:00Z"));
    }

    #[test]
    fn sunrise_scene_respects_each_bulb_and_validates() {
        let a = AlarmDefinition {
            devices: vec![
                DeviceId::new("color"),
                DeviceId::new("white"),
                DeviceId::new("dim"),
                DeviceId::new("plug"),
                DeviceId::new("ghost"),
            ],
            ..alarm("07:00", vec![], 30)
        };
        let scene = a.sunrise(30 * 60_000, caps);
        assert_eq!(scene.tracks.len(), 4, "l'appareil inconnu est ignoré");
        assert_eq!(
            scene.plan().total_ms(),
            Some(30 * 60_000),
            "état final à l'heure choisie"
        );
        let track = |d: &str| {
            scene
                .tracks
                .iter()
                .find(|t| t.device.as_str() == d)
                .unwrap()
        };
        assert!(track("color").keyframes[0].color.is_some());
        assert_eq!(
            track("color").keyframes.last().unwrap().color_temperature_k,
            Some(4000)
        );
        assert!(track("white").keyframes.iter().all(|k| k.color.is_none()));
        assert_eq!(track("white").keyframes[0].color_temperature_k, Some(2200));
        assert_eq!(track("white").keyframes.last().unwrap().brightness_pct, 100);
        assert!(
            track("dim")
                .keyframes
                .iter()
                .all(|k| k.color.is_none() && k.color_temperature_k.is_none())
        );
        assert_eq!(track("plug").keyframes.len(), 1);
        scene
            .validate(caps)
            .expect("le lever de soleil doit être une scène valide");

        // Version accélérée (test du réveil en 30 s) : toujours valide.
        a.sunrise(30_000, caps).validate(caps).unwrap();
    }

    #[test]
    fn sunrise_without_colors_stays_white() {
        let a = AlarmDefinition {
            sunrise_colors: false,
            end_color_temperature_k: Some(3000),
            ..alarm("07:00", vec![], 30)
        };
        let scene = a.sunrise(30 * 60_000, caps);
        assert!(
            scene
                .tracks
                .iter()
                .flat_map(|t| &t.keyframes)
                .all(|k| k.color.is_none())
        );
        assert_eq!(
            scene.tracks[0]
                .keyframes
                .last()
                .unwrap()
                .color_temperature_k,
            Some(3000)
        );
    }
}
