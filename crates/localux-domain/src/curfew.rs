//! Couvre-feu : à heure fixe, certains jours, les lampes des pièces choisies s'éteignent.

use std::collections::BTreeSet;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::schedule::{next_local_time, normalize_days, parse_clock_time};
use crate::{NameError, RoomId, normalize_name};

pub type CurfewId = i64;

/// Nombre maximal de pièces par couvre-feu.
pub const MAX_CURFEW_ROOMS: usize = 20;

/// Délai de rattrapage : une extinction manquée (Pi arrêté ou heure pas encore synchronisée à
/// l'heure dite) est encore faite pendant ce temps, pas au-delà.
pub const CURFEW_CATCH_UP: SignedDuration = SignedDuration::from_mins(30);

const fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurfewDefinition {
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Heure locale (« HH:MM ») de l'extinction.
    pub time: String,
    /// Jours ISO (1 = lundi … 7 = dimanche), au moins un.
    pub days: Vec<u8>,
    pub rooms: Vec<RoomId>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CurfewError {
    #[error(transparent)]
    Name(#[from] NameError),
    #[error("couvre-feu invalide : {0}")]
    Invalid(String),
    #[error("pièce inconnue : {0}")]
    UnknownRoom(RoomId),
}

fn invalid(message: impl Into<String>) -> CurfewError {
    CurfewError::Invalid(message.into())
}

impl CurfewDefinition {
    /// Valide le couvre-feu, normalise son nom et trie ses jours.
    pub fn validate(mut self, known: impl Fn(RoomId) -> bool) -> Result<Self, CurfewError> {
        self.name = normalize_name(&self.name)?;
        parse_clock_time(&self.time).ok_or_else(|| invalid("heure attendue au format HH:MM"))?;
        self.days = normalize_days(&self.days)
            .filter(|days| !days.is_empty())
            .ok_or_else(|| invalid("au moins un jour, de 1 (lundi) à 7 (dimanche)"))?;
        let unique: BTreeSet<RoomId> = self.rooms.iter().copied().collect();
        if self.rooms.is_empty()
            || self.rooms.len() > MAX_CURFEW_ROOMS
            || unique.len() != self.rooms.len()
        {
            return Err(invalid(format!("1 à {MAX_CURFEW_ROOMS} pièces distinctes")));
        }
        if let Some(&unknown) = self.rooms.iter().find(|&&room| !known(room)) {
            return Err(CurfewError::UnknownRoom(unknown));
        }
        Ok(self)
    }

    /// Prochaine extinction strictement postérieure à `after`, dans le fuseau `tz`. Changements
    /// d'heure : comme les réveils (heure inexistante décalée, heure double prise la première fois).
    pub fn next_after(&self, after: Timestamp, tz: &TimeZone) -> Option<Timestamp> {
        let (hour, minute) = parse_clock_time(&self.time)?;
        next_local_time(hour, minute, &self.days, after, tz)
    }

    /// Extinction à faire à `now` : celle de l'heure dite si elle date de moins de
    /// [`CURFEW_CATCH_UP`], sinon aucune.
    pub fn due_at(&self, now: Timestamp, tz: &TimeZone) -> Option<Timestamp> {
        let since = now.checked_sub(CURFEW_CATCH_UP).ok()?;
        self.next_after(since, tz).filter(|at| *at <= now)
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil;

    use super::*;

    fn zurich() -> TimeZone {
        TimeZone::get("Europe/Zurich").unwrap()
    }

    fn local(s: &str) -> Timestamp {
        let dt: civil::DateTime = s.parse().unwrap();
        dt.to_zoned(zurich()).unwrap().timestamp()
    }

    fn curfew(time: &str, days: Vec<u8>, rooms: Vec<RoomId>) -> CurfewDefinition {
        CurfewDefinition {
            name: "Nuit".into(),
            enabled: true,
            time: time.into(),
            days,
            rooms,
        }
    }

    #[test]
    fn validation_normalizes_and_rejects() {
        let c = curfew("23:00", vec![7, 1, 1], vec![2, 1])
            .validate(|_| true)
            .unwrap();
        assert_eq!(c.days, vec![1, 7]);
        assert_eq!(c.rooms, vec![2, 1], "ordre des pièces gardé");
        for bad in [
            curfew("23h", vec![1], vec![1]),
            curfew("24:00", vec![1], vec![1]),
            curfew("23:00", vec![], vec![1]),
            curfew("23:00", vec![8], vec![1]),
            curfew("23:00", vec![1], vec![]),
            curfew("23:00", vec![1], vec![1, 1]),
            curfew("23:00", vec![1], (0..=21).collect()),
            CurfewDefinition {
                name: "  ".into(),
                ..curfew("23:00", vec![1], vec![1])
            },
        ] {
            assert!(bad.clone().validate(|_| true).is_err(), "{bad:?}");
        }
        assert_eq!(
            curfew("23:00", vec![1], vec![1, 9]).validate(|r| r == 1),
            Err(CurfewError::UnknownRoom(9))
        );
    }

    #[test]
    fn next_extinction_respects_weekdays() {
        // Vendredi 2026-11-06 à 23:30 : couvre-feu de semaine à 23:00, le prochain est lundi.
        let c = curfew("23:00", vec![1, 2, 3, 4, 5], vec![1]);
        assert_eq!(
            c.next_after(local("2026-11-06T23:30"), &zurich()),
            Some(local("2026-11-09T23:00"))
        );
        assert_eq!(
            c.next_after(local("2026-11-06T22:00"), &zurich()),
            Some(local("2026-11-06T23:00"))
        );
        // Strictement après : à 23:00 pile, c'est le suivant.
        assert_eq!(
            c.next_after(local("2026-11-06T23:00"), &zurich()),
            Some(local("2026-11-09T23:00"))
        );
    }

    #[test]
    fn a_missed_extinction_is_due_for_half_an_hour() {
        let c = curfew("23:00", vec![1, 2, 3, 4, 5, 6, 7], vec![1]);
        let tz = zurich();
        assert_eq!(c.due_at(local("2026-11-09T22:59"), &tz), None);
        for now in ["2026-11-09T23:00", "2026-11-09T23:10", "2026-11-09T23:29"] {
            assert_eq!(
                c.due_at(local(now), &tz),
                Some(local("2026-11-09T23:00")),
                "{now}"
            );
        }
        assert_eq!(c.due_at(local("2026-11-09T23:31"), &tz), None);
        // Couvre-feu juste avant minuit, rattrapé le lendemain.
        let late = curfew("23:50", vec![1], vec![1]);
        assert_eq!(
            late.due_at(local("2026-11-10T00:10"), &tz),
            Some(local("2026-11-09T23:50"))
        );
    }

    #[test]
    fn spring_forward_shifts_a_missing_time() {
        // 2026-03-29 : à 02:00, les horloges de Zurich passent à 03:00 ; 02:30 n'existe pas.
        let c = curfew("02:30", vec![7], vec![1]);
        let at = c.next_after(local("2026-03-28T12:00"), &zurich()).unwrap();
        assert_eq!(
            at,
            "2026-03-29T01:30Z".parse::<Timestamp>().unwrap(),
            "03:30 CEST"
        );
    }
}
