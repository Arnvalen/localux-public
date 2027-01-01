//! Réglage de l'extinction au départ : un seul document JSON, celui du domaine.

use localux_domain::{PresenceSettings, RoomId};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, Store};

impl Store {
    /// Réglage enregistré, ou réglage par défaut (désactivé).
    pub fn presence(&self) -> Result<PresenceSettings> {
        read(&self.lock())
    }

    pub fn set_presence(&self, settings: &PresenceSettings) -> Result<()> {
        write(&self.lock(), settings)
    }
}

fn read(conn: &Connection) -> Result<PresenceSettings> {
    let saved: Option<String> = conn
        .query_row("SELECT definition FROM presence WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(match saved {
        Some(json) => serde_json::from_str(&json)?,
        None => PresenceSettings::default(),
    })
}

fn write(conn: &Connection, settings: &PresenceSettings) -> Result<()> {
    conn.execute(
        "INSERT INTO presence (id, definition) VALUES (1, ?1)
         ON CONFLICT (id) DO UPDATE SET definition = excluded.definition",
        params![serde_json::to_string(settings)?],
    )?;
    Ok(())
}

/// Retire une pièce supprimée ; sans pièce restante, l'extinction au départ est désactivée.
pub(crate) fn forget_room(conn: &Connection, id: RoomId) -> Result<()> {
    let mut settings = read(conn)?;
    if !settings.rooms.contains(&id) {
        return Ok(());
    }
    settings.rooms.retain(|room| *room != id);
    settings.enabled &= !settings.rooms.is_empty();
    write(conn, &settings)
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn the_setting_is_kept_and_follows_room_deletion() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.presence().unwrap(), PresenceSettings::default());
        let salon = store.create_room("Salon", &[]).unwrap().id;
        let chambre = store.create_room("Chambre", &[]).unwrap().id;
        let settings = PresenceSettings {
            enabled: true,
            phone: Some(Ipv4Addr::new(192, 168, 1, 20)),
            delay_min: 5,
            rooms: vec![salon, chambre],
        };
        store.set_presence(&settings).unwrap();
        assert_eq!(store.presence().unwrap(), settings);

        store.delete_room(salon).unwrap();
        let left = store.presence().unwrap();
        assert_eq!((left.enabled, left.rooms), (true, vec![chambre]));
        store.delete_room(chambre).unwrap();
        let left = store.presence().unwrap();
        assert_eq!((left.enabled, left.rooms), (false, vec![]));
        assert_eq!(left.phone, settings.phone, "le téléphone reste connu");
    }
}
