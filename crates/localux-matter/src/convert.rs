//! Conversions entre les unités du domaine et celles de Matter (clusters Level Control, Color
//! Control, Switch et mesures d'air). Sans dépendance au contrôleur : testées sur toutes les
//! plateformes.

use localux_domain::{LightKind, Press};

/// Niveau Matter maximal (`CurrentLevel`, 1 à 254 pour une lampe).
pub const MAX_LEVEL: u8 = 254;
/// Coordonnée xy maximale en Matter (`CurrentX`/`CurrentY` : valeur / 65536).
const MAX_XY: u16 = 65279;

/// Pourcentage (1 à 100) vers niveau Matter (1 à 254). 0 n'a pas de niveau : c'est « éteint ».
pub fn pct_to_level(pct: u8) -> u8 {
    let level = (u32::from(pct.min(100)) * u32::from(MAX_LEVEL) + 50) / 100;
    level.clamp(1, u32::from(MAX_LEVEL)) as u8
}

/// Niveau Matter vers pourcentage, sans jamais afficher 0 % pour une lampe à niveau non nul.
pub fn level_to_pct(level: u8) -> u8 {
    if level == 0 {
        return 0;
    }
    let pct =
        (u32::from(level.min(MAX_LEVEL)) * 100 + u32::from(MAX_LEVEL) / 2) / u32::from(MAX_LEVEL);
    pct.max(1) as u8
}

/// Kelvins vers mireds (et inversement : la relation est symétrique), arrondi au plus proche.
pub fn kelvin_to_mireds(value: u16) -> u16 {
    if value == 0 {
        return 0;
    }
    let v = u32::from(value);
    ((1_000_000 + v / 2) / v).min(u32::from(u16::MAX)) as u16
}

pub fn mireds_to_kelvin(mireds: u16) -> u16 {
    kelvin_to_mireds(mireds)
}

/// Coordonnée CIE (0 à 1) vers l'entier Matter.
pub fn xy_to_matter(v: f32) -> u16 {
    (f64::from(v.clamp(0.0, 1.0)) * 65536.0)
        .round()
        .min(f64::from(MAX_XY)) as u16
}

pub fn matter_to_xy(v: u16) -> f32 {
    (f64::from(v) / 65536.0) as f32
}

/// Durée en millisecondes vers dixièmes de seconde (`TransitionTime`), arrondie au plus proche.
pub fn ms_to_tenths(ms: u32) -> u16 {
    (ms.saturating_add(50) / 100).min(u32::from(u16::MAX - 1)) as u16
}

/// Famille de lampe d'après les types d'appareil Matter déclarés (cluster Descriptor). Le type
/// déclaré prime sur les attributs exposés : une ampoule blanche peut exposer des attributs XY.
pub fn light_kind(device_types: &[u32]) -> Option<LightKind> {
    const ON_OFF_LIGHT: u32 = 0x0100;
    const DIMMABLE_LIGHT: u32 = 0x0101;
    const COLOR_TEMPERATURE_LIGHT: u32 = 0x010C;
    const EXTENDED_COLOR_LIGHT: u32 = 0x010D;
    let has = |t| device_types.contains(&t);
    if has(EXTENDED_COLOR_LIGHT) {
        Some(LightKind::ExtendedColor)
    } else if has(COLOR_TEMPERATURE_LIGHT) {
        Some(LightKind::ColorTemperature)
    } else if has(DIMMABLE_LIGHT) {
        Some(LightKind::Dimmable)
    } else if has(ON_OFF_LIGHT) {
        Some(LightKind::OnOff)
    } else {
        None
    }
}

/// Plage de température en kelvins à partir des mireds physiques (min, max) déclarés.
pub fn kelvin_range(min_mireds: u16, max_mireds: u16) -> Option<(u16, u16)> {
    (min_mireds > 0 && max_mireds >= min_mireds)
        .then(|| (mireds_to_kelvin(max_mireds), mireds_to_kelvin(min_mireds)))
}

/// Type d'appareil Matter d'un bouton (« Generic Switch »).
pub fn is_button(device_types: &[u32]) -> bool {
    device_types.contains(&0x000F)
}

/// Type d'appareil Matter d'un capteur suivi : qualité de l'air, température ou humidité.
pub fn is_sensor(device_types: &[u32]) -> bool {
    [0x002C, 0x0302, 0x0307]
        .iter()
        .any(|t| device_types.contains(t))
}

/// Appui signalé par un évènement du cluster Switch, selon les fonctions du bouton (`FeatureMap`).
/// Un bouton qui compte les appuis annonce le total à la fin de la série ; les autres se
/// contentent du relâchement, ou à défaut de l'appui initial.
pub fn press_of(features: u32, event: u32, presses: u64) -> Option<Press> {
    const RELEASE: u32 = 1 << 2;
    const MULTI_PRESS: u32 = 1 << 4;
    match event {
        0x02 => Some(Press::Long),
        0x06 => match presses {
            1 => Some(Press::Short),
            2 => Some(Press::Double),
            // 0 : série abandonnée ; au-delà de 2 : sans action possible.
            _ => None,
        },
        0x03 if features & MULTI_PRESS == 0 => Some(Press::Short),
        0x01 if features & (MULTI_PRESS | RELEASE) == 0 => Some(Press::Short),
        _ => None,
    }
}

