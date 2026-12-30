//! Heure murale et état de synchronisation, injectables pour les tests.

use std::path::Path;

use jiff::Timestamp;

pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Timestamp;

    /// L'heure système est-elle fiable ? Un réveil n'est déclenché qu'à cette condition :
    /// le Pi n'a pas d'horloge matérielle et peut démarrer avec une heure fausse.
    fn synchronized(&self) -> bool;
}

/// Fichier créé par `systemd-timesyncd` à chaque synchronisation réussie depuis le démarrage.
const TIMESYNC_FLAG: &str = "/run/systemd/timesync/synchronized";

pub struct SystemClock {
    require_sync: bool,
}

impl SystemClock {
    /// `require_sync` : exiger la preuve de synchronisation de `systemd-timesyncd` (Linux).
    pub fn new(require_sync: bool) -> Self {
        Self { require_sync }
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn synchronized(&self) -> bool {
        !self.require_sync || !cfg!(target_os = "linux") || Path::new(TIMESYNC_FLAG).exists()
    }
}

/// Horloge de test : un instant de départ qui avance avec le temps (éventuellement suspendu)
/// de Tokio.
pub struct TestClock {
    base: Timestamp,
    origin: tokio::time::Instant,
    synchronized: bool,
}

impl TestClock {
    pub fn new(base: Timestamp) -> Self {
        Self {
            base,
            origin: tokio::time::Instant::now(),
            synchronized: true,
        }
    }

    pub fn unsynchronized(base: Timestamp) -> Self {
        Self {
            synchronized: false,
            ..Self::new(base)
        }
    }
}

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        let elapsed = jiff::SignedDuration::try_from(self.origin.elapsed()).unwrap_or_default();
        self.base.saturating_add(elapsed).unwrap_or(self.base)
    }

    fn synchronized(&self) -> bool {
        self.synchronized
    }
}
