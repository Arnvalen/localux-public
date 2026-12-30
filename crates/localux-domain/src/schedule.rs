//! Heures locales récurrentes (« HH:MM », certains jours de la semaine), communes aux réveils et aux
//! couvre-feux.

use std::collections::BTreeSet;

use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, civil};

/// Heure et minute d'une heure locale « HH:MM », si le format est correct.
pub(crate) fn parse_clock_time(time: &str) -> Option<(i8, i8)> {
    let (h, m) = time.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (i8, i8) = (h.parse().ok()?, m.parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some((h, m))
}

/// Jours ISO (1 = lundi … 7 = dimanche) triés et sans doublon ; `None` si un jour sort de la plage.
pub(crate) fn normalize_days(days: &[u8]) -> Option<Vec<u8>> {
    if days.iter().any(|d| !(1..=7).contains(d)) {
        return None;
    }
    let set: BTreeSet<u8> = days.iter().copied().collect();
    Some(set.into_iter().collect())
}

/// Première heure locale `hour:minute` strictement postérieure à `after`, un des jours `days` (tous les
/// jours si la liste est vide), dans le fuseau `tz`.
///
/// Changements d'heure : une heure qui n'existe pas (passage à l'heure d'été) est décalée de la durée
/// du saut, une heure qui existe deux fois (retour à l'heure d'hiver) désigne la première.
pub(crate) fn next_local_time(
    hour: i8,
    minute: i8,
    days: &[u8],
    after: Timestamp,
    tz: &TimeZone,
) -> Option<Timestamp> {
    let today = after.to_zoned(tz.clone()).date();
    for offset in 0..=8 {
        let date = today.checked_add(Span::new().days(offset)).ok()?;
        if !days.is_empty() && !days.contains(&iso_weekday(date)) {
            continue;
        }
        let at = date
            .at(hour, minute, 0, 0)
            .to_zoned(tz.clone())
            .ok()?
            .timestamp();
        if at > after {
            return Some(at);
        }
    }
    None
}

fn iso_weekday(date: civil::Date) -> u8 {
    date.weekday().to_monday_one_offset().unsigned_abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_times_and_days_are_checked() {
        assert_eq!(parse_clock_time("06:45"), Some((6, 45)));
        for bad in ["6:45", "24:00", "07:60", "0700", "aa:bb", ""] {
            assert_eq!(parse_clock_time(bad), None, "{bad:?}");
        }
        assert_eq!(normalize_days(&[5, 1, 1, 3]), Some(vec![1, 3, 5]));
        assert_eq!(normalize_days(&[]), Some(vec![]));
        assert_eq!(normalize_days(&[0]), None);
        assert_eq!(normalize_days(&[8]), None);
    }
}
