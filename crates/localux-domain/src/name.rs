/// Longueur maximale d'un nom affiché (pièce, scène, réveil, appareil), en caractères.
pub const MAX_NAME_CHARS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("nom invalide : 1 à {MAX_NAME_CHARS} caractères, sans caractère de contrôle")]
pub struct NameError;

/// Nom débarrassé de ses espaces de bord, refusé s'il est vide, trop long ou s'il contient
/// un caractère de contrôle.
pub fn normalize_name(raw: &str) -> Result<String, NameError> {
    let name = raw.trim();
    let chars = name.chars().count();
    if chars == 0 || chars > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(NameError);
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(normalize_name("  Salon ").unwrap(), "Salon");
        assert_eq!(normalize_name("Chambre d'été").unwrap(), "Chambre d'été");
        assert_eq!(
            normalize_name("é".repeat(MAX_NAME_CHARS).as_str())
                .unwrap()
                .chars()
                .count(),
            MAX_NAME_CHARS
        );
        for bad in ["", "   ", "a\nb", "x\u{7}"] {
            assert_eq!(normalize_name(bad), Err(NameError), "{bad:?}");
        }
        assert_eq!(
            normalize_name(&"a".repeat(MAX_NAME_CHARS + 1)),
            Err(NameError)
        );
    }
}
