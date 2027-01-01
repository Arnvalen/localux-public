//! Persistance de Localux dans SQLite.
//!
//! Journal WAL et synchronisation FULL : une commande manuelle acceptée est enregistrée avant
//! l'envoi réseau. Les étapes de scène ne sont pas journalisées individuellement.
//!
//! Les définitions de scènes, de réveils et de couvre-feux sont de petits documents JSON : le
//! format compact est celui du domaine, validé avant d'arriver ici.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use localux_domain::{
    AlarmDefinition, AlarmId, CurfewDefinition, CurfewId, DeviceId, Room, RoomId, SceneDefinition,
    SceneId,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

mod accessories;
mod commands;
mod presence;
pub use accessories::Measurement;
pub use commands::{Admission, CommandPhase, StoredCommand};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("base de données : {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("document illisible en base : {0}")]
    Json(#[from] serde_json::Error),
    #[error("pièce inconnue : {0}")]
    UnknownRoom(RoomId),
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Migrations successives ; `PRAGMA user_version` donne le nombre déjà appliqué. Une version
/// précédente du service ignore les tables ajoutées après elle (retour arrière possible). Les
/// numéros sont définitifs : une base déjà passée par une migration ne la rejoue jamais.
const MIGRATIONS: &[&str] = &[
    r"
    CREATE TABLE rooms (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL
    );
    CREATE TABLE room_devices (
        device_id TEXT PRIMARY KEY,
        room_id INTEGER NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
        position INTEGER NOT NULL
    );
    CREATE TABLE device_names (
        device_id TEXT PRIMARY KEY,
        name TEXT NOT NULL
    );
    CREATE TABLE scenes (
        id INTEGER PRIMARY KEY,
        room_id INTEGER REFERENCES rooms(id) ON DELETE CASCADE,
        definition TEXT NOT NULL
    );
    CREATE TABLE alarms (
        id INTEGER PRIMARY KEY,
        definition TEXT NOT NULL,
        last_fired_ms INTEGER
    );
    CREATE TABLE runs (
        id INTEGER PRIMARY KEY,
        source TEXT NOT NULL,
        origin_ms INTEGER NOT NULL,
        devices TEXT NOT NULL
    );
",
    // 2 : journal des commandes manuelles (transport des commandes).
    r"
    CREATE TABLE commands (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        device TEXT NOT NULL,
        request_key TEXT,
        payload TEXT NOT NULL,
        phase TEXT NOT NULL,
        created_ms INTEGER NOT NULL,
        expires_ms INTEGER NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0,
        error TEXT,
        result TEXT,
        state_read INTEGER NOT NULL DEFAULT 0,
        UNIQUE(device, request_key)
    );
    CREATE INDEX commands_pending ON commands(phase, id);
    CREATE INDEX commands_device ON commands(device, id DESC);
",
    // 3 : couvre-feux.
    r"
    CREATE TABLE curfews (
        id INTEGER PRIMARY KEY,
        definition TEXT NOT NULL,
        last_fired_ms INTEGER
    );
",
    // 4 : actions des boutons et mesures des capteurs. Supprimer une pièce ou une scène
    // supprime les actions qui la visent : un appui ne change jamais de sens tout seul.
    r"
    CREATE TABLE button_actions (
        device_id TEXT NOT NULL,
        button INTEGER NOT NULL,
        press TEXT NOT NULL,
        action TEXT NOT NULL,
        room_id INTEGER REFERENCES rooms(id) ON DELETE CASCADE,
        scene_id INTEGER REFERENCES scenes(id) ON DELETE CASCADE,
        PRIMARY KEY (device_id, button, press)
    );
    CREATE TABLE measurements (
        device_id TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        co2_ppm REAL,
        pm25_ugm3 REAL,
        temperature_c REAL,
        humidity_pct REAL,
        PRIMARY KEY (device_id, at_ms)
    ) WITHOUT ROWID;
",
    // 5 : extinction au départ, un seul réglage.
    r"
    CREATE TABLE presence (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        definition TEXT NOT NULL
    );
",
];

#[derive(Debug, Clone, PartialEq)]
pub struct StoredScene {
    pub id: SceneId,
    pub definition: SceneDefinition,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredAlarm {
    pub id: AlarmId,
    pub definition: AlarmDefinition,
    /// Début (ms Unix) de la dernière occurrence déclenchée, pour ne jamais la rejouer.
    pub last_fired_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredCurfew {
    pub id: CurfewId,
    pub definition: CurfewDefinition,
    /// Heure (ms Unix) de la dernière extinction faite ou écartée, pour ne jamais la refaire.
    pub last_fired_ms: Option<i64>,
}

/// Exécution en cours conservée pour la reprise après redémarrage. `source` est un document
/// JSON propre au moteur.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredRun {
    pub id: i64,
    pub source: String,
    /// Instant d'activation (ms Unix).
    pub origin_ms: i64,
    pub devices: Vec<DeviceId>,
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let applied: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        for (version, sql) in (1_i64..).zip(MIGRATIONS).skip_while(|(v, _)| *v <= applied) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Copie cohérente de la base `db` dans `out` (fichier neuf), service en marche : `VACUUM INTO`
    /// lit un instantané pendant que l'autre processus continue d'écrire (journal WAL). Aucune
    /// migration n'est appliquée à la base d'origine.
    pub fn snapshot(db: &Path, out: &Path) -> Result<()> {
        Self::open_existing(db)?.execute("VACUUM INTO ?1", params![out.to_string_lossy()])?;
        Ok(())
    }

    /// Vérification complète de la base `db` (`PRAGMA integrity_check`), service en marche : liste
    /// des problèmes, vide si la base est saine. Après une coupure de courant, par exemple.
    pub fn integrity(db: &Path) -> Result<Vec<String>> {
        let conn = Self::open_existing(db)?;
        let rows = conn
            .prepare("PRAGMA integrity_check")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows.into_iter().filter(|r| r != "ok").collect())
    }

    /// Ouvre une base existante sans la créer ni la migrer.
    fn open_existing(db: &Path) -> Result<Connection> {
        let conn = Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(conn)
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // Une panique pendant une requête n'empêche pas les suivantes.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ------------------------------------------------------------------ pièces

    pub fn rooms(&self) -> Result<Vec<Room>> {
        let conn = self.lock();
        let mut rooms: Vec<Room> = conn
            .prepare("SELECT id, name FROM rooms ORDER BY id")?
            .query_map([], |r| {
                Ok(Room {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    devices: Vec::new(),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut stmt =
            conn.prepare("SELECT room_id, device_id FROM room_devices ORDER BY room_id, position")?;
        let members =
            stmt.query_map([], |r| Ok((r.get::<_, RoomId>(0)?, r.get::<_, String>(1)?)))?;
        for member in members {
            let (room_id, device) = member?;
            if let Some(room) = rooms.iter_mut().find(|r| r.id == room_id) {
                room.devices.push(DeviceId::new(device));
            }
        }
        Ok(rooms)
    }

    pub fn room(&self, id: RoomId) -> Result<Option<Room>> {
        Ok(self.rooms()?.into_iter().find(|r| r.id == id))
    }

    /// Crée une pièce. Un appareil déjà rangé ailleurs change de pièce.
    pub fn create_room(&self, name: &str, devices: &[DeviceId]) -> Result<Room> {
        let id = {
            let mut conn = self.lock();
            let tx = conn.transaction()?;
            tx.execute("INSERT INTO rooms (name) VALUES (?1)", [name])?;
            let id = tx.last_insert_rowid();
            set_members(&tx, id, devices)?;
            tx.commit()?;
            id
        };
        self.room(id)?.ok_or(StoreError::UnknownRoom(id))
    }

    pub fn update_room(
        &self,
        id: RoomId,
        name: &str,
        devices: &[DeviceId],
    ) -> Result<Option<Room>> {
        {
            let mut conn = self.lock();
            let tx = conn.transaction()?;
            if tx.execute(
                "UPDATE rooms SET name = ?1 WHERE id = ?2",
                params![name, id],
            )? == 0
            {
                return Ok(None);
            }
            tx.execute("DELETE FROM room_devices WHERE room_id = ?1", [id])?;
            set_members(&tx, id, devices)?;
            tx.commit()?;
        }
        self.room(id)
    }

    /// Supprime une pièce et ses scènes ; ses appareils restent connus, sans pièce. Elle est retirée
    /// des couvre-feux et de l'extinction au départ, désactivés s'ils n'ont plus de pièce.
    pub fn delete_room(&self, id: RoomId) -> Result<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        if tx.execute("DELETE FROM rooms WHERE id = ?1", [id])? == 0 {
            return Ok(false);
        }
        for curfew in curfews_in(&tx)? {
            if !curfew.definition.rooms.contains(&id) {
                continue;
            }
            let mut definition = curfew.definition;
            definition.rooms.retain(|room| *room != id);
            if definition.rooms.is_empty() {
                definition.enabled = false;
            }
            tx.execute(
                "UPDATE curfews SET definition = ?1 WHERE id = ?2",
                params![serde_json::to_string(&definition)?, curfew.id],
            )?;
        }
        presence::forget_room(&tx, id)?;
        tx.commit()?;
        Ok(true)
    }

    // ------------------------------------------------------- noms d'appareils

    pub fn device_names(&self) -> Result<HashMap<DeviceId, String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT device_id, name FROM device_names")?;
        let names = stmt
            .query_map([], |r| {
                Ok((DeviceId::new(r.get::<_, String>(0)?), r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(names)
    }

    /// Donne un nom à un appareil, ou rétablit son nom d'origine avec `None`.
    pub fn set_device_name(&self, id: &DeviceId, name: Option<&str>) -> Result<()> {
        let conn = self.lock();
        match name {
            Some(name) => conn.execute(
                "INSERT INTO device_names (device_id, name) VALUES (?1, ?2)
                 ON CONFLICT(device_id) DO UPDATE SET name = excluded.name",
                params![id.as_str(), name],
            )?,
            None => conn.execute(
                "DELETE FROM device_names WHERE device_id = ?1",
                [id.as_str()],
            )?,
        };
        Ok(())
    }

    // ----------------------------------------------------------------- scènes

    pub fn scenes(&self) -> Result<Vec<StoredScene>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT id, definition FROM scenes ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, SceneId>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (id, json) = row?;
            Ok(StoredScene {
                id,
                definition: serde_json::from_str(&json)?,
            })
        })
        .collect()
    }

    pub fn scene(&self, id: SceneId) -> Result<Option<StoredScene>> {
        let json: Option<String> = self
            .lock()
            .query_row("SELECT definition FROM scenes WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        json.map(|json| {
            Ok(StoredScene {
                id,
                definition: serde_json::from_str(&json)?,
            })
        })
        .transpose()
    }

    pub fn create_scene(&self, definition: &SceneDefinition) -> Result<StoredScene> {
        let json = serde_json::to_string(definition)?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO scenes (room_id, definition) VALUES (?1, ?2)",
            params![definition.room_id, json],
        )
        .map_err(|e| room_error(e, definition.room_id))?;
        Ok(StoredScene {
            id: conn.last_insert_rowid(),
            definition: definition.clone(),
        })
    }

    pub fn update_scene(
        &self,
        id: SceneId,
        definition: &SceneDefinition,
    ) -> Result<Option<StoredScene>> {
        let json = serde_json::to_string(definition)?;
        let changed = self
            .lock()
            .execute(
                "UPDATE scenes SET room_id = ?1, definition = ?2 WHERE id = ?3",
                params![definition.room_id, json, id],
            )
            .map_err(|e| room_error(e, definition.room_id))?;
        Ok((changed > 0).then(|| StoredScene {
            id,
            definition: definition.clone(),
        }))
    }

    pub fn delete_scene(&self, id: SceneId) -> Result<bool> {
        Ok(self
            .lock()
            .execute("DELETE FROM scenes WHERE id = ?1", [id])?
            > 0)
    }

    // ---------------------------------------------------------------- réveils

    pub fn alarms(&self) -> Result<Vec<StoredAlarm>> {
        let conn = self.lock();
        let mut stmt =
            conn.prepare("SELECT id, definition, last_fired_ms FROM alarms ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, AlarmId>(0)?, r.get::<_, String>(1)?, r.get(2)?))
        })?;
        rows.map(|row| {
            let (id, json, last_fired_ms) = row?;
            Ok(StoredAlarm {
                id,
                definition: serde_json::from_str(&json)?,
                last_fired_ms,
            })
        })
        .collect()
    }

    pub fn alarm(&self, id: AlarmId) -> Result<Option<StoredAlarm>> {
        Ok(self.alarms()?.into_iter().find(|a| a.id == id))
    }

    pub fn create_alarm(&self, definition: &AlarmDefinition) -> Result<StoredAlarm> {
        let json = serde_json::to_string(definition)?;
        let conn = self.lock();
        conn.execute("INSERT INTO alarms (definition) VALUES (?1)", [json])?;
        Ok(StoredAlarm {
            id: conn.last_insert_rowid(),
            definition: definition.clone(),
            last_fired_ms: None,
        })
    }

    /// Remplace la définition d'un réveil. L'occurrence déjà déclenchée reste mémorisée ;
    /// `fired_ms` la remplace si la nouvelle définition en déplace le début.
    pub fn update_alarm(
        &self,
        id: AlarmId,
        definition: &AlarmDefinition,
        fired_ms: Option<i64>,
    ) -> Result<Option<StoredAlarm>> {
        let json = serde_json::to_string(definition)?;
        let changed = self.lock().execute(
            "UPDATE alarms SET definition = ?1, last_fired_ms = COALESCE(?3, last_fired_ms) WHERE id = ?2",
            params![json, id, fired_ms],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.alarm(id)
    }

    pub fn delete_alarm(&self, id: AlarmId) -> Result<bool> {
        Ok(self
            .lock()
            .execute("DELETE FROM alarms WHERE id = ?1", [id])?
            > 0)
    }

    /// Mémorise l'occurrence et désactive un réveil unique sans écraser une édition concurrente.
    pub fn mark_alarm_fired(&self, alarm: &StoredAlarm, start_ms: i64) -> Result<()> {
        let before = serde_json::to_string(&alarm.definition)?;
        let mut definition = alarm.definition.clone();
        if definition.days.is_empty() {
            definition.enabled = false;
        }
        let after = serde_json::to_string(&definition)?;
        self.lock().execute(
            "UPDATE alarms SET last_fired_ms = MAX(COALESCE(last_fired_ms, ?1), ?1),
                    definition = CASE WHEN definition = ?3 THEN ?4 ELSE definition END
             WHERE id = ?2",
            params![start_ms, alarm.id, before, after],
        )?;
        Ok(())
    }

    // ------------------------------------------------------------- couvre-feux

    pub fn curfews(&self) -> Result<Vec<StoredCurfew>> {
        curfews_in(&self.lock())
    }

    pub fn curfew(&self, id: CurfewId) -> Result<Option<StoredCurfew>> {
        Ok(self.curfews()?.into_iter().find(|c| c.id == id))
    }

    /// Crée un couvre-feu. `skip_ms` : extinction déjà passée à ne pas faire (voir `update_curfew`).
    pub fn create_curfew(
        &self,
        definition: &CurfewDefinition,
        skip_ms: Option<i64>,
    ) -> Result<StoredCurfew> {
        let json = serde_json::to_string(definition)?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO curfews (definition, last_fired_ms) VALUES (?1, ?2)",
            params![json, skip_ms],
        )?;
        Ok(StoredCurfew {
            id: conn.last_insert_rowid(),
            definition: definition.clone(),
            last_fired_ms: skip_ms,
        })
    }

    /// Remplace la définition d'un couvre-feu. L'extinction déjà faite reste mémorisée ; `skip_ms`
    /// marque en plus comme faite une extinction passée, dans la même écriture : enregistrer un
    /// couvre-feu n'éteint rien tout de suite.
    pub fn update_curfew(
        &self,
        id: CurfewId,
        definition: &CurfewDefinition,
        skip_ms: Option<i64>,
    ) -> Result<Option<StoredCurfew>> {
        let json = serde_json::to_string(definition)?;
        let changed = self.lock().execute(
            "UPDATE curfews SET definition = ?1, last_fired_ms = COALESCE(?2, last_fired_ms)
             WHERE id = ?3",
            params![json, skip_ms, id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.curfew(id)
    }

    pub fn delete_curfew(&self, id: CurfewId) -> Result<bool> {
        Ok(self
            .lock()
            .execute("DELETE FROM curfews WHERE id = ?1", [id])?
            > 0)
    }

    pub fn mark_curfew_fired(&self, id: CurfewId, at_ms: i64) -> Result<()> {
        self.lock().execute(
            "UPDATE curfews SET last_fired_ms = ?1 WHERE id = ?2",
            params![at_ms, id],
        )?;
        Ok(())
    }

    // ---------------------------------------------------- exécutions en cours

    pub fn runs(&self) -> Result<Vec<StoredRun>> {
        let conn = self.lock();
        let mut stmt =
            conn.prepare("SELECT id, source, origin_ms, devices FROM runs ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (id, source, origin_ms, devices) = row?;
            let devices: Vec<String> = serde_json::from_str(&devices)?;
            Ok(StoredRun {
                id,
                source,
                origin_ms,
                devices: devices.into_iter().map(DeviceId::new).collect(),
            })
        })
        .collect()
    }

    /// Enregistre une exécution et renvoie son identifiant.
    pub fn insert_run(&self, source: &str, origin_ms: i64, devices: &[DeviceId]) -> Result<i64> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO runs (source, origin_ms, devices) VALUES (?1, ?2, ?3)",
            params![source, origin_ms, device_list(devices)?],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn update_run_devices(&self, id: i64, devices: &[DeviceId]) -> Result<()> {
        self.lock().execute(
            "UPDATE runs SET devices = ?1 WHERE id = ?2",
            params![device_list(devices)?, id],
        )?;
        Ok(())
    }

    pub fn delete_run(&self, id: i64) -> Result<()> {
        self.lock()
            .execute("DELETE FROM runs WHERE id = ?1", [id])?;
        Ok(())
    }
}

fn curfews_in(conn: &Connection) -> Result<Vec<StoredCurfew>> {
    let mut stmt = conn.prepare("SELECT id, definition, last_fired_ms FROM curfews ORDER BY id")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, CurfewId>(0)?, r.get::<_, String>(1)?, r.get(2)?))
    })?;
    rows.map(|row| {
        let (id, json, last_fired_ms) = row?;
        Ok(StoredCurfew {
            id,
            definition: serde_json::from_str(&json)?,
            last_fired_ms,
        })
    })
    .collect()
}

