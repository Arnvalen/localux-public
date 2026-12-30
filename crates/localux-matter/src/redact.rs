//! Masquage des identifiants de fabric dans les messages du contrôleur Matter (règle des secrets).
//!
//! Les erreurs de `matter-controller` citent le nom d'instance opérationnel d'un appareil,
//! « <fabric compressée>-<nœud> » (2 × 16 chiffres hexadécimaux), ceux des autres annonces mDNS vues,
//! le sous-type `_I<fabric compressée>` ou l'identifiant de fabric (`0x` suivi de 16 chiffres). Toute
//! suite d'au moins 16 chiffres hexadécimaux est donc remplacée par [`MASK`] avant d'être écrite
//! dans un journal ou renvoyée par l'API. Les identifiants Localux (`matter-2`) et les adresses IPv6
//! (groupes de 4 chiffres au plus) restent lisibles.

use std::fmt::Display;

/// Texte mis à la place d'un identifiant masqué.
pub const MASK: &str = "[masqué]";

/// Longueur à partir de laquelle une suite de chiffres hexadécimaux est masquée.
const MIN_HEX_RUN: usize = 16;

/// Texte de `value` (une erreur, en général) sans identifiant de fabric.
pub fn redacted(value: impl Display) -> String {
    redact_text(&value.to_string())
}

/// `text` sans identifiant de fabric : chaque suite d'au moins 16 chiffres hexadécimaux est masquée.
pub fn redact_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    for c in text.chars() {
        if c.is_ascii_hexdigit() {
            run.push(c);
            continue;
        }
        flush(&mut out, &mut run);
        out.push(c);
    }
    flush(&mut out, &mut run);
    out
}

fn flush(out: &mut String, run: &mut String) {
    if run.len() >= MIN_HEX_RUN {
        out.push_str(MASK);
    } else {
        out.push_str(run);
    }
    run.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    // Valeurs fictives, de la forme de celles du contrôleur.
    const INSTANCE: &str = "0123456789ABCDEF-0000000000000003";

    #[test]
    fn the_operational_instance_name_is_masked() {
        let error = format!(
            "connect to node 3 failed: driver error: device discovery failed: operational node {INSTANCE} not found via mDNS"
        );
        let text = redact_text(&error);
        assert_eq!(
            text,
            "connect to node 3 failed: driver error: device discovery failed: operational node [masqué]-[masqué] not found via mDNS"
        );
    }

    #[test]
    fn other_forms_of_the_fabric_are_masked() {
        let text = redact_text(
            "fabric 0x00000000000000a1 already exists; saw 0123456789abcdef-00000000000000b2 in _I0123456789ABCDEF._sub._matter._tcp",
        );
        assert!(!text.contains("0123456789"), "{text}");
        assert!(!text.contains("00000000000000"), "{text}");
        assert_eq!(text.matches(MASK).count(), 4, "{text}");
    }

    #[test]
    fn ordinary_messages_are_unchanged() {
        for message in [
            "appareil matter-2 indisponible (Disconnected)",
            "connect to [fd12:3456:789a:1:abcd:ef01:2345:6789]:5540 timed out after 30000 ms",
            "commande refusée par l'appareil : UnsupportedCommand",
            "deadbeef cafe 123456789012345",
        ] {
            assert_eq!(redact_text(message), message);
        }
    }

    #[test]
    fn redacted_accepts_any_error() {
        let error = std::io::Error::other(format!("node {INSTANCE}"));
        assert_eq!(redacted(&error), "node [masqué]-[masqué]");
    }
}
