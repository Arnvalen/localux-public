//! Interface web (PWA) embarquée dans le binaire, et page de téléchargement de la CA.

use std::sync::Arc;

use axum::Router;
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, HOST};
use axum::http::{HeaderMap, HeaderName};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use crate::app::AppState;

const MANIFEST: &[u8] = include_bytes!("../../../frontend/manifest.webmanifest");

/// Suffixe des noms MagicDNS de Tailscale : l'interface est alors ouverte à distance.
const TAILNET_SUFFIX: &str = ".ts.net";

/// Noms de l'application installée depuis l'accès à distance (Android affiche `short_name`).
const REMOTE_NAME: &str = "Localux à distance";
const REMOTE_SHORT_NAME: &str = "Localux distant";

const X_FORWARDED_HOST: HeaderName = HeaderName::from_static("x-forwarded-host");

/// Fichiers de l'interface, embarqués dans le binaire : (chemin, type, contenu).
const ASSETS: &[(&str, &str, &[u8])] = &[
    (
        "/commands.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../frontend/commands.js"),
    ),
    (
        "/index.html",
        "text/html; charset=utf-8",
        include_bytes!("../../../frontend/index.html"),
    ),
    (
        "/app.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../frontend/app.js"),
    ),
    (
        "/state.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../frontend/state.js"),
    ),
    (
        "/ui.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../frontend/ui.js"),
    ),
    (
        "/color.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../frontend/color.js"),
    ),
    (
        "/scenes.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../frontend/scenes.js"),
    ),
    (
        "/alarms.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../frontend/alarms.js"),
    ),
    (
        "/curfews.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../frontend/curfews.js"),
    ),
    (
        "/presence.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../frontend/presence.js"),
    ),
    (
        "/accessories.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../frontend/accessories.js"),
    ),
    (
        "/style.css",
        "text/css; charset=utf-8",
        include_bytes!("../../../frontend/style.css"),
    ),
    (
        "/sw.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../frontend/sw.js"),
    ),
    (
        "/icon-192.png",
        "image/png",
        include_bytes!("../../../frontend/icon-192.png"),
    ),
    (
        "/icon-512.png",
        "image/png",
        include_bytes!("../../../frontend/icon-512.png"),
    ),
    // Raccourcis de l'icône (manifeste).
    (
        "/shortcut-off-96.png",
        "image/png",
        include_bytes!("../../../frontend/shortcut-off-96.png"),
    ),
    (
        "/shortcut-off-192.png",
        "image/png",
        include_bytes!("../../../frontend/shortcut-off-192.png"),
    ),
    (
        "/shortcut-on-96.png",
        "image/png",
        include_bytes!("../../../frontend/shortcut-on-96.png"),
    ),
    (
        "/shortcut-on-192.png",
        "image/png",
        include_bytes!("../../../frontend/shortcut-on-192.png"),
    ),
];

fn asset(content_type: &'static str, cache: &'static str, body: impl IntoResponse) -> Response {
    ([(CONTENT_TYPE, content_type), (CACHE_CONTROL, cache)], body).into_response()
}

/// Routes de l'interface. Les ressources sont revalidées à chaque ouverture (les icônes sont
/// gardées un jour) : le service worker se charge du fonctionnement hors ligne.
pub fn router() -> Router<AppState> {
    let mut router = Router::new();
    for &(path, content_type, body) in ASSETS {
        let cache = if content_type.starts_with("image/") {
            "public, max-age=86400"
        } else {
            "no-cache"
        };
        let handler = move || async move { asset(content_type, cache, body) };
        router = router.route(path, get(handler));
        if path == "/index.html" {
            router = router.route("/", get(handler));
        }
    }
    router.route(
        "/manifest.webmanifest",
        get(|headers: HeaderMap| async move {
            asset(
                "application/manifest+json",
                "no-cache",
                manifest_for(&headers),
            )
        }),
    )
}

/// Manifeste de la PWA. Ouverte par le nom Tailscale du Pi, l'application installée porte un autre
/// nom que celle du réseau local : les deux icônes du téléphone restent distinctes.
fn manifest_for(headers: &HeaderMap) -> Vec<u8> {
    if !opened_through_tailnet(headers) {
        return MANIFEST.to_vec();
    }
    let Ok(mut manifest) = serde_json::from_slice::<serde_json::Value>(MANIFEST) else {
        return MANIFEST.to_vec();
    };
    manifest["name"] = REMOTE_NAME.into();
    manifest["short_name"] = REMOTE_SHORT_NAME.into();
    serde_json::to_vec_pretty(&manifest).unwrap_or_else(|_| MANIFEST.to_vec())
}

/// Vrai si la page est ouverte par un nom Tailscale (`*.ts.net`). `tailscale serve` relaie la
/// requête : le nom d'origine est dans `Host` ou dans `X-Forwarded-Host`. Le seul effet est le nom
/// de l'application installée : un en-tête forgé ne donne aucun droit.
fn opened_through_tailnet(headers: &HeaderMap) -> bool {
    [HOST, X_FORWARDED_HOST].iter().any(|header| {
        headers
            .get(header)
            .and_then(|v| v.to_str().ok())
            .and_then(host_without_port)
            .is_some_and(|name| name.to_ascii_lowercase().ends_with(TAILNET_SUFFIX))
    })
}

#[derive(Clone)]
struct CaPage {
    ca_pem: Arc<str>,
    default_host: Arc<str>,
    https_port: u16,
}

