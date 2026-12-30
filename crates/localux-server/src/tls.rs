//! Autorité de certification locale et certificat du serveur.
//!
//! La CA est limitée par contraintes de noms (`.local`, `localhost`, `home.arpa` et
//! adresses IP privées) : même si sa clé fuitait, elle ne pourrait pas usurper un site
//! public. Le téléphone installe `ca.crt` ; seul le certificat du serveur en découle.

use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration as StdDuration;

use anyhow::{Context, Result, bail};
use axum_server::tls_rustls::RustlsConfig;
use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    NameConstraints, SanType,
};
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};

const CA_VALIDITY_DAYS: i64 = 3650;
const SERVER_VALIDITY_DAYS: i64 = 397;
const RENEW_BEFORE_DAYS: i64 = 30;
/// 2026-01-01T00:00:00Z : une horloge antérieure (Pi sans RTC non synchronisé) produirait des certificats invalides.
const MIN_SANE_UNIX_TIME: i64 = 1_767_225_600;
const PERMITTED_DNS: [&str; 3] = ["local", "localhost", "home.arpa"];

/// Noms toujours présents dans le certificat du serveur.
const DEFAULT_SANS: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

pub struct TlsMaterial {
    pub ca_cert_pem: String,
    pub server_cert_pem: String,
    pub server_key_pem: String,
    /// Noms et adresses effectivement présents dans le certificat du serveur.
    pub sans: Vec<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct ServerMeta {
    sans: Vec<String>,
    not_after_unix: i64,
}

/// Crée la CA et le certificat serveur s'ils manquent, ou les renouvelle si la liste de
/// noms a changé ou si l'échéance approche. Idempotent.
pub fn ensure_tls(dir: &Path, extra_sans: &[String]) -> Result<TlsMaterial> {
    fs::create_dir_all(dir).with_context(|| format!("création de {}", dir.display()))?;
    let now = OffsetDateTime::now_utc();
    if now.unix_timestamp() < MIN_SANE_UNIX_TIME {
        bail!(
            "l'horloge système indique {now} : synchronisez l'heure avant de générer des certificats"
        );
    }

    let sans = normalize_sans(extra_sans)?;

    let ca_cert_path = dir.join("ca.crt");
    let ca_key_path = dir.join("ca.key");
    let (ca_cert_pem, ca_key) = if ca_cert_path.exists() && ca_key_path.exists() {
        let cert = fs::read_to_string(&ca_cert_path)?;
        let key = KeyPair::from_pem(&fs::read_to_string(&ca_key_path)?)
            .context("clé de la CA illisible")?;
        (cert, key)
    } else {
        let (cert, key) = create_ca(now)?;
        write_file(&ca_key_path, &key.serialize_pem(), true)?;
        write_file(&ca_cert_path, &cert, false)?;
        tracing::info!(path = %ca_cert_path.display(), "autorité de certification locale créée");
        (cert, key)
    };

    let cert_path = dir.join("server.crt");
    let key_path = dir.join("server.key");
    let meta_path = dir.join("server.meta.json");
    if let (Ok(cert), Ok(key), Ok(meta)) = (
        fs::read_to_string(&cert_path),
        fs::read_to_string(&key_path),
        fs::read_to_string(&meta_path),
    ) && let Ok(meta) = serde_json::from_str::<ServerMeta>(&meta)
        && meta.sans == sans
        && meta.not_after_unix - now.unix_timestamp() > RENEW_BEFORE_DAYS * 86_400
    {
        return Ok(TlsMaterial {
            ca_cert_pem,
            server_cert_pem: cert,
            server_key_pem: key,
            sans,
        });
    }

    let issuer =
        Issuer::from_ca_cert_pem(&ca_cert_pem, ca_key).context("certificat de la CA illisible")?;
    let (server_cert_pem, server_key_pem, not_after) = issue_server(&issuer, &sans, now)?;
    // `server.meta.json` valide la paire : retiré d'abord, réécrit en dernier. Une coupure entre les
    // deux fait réémettre le certificat au démarrage suivant, jamais servir une paire dépareillée.
    if let Err(e) = fs::remove_file(&meta_path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(e).with_context(|| format!("suppression de {}", meta_path.display()));
    }
    write_file(&cert_path, &server_cert_pem, false)?;
    write_file(&key_path, &server_key_pem, true)?;
    let meta = ServerMeta {
        sans: sans.clone(),
        not_after_unix: not_after.unix_timestamp(),
    };
    write_file(&meta_path, &serde_json::to_string_pretty(&meta)?, false)?;
    tracing::info!(?sans, "certificat du serveur émis");

    Ok(TlsMaterial {
        ca_cert_pem,
        server_cert_pem,
        server_key_pem,
        sans,
    })
}

/// Réémet le certificat quand les noms voulus changent (adresse obtenue en DHCP, Wi-Fi connecté
/// après le démarrage, Pi déplacé) ou que l'échéance approche, puis le recharge sans couper le
/// service. La CA ne change pas : le téléphone n'a rien à réinstaller.
pub async fn keep_certificate_fresh<F>(
    config: RustlsConfig,
    dir: PathBuf,
    mut current_cert_pem: String,
    every: StdDuration,
    wanted_names: F,
) where
    F: Fn() -> Vec<String> + Send + 'static,
{
    let mut ticker = tokio::time::interval(every);
    ticker.tick().await; // le premier passage est immédiat : le certificat vient d'être chargé
    loop {
        ticker.tick().await;
        let names = wanted_names();
        let dir = dir.clone();
        let material = match tokio::task::spawn_blocking(move || ensure_tls(&dir, &names)).await {
            Ok(Ok(material)) => material,
            Ok(Err(error)) => {
                tracing::warn!(%error, "renouvellement du certificat impossible");
                continue;
            }
            Err(error) => {
                tracing::warn!(%error, "renouvellement du certificat interrompu");
                continue;
            }
        };
        if material.server_cert_pem == current_cert_pem {
            continue;
        }
        match config
            .reload_from_pem(
                material.server_cert_pem.clone().into_bytes(),
                material.server_key_pem.into_bytes(),
            )
            .await
        {
            Ok(()) => {
                tracing::info!(sans = ?material.sans, "certificat du serveur rechargé");
                current_cert_pem = material.server_cert_pem;
            }
            Err(error) => tracing::warn!(%error, "rechargement du certificat impossible"),
        }
    }
}

fn create_ca(now: OffsetDateTime) -> Result<(String, KeyPair)> {
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Localux Local CA");
    dn.push(DnType::OrganizationName, "Localux");
    params.distinguished_name = dn;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.not_before = now - Duration::days(1);
    params.not_after = now + Duration::days(CA_VALIDITY_DAYS);
    params.name_constraints = Some(NameConstraints {
        permitted_subtrees: permitted_subtrees(),
        excluded_subtrees: Vec::new(),
    });
    let cert = params.self_signed(&key)?;
    Ok((cert.pem(), key))
}

fn permitted_subtrees() -> Vec<GeneralSubtree> {
    let mut trees: Vec<GeneralSubtree> = PERMITTED_DNS
        .iter()
        .map(|d| GeneralSubtree::DnsName((*d).to_string()))
        .collect();
    let v4 = |a: [u8; 4], prefix: u32| {
        let mask = (!0u32).checked_shl(32 - prefix).unwrap_or(0).to_be_bytes();
        GeneralSubtree::IpAddress(CidrSubnet::V4(a, mask))
    };
    trees.extend([
        v4([127, 0, 0, 0], 8),
        v4([10, 0, 0, 0], 8),
        v4([172, 16, 0, 0], 12),
        v4([192, 168, 0, 0], 16),
        v4([169, 254, 0, 0], 16),
    ]);
    let v6 = |first: u16, prefix: u32| {
        let mut addr = [0u8; 16];
        addr[..2].copy_from_slice(&first.to_be_bytes());
        let mask = (!0u128)
            .checked_shl(128 - prefix)
            .unwrap_or(0)
            .to_be_bytes();
        GeneralSubtree::IpAddress(CidrSubnet::V6(addr, mask))
    };
    trees.extend([
        GeneralSubtree::IpAddress(CidrSubnet::V6(
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
            [0xff; 16],
        )),
        v6(0xfe80, 10), // lien local
        v6(0xfc00, 7),  // adresses locales uniques
    ]);
    trees
}

fn issue_server(
    issuer: &Issuer<'_, KeyPair>,
    sans: &[String],
    now: OffsetDateTime,
) -> Result<(String, String, OffsetDateTime)> {
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Localux");
    params.distinguished_name = dn;
    params.subject_alt_names = sans
        .iter()
        .map(|s| match IpAddr::from_str(s) {
            Ok(ip) => Ok(SanType::IpAddress(ip)),
            Err(_) => Ok(SanType::DnsName(s.clone().try_into()?)),
        })
        .collect::<Result<_, rcgen::Error>>()?;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.not_before = now - Duration::days(1);
    params.not_after = now + Duration::days(SERVER_VALIDITY_DAYS);
    let not_after = params.not_after;
    let cert = params.signed_by(&key, issuer)?;
    Ok((cert.pem(), key.serialize_pem(), not_after))
}

/// Ajoute les noms par défaut, vérifie qu'ils sont couverts par les contraintes de la CA,
/// supprime les doublons et trie (pour comparer à la liste enregistrée).
fn normalize_sans(extra: &[String]) -> Result<Vec<String>> {
    let mut all: Vec<String> = DEFAULT_SANS.iter().map(|s| (*s).to_string()).collect();
    all.extend(
        extra
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty()),
    );
    all.sort();
    all.dedup();
    for name in &all {
        match IpAddr::from_str(name) {
            Ok(ip) if !ip_is_permitted(ip) => {
                bail!("l'adresse {ip} n'est pas privée : la CA locale refuse de la certifier")
            }
            Ok(_) => {}
            Err(_) if !dns_is_permitted(name) => bail!(
                "le nom « {name} » n'est pas couvert par la CA locale (autorisés : *.local, localhost, *.home.arpa)"
            ),
            Err(_) => {}
        }
    }
    Ok(all)
}

