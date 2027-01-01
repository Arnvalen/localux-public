//! Extinction au départ : quand le téléphone a quitté le réseau local depuis
//! un certain temps, les lampes des pièces choisies s'éteignent, une seule fois par départ.

use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::RoomId;

/// Nombre maximal de pièces éteintes au départ.
pub const MAX_PRESENCE_ROOMS: usize = 20;

/// Délais acceptés (minutes) entre la disparition du téléphone et l'extinction.
pub const PRESENCE_DELAY_MIN: std::ops::RangeInclusive<u16> = 2..=60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresenceSettings {
    pub enabled: bool,
    /// Adresse du téléphone sur le réseau local.
    pub phone: Option<Ipv4Addr>,
    pub delay_min: u16,
    pub rooms: Vec<RoomId>,
}

impl Default for PresenceSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            phone: None,
            delay_min: 10,
            rooms: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PresenceError {
    #[error("extinction au départ invalide : {0}")]
    Invalid(String),
    #[error("pièce inconnue : {0}")]
    UnknownRoom(RoomId),
}

impl PresenceSettings {
    /// Valide le réglage. Désactivé, il peut rester incomplet (ni téléphone, ni pièce).
    pub fn validate(self, known: impl Fn(RoomId) -> bool) -> Result<Self, PresenceError> {
        let invalid = |message: String| Err(PresenceError::Invalid(message));
        if self.phone.is_some_and(|ip| !ip.is_private()) {
            return invalid("adresse du réseau local attendue, par exemple 192.168.1.20".into());
        }
        if !PRESENCE_DELAY_MIN.contains(&self.delay_min) {
            return invalid(format!(
                "délai de {} à {} minutes",
                PRESENCE_DELAY_MIN.start(),
                PRESENCE_DELAY_MIN.end()
            ));
        }
        let unique: BTreeSet<RoomId> = self.rooms.iter().copied().collect();
        if self.rooms.len() > MAX_PRESENCE_ROOMS || unique.len() != self.rooms.len() {
            return invalid(format!("{MAX_PRESENCE_ROOMS} pièces distinctes au plus"));
        }
        if let Some(&unknown) = self.rooms.iter().find(|&&room| !known(room)) {
            return Err(PresenceError::UnknownRoom(unknown));
        }
        if self.enabled && self.phone.is_none() {
            return invalid("adresse du téléphone manquante".into());
        }
        if self.enabled && self.rooms.is_empty() {
            return invalid("au moins une pièce".into());
        }
        Ok(self)
    }

    pub fn delay(&self) -> Duration {
        Duration::from_secs(u64::from(self.delay_min) * 60)
    }
}

/// Résultat d'une recherche du téléphone sur le réseau local.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sighting {
    /// Il a répondu.
    Seen,
    /// Personne à son adresse, alors que le réseau du Pi fonctionne.
    Gone,
    /// Rien de sûr : réseau du Pi coupé, réponse trop lente…
    Unsure,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    /// Pas encore vu depuis le démarrage du service ou le dernier changement de réglage.
    #[default]
    Unknown,
    Home,
    Away,
}

/// Suivi d'un téléphone. Seul le passage de « vu » à « absent sans interruption pendant tout le
/// délai » est un départ ; le moindre doute repart de zéro. Un téléphone jamais vu n'éteint rien.
#[derive(Debug, Default)]
pub struct PresenceTracker {
    presence: Presence,
    gone_since: Option<Duration>,
}

impl PresenceTracker {
    pub fn presence(&self) -> Presence {
        self.presence
    }

    /// Prend en compte une recherche faite à `at` (horloge monotone). Vrai si c'est un départ.
    pub fn observe(&mut self, sighting: Sighting, at: Duration, delay: Duration) -> bool {
        match sighting {
            Sighting::Seen => {
                self.presence = Presence::Home;
                self.gone_since = None;
                false
            }
            Sighting::Unsure => {
                self.gone_since = None;
                false
            }
            Sighting::Gone => {
                let since = *self.gone_since.get_or_insert(at);
                let left = self.presence == Presence::Home && at.saturating_sub(since) >= delay;
                if left {
                    self.presence = Presence::Away;
                }
                left
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELAY: Duration = Duration::from_secs(300);

    fn settings() -> PresenceSettings {
        PresenceSettings {
            enabled: true,
            phone: Some(Ipv4Addr::new(192, 168, 1, 20)),
            delay_min: 5,
            rooms: vec![1],
        }
    }

    /// Instants (s) des départs pour une suite de recherches faites toutes les 30 s.
    fn departures(sightings: impl IntoIterator<Item = Sighting>) -> Vec<u64> {
        let mut tracker = PresenceTracker::default();
        sightings
            .into_iter()
            .enumerate()
            .map(|(i, s)| (i as u64 * 30, s))
            .filter(|(at, s)| tracker.observe(*s, Duration::from_secs(*at), DELAY))
            .map(|(at, _)| at)
            .collect()
    }

    #[test]
    fn settings_are_checked() {
        assert!(PresenceSettings::default().validate(|_| true).is_ok());
        assert!(settings().validate(|_| true).is_ok());
        for bad in [
            PresenceSettings {
                phone: None,
                ..settings()
            },
            PresenceSettings {
                phone: Some(Ipv4Addr::new(8, 8, 8, 8)),
                ..settings()
            },
            PresenceSettings {
                delay_min: 1,
                ..settings()
            },
            PresenceSettings {
                delay_min: 61,
                ..settings()
            },
            PresenceSettings {
                rooms: vec![],
                ..settings()
            },
            PresenceSettings {
                rooms: vec![1, 1],
                ..settings()
            },
        ] {
            assert!(bad.clone().validate(|_| true).is_err(), "{bad:?}");
        }
        assert_eq!(
            settings().validate(|r| r != 1),
            Err(PresenceError::UnknownRoom(1))
        );
    }

    #[test]
    fn a_departure_is_reported_once_after_the_delay() {
        use Sighting::{Gone, Seen};
        let mut day = vec![Seen, Seen];
        day.extend([Gone; 40]);
        assert_eq!(departures(day.clone()), vec![60 + 300]);
        // Retour, puis nouveau départ : nouvelle extinction.
        day.push(Seen);
        day.extend([Gone; 20]);
        assert_eq!(departures(day), vec![360, 43 * 30 + 300]);
    }

    #[test]
    fn short_silences_and_doubts_never_switch_anything_off() {
        use Sighting::{Gone, Seen, Unsure};
        let sleepy = (0..200).map(|i| if i % 10 == 0 { Seen } else { Gone });
        assert!(departures(sleepy).is_empty(), "4 min 30 de silence au plus");
        let outage = (0..200).map(|i| match i {
            0 => Seen,
            i if i % 10 == 0 => Unsure,
            _ => Gone,
        });
        assert!(departures(outage).is_empty(), "le doute repart de zéro");
        assert!(
            departures([Gone; 100]).is_empty(),
            "jamais vu : rien à faire"
        );
    }
}
