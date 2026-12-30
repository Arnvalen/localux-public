//! Tests TLS : génération de la CA locale, renouvellement, et vraie poignée de main
//! vérifiée par rustls contre cette CA (noms DNS, IP et contraintes comprises).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum_server::Handle;
use axum_server::tls_rustls::RustlsConfig;
use localux_matter::SimBackend;
use localux_server::app::{AppState, router};
use localux_server::tls::{TlsMaterial, ensure_tls, keep_certificate_fresh};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

fn install_provider() {
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("localux-tls-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

async fn start_server(material: &TlsMaterial) -> (SocketAddr, Handle<SocketAddr>) {
    let config = RustlsConfig::from_pem(
        material.server_cert_pem.clone().into_bytes(),
        material.server_key_pem.clone().into_bytes(),
    )
    .await
    .unwrap();
    serve_with(config).await
}

async fn serve_with(config: RustlsConfig) -> (SocketAddr, Handle<SocketAddr>) {
    install_provider();
    let handle = Handle::new();
    let app = router(AppState::simulated(Arc::new(SimBackend::kajplats_pair()), None).await);
    let server = axum_server::bind_rustls("127.0.0.1:0".parse().unwrap(), config)
        .handle(handle.clone())
        .serve(app.into_make_service());
    tokio::spawn(server);
    let addr = handle.listening().await.expect("le serveur doit écouter");
    (addr, handle)
}

fn client(trusted_ca_pem: Option<&str>) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    if let Some(pem) = trusted_ca_pem {
        roots
            .add(CertificateDer::from_pem_slice(pem.as_bytes()).unwrap())
            .unwrap();
    }
    TlsConnector::from(Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ))
}

async fn https_get_health(
    connector: &TlsConnector,
    addr: SocketAddr,
    name: ServerName<'static>,
) -> std::io::Result<String> {
    let tcp = TcpStream::connect(addr).await?;
    let mut tls = connector.connect(name, tcp).await?;
    tls.write_all(b"GET /api/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut response = String::new();
    // Une fermeture TLS abrupte après la réponse n'est pas une erreur pour ce test.
    let _ = tls.read_to_string(&mut response).await;
    Ok(response)
}

#[tokio::test]
async fn ensure_tls_creates_then_reuses_then_renews_on_name_change() {
    install_provider();
    let dir = scratch_dir("reuse");
    let first = ensure_tls(&dir, &["localux.local".into()]).unwrap();
    for file in [
        "ca.crt",
        "ca.key",
        "server.crt",
        "server.key",
        "server.meta.json",
    ] {
        assert!(dir.join(file).exists(), "{file} manquant");
    }

    let second = ensure_tls(&dir, &["localux.local".into()]).unwrap();
    assert_eq!(first.ca_cert_pem, second.ca_cert_pem);
    assert_eq!(
        first.server_cert_pem, second.server_cert_pem,
        "certificat réutilisé si rien ne change"
    );

    let third = ensure_tls(&dir, &["localux.local".into(), "192.168.1.50".into()]).unwrap();
    assert_eq!(
        first.ca_cert_pem, third.ca_cert_pem,
        "la CA ne change pas : le téléphone n'a rien à réinstaller"
    );
    assert_ne!(
        first.server_cert_pem, third.server_cert_pem,
        "nouveau certificat pour les nouveaux noms"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn names_outside_the_ca_constraints_are_refused() {
    let dir = scratch_dir("refuse");
    assert!(ensure_tls(&dir, &["example.com".into()]).is_err());
    assert!(ensure_tls(&dir, &["8.8.8.8".into()]).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn handshake_succeeds_for_dns_and_ip_names_when_the_ca_is_trusted() {
    let dir = scratch_dir("handshake");
    let material = ensure_tls(&dir, &["localux.local".into(), "192.168.1.50".into()]).unwrap();
    let (addr, handle) = start_server(&material).await;
    let connector = client(Some(&material.ca_cert_pem));

    for name in [
        ServerName::try_from("localhost").unwrap(),
        ServerName::try_from("localux.local").unwrap(),
        ServerName::try_from("127.0.0.1").unwrap(),
        ServerName::try_from("192.168.1.50").unwrap(),
    ] {
        let response = https_get_health(&connector, addr, name.to_owned())
            .await
            .unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("\"status\":\"ok\""), "{response}");
    }
    handle.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn handshake_fails_for_unknown_name_or_untrusted_ca() {
    let dir = scratch_dir("reject");
    let material = ensure_tls(&dir, &["localux.local".into()]).unwrap();
    let (addr, handle) = start_server(&material).await;

    // Nom absent du certificat.
    let trusted = client(Some(&material.ca_cert_pem));
    let wrong_name = https_get_health(
        &trusted,
        addr,
        ServerName::try_from("autre.local").unwrap().to_owned(),
    )
    .await;
    assert!(
        wrong_name.is_err(),
        "un nom absent des SAN doit être refusé"
    );

    // CA non installée sur le client : c'est le cas d'un téléphone avant l'installation du certificat.
    let untrusted = client(None);
    let no_ca = https_get_health(
        &untrusted,
        addr,
        ServerName::try_from("localhost").unwrap().to_owned(),
    )
    .await;
    assert!(no_ca.is_err(), "sans la CA, la connexion doit être refusée");

    handle.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn certificate_is_reloaded_without_restart_when_the_wanted_names_change() {
    install_provider();
    let dir = scratch_dir("hot-reload");
    let names = Arc::new(Mutex::new(vec!["localux.local".to_string()]));
    let material = ensure_tls(&dir, &names.lock().unwrap()).unwrap();
    let config = RustlsConfig::from_pem(
        material.server_cert_pem.clone().into_bytes(),
        material.server_key_pem.clone().into_bytes(),
    )
    .await
    .unwrap();
    let (addr, handle) = serve_with(config.clone()).await;
    let connector = client(Some(&material.ca_cert_pem));
    let new_ip = || ServerName::try_from("192.168.1.60").unwrap().to_owned();

    assert!(
        https_get_health(&connector, addr, new_ip()).await.is_err(),
        "l'adresse n'est pas encore dans le certificat"
    );

    // Le Pi obtient une nouvelle adresse (déménagement, Wi-Fi connecté après le démarrage).
    tokio::spawn(keep_certificate_fresh(
        config,
        dir.clone(),
        material.server_cert_pem.clone(),
        Duration::from_millis(50),
        {
            let names = Arc::clone(&names);
            move || names.lock().unwrap().clone()
        },
    ));
    names.lock().unwrap().push("192.168.1.60".to_string());

    let mut reloaded = false;
    for _ in 0..100 {
        if https_get_health(&connector, addr, new_ip()).await.is_ok() {
            reloaded = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        reloaded,
        "le certificat doit couvrir la nouvelle adresse sans redémarrer le serveur"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("ca.crt")).unwrap(),
        material.ca_cert_pem,
        "la CA ne change pas : le téléphone n'a rien à réinstaller"
    );
    let still_ok = https_get_health(
        &connector,
        addr,
        ServerName::try_from("localux.local").unwrap().to_owned(),
    )
    .await;
    assert!(still_ok.is_ok(), "les anciens noms restent valables");

    handle.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
