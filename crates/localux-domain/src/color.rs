use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ColorError {
    #[error("coordonnées de chromaticité hors de [0, 1]")]
    OutOfRange,
}

/// Couleur par coordonnées de chromaticité CIE 1931 (x, y), comme les clusters Matter.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ColorXy {
    pub x: f32,
    pub y: f32,
}

impl ColorXy {
    /// Point blanc D65 (sRGB).
    pub const D65: ColorXy = ColorXy {
        x: 0.3127,
        y: 0.3290,
    };

    pub fn new(x: f32, y: f32) -> Result<Self, ColorError> {
        let valid = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        if valid(x) && valid(y) && x + y <= 1.0 {
            Ok(Self { x, y })
        } else {
            Err(ColorError::OutOfRange)
        }
    }

    /// Convertit une couleur sRGB (0–255 par canal) en chromaticité xy.
    /// Le noir n'a pas de chromaticité : on renvoie le point blanc D65.
    pub fn from_srgb(r: u8, g: u8, b: u8) -> Self {
        fn linear(c: u8) -> f32 {
            let c = f32::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        let (r, g, b) = (linear(r), linear(g), linear(b));
        let x = 0.4124 * r + 0.3576 * g + 0.1805 * b;
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let z = 0.0193 * r + 0.1192 * g + 0.9505 * b;
        let sum = x + y + z;
        if sum <= f32::EPSILON {
            Self::D65
        } else {
            Self {
                x: x / sum,
                y: y / sum,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: ColorXy, x: f32, y: f32) -> bool {
        (a.x - x).abs() < 0.005 && (a.y - y).abs() < 0.005
    }

    #[test]
    fn srgb_primaries_match_the_standard() {
        assert!(close(ColorXy::from_srgb(255, 0, 0), 0.640, 0.330));
        assert!(close(ColorXy::from_srgb(0, 255, 0), 0.300, 0.600));
        assert!(close(ColorXy::from_srgb(0, 0, 255), 0.150, 0.060));
    }

    #[test]
    fn white_and_black_map_to_d65() {
        assert!(close(ColorXy::from_srgb(255, 255, 255), 0.3127, 0.3290));
        assert_eq!(ColorXy::from_srgb(0, 0, 0), ColorXy::D65);
    }

    #[test]
    fn invalid_chromaticity_is_rejected() {
        assert!(ColorXy::new(0.5, 0.5).is_ok());
        assert_eq!(ColorXy::new(1.2, 0.1), Err(ColorError::OutOfRange));
        assert_eq!(ColorXy::new(0.7, 0.7), Err(ColorError::OutOfRange));
        assert_eq!(ColorXy::new(f32::NAN, 0.1), Err(ColorError::OutOfRange));
    }
}
