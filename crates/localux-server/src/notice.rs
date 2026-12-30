//! Avis de changement diffusés aux interfaces ouvertes (flux d'événements).

use serde::Serialize;

/// Catalogue modifié : l'interface recharge la liste correspondante.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Rooms,
    Scenes,
    Alarms,
    Curfews,
    Devices,
}