/// Facteur vers les ppm d'une mesure de CO2, selon l'unité déclarée (ppm à défaut). `None` : unité
/// sans conversion simple, la mesure est ignorée plutôt que fausse.
pub fn co2_scale(unit: Option<u64>) -> Option<f32> {
    match unit {
        None | Some(0) => Some(1.0),
        Some(1) => Some(1e-3),
        _ => None,
    }
}

/// Facteur vers les µg/m³ d'une mesure de particules (µg/m³ à défaut).
pub fn pm25_scale(unit: Option<u64>) -> Option<f32> {
    match unit {
        None | Some(4) => Some(1.0),
        Some(3) => Some(1e3),
        Some(5) => Some(1e-3),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_is_reported_once_whatever_the_button_can_do() {
        // BILRESA : appui, relâchement, appui long et série (bits 1 à 4).
        let full = 0b1_1110;
        let seen = |features, events: &[(u32, u64)]| -> Vec<Press> {
            events
                .iter()
                .filter_map(|(e, n)| press_of(features, *e, *n))
                .collect()
        };
        assert_eq!(seen(full, &[(1, 0), (3, 0), (6, 1)]), [Press::Short]);
        assert_eq!(
            seen(full, &[(1, 0), (3, 0), (1, 0), (5, 2), (3, 0), (6, 2)]),
            [Press::Double]
        );
        assert_eq!(seen(full, &[(1, 0), (2, 0), (4, 0)]), [Press::Long]);
        assert_eq!(seen(full, &[(6, 0)]), []);
        assert_eq!(seen(full, &[(6, 3)]), []);
        // Sans série : le relâchement ; sans relâchement : l'appui initial.
        assert_eq!(seen(0b0_1110, &[(1, 0), (3, 0)]), [Press::Short]);
        assert_eq!(seen(0b0_0010, &[(1, 0)]), [Press::Short]);
    }

    #[test]
    fn concentrations_follow_the_declared_unit() {
        assert_eq!(co2_scale(None), Some(1.0));
        assert_eq!(co2_scale(Some(0)), Some(1.0));
        assert_eq!(co2_scale(Some(3)), None, "mg/m³ : pas de conversion fixe");
        assert_eq!(pm25_scale(Some(4)), Some(1.0));
        assert_eq!(pm25_scale(Some(3)), Some(1000.0));
        assert_eq!(pm25_scale(Some(0)), None);
    }

    #[test]
    fn accessories_are_recognized_by_their_device_type() {
        assert!(is_button(&[0x000F]) && !is_sensor(&[0x000F]));
        assert!(is_sensor(&[0x002C]) && is_sensor(&[0x0302]) && !is_button(&[0x002C]));
        for lamp in [0x0100, 0x0101, 0x010C, 0x010D] {
            assert!(!is_button(&[lamp]) && !is_sensor(&[lamp]));
        }
    }

    #[test]
    fn level_and_percent_round_trip_on_the_bounds() {
        assert_eq!(pct_to_level(100), 254);
        assert_eq!(pct_to_level(1), 3);
        assert_eq!(pct_to_level(0), 1, "0 % n'a pas de niveau : borné à 1");
        assert_eq!(level_to_pct(254), 100);
        assert_eq!(
            level_to_pct(1),
            1,
            "une lampe allumée au plus bas n'affiche pas 0 %"
        );
        assert_eq!(level_to_pct(0), 0);
        for pct in 1..=100 {
            assert_eq!(level_to_pct(pct_to_level(pct)), pct, "aller-retour {pct} %");
        }
    }

    #[test]
    fn kelvins_and_mireds_match_the_e14_range() {
        // KAJPLATS E14, valeurs mesurées : 153 à 555 mireds.
        assert_eq!(kelvin_range(153, 555), Some((1802, 6536)));
        assert_eq!(kelvin_to_mireds(2700), 370);
        assert_eq!(mireds_to_kelvin(250), 4000);
        assert_eq!(kelvin_to_mireds(0), 0);
        assert_eq!(kelvin_range(0, 555), None);
        assert_eq!(kelvin_range(400, 300), None);
    }

    #[test]
    fn xy_uses_the_matter_scale_and_stays_in_range() {
        assert_eq!(xy_to_matter(0.3127), 20493);
        assert_eq!(xy_to_matter(1.0), 65279);
        assert_eq!(xy_to_matter(-0.5), 0);
        assert!((matter_to_xy(45000) - 0.6866).abs() < 1e-3);
    }

    #[test]
    fn transitions_are_in_tenths_of_a_second() {
        assert_eq!(ms_to_tenths(0), 0);
        assert_eq!(ms_to_tenths(3000), 30);
        assert_eq!(ms_to_tenths(149), 1);
        assert_eq!(ms_to_tenths(u32::MAX), u16::MAX - 1);
    }

    #[test]
    fn declared_device_type_wins_over_exposed_attributes() {
        assert_eq!(light_kind(&[0x010D]), Some(LightKind::ExtendedColor));
        assert_eq!(light_kind(&[0x010C]), Some(LightKind::ColorTemperature));
        assert_eq!(light_kind(&[0x0101, 0x0100]), Some(LightKind::Dimmable));
        assert_eq!(light_kind(&[0x0100]), Some(LightKind::OnOff));
        assert_eq!(
            light_kind(&[0x0016]),
            None,
            "un nœud racine n'est pas une lampe"
        );
    }
}
