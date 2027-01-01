//! Journal borné des demandes manuelles. Un même identifiant est dédupliqué par appareil.
use localux_domain::{DeviceId, DeviceSnapshot, LightCommand};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{Result, Store};

pub use localux_domain::CommandPhase;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredCommand {
    pub id: i64,
    pub device: DeviceId,
    #[serde(skip_serializing)]
    pub request_key: Option<String>,
    #[serde(skip_serializing)]
    pub commands: Vec<LightCommand>,
    pub phase: CommandPhase,
    pub created_ms: i64,
    pub expires_ms: i64,
    pub attempts: u32,
    pub error: Option<String>,
    /// État lu après l'envoi ; un accusé ne prouve jamais un effet physique.
    pub result: Option<DeviceSnapshot>,
    pub state_read: bool,
}

/// Demande à admettre, avec ce qu'elle rend caduc.
pub struct Admission<'a> {
    pub device: &'a DeviceId,
    pub key: Option<&'a str>,
    pub commands: &'a [LightCommand],
    pub now_ms: i64,
    pub expires_ms: i64,
    /// Demandes en attente entièrement remplacées.
    pub replaced: &'a [i64],
    /// Identifiants que le client a remplacés sans savoir s'ils étaient arrivés. Un identifiant
    /// encore inconnu est noté comme remplacé : s'il arrive en retard, il ne sera pas exécuté.
    pub revoked: &'a [String],
}

impl StoredCommand {
    /// Identifiant révoqué avant l'arrivée de sa demande.
    pub fn is_revoked(&self) -> bool {
        self.phase == CommandPhase::Superseded && self.commands.is_empty()
    }
}

const COLUMNS: &str = "id, device, request_key, payload, phase, created_ms, expires_ms, attempts, error, result, state_read";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredCommand> {
    fn json<T: serde::de::DeserializeOwned>(s: String, col: usize) -> rusqlite::Result<T> {
        serde_json::from_str(&s).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(e))
        })
    }
    Ok(StoredCommand {
        id: r.get(0)?,
        device: DeviceId::new(r.get::<_, String>(1)?),
        request_key: r.get(2)?,
        commands: json(r.get(3)?, 3)?,
        phase: json(r.get(4)?, 4)?,
        created_ms: r.get(5)?,
        expires_ms: r.get(6)?,
        attempts: r.get(7)?,
        error: r.get(8)?,
        result: r
            .get::<_, Option<String>>(9)?
            .map(|v| json(v, 9))
            .transpose()?,
        state_read: r.get(10)?,
    })
}

impl Store {
    pub fn last_command(&self, device: &DeviceId) -> Result<Option<StoredCommand>> {
        Ok(self
            .lock()
            .query_row(
                &format!("SELECT {COLUMNS} FROM commands WHERE device=?1 ORDER BY id DESC LIMIT 1"),
                [device.as_str()],
                row,
            )
            .optional()?)
    }
    pub fn command(&self, id: i64) -> Result<Option<StoredCommand>> {
        Ok(self
            .lock()
            .query_row(
                &format!("SELECT {COLUMNS} FROM commands WHERE id=?1"),
                [id],
                row,
            )
            .optional()?)
    }

    pub fn command_by_key(&self, device: &DeviceId, key: &str) -> Result<Option<StoredCommand>> {
        Ok(self
            .lock()
            .query_row(
                &format!("SELECT {COLUMNS} FROM commands WHERE device=?1 AND request_key=?2"),
                params![device.as_str(), key],
                row,
            )
            .optional()?)
    }

    /// Admission simple : (commande, nouvelle). Une réponse perdue peut être redemandée.
    pub fn enqueue_command(
        &self,
        device: &DeviceId,
        key: Option<&str>,
        commands: &[LightCommand],
        now_ms: i64,
        expires_ms: i64,
    ) -> Result<(StoredCommand, bool)> {
        self.admit_command(&Admission {
            device,
            key,
            commands,
            now_ms,
            expires_ms,
            replaced: &[],
            revoked: &[],
        })
    }

