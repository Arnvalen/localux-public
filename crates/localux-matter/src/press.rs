//! Tri des évènements d'un bouton : seul un appui fait à l'instant compte.
//!
//! Un appareil Matter garde ses derniers évènements et les renvoie tous au début d'un abonnement.
//! Sans tri, redémarrer le service rejouerait les appuis de la veille sur les lampes.

use std::time::Duration;

/// Temps laissé aux évènements rejoués pour être lus après l'établissement de l'abonnement. Ils
/// sont déjà reçus à ce moment-là : il suffit de vider la file.
pub const REPLAY_GRACE: Duration = Duration::from_millis(500);

#[derive(Debug, Default)]
pub struct PressFilter {
    last: Option<u64>,
    /// Temps écoulé à l'établissement de l'abonnement, `None` tant qu'il n'est pas établi.
    established: Option<Duration>,
}

impl PressFilter {
    /// L'abonnement est établi à `now` (temps écoulé depuis une origine fixe).
    pub fn established(&mut self, now: Duration) {
        self.established = Some(now);
    }

    pub fn lost(&mut self) {
        self.established = None;
    }

    /// Vrai si l'évènement `number`, lu à `now`, est nouveau et vient d'avoir lieu. Les numéros
    /// d'évènement d'un appareil ne font que croître : un doublon est écarté.
    pub fn accept(&mut self, number: u64, now: Duration) -> bool {
        let new = self.last.is_none_or(|last| number > last);
        if new {
            self.last = Some(number);
        }
        new && self
            .established
            .is_some_and(|at| now.saturating_sub(at) >= REPLAY_GRACE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn replayed_and_duplicate_events_never_count() {
        let mut filter = PressFilter::default();
        // Historique rejoué, lu avant ou juste après l'établissement.
        assert!(!filter.accept(10, ms(0)));
        filter.established(ms(100));
        assert!(!filter.accept(11, ms(101)));
        assert!(filter.accept(12, ms(5_000)), "vrai appui");
        assert!(!filter.accept(12, ms(5_001)), "doublon");
        assert!(!filter.accept(11, ms(5_002)), "plus ancien");
        assert!(filter.accept(13, ms(5_003)));
    }

    #[test]
    fn presses_missed_during_an_outage_are_dropped() {
        let mut filter = PressFilter::default();
        filter.established(ms(0));
        assert!(filter.accept(1, ms(1_000)));
        filter.lost();
        assert!(!filter.accept(2, ms(60_000)));
        filter.established(ms(60_010));
        assert!(!filter.accept(3, ms(60_020)));
        assert!(filter.accept(4, ms(61_000)));
    }
}
