//! Service Localux : API HTTPS, interface web embarquée, moteur de scènes et réveils.

/// Version affichée (`localux --version`, `/api/status`, Réglages) : numéro du paquet et commit Git
/// du code compilé, par exemple « 1.1.0 (a01beff) » (voir `build.rs`).
pub const VERSION: &str = env!("LOCALUX_VERSION");

pub mod accessories;
pub mod alarms;
pub mod app;
pub mod catalog;
pub mod clock;
pub mod commands;
pub mod config;
pub mod engine;
pub mod net;
pub mod notice;
pub mod presence;
pub mod proc;
pub mod tls;
pub mod web;
