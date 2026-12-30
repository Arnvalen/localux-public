use serde::{Deserialize, Serialize};

use crate::{DeviceDescriptor, LightKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KelvinRange {
    pub min_k: u16,
    pub max_k: u16,
}

impl KelvinRange {
    pub fn contains(&self, kelvin: u16) -> bool {
        (self.min_k..=self.max_k).contains(&kelvin)
    }
}

/// Ce qu'un appareil sait réellement faire.
///
/// Les capacités se déduisent de la **famille déclarée** de l'appareil, pas de la
/// simple présence d'attributs : les ampoules IKEA à spectre blanc exposent des
/// attributs XY alors qu'elles ne produisent que du blanc
/// (home-assistant/core#161987). Une commande non supportée est refusée, jamais simulée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub on_off: bool,
    pub brightness: bool,
    pub color_temperature: Option<KelvinRange>,
    pub color: bool,
}

impl Capabilities {
    pub fn from_descriptor(descriptor: &DeviceDescriptor) -> Self {
        let kind = descriptor.kind;
        let brightness = !matches!(kind, LightKind::OnOff);
        let has_ct = matches!(kind, LightKind::ColorTemperature | LightKind::ExtendedColor);
        // Sans plage déclarée, on ne devine pas : la capacité est absente.
        let color_temperature = descriptor
            .color_temperature_range_k
            .filter(|_| has_ct)
            .map(|(min_k, max_k)| KelvinRange { min_k, max_k });
        // La couleur exige la famille « couleur étendue » *et* les attributs XY.
        let color = matches!(kind, LightKind::ExtendedColor) && descriptor.exposes_xy;
        Self {
            on_off: true,
            brightness,
            color_temperature,
            color,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeviceId;

    fn descriptor(
        kind: LightKind,
        range: Option<(u16, u16)>,
        exposes_xy: bool,
    ) -> DeviceDescriptor {
        DeviceDescriptor {
            id: DeviceId::new("d"),
            name: "d".into(),
            kind,
            color_temperature_range_k: range,
            exposes_xy,
        }
    }

    #[test]
    fn extended_color_light_gets_everything() {
        let caps = Capabilities::from_descriptor(&descriptor(
            LightKind::ExtendedColor,
            Some((2200, 4000)),
            true,
        ));
        assert!(caps.on_off && caps.brightness && caps.color);
        assert_eq!(
            caps.color_temperature,
            Some(KelvinRange {
                min_k: 2200,
                max_k: 4000
            })
        );
    }

    #[test]
    fn white_spectrum_light_exposing_xy_gets_no_color() {
        // Cas réel des KAJPLATS blanches : type « Color Temperature Light » + attributs XY.
        let caps = Capabilities::from_descriptor(&descriptor(
            LightKind::ColorTemperature,
            Some((2200, 4000)),
            true,
        ));
        assert!(!caps.color, "XY seul ne doit pas activer la couleur");
        assert!(caps.color_temperature.is_some());
        assert!(caps.brightness);
    }

    #[test]
    fn extended_color_without_xy_attributes_gets_no_color() {
        let caps = Capabilities::from_descriptor(&descriptor(
            LightKind::ExtendedColor,
            Some((2200, 4000)),
            false,
        ));
        assert!(!caps.color);
    }

    #[test]
    fn color_temperature_requires_a_declared_range() {
        let caps =
            Capabilities::from_descriptor(&descriptor(LightKind::ColorTemperature, None, false));
        assert!(caps.color_temperature.is_none());
    }

    #[test]
    fn on_off_light_has_no_dimming() {
        let caps =
            Capabilities::from_descriptor(&descriptor(LightKind::OnOff, Some((2200, 4000)), true));
        assert!(caps.on_off);
        assert!(!caps.brightness && !caps.color && caps.color_temperature.is_none());
    }

    #[test]
    fn kelvin_range_bounds_are_inclusive() {
        let r = KelvinRange {
            min_k: 2200,
            max_k: 4000,
        };
        assert!(r.contains(2200) && r.contains(4000));
        assert!(!r.contains(2199) && !r.contains(4001));
    }
}