fn set_members(tx: &Transaction<'_>, room: RoomId, devices: &[DeviceId]) -> Result<()> {
    let mut stmt = tx.prepare(
        "INSERT INTO room_devices (device_id, room_id, position) VALUES (?1, ?2, ?3)
         ON CONFLICT(device_id) DO UPDATE SET room_id = excluded.room_id, position = excluded.position",
    )?;
    for (position, device) in (0_i64..).zip(devices) {
        stmt.execute(params![device.as_str(), room, position])?;
    }
    Ok(())
}

fn device_list(devices: &[DeviceId]) -> Result<String> {
    Ok(serde_json::to_string(
        &devices.iter().map(DeviceId::as_str).collect::<Vec<_>>(),
    )?)
}

/// Une clé étrangère violée sur `room_id` signifie une pièce inexistante.
fn room_error(e: rusqlite::Error, room: Option<RoomId>) -> StoreError {
    match (&e, room) {
        (rusqlite::Error::SqliteFailure(f, _), Some(room))
            if f.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            StoreError::UnknownRoom(room)
        }
        _ => StoreError::Sqlite(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use localux_domain::{Keyframe, SCENE_SCHEMA, Track};

    fn id(s: &str) -> DeviceId {
        DeviceId::new(s)
    }

    fn scene(name: &str, room_id: Option<RoomId>) -> SceneDefinition {
        SceneDefinition {
            schema: SCENE_SCHEMA,
            name: name.into(),
            room_id,
            fade_ms: 800,
            duration_ms: 0,
            repeat: false,
            tracks: vec![Track {
                device: id("e27"),
                keyframes: vec![Keyframe {
                    t_ms: 0,
                    brightness_pct: 80,
                    color_temperature_k: Some(2700),
                    color: None,
                }],
            }],
            editor: Some(serde_json::json!({ "palette": ["#ffaa00"] })),
        }
    }

    fn alarm() -> AlarmDefinition {
        AlarmDefinition {
            name: "Semaine".into(),
            enabled: true,
            time: "06:45".into(),
            days: vec![1, 2, 3, 4, 5],
            duration_min: 30,
            auto_off_min: None,
            devices: vec![id("e14")],
            start_brightness_pct: 1,
            end_brightness_pct: 100,
            end_color_temperature_k: None,
            sunrise_colors: true,
        }
    }

    #[test]
    fn rooms_keep_device_order_and_a_device_is_in_one_room_only() {
        let store = Store::open_in_memory().unwrap();
        let salon = store.create_room("Salon", &[id("e27"), id("e14")]).unwrap();
        assert_eq!(salon.devices, vec![id("e27"), id("e14")]);
        let chambre = store.create_room("Chambre", &[id("e14")]).unwrap();
        let rooms = store.rooms().unwrap();
        assert_eq!(rooms[0].devices, vec![id("e27")], "l'E14 a changé de pièce");
        assert_eq!(rooms[1].devices, vec![id("e14")]);
        let renamed = store
            .update_room(chambre.id, "Chambre parents", &[])
            .unwrap()
            .unwrap();
        assert_eq!(
            (renamed.name.as_str(), renamed.devices.len()),
            ("Chambre parents", 0)
        );
        assert_eq!(store.update_room(999, "x", &[]).unwrap(), None);
    }

    #[test]
    fn deleting_a_room_deletes_its_scenes_only() {
        let store = Store::open_in_memory().unwrap();
        let salon = store.create_room("Salon", &[id("e27")]).unwrap();
        store
            .create_scene(&scene("Lecture", Some(salon.id)))
            .unwrap();
        let global = store.create_scene(&scene("Partout", None)).unwrap();
        assert!(store.delete_room(salon.id).unwrap());
        let scenes = store.scenes().unwrap();
        assert_eq!(scenes.len(), 1);
        assert_eq!(scenes[0].id, global.id);
        assert!(store.rooms().unwrap().is_empty());
        assert!(!store.delete_room(salon.id).unwrap());
    }

    #[test]
    fn scene_round_trip_and_unknown_room() {
        let store = Store::open_in_memory().unwrap();
        let saved = store.create_scene(&scene("Lecture", None)).unwrap();
        assert_eq!(store.scene(saved.id).unwrap().unwrap(), saved);
        let mut changed = saved.definition.clone();
        changed.name = "Lecture douce".into();
        assert_eq!(
            store
                .update_scene(saved.id, &changed)
                .unwrap()
                .unwrap()
                .definition
                .name,
            "Lecture douce"
        );
        assert!(matches!(
            store.create_scene(&scene("x", Some(42))),
            Err(StoreError::UnknownRoom(42))
        ));
        assert!(store.delete_scene(saved.id).unwrap());
        assert_eq!(store.scene(saved.id).unwrap(), None);
    }

    #[test]
    fn device_names_can_be_set_and_reset() {
        let store = Store::open_in_memory().unwrap();
        store
            .set_device_name(&id("e14"), Some("Lampe de chevet"))
            .unwrap();
        store.set_device_name(&id("e14"), Some("Chevet")).unwrap();
        assert_eq!(store.device_names().unwrap()[&id("e14")], "Chevet");
        store.set_device_name(&id("e14"), None).unwrap();
        assert!(store.device_names().unwrap().is_empty());
    }

    #[test]
    fn alarms_remember_the_last_fired_occurrence() {
        let store = Store::open_in_memory().unwrap();
        let saved = store.create_alarm(&alarm()).unwrap();
        store.mark_alarm_fired(&saved, 1_700_000_000_000).unwrap();
        let mut definition = alarm();
        definition.enabled = false;
        let updated = store
            .update_alarm(saved.id, &definition, None)
            .unwrap()
            .unwrap();
        assert_eq!(updated.last_fired_ms, Some(1_700_000_000_000));
        assert!(!updated.definition.enabled);
        store.mark_alarm_fired(&saved, 1_700_000_000_001).unwrap();
        let updated = store.alarm(saved.id).unwrap().unwrap();
        assert_eq!(updated.last_fired_ms, Some(1_700_000_000_001));
        assert!(!updated.definition.enabled);
        assert!(store.delete_alarm(saved.id).unwrap());
        assert!(store.alarms().unwrap().is_empty());
    }

    fn curfew(rooms: Vec<RoomId>) -> CurfewDefinition {
        CurfewDefinition {
            name: "Nuit".into(),
            enabled: true,
            time: "23:00".into(),
            days: vec![1, 2, 3, 4, 5, 6, 7],
            rooms,
        }
    }

    #[test]
    fn curfews_remember_their_last_extinction() {
        let store = Store::open_in_memory().unwrap();
        let saved = store.create_curfew(&curfew(vec![1]), None).unwrap();
        assert_eq!(saved.last_fired_ms, None);
        store.mark_curfew_fired(saved.id, 1_000).unwrap();
        let mut definition = curfew(vec![1]);
        definition.enabled = false;
        let updated = store
            .update_curfew(saved.id, &definition, None)
            .unwrap()
            .unwrap();
        assert_eq!(updated.last_fired_ms, Some(1_000), "gardée sans « skip »");
        assert!(!updated.definition.enabled);
        let skipped = store
            .update_curfew(saved.id, &definition, Some(2_000))
            .unwrap()
            .unwrap();
        assert_eq!(skipped.last_fired_ms, Some(2_000));
        let other = store.create_curfew(&curfew(vec![1]), Some(3_000)).unwrap();
        assert_eq!(other.last_fired_ms, Some(3_000));
        assert_eq!(store.update_curfew(999, &definition, None).unwrap(), None);
        assert!(store.delete_curfew(saved.id).unwrap());
        assert_eq!(store.curfews().unwrap().len(), 1);
    }

    #[test]
    fn a_deleted_room_leaves_the_curfews() {
        let store = Store::open_in_memory().unwrap();
        let salon = store.create_room("Salon", &[id("e27")]).unwrap();
        let chambre = store.create_room("Chambre", &[id("e14")]).unwrap();
        let both = store
            .create_curfew(&curfew(vec![salon.id, chambre.id]), None)
            .unwrap();
        let only = store.create_curfew(&curfew(vec![salon.id]), None).unwrap();
        let other = store
            .create_curfew(&curfew(vec![chambre.id]), None)
            .unwrap();
        assert!(store.delete_room(salon.id).unwrap());
        let get = |id| store.curfew(id).unwrap().unwrap().definition;
        assert_eq!(get(both.id).rooms, vec![chambre.id]);
        assert!(get(both.id).enabled);
        assert!(get(only.id).rooms.is_empty());
        assert!(!get(only.id).enabled, "plus de pièce : désactivé");
        assert_eq!(get(other.id), other.definition, "non concerné");
    }

    #[test]
    fn an_existing_database_gains_the_curfew_table() {
        // Base en version 1, puis en version 2 (journal des commandes) : chacune reçoit les
        // migrations suivantes, couvre-feux compris.
        for applied in 1..MIGRATIONS.len() {
            let conn = Connection::open_in_memory().unwrap();
            for sql in &MIGRATIONS[..applied] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", applied as i64)
                .unwrap();
            conn.execute("INSERT INTO rooms (name) VALUES ('Salon')", [])
                .unwrap();
            let store = Store::init(conn).unwrap();
            assert_eq!(store.rooms().unwrap()[0].name, "Salon");
            let version: i64 = store
                .lock()
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap();
            assert_eq!(
                version,
                MIGRATIONS.len() as i64,
                "depuis la version {applied}"
            );
            store.create_curfew(&curfew(vec![1]), None).unwrap();
            assert_eq!(
                store.curfews().unwrap().len(),
                1,
                "depuis la version {applied}"
            );
        }
    }

    #[test]
    fn runs_are_kept_until_deleted() {
        let store = Store::open_in_memory().unwrap();
        let run = store
            .insert_run(
                r#"{"kind":"scene","scene_id":1}"#,
                1_000,
                &[id("e14"), id("e27")],
            )
            .unwrap();
        store.update_run_devices(run, &[id("e27")]).unwrap();
        let runs = store.runs().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].devices, vec![id("e27")]);
        assert_eq!(runs[0].origin_ms, 1_000);
        store.delete_run(run).unwrap();
        assert!(store.runs().unwrap().is_empty());
    }

    #[test]
    fn data_survives_reopening_the_file() {
        let dir = std::env::temp_dir().join(format!("localux-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("localux.db");
        {
            let store = Store::open(&path).unwrap();
            let room = store.create_room("Salon", &[id("e27")]).unwrap();
            store
                .create_scene(&scene("Lecture", Some(room.id)))
                .unwrap();
            store.create_alarm(&alarm()).unwrap();
        }
        {
            let store = Store::open(&path).unwrap();
            assert_eq!(store.rooms().unwrap().len(), 1);
            assert_eq!(store.scenes().unwrap()[0].definition.name, "Lecture");
            assert_eq!(store.alarms().unwrap()[0].definition.time, "06:45");
            let mode: String = store
                .lock()
                .pragma_query_value(None, "journal_mode", |r| r.get(0))
                .unwrap();
            assert_eq!(mode, "wal");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn snapshot_copies_a_database_in_use() {
        let dir = std::env::temp_dir().join(format!("localux-snapshot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("localux.db");
        let copy = dir.join("copie.db");
        // Le service garde la base ouverte et vient d'écrire (pages encore dans le journal WAL).
        let live = Store::open(&path).unwrap();
        let room = live.create_room("Salon", &[id("e27")]).unwrap();
        live.create_scene(&scene("Lecture", Some(room.id))).unwrap();
        Store::snapshot(&path, &copy).unwrap();
        live.create_alarm(&alarm()).unwrap();

        let restored = Store::open(&copy).unwrap();
        assert_eq!(restored.rooms().unwrap(), live.rooms().unwrap());
        assert_eq!(restored.scenes().unwrap()[0].definition.name, "Lecture");
        assert!(
            restored.alarms().unwrap().is_empty(),
            "instantané pris avant le réveil"
        );
        drop(restored);
        assert!(
            Store::snapshot(&dir.join("absente.db"), &dir.join("x.db")).is_err(),
            "base absente : erreur, pas de base vide créée"
        );
        assert_eq!(Store::integrity(&path).unwrap(), Vec::<String>::new());
        assert_eq!(Store::integrity(&copy).unwrap(), Vec::<String>::new());

        // Base abîmée (pages écrasées) : le contrôle le signale au lieu de répondre « ok ».
        drop(live);
        let mut bytes = std::fs::read(&copy).unwrap();
        let len = bytes.len();
        bytes[len / 2..].fill(0x5a);
        std::fs::write(&copy, &bytes).unwrap();
        assert!(Store::integrity(&copy).map_or(true, |problems| !problems.is_empty()));
        std::fs::remove_dir_all(&dir).ok();
    }
}
