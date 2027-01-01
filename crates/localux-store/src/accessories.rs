//! Actions des boutons et mesures des capteurs.

use localux_domain::{ButtonAction, ButtonBinding, DeviceId, Press, Readings};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::{Result, Store};

/// Mesures d'un capteur à un instant, ou leur moyenne sur un intervalle qui commence à `at_ms`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Measurement {
    pub at_ms: i64,
    #[serde(flatten)]
    pub readings: Readings,
}

impl Store {
    /// Actions de tous les boutons, par accessoire.
    pub fn button_bindings(&self) -> Result<Vec<(DeviceId, ButtonBinding)>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT device_id, button, press, action FROM button_actions
             ORDER BY device_id, button, rowid",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u8>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (device, button, press, action) = row?;
            Ok((
                DeviceId::new(device),
                ButtonBinding {
                    button,
                    press: serde_json::from_value(press.into())?,
                    action: serde_json::from_str(&action)?,
                },
            ))
        })
        .collect()
    }

    pub fn button_action(
        &self,
        device: &DeviceId,
        button: u8,
        press: Press,
    ) -> Result<Option<ButtonAction>> {
        let json: Option<String> = self
            .lock()
            .query_row(
                "SELECT action FROM button_actions WHERE device_id = ?1 AND button = ?2 AND press = ?3",
                params![device.as_str(), button, press.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(json.map(|json| serde_json::from_str(&json)).transpose()?)
    }

    /// Remplace toutes les actions d'un accessoire.
    pub fn set_button_bindings(&self, device: &DeviceId, bindings: &[ButtonBinding]) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM button_actions WHERE device_id = ?1",
            [device.as_str()],
        )?;
        for binding in bindings {
            let (room, scene) = match binding.action {
                ButtonAction::Off { room_id }
                | ButtonAction::On { room_id }
                | ButtonAction::Toggle { room_id } => (room_id, None),
                ButtonAction::Scene { scene_id } => (None, Some(scene_id)),
            };
            tx.execute(
                "INSERT INTO button_actions (device_id, button, press, action, room_id, scene_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    device.as_str(),
                    binding.button,
                    binding.press.as_str(),
                    serde_json::to_string(&binding.action)?,
                    room,
                    scene
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Enregistre un relevé de plusieurs capteurs et efface les mesures antérieures à `keep_from_ms`,
    /// en une seule écriture (carte SD).
    pub fn add_measurements(
        &self,
        at_ms: i64,
        readings: &[(DeviceId, Readings)],
        keep_from_ms: i64,
    ) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        for (device, r) in readings {
            tx.execute(
                "INSERT OR REPLACE INTO measurements
                 (device_id, at_ms, co2_ppm, pm25_ugm3, temperature_c, humidity_pct)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    device.as_str(),
                    at_ms,
                    r.co2_ppm,
                    r.pm25_ugm3,
                    r.temperature_c,
                    r.humidity_pct
                ],
            )?;
        }
        tx.execute("DELETE FROM measurements WHERE at_ms < ?1", [keep_from_ms])?;
        tx.commit()?;
        Ok(())
    }

    /// Mesures d'un capteur depuis `from_ms`, moyennées par intervalles de `bucket_ms`.
    pub fn measurements(
        &self,
        device: &DeviceId,
        from_ms: i64,
        bucket_ms: i64,
    ) -> Result<Vec<Measurement>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT at_ms / ?3 * ?3 AS slot, AVG(co2_ppm), AVG(pm25_ugm3), AVG(temperature_c),
                    AVG(humidity_pct)
             FROM measurements WHERE device_id = ?1 AND at_ms >= ?2
             GROUP BY slot ORDER BY slot",
        )?;
        let rows = stmt.query_map(params![device.as_str(), from_ms, bucket_ms], |r| {
            Ok(Measurement {
                at_ms: r.get(0)?,
                readings: Readings {
                    co2_ppm: r.get(1)?,
                    pm25_ugm3: r.get(2)?,
                    temperature_c: r.get(3)?,
                    humidity_pct: r.get(4)?,
                },
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> DeviceId {
        DeviceId::new(s)
    }

    fn binding(button: u8, press: Press, action: ButtonAction) -> ButtonBinding {
        ButtonBinding {
            button,
            press,
            action,
        }
    }

    #[test]
    fn bindings_are_replaced_and_follow_their_room() {
        let store = Store::open_in_memory().unwrap();
        let room = store.create_room("Chambre", &[]).unwrap().id;
        let flat = binding(2, Press::Long, ButtonAction::Off { room_id: None });
        let bedroom = binding(
            1,
            Press::Short,
            ButtonAction::Toggle {
                room_id: Some(room),
            },
        );
        store
            .set_button_bindings(&id("porte"), &[flat, bedroom])
            .unwrap();
        store.set_button_bindings(&id("autre"), &[flat]).unwrap();
        assert_eq!(
            store.button_bindings().unwrap(),
            vec![
                (id("autre"), flat),
                (id("porte"), bedroom),
                (id("porte"), flat)
            ]
        );
        let action = |button, press| store.button_action(&id("porte"), button, press).unwrap();
        assert_eq!(action(1, Press::Short), Some(bedroom.action));
        assert_eq!(action(1, Press::Double), None);

        // La pièce disparaît : son action aussi, sans devenir « tout l'appartement ».
        store.delete_room(room).unwrap();
        assert_eq!(action(1, Press::Short), None);
        assert_eq!(action(2, Press::Long), Some(flat.action));
        store.set_button_bindings(&id("porte"), &[]).unwrap();
        assert_eq!(store.button_bindings().unwrap(), vec![(id("autre"), flat)]);
    }

    #[test]
    fn measurements_are_averaged_and_old_ones_dropped() {
        let store = Store::open_in_memory().unwrap();
        let co2 = |ppm| Readings {
            co2_ppm: Some(ppm),
            ..Default::default()
        };
        for (at, ppm) in [(100, 600.0), (1_000, 800.0), (1_500, 1_000.0)] {
            store
                .add_measurements(at, &[(id("air"), co2(ppm)), (id("autre"), co2(1.0))], 0)
                .unwrap();
        }
        let read = |from| store.measurements(&id("air"), from, 1_000).unwrap();
        assert_eq!(
            read(0),
            vec![
                Measurement {
                    at_ms: 0,
                    readings: co2(600.0)
                },
                Measurement {
                    at_ms: 1_000,
                    readings: co2(900.0)
                },
            ]
        );
        assert_eq!(read(1_000).len(), 1);
        store
            .add_measurements(3_000, &[(id("air"), co2(700.0))], 1_200)
            .unwrap();
        assert_eq!(read(0)[0].readings, co2(1_000.0), "100 et 1000 effacés");
    }
}
