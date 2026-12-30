use std::fs;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum_server::Handle;
use axum_server::tls_rustls::RustlsConfig;
use clap::Parser;
use localux_matter::SimBackend;
use localux_server::app::{AppState, Services, router};
use localux_server::clock::SystemClock;
use localux_server::config::{
    BackendKind, Cli, Command, LogFormat, MatterCommand, ServeArgs, TokenCommand, TokenNewArgs,
};
use localux_server::{net, tls, web};
use localux_store::Store;
use tracing_subscriber::EnvFilter;

/// Fréquence de vérification des adresses réseau et de l'échéance du certificat.
const CERTIFICATE_CHECK_EVERY: Duration = Duration::from_secs(30);

#[tokio::main]
async fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Serve(args) => serve(args).await,
        Command::Token(TokenCommand::New(args)) => new_token(&args),
        Command::DbSnapshot(args) => {
            let db = args.data_dir.join("localux.db");
            Store::snapshot(&db, &args.out)
                .with_context(|| format!("copie de {} vers {}", db.display(), args.out.display()))
        }
        Command::DbCheck(args) => {
            let db = args.data_dir.join("localux.db");
            let problems = Store::integrity(&db)
                .with_context(|| format!("vérification de {}", db.display()))?;
            if problems.is_empty() {
                println!("base intègre : {}", db.display());
                Ok(())
            } else {
                problems.iter().for_each(|p| eprintln!("{p}"));
                bail!("base abîmée : {} problème(s)", problems.len())
            }
        }
        Command::Matter(command) => matter_command(command).await,
    }
}

#[cfg(not(feature = "matter"))]
async fn matter_command(_command: MatterCommand) -> Result<()> {
    bail!("binaire compilé sans le backend Matter (feature `matter`)")
}

#[cfg(feature = "matter")]
async fn matter_command(command: MatterCommand) -> Result<()> {
    init_logging(LogFormat::Text);
    match command {
        MatterCommand::List(args) => {
            let controller = localux_matter::open_controller(&args.dir).await?;
            for node in controller.nodes().await? {
                println!(
                    "matter-{} : VID {:?}, PID {:?}, libellé {:?}",
                    node.node_id, node.vendor_id, node.product_id, node.label
                );
            }
            Ok(())
        }
        MatterCommand::Commission(args) => commission(args).await,
    }
}

#[cfg(all(feature = "matter", not(feature = "ble")))]
async fn commission(_args: localux_server::config::MatterCommissionArgs) -> Result<()> {
    bail!("binaire compilé sans l'appairage BLE (feature `ble`)")
}

#[cfg(feature = "ble")]
async fn commission(args: localux_server::config::MatterCommissionArgs) -> Result<()> {
    let code = std::env::var("MATTER_CODE").context("variable MATTER_CODE absente")?;
    let out = std::process::Command::new("ot-ctl")
        .args(["dataset", "active", "-x"])
        .output()
        .context("ot-ctl introuvable (OTBR installé ? lancer en root)")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let hex = text.lines().next().unwrap_or("").trim();
    let dataset = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("zz"), 16))
        .collect::<Result<Vec<u8>, _>>()
        .ok()
        .filter(|d| !d.is_empty())
        .context("jeu de données Thread illisible : le réseau Thread est-il formé ?")?;
    let dir = &args.dir.dir;
    println!(
        "jeu de données Thread lu ({} octets, non affiché) ; appairage…",
        dataset.len()
    );
    let started = std::time::Instant::now();
    let node = localux_matter::commission_ble_thread(dir, code.trim(), dataset, args.label).await?;
    println!(
        "appareil appairé en {} s : matter-{} (VID {:?}, PID {:?})",
        started.elapsed().as_secs(),
        node.node_id,
        node.vendor_id,
        node.product_id
    );
    give_back_to_dir_owner(dir)
}

/// L'appairage tourne en root : le magasin doit rester lisible par le compte du service.
#[cfg(all(feature = "ble", unix))]
fn give_back_to_dir_owner(dir: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let owner = fs::metadata(dir)?;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_file() {
            std::os::unix::fs::chown(&path, Some(owner.uid()), Some(owner.gid()))
                .with_context(|| format!("chown {}", path.display()))?;
        }
    }
    Ok(())
}

#[cfg(all(feature = "ble", not(unix)))]
fn give_back_to_dir_owner(_dir: &std::path::Path) -> Result<()> {
    Ok(())
}

fn init_logging(format: LogFormat) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    // Couleurs seulement dans un terminal : journald les afficherait comme des codes d'échappement.
    let ansi = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(ansi);
    match format {
        LogFormat::Text => builder.init(),
        LogFormat::Json => builder.json().init(),
    }
}

fn new_token(args: &TokenNewArgs) -> Result<()> {
    if args.file.exists() && !args.force {
        bail!(
            "{} existe déjà (utilisez --force pour le remplacer)",
            args.file.display()
        );
    }
    if let Some(parent) = args.file.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("aléa système indisponible : {e}"))?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    tls::write_secret(&args.file, &token)?;
    println!("Jeton écrit dans {}", args.file.display());
    println!("À saisir une fois dans l'interface web :");
    println!("{token}");
    Ok(())
}