fn dns_is_permitted(name: &str) -> bool {
    PERMITTED_DNS.iter().any(|d| {
        name == *d
            || name
                .strip_suffix(d)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn ip_is_permitted(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || first & 0xffc0 == 0xfe80 || first & 0xfe00 == 0xfc00
        }
    }
}

fn write_file(path: &Path, contents: &str, secret: bool) -> Result<()> {
    localux_matter::write_atomic(path, contents.as_bytes(), secret)
        .with_context(|| format!("écriture de {}", path.display()))
}

/// Écrit un fichier secret lisible par son seul propriétaire (Unix). Sous Windows, les
/// droits du dossier de données s'appliquent.
pub fn write_secret(path: &Path, contents: &str) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("écriture de {}", path.display()))?;
        file.write_all(contents.as_bytes())?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, contents).with_context(|| format!("écriture de {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_names_must_fall_under_permitted_domains() {
        assert!(dns_is_permitted("localux.local"));
        assert!(dns_is_permitted("localhost"));
        assert!(dns_is_permitted("box.home.arpa"));
        assert!(!dns_is_permitted("example.com"));
        assert!(
            !dns_is_permitted("evil-local"),
            "le suffixe doit être un domaine entier"
        );
        assert!(!dns_is_permitted("notlocal"));
    }

    #[test]
    fn only_private_ips_are_permitted() {
        assert!(ip_is_permitted("192.168.1.20".parse().unwrap()));
        assert!(ip_is_permitted("10.1.2.3".parse().unwrap()));
        assert!(ip_is_permitted("172.20.0.1".parse().unwrap()));
        assert!(ip_is_permitted("fe80::1".parse().unwrap()));
        assert!(ip_is_permitted("fd12::1".parse().unwrap()));
        assert!(!ip_is_permitted("8.8.8.8".parse().unwrap()));
        assert!(!ip_is_permitted("172.32.0.1".parse().unwrap()));
        assert!(!ip_is_permitted("2001:db8::1".parse().unwrap()));
    }

    /// Vérifie une chaîne comme le fait un client : racine = CA locale, nom demandé = `name`.
    fn verifies(ca_pem: &str, leaf_pem: &str, name: &str) -> bool {
        use std::sync::Arc;

        use rustls::RootCertStore;
        use rustls::client::WebPkiServerVerifier;
        use rustls::client::danger::ServerCertVerifier;
        use rustls::pki_types::pem::PemObject;
        use rustls::pki_types::{CertificateDer, ServerName, UnixTime};

        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_slice(ca_pem.as_bytes()).unwrap())
            .unwrap();
        let verifier = WebPkiServerVerifier::builder(Arc::new(roots))
            .build()
            .unwrap();
        let leaf = CertificateDer::from_pem_slice(leaf_pem.as_bytes()).unwrap();
        let server_name = ServerName::try_from(name.to_string()).unwrap();
        verifier
            .verify_server_cert(&leaf, &[], &server_name, &[], UnixTime::now())
            .is_ok()
    }

    #[test]
    fn ca_name_constraints_are_enforced_by_a_verifier() {
        let now = OffsetDateTime::now_utc();
        let (ca_pem, ca_key) = create_ca(now).unwrap();
        let issuer = Issuer::from_ca_cert_pem(&ca_pem, ca_key).unwrap();

        // Contrôle positif : un nom autorisé est accepté.
        let (ok_pem, _, _) = issue_server(
            &issuer,
            &["localux.local".into(), "192.168.1.50".into()],
            now,
        )
        .unwrap();
        assert!(verifies(&ca_pem, &ok_pem, "localux.local"));
        assert!(verifies(&ca_pem, &ok_pem, "192.168.1.50"));

        // La même CA, forcée à certifier des noms publics (contournement de `normalize_sans`),
        // produit des certificats que le vérificateur doit refuser.
        let (bad_dns, _, _) = issue_server(&issuer, &["example.com".into()], now).unwrap();
        assert!(
            !verifies(&ca_pem, &bad_dns, "example.com"),
            "la CA ne doit pas pouvoir certifier un domaine public"
        );
        let (bad_ip, _, _) = issue_server(&issuer, &["8.8.8.8".into()], now).unwrap();
        assert!(
            !verifies(&ca_pem, &bad_ip, "8.8.8.8"),
            "la CA ne doit pas pouvoir certifier une IP publique"
        );
    }

    #[test]
    fn sans_are_normalized_and_validated() {
        let sans = normalize_sans(&[
            "Localux.LOCAL".into(),
            "localux.local".into(),
            "192.168.1.5".into(),
        ])
        .unwrap();
        assert_eq!(
            sans,
            vec![
                "127.0.0.1",
                "192.168.1.5",
                "::1",
                "localhost",
                "localux.local"
            ]
        );
        assert!(normalize_sans(&["example.com".into()]).is_err());
        assert!(normalize_sans(&["8.8.8.8".into()]).is_err());
    }
}
