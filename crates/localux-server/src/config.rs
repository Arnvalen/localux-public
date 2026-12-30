//! Configuration en ligne de commande. Chaque option peut aussi venir d'une variable
//! d'environnement `LOCALUX_*`, pratique avec un `EnvironmentFile` systemd.
//! Le jeton d'accès n'est jamais lu depuis l'environnement : uniquement depuis un fichier.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(name = "localux", version = crate::VERSION, about = "Passerelle domotique locale")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Démarre le service (API HTTPS + interface web).
    Serve(ServeArgs),
    /// Gère le jeton d'accès à l'API.
    #[command(subcommand)]
    Token(TokenCommand),
    /// Copie cohérente de la base, service en marche (sauvegarde). À lancer avec l'utilisateur du
    /// service, pour que les fichiers du journal WAL gardent leur propriétaire.
    DbSnapshot(DbSnapshotArgs),
    /// Vérifie l'intégrité de la base, service en marche (après une coupure de courant, par exemple).
    /// Code de sortie 1 si la base est abîmée.
    DbCheck(DbCheckArgs),
    /// Appareils Matter (binaire compilé avec la feature `matter`). Service arrêté : un seul
    /// contrôleur par identité opérationnelle.
    #[command(subcommand)]
    Matter(MatterCommand),
}

#[derive(Subcommand)]
pub enum MatterCommand {
    /// Appaire un appareil Matter-over-Thread par BLE (en root). Code d'appairage dans la variable
    /// MATTER_CODE, jamais en argument ; jeu de données Thread lu par `ot-ctl dataset active -x`.
    Commission(MatterCommissionArgs),
    /// Liste les appareils appairés.
    List(MatterDirArgs),
}

#[derive(Args)]
pub struct MatterDirArgs {
    /// Dossier du contrôleur Matter (magasin, certificats racines).
    #[arg(
        long,
        env = "LOCALUX_MATTER_DIR",
        default_value = "/var/lib/localux/matter"
    )]
    pub dir: PathBuf,
}

#[derive(Args)]
pub struct MatterCommissionArgs {
    #[command(flatten)]
    pub dir: MatterDirArgs,
    /// Libellé enregistré avec l'appareil.
    #[arg(long)]
    pub label: Option<String>,
}

#[derive(Args)]
pub struct DbSnapshotArgs {
    /// Dossier des données du service (la base est `<dossier>/localux.db`).
    #[arg(long, env = "LOCALUX_DATA_DIR", default_value = "data")]
    pub data_dir: PathBuf,
    /// Fichier à créer ; il ne doit pas exister.
    #[arg(long)]
    pub out: PathBuf,
}

#[derive(Args)]
pub struct DbCheckArgs {
    /// Dossier des données du service (la base est `<dossier>/localux.db`).
    #[arg(long, env = "LOCALUX_DATA_DIR", default_value = "data")]
    pub data_dir: PathBuf,
}

#[derive(Subcommand)]
pub enum TokenCommand {
    /// Génère un nouveau jeton, l'écrit dans un fichier (droits 0600 sous Unix) et l'affiche une fois.
    New(TokenNewArgs),
}

#[derive(Args)]
pub struct TokenNewArgs {
    #[arg(long, env = "LOCALUX_TOKEN_FILE", default_value = "data/token")]
    pub file: PathBuf,
    /// Remplace un jeton existant.
    #[arg(long)]
    pub force: bool,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum BackendKind {
    /// Ampoules simulées (aucun matériel).
    Sim,
    /// Contrôleur Matter réel (matter-controller), binaire compilé avec la feature `matter`.
    Matter,
}

/// Comportement imposé aux lampes au retour du courant (`StartUpOnOff`).
#[derive(Clone, Copy, ValueEnum)]
pub enum StartUpArg {
    /// Ne rien changer au réglage des lampes.
    Keep,
    /// Rester éteinte.
    Off,
    /// S'allumer.
    On,
    /// Reprendre l'état d'avant la coupure.
    Previous,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum LogFormat {
    Text,
    Json,
}

#[derive(Args)]
pub struct ServeArgs {
    /// Dossier des données (certificats, jeton, base).
    #[arg(long, env = "LOCALUX_DATA_DIR", default_value = "data")]
    pub data_dir: PathBuf,
    /// Adresse d'écoute HTTPS.
    #[arg(long, env = "LOCALUX_HTTPS_ADDR", default_value = "127.0.0.1:8443")]
    pub https_addr: SocketAddr,
    /// Adresse d'écoute HTTP, réservée au téléchargement du certificat de la CA locale.
    #[arg(long, env = "LOCALUX_HTTP_ADDR", default_value = "127.0.0.1:8080")]
    pub http_addr: SocketAddr,
    /// Nom ou adresse IP à inscrire dans le certificat (répétable, ou séparé par des virgules).
    #[arg(long = "san", env = "LOCALUX_SAN", value_delimiter = ',')]
    pub sans: Vec<String>,
    /// Ajoute aussi au certificat les adresses IPv4 privées des interfaces actives (Ethernet, Wi-Fi) et
    /// les suit quand elles changent : un déménagement ou un autre bail DHCP ne casse plus l'accès par IP.
    #[arg(long, env = "LOCALUX_SAN_AUTO", action = ArgAction::Set, default_value_t = true)]
    pub san_auto: bool,
    /// Fichier contenant le jeton d'accès. Obligatoire si l'écoute HTTPS n'est pas locale.
    #[arg(long, env = "LOCALUX_TOKEN_FILE")]
    pub token_file: Option<PathBuf>,
    #[arg(long, env = "LOCALUX_BACKEND", value_enum, default_value = "sim")]
    pub backend: BackendKind,
    /// Dossier du contrôleur Matter (par défaut : `<data_dir>/matter`).
    #[arg(long, env = "LOCALUX_MATTER_DIR")]
    pub matter_dir: Option<PathBuf>,
    /// Comportement des lampes au retour du courant, appliqué à chaque appareil Matter.
    #[arg(
        long,
        env = "LOCALUX_MATTER_STARTUP",
        value_enum,
        default_value = "keep"
    )]
    pub matter_startup: StartUpArg,
    #[arg(long, env = "LOCALUX_LOG_FORMAT", value_enum, default_value = "text")]
    pub log_format: LogFormat,
    /// Fuseau horaire des réveils (nom IANA).
    #[arg(long, env = "LOCALUX_TIME_ZONE", default_value = crate::app::DEFAULT_TIME_ZONE)]
    pub time_zone: String,
    /// N'exécuter les réveils que si `systemd-timesyncd` a synchronisé l'heure (Linux) : le Pi
    /// n'a pas d'horloge matérielle.
    #[arg(long, env = "LOCALUX_REQUIRE_TIME_SYNC", action = ArgAction::Set, default_value_t = true)]
    pub require_time_sync: bool,
}
