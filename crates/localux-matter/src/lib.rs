//! Interface entre le domaine Localux et un contrôleur Matter.
//!
//! Le reste de l'application ne parle qu'à [`MatterBackend`]. Implémentations : `SimBackend`
//! (développement sans matériel) et, avec la feature `matter`, `MatterRustBackend` (bibliothèque
//! `matter-controller` dans le processus). Le repli prévu reste un adaptateur WebSocket
//! vers `matterjs-server`, derrière la même interface.

#[cfg(feature = "matter")]
mod accessory;
#[cfg(feature = "matter")]
mod controller;
pub mod convert;
mod files;
pub mod press;
pub mod redact;
mod sim;

use async_trait::async_trait;
use localux_domain::{
    AccessoryEvent, AccessorySnapshot, Availability, DeviceEvent, DeviceId, DeviceSnapshot,
    LightCommand,
};
use tokio::sync::broadcast;

pub use files::write_atomic;
pub use sim::SimBackend;

#[cfg(feature = "ble")]
pub use controller::commission_ble_thread;
#[cfg(feature = "matter")]
pub use controller::{ControllerError, MatterRustBackend, StartUpPolicy, open_controller};

#[derive(Debug, Clone, thiserror::Error, serde::Serialize, serde::Deserialize)]
#[serde(tag = "code", content = "detail", rename_all = "snake_case")]
pub enum BackendError {
    #[error("appareil inconnu : {0}")]
    UnknownDevice(DeviceId),
    #[error("appareil {id} indisponible ({availability:?})")]
    Unavailable {
        id: DeviceId,
        availability: Availability,
    },
    #[error("commande refusée par l'appareil : {0}")]
    Rejected(String),
    #[error("file de commandes pleine : réessayer plus tard")]
    Busy,
    #[error("commande expirée : aucun nouvel envoi")]
    Expired,
    #[error("identifiant de commande déjà utilisé avec un autre contenu")]
    Conflict,
    #[error("commande remplacée par une extinction plus récente")]
    Superseded,
    #[error("journal de commandes indisponible")]
    Journal,
}

#[async_trait]
pub trait MatterBackend: Send + Sync + 'static {
    /// Liste les appareils connus avec leur état courant.
    async fn devices(&self) -> Result<Vec<DeviceSnapshot>, BackendError>;

    async fn device(&self, id: &DeviceId) -> Result<DeviceSnapshot, BackendError>;

    /// Applique une commande élémentaire. Une commande que l'appareil ne supporte pas
    /// est refusée avec [`BackendError::Rejected`], jamais émulée.
    async fn apply(
        &self,
        id: &DeviceId,
        command: LightCommand,
    ) -> Result<DeviceSnapshot, BackendError>;

    /// Diagnostic : attributs relus à l'instant sur l'appareil (nom, valeur brute), sans passer
    /// par l'état signalé. Vide si le backend n'a rien à relire.
    async fn inspect(&self, _id: &DeviceId) -> Result<Vec<(String, String)>, BackendError> {
        Ok(Vec::new())
    }

    /// Un lot conserve l'ordre de ses instructions. Le répartiteur le sérialise entièrement
    /// par appareil, pour éviter l'entrelacement d'une scène et d'une commande manuelle.
    async fn apply_batch(
        &self,
        id: &DeviceId,
        commands: Vec<LightCommand>,
    ) -> Result<DeviceSnapshot, BackendError> {
        let mut snapshot = self.device(id).await?;
        for command in commands {
            snapshot = self.apply(id, command).await?;
        }
        Ok(snapshot)
    }

    /// État rapporté par l'appareil. Le simulateur possède déjà cet état ; le contrôleur réel
    /// effectue une lecture Matter, distincte de l'accusé de réception d'une commande.
    async fn refresh(&self, id: &DeviceId) -> Result<DeviceSnapshot, BackendError> {
        self.device(id).await
    }

    /// Flux des changements d'état et de disponibilité.
    fn subscribe(&self) -> broadcast::Receiver<DeviceEvent>;

    /// Boutons et capteurs connus. Sans implémentation par défaut, comme le flux ci-dessous : un
    /// relais qui les oublierait les ferait disparaître sans erreur.
    async fn accessories(&self) -> Result<Vec<AccessorySnapshot>, BackendError>;

    /// Flux des appuis, des mesures et de la disponibilité des accessoires.
    fn subscribe_accessories(&self) -> broadcast::Receiver<AccessoryEvent>;
}