/// Petit serveur HTTP (sans TLS) dont le seul rôle est de distribuer la CA publique au
/// téléphone. Il ne sert aucune donnée de l'application.
///
/// Le lien vers l'interface HTTPS reprend le nom ou l'adresse utilisé pour ouvrir cette page (en-tête
/// `Host`), pour rester valable quand le Pi change de réseau ; à défaut, `default_host`.
pub fn ca_router(ca_pem: String, default_host: String, https_port: u16) -> Router {
    let page = CaPage {
        ca_pem: ca_pem.into(),
        default_host: default_host.into(),
        https_port,
    };
    Router::new()
        .route(
            "/ca.crt",
            get(
                |axum::extract::State(p): axum::extract::State<CaPage>| async move {
                    (
                        [
                            (CONTENT_TYPE, "application/x-x509-ca-cert"),
                            (
                                CONTENT_DISPOSITION,
                                "attachment; filename=\"localux-ca.crt\"",
                            ),
                        ],
                        p.ca_pem.to_string(),
                    )
                },
            ),
        )
        .route(
            "/",
            get(
                |axum::extract::State(p): axum::extract::State<CaPage>,
                 headers: HeaderMap| async move {
                    let host = headers
                        .get(HOST)
                        .and_then(|v| v.to_str().ok())
                        .and_then(host_without_port)
                        .unwrap_or(&p.default_host);
                    asset(
                        "text/html; charset=utf-8",
                        "no-cache",
                        ca_landing(&format!("https://{host}:{}", p.https_port)),
                    )
                },
            ),
        )
        .with_state(page)
}

fn ca_landing(https_url: &str) -> String {
    let url = html_escape(https_url);
    format!(
        "<!doctype html><html lang=\"fr\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>Localux — certificat</title>\
         <body style=\"font-family:system-ui;max-width:32rem;margin:2rem auto;padding:0 1rem\">\
         <h1>Localux</h1>\
         <p>1. Téléchargez le <a href=\"/ca.crt\">certificat de l'autorité locale</a> et installez-le \
         (Paramètres → Sécurité → Chiffrement et identifiants → Installer un certificat → Certificat d'AC).</p>\
         <p>2. Ouvrez ensuite <a href=\"{url}\">{url}</a>.</p></body></html>"
    )
}

/// Nom ou adresse IPv4 de l'en-tête `Host`, sans le port ; `None` si la valeur sort du cadre prudent
/// d'un nom DNS ou d'une adresse IPv4 (l'en-tête vient du client : on ne le recopie pas tel quel).
fn host_without_port(host: &str) -> Option<&str> {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        Some(_) => return None,
        None => host,
    };
    let plain = !name.is_empty()
        && name.len() <= 253
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    plain.then_some(name)
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(pairs: &[(&'static str, &'static str)]) -> serde_json::Value {
        let mut headers = HeaderMap::new();
        for &(name, value) in pairs {
            headers.insert(name, value.parse().unwrap());
        }
        serde_json::from_slice(&manifest_for(&headers)).expect("manifeste JSON")
    }

    #[test]
    fn the_remote_installation_gets_its_own_name() {
        for local in [
            &[("host", "192.168.1.121:8443")][..],
            &[("host", "localux.local:8443")],
            &[],
        ] {
            assert_eq!(manifest(local)["short_name"], "Localux", "{local:?}");
        }
        for remote in [
            &[("host", "localux.example.ts.net")][..],
            &[("host", "LOCALUX.EXAMPLE.TS.NET:443")],
            // Relayé par `tailscale serve` sans conserver `Host`.
            &[
                ("host", "127.0.0.1:8443"),
                ("x-forwarded-host", "localux.example.ts.net"),
            ],
        ] {
            let m = manifest(remote);
            assert_eq!(m["short_name"], REMOTE_SHORT_NAME, "{remote:?}");
            assert_eq!(m["name"], REMOTE_NAME);
            // Le reste du manifeste est inchangé.
            assert_eq!(m["start_url"], "/");
            assert_eq!(m["icons"], manifest(&[])["icons"]);
            assert_eq!(m["shortcuts"], manifest(&[])["shortcuts"]);
        }
        // Un nom qui ne fait que contenir « ts.net » n'est pas un nom Tailscale.
        assert_eq!(
            manifest(&[("host", "ts.net.example.com")])["short_name"],
            "Localux"
        );
    }

    #[test]
    fn the_icon_offers_switch_off_and_switch_on_shortcuts() {
        let m = manifest(&[]);
        let shortcuts = m["shortcuts"].as_array().expect("raccourcis");
        let urls: Vec<&str> = shortcuts.iter().filter_map(|s| s["url"].as_str()).collect();
        assert_eq!(urls, ["/?action=eteindre", "/?action=allumer"]);
        for shortcut in shortcuts {
            let icons = shortcut["icons"].as_array().unwrap();
            assert!(icons.iter().any(|i| i["sizes"] == "96x96"), "{shortcut}");
            for icon in icons {
                let src = icon["src"].as_str().unwrap();
                assert!(
                    ASSETS.iter().any(|&(path, _, _)| path == src),
                    "{src} servi"
                );
            }
        }
    }

    #[test]
    fn host_header_is_reduced_to_a_plain_name_or_ipv4() {
        assert_eq!(
            host_without_port("192.168.1.121:8080"),
            Some("192.168.1.121")
        );
        assert_eq!(
            host_without_port("localux.local:8080"),
            Some("localux.local")
        );
        assert_eq!(host_without_port("localux.local"), Some("localux.local"));
    }

    #[test]
    fn unusual_host_headers_fall_back_to_the_default() {
        for host in [
            "",
            ":8080",
            "[fe80::1]:8080",
            "fe80::1",
            "a b",
            "evil.example/<script>",
            "x\"onmouseover=\"y",
            "host:80a",
        ] {
            assert_eq!(host_without_port(host), None, "{host:?}");
        }
    }
}
