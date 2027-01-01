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
    /// Réglage de l'extinction au départ, départ ou retour du téléphone.
    Presence,
    Devices,
    /// Nom ou actions d'un bouton ou d'un capteur.
    Accessories,
}