async fn serve(args: ServeArgs) -> Result<()> {
    init_logging(args.log_format);
    rustls::crypto::ring::default_provider()
        .install_default()
        .map_err(|_| anyhow::anyhow!("fournisseur cryptographique déjà installé"))?;

    let token = match &args.token_file {
        Some(path) => {
            let raw = fs::read_to_string(path)
                .with_context(|| format!("lecture du jeton {}", path.display()))?;
            let token = raw.trim().to_string();
            if token.len() < 32 {
                bail!(
                    "le jeton de {} est trop court (32 caractères minimum)",
                    path.display()
                );
            }
            Some(token)
        }
        None => None,
    };
    if !args.https_addr.ip().is_loopback() && token.is_none() {
        bail!(
            "écoute sur {} sans jeton d'accès : générez-en un avec `localux token new` puis passez --token-file",
            args.https_addr
        );
    }

    let tls_dir = args.data_dir.join("tls");
    let names = net::certificate_names(&args.sans, args.san_auto);
    let material = tls::ensure_tls(&tls_dir, &names)?;

    let time_zone = jiff::tz::TimeZone::get(&args.time_zone)
        .with_context(|| format!("fuseau horaire inconnu : {}", args.time_zone))?;
    fs::create_dir_all(&args.data_dir)
        .with_context(|| format!("création de {}", args.data_dir.display()))?;
    let db = args.data_dir.join("localux.db");
    let store = Store::open(&db).with_context(|| format!("ouverture de {}", db.display()))?;
    let services = Services {
        store: Arc::new(store),
        time_zone,
        clock: Arc::new(SystemClock::new(args.require_time_sync)),
    };
    let state = match args.backend {
        BackendKind::Sim => {
            let sim = Arc::new(SimBackend::kajplats_pair());
            AppState::start(sim.clone(), Some(sim), token, services).await
        }
        BackendKind::Matter => {
            let backend = matter_backend(&args).await?;
            AppState::start(backend, None, token, services).await
        }
    };

    let host = names
        .iter()
        .find(|s| !s.is_empty())
        .map_or("localhost", String::as_str);
    let https_url = format!("https://{host}:{}", args.https_addr.port());

    let handle = Handle::new();
    tokio::spawn(shutdown_on_signal(handle.clone()));

    let rustls = RustlsConfig::from_pem(
        material.server_cert_pem.clone().into_bytes(),
        material.server_key_pem.into_bytes(),
    )
    .await
    .context("configuration TLS invalide")?;

    let (configured, auto_ips) = (args.sans.clone(), args.san_auto);
    tokio::spawn(tls::keep_certificate_fresh(
        rustls.clone(),
        tls_dir,
        material.server_cert_pem,
        CERTIFICATE_CHECK_EVERY,
        move || net::certificate_names(&configured, auto_ips),
    ));

    tracing::info!(version = localux_server::VERSION, https = %args.https_addr, http = %args.http_addr, url = %https_url, "Localux démarre");
    tracing::info!(
        "certificat de la CA locale : http://{}/ca.crt",
        args.http_addr
    );

    let https = axum_server::bind_rustls(args.https_addr, rustls)
        .handle(handle.clone())
        .serve(router(state).into_make_service());
    let http = axum_server::bind(args.http_addr).handle(handle).serve(
        web::ca_router(
            material.ca_cert_pem,
            host.to_owned(),
            args.https_addr.port(),
        )
        .into_make_service(),
    );

    tokio::try_join!(https, http)?;
    tracing::info!("Localux arrêté");
    Ok(())
}

#[cfg(feature = "matter")]
async fn matter_backend(args: &ServeArgs) -> Result<Arc<dyn localux_matter::MatterBackend>> {
    use localux_matter::{MatterRustBackend, StartUpPolicy};
    use localux_server::config::StartUpArg;
    let dir = args
        .matter_dir
        .clone()
        .unwrap_or_else(|| args.data_dir.join("matter"));
    let startup = match args.matter_startup {
        StartUpArg::Keep => StartUpPolicy::Keep,
        StartUpArg::Off => StartUpPolicy::Off,
        StartUpArg::On => StartUpPolicy::On,
        StartUpArg::Previous => StartUpPolicy::Previous,
    };
    Ok(Arc::new(MatterRustBackend::open(&dir, startup).await?))
}

#[cfg(not(feature = "matter"))]
async fn matter_backend(_args: &ServeArgs) -> Result<Arc<dyn localux_matter::MatterBackend>> {
    bail!("binaire compilé sans le backend Matter (feature `matter`) : LOCALUX_BACKEND=sim")
}

async fn shutdown_on_signal(handle: Handle<SocketAddr>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        } else {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    tracing::info!("arrêt demandé");
    handle.graceful_shutdown(Some(Duration::from_secs(10)));
}