    /// Transaction d'admission : la nouvelle demande est écrite, celles qu'elle remplace sont
    /// closes, tout ou rien. Un arrêt brutal ne peut donc pas faire revivre une demande remplacée.
    pub fn admit_command(&self, new: &Admission<'_>) -> Result<(StoredCommand, bool)> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        if let Some(key) = new.key {
            let existing = tx
                .query_row(
                    &format!("SELECT {COLUMNS} FROM commands WHERE device=?1 AND request_key=?2"),
                    params![new.device.as_str(), key],
                    row,
                )
                .optional()?;
            if let Some(existing) = existing {
                return Ok((existing, false));
            }
        }
        // 256 résultats terminés conservés. Les demandes en attente ne sont jamais purgées.
        tx.execute("DELETE FROM commands WHERE id IN (SELECT id FROM commands WHERE phase IN ('\"acknowledged\"','\"failed\"','\"expired\"','\"superseded\"') ORDER BY id DESC LIMIT -1 OFFSET 256)", [])?;
        let superseded = serde_json::to_string(&CommandPhase::Superseded)?;
        for id in new.replaced {
            tx.execute(
                "UPDATE commands SET phase=?2 WHERE id=?1",
                params![id, superseded],
            )?;
        }
        for key in new.revoked {
            tx.execute("INSERT INTO commands(device,request_key,payload,phase,created_ms,expires_ms) SELECT ?1,?2,'[]',?3,?4,?4 WHERE NOT EXISTS (SELECT 1 FROM commands WHERE device=?1 AND request_key=?2)", params![new.device.as_str(), key, superseded, new.now_ms])?;
        }
        tx.execute("INSERT INTO commands(device,request_key,payload,phase,created_ms,expires_ms) VALUES (?1,?2,?3,?4,?5,?6)", params![new.device.as_str(), new.key, serde_json::to_string(new.commands)?, serde_json::to_string(&CommandPhase::Queued)?, new.now_ms, new.expires_ms])?;
        let record = tx.query_row(
            &format!("SELECT {COLUMNS} FROM commands WHERE id=?1"),
            [tx.last_insert_rowid()],
            row,
        )?;
        tx.commit()?;
        Ok((record, true))
    }

    pub fn update_command(
        &self,
        id: i64,
        phase: CommandPhase,
        attempts: u32,
        error: Option<&str>,
        result: Option<&DeviceSnapshot>,
        state_read: bool,
    ) -> Result<()> {
        self.lock().execute(
            "UPDATE commands SET phase=?2,attempts=?3,error=?4,result=?5,state_read=?6 WHERE id=?1",
            params![
                id,
                serde_json::to_string(&phase)?,
                attempts,
                error,
                result.map(serde_json::to_string).transpose()?,
                state_read
            ],
        )?;
        Ok(())
    }

    /// Demandes encore en attente. Une ligne illisible (abîmée, ou écrite par une version plus
    /// récente) est écartée : la laisser faire échouer la lecture bloquerait toutes les lampes.
    /// Elle passe à l'état `failed`, avec un lot vide pour redevenir lisible ailleurs.
    pub fn take_pending_commands(&self) -> Result<Vec<StoredCommand>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM commands WHERE phase IN ('\"queued\"','\"sending\"','\"retrying\"') ORDER BY id"))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, row(r))))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut pending = Vec::new();
        for (id, record) in rows {
            match record {
                Ok(record) => pending.push(record),
                Err(e) => {
                    tracing::warn!(id, error = %e, "commande en attente illisible : écartée");
                    conn.execute(
                        "UPDATE commands SET device=CAST(device AS TEXT), request_key=NULL, payload='[]', phase=?2, created_ms=CAST(created_ms AS INTEGER), expires_ms=CAST(expires_ms AS INTEGER), attempts=0, error=NULL, result=NULL, state_read=0 WHERE id=?1",
                        params![id, serde_json::to_string(&CommandPhase::Failed)?],
                    )?;
                }
            }
        }
        Ok(pending)
    }

    #[cfg(test)]
    fn pending_commands(&self) -> Result<Vec<StoredCommand>> {
        let conn = self.lock();
        Ok(conn.prepare(&format!("SELECT {COLUMNS} FROM commands WHERE phase IN ('\"queued\"','\"sending\"','\"retrying\"') ORDER BY id"))?.query_map([], row)?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn recent_commands(&self) -> Result<Vec<StoredCommand>> {
        let conn = self.lock();
        Ok(conn
            .prepare(&format!(
                "SELECT {COLUMNS} FROM commands ORDER BY id DESC LIMIT 100"
            ))?
            .query_map([], row)?
            .collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_one_migrates_without_losing_rooms() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute("INSERT INTO rooms(id,name) VALUES(1,'Avant')", [])
            .unwrap();
        let store = Store::init(conn).unwrap();
        assert_eq!(store.room(1).unwrap().unwrap().name, "Avant");
        assert!(store.pending_commands().unwrap().is_empty());
        let (record, fresh) = store
            .enqueue_command(
                &DeviceId::new("sim-e14"),
                Some("new"),
                &[LightCommand::SetOn(false)],
                1,
                10,
            )
            .unwrap();
        assert!(fresh);
        assert_eq!(record.commands, vec![LightCommand::SetOn(false)]);
    }

    #[test]
    fn an_unreadable_pending_command_is_set_aside_alone() {
        let store = Store::open_in_memory().unwrap();
        let device = DeviceId::new("sim-e14");
        let ids: Vec<i64> = ["a", "b", "c"]
            .iter()
            .map(|key| {
                store
                    .enqueue_command(&device, Some(key), &[LightCommand::SetOn(true)], 1, 10)
                    .unwrap()
                    .0
                    .id
            })
            .collect();
        for (id, payload) in [(ids[0], r#"[{"type":"futur"}]"#), (ids[2], "tronqu")] {
            store
                .lock()
                .execute(
                    "UPDATE commands SET payload=?2 WHERE id=?1",
                    params![id, payload],
                )
                .unwrap();
        }
        let pending = store.take_pending_commands().unwrap();
        assert_eq!(pending.iter().map(|c| c.id).collect::<Vec<_>>(), [ids[1]]);
        // Les lignes écartées redeviennent lisibles : l'historique et l'état de la lampe aussi.
        assert_eq!(store.recent_commands().unwrap().len(), 3);
        let last = store.last_command(&device).unwrap().unwrap();
        assert_eq!((last.id, last.phase), (ids[2], CommandPhase::Failed));
    }

    #[test]
    fn an_admission_closes_what_it_replaces_and_marks_unknown_keys() {
        let store = Store::open_in_memory().unwrap();
        let device = DeviceId::new("sim-e14");
        let on = [LightCommand::SetOn(true)];
        let old = store
            .enqueue_command(&device, Some("old"), &on, 1, 10)
            .unwrap()
            .0;
        let off = [LightCommand::SetOn(false)];
        let revoked = ["old".to_string(), "late".to_string()];
        let admission = Admission {
            device: &device,
            key: Some("off"),
            commands: &off,
            now_ms: 2,
            expires_ms: 12,
            replaced: &[old.id],
            revoked: &revoked,
        };
        let (new, fresh) = store.admit_command(&admission).unwrap();
        assert!(fresh);
        let by_key = |key| store.command_by_key(&device, key).unwrap().unwrap();
        // Une demande déjà connue garde son contenu ; un identifiant inconnu est noté à l'avance.
        let old = by_key("old");
        assert_eq!(
            (old.phase, old.is_revoked()),
            (CommandPhase::Superseded, false)
        );
        assert!(by_key("late").is_revoked());
        let pending: Vec<i64> = store
            .pending_commands()
            .unwrap()
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(pending, [new.id]);
        // La dernière demande connue de la lampe reste la vraie.
        assert_eq!(store.last_command(&device).unwrap().unwrap().id, new.id);
        // Redemandée, l'admission ne change plus rien.
        let (again, fresh) = store.admit_command(&admission).unwrap();
        assert_eq!((again.id, fresh), (new.id, false));
    }
}
