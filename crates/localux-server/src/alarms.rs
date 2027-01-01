//! Ordonnanceur des réveils et des couvre-feux : une tâche qui dort jusqu'à la prochaine échéance
//! (début d'un lever de soleil ou heure d'un couvre-feu). Le moteur gère le délai d'extinction.
//!
//! Le sommeil est plafonné à une minute et l'heure murale relue à chaque réveil : un réglage
//! de l'horloge (synchronisation NTP après le démarrage d'un Pi sans horloge matérielle) est
//! rattrapé en moins d'une minute.
//!
//! Règles des réveils :
//! - un réveil se déclenche si l'instant présent est dans sa fenêtre [début, fin[ : un service
//!   (re)démarré au milieu d'un lever de soleil le reprend à la bonne position ; après la fin, il
//!   est manqué (pas de lumière surprise en retard) ;
//! - une occurrence n'est déclenchée qu'une fois (mémorisée en base), même si l'utilisateur l'a
//!   arrêtée, si le service redémarre ou si la durée du réveil est modifiée entre-temps ;
//! - sans heure synchronisée, rien n'est déclenché (journalisé), l'occurrence reste possible
//!   jusqu'à sa fin si la synchronisation arrive ;
//! - un réveil sans jour de répétition se désactive après son déclenchement.
//!
//! Règles des couvre-feux :
//! - à l'heure dite, les lampes des pièces choisies s'éteignent, comme par une commande manuelle :
//!   une scène ou un réveil en cours les perd ; on peut les rallumer aussitôt ;
//! - une extinction manquée (service arrêté, heure pas encore synchronisée) est encore faite
//!   pendant `CURFEW_CATCH_UP` (30 min), pas au-delà ; elle n'est faite qu'une fois (mémorisée
//!   en base) ;
//! - enregistrer un couvre-feu n'éteint rien tout de suite (voir `catalog.rs`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use localux_domain::{AlarmDefinition, Capabilities, DeviceId, SceneDefinition};
use localux_matter::MatterBackend;
use localux_store::{Store, StoredAlarm, StoredCurfew, StoredRun};
use tokio::sync::{Notify, broadcast};

use crate::clock::Clock;
use crate::engine::{AlarmAutoOff, Engine, RunSource, StartRun};
use crate::notice::Topic;

/// Plafond du sommeil entre deux vérifications.
const MAX_SLEEP: Duration = Duration::from_secs(60);

/// Début, selon la nouvelle définition, d'une occurrence déjà déclenchée avec l'ancienne. Changer
/// la durée déplace le début mais pas l'heure du réveil : c'est la même occurrence, à ne pas rejouer.
pub fn moved_fired_start(
    old: &StoredAlarm,
    new: &AlarmDefinition,
    now: Timestamp,
    tz: &TimeZone,
) -> Option<i64> {
    let before = old.definition.occurrence_ending_after(now, tz)?;
    if old.last_fired_ms != Some(before.start.as_millisecond()) {
        return None;
    }
    let after = new.occurrence_ending_after(now, tz)?;
    (after.end == before.end).then(|| after.start.as_millisecond())
}

pub struct Scheduler {
    pub store: Arc<Store>,
    pub engine: Engine,
    pub backend: Arc<dyn MatterBackend>,
    pub time_zone: TimeZone,
    pub clock: Arc<dyn Clock>,
    pub changed: Arc<Notify>,
    pub notices: broadcast::Sender<Topic>,
}

impl Scheduler {
    pub fn spawn(self, saved_alarms: Vec<StoredRun>) {
        tokio::spawn(self.run(saved_alarms));
    }

    async fn run(self, mut saved_alarms: Vec<StoredRun>) {
        let mut warned_unsynced = false;
        loop {
            if self.clock.synchronized() {
                for stored in std::mem::take(&mut saved_alarms) {
                    if !self.resume_alarm(&stored).await {
                        saved_alarms.push(stored);
                    }
                }
            }
            let now = self.clock.now();
            let mut next = None::<Timestamp>;
            match self.store.alarms() {
                Ok(alarms) => {
                    for alarm in alarms.iter().filter(|a| a.definition.enabled) {
                        let Some(occurrence) = alarm
                            .definition
                            .occurrence_ending_after(now, &self.time_zone)
                        else {
                            continue;
                        };
                        if occurrence.start > now {
                            next = Some(next.map_or(occurrence.start, |n| n.min(occurrence.start)));
                            continue;
                        }
                        let start_ms = occurrence.start.as_millisecond();
                        if alarm.last_fired_ms.is_some_and(|done| done >= start_ms) {
                            continue;
                        }
                        if !self.clock.synchronized() {
                            if !warned_unsynced {
                                tracing::warn!(
                                    alarm = alarm.id,
                                    "heure non synchronisée : réveil non déclenché"
                                );
                                warned_unsynced = true;
                            }
                            continue;
                        }
                        warned_unsynced = false;
                        self.fire(alarm, start_ms, occurrence.end).await;
                    }
                }
                Err(e) => tracing::warn!(error = %e, "lecture des réveils impossible"),
            }
            match self.store.curfews() {
                Ok(curfews) => {
                    for curfew in curfews.iter().filter(|c| c.definition.enabled) {
                        if let Some(at) = curfew.definition.next_after(now, &self.time_zone) {
                            next = Some(next.map_or(at, |n| n.min(at)));
                        }
                        let Some(due) = curfew.definition.due_at(now, &self.time_zone) else {
                            continue;
                        };
                        let due_ms = due.as_millisecond();
                        if curfew.last_fired_ms.is_some_and(|done| done >= due_ms) {
                            continue;
                        }
                        if !self.clock.synchronized() {
                            if !warned_unsynced {
                                tracing::warn!(
                                    curfew = curfew.id,
                                    "heure non synchronisée : couvre-feu non appliqué"
                                );
                                warned_unsynced = true;
                            }
                            continue;
                        }
                        warned_unsynced = false;
                        self.apply_curfew(curfew, due_ms, now).await;
                    }
                }
                Err(e) => tracing::warn!(error = %e, "lecture des couvre-feux impossible"),
            }
            let now = self.clock.now();
            let wait = next
                .map(|n| n.max(now).duration_since(now).unsigned_abs())
                .unwrap_or(MAX_SLEEP)
                .min(MAX_SLEEP);
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = self.changed.notified() => {}
            }
        }
    }

    async fn fire(&self, alarm: &StoredAlarm, start_ms: i64, end: Timestamp) {
        let sunrise_end_ms = end.as_millisecond();
        let duration_ms = u32::try_from(sunrise_end_ms - start_ms).unwrap_or(u32::MAX);
        let scene = sunrise(self.backend.as_ref(), &alarm.definition, duration_ms).await;
        let now = self.clock.now();
        if now >= end || !self.clock.synchronized() {
            return;
        }
        let elapsed_ms = u64::try_from(now.as_millisecond() - start_ms).unwrap_or(0);
        let run = StartRun {
            name: alarm.definition.name.clone(),
            source: RunSource::Alarm {
                alarm_id: alarm.id,
                start_ms,
                auto_off: alarm.definition.auto_off_min.map(|min| AlarmAutoOff {
                    sunrise_end_ms,
                    at_ms: sunrise_end_ms + i64::from(min) * 60_000,
                }),
            },
            plan: scene.plan(),
            origin_ms: start_ms,
            elapsed_ms,
            stored_id: None,
        };
        let started = self.engine.start(run).await;
        if started.is_none() {
            return;
        }
        tracing::info!(alarm = alarm.id, late_ms = elapsed_ms, "réveil déclenché");
        if let Err(e) = self.store.mark_alarm_fired(alarm, start_ms) {
            tracing::warn!(error = %e, "occurrence du réveil non mémorisée");
        }
        let _ = self.notices.send(Topic::Alarms);
    }

    async fn resume_alarm(&self, stored: &StoredRun) -> bool {
        let Ok(
            source @ RunSource::Alarm {
                alarm_id, auto_off, ..
            },
        ) = serde_json::from_str(&stored.source)
        else {
            return true;
        };
        let alarm = match self.store.alarm(alarm_id) {
            Ok(Some(alarm)) => alarm,
            Ok(None) => {
                self.engine.discard_deferred(stored.id).await;
                return true;
            }
            Err(e) => {
                tracing::warn!(error = %e, alarm = alarm_id, "réveil à reprendre illisible");
                return false;
            }
        };
        let end_ms = auto_off.map_or_else(
            || stored.origin_ms + i64::from(alarm.definition.duration_min) * 60_000,
            |timing| timing.sunrise_end_ms,
        );
        let duration_ms = u32::try_from(end_ms - stored.origin_ms).unwrap_or(0);
        let now_ms = self.clock.now().as_millisecond();
        if now_ms < stored.origin_ms {
            self.engine.discard_deferred(stored.id).await;
            return true;
        }
        let scene = if now_ms < end_ms {
            sunrise(self.backend.as_ref(), &alarm.definition, duration_ms).await
        } else {
            // Les lampes déjà enregistrées suffisent pour reprendre l'extinction.
            alarm.definition.sunrise(duration_ms, |_| None)
        };
        let now_ms = self.clock.now().as_millisecond();
        if !self.clock.synchronized() {
            return false;
        }
        let elapsed_ms = u64::try_from(now_ms.saturating_sub(stored.origin_ms)).unwrap_or(0);
        let resumed = self
            .engine
            .start(StartRun {
                name: alarm.definition.name.clone(),
                source,
                plan: scene.plan(),
                origin_ms: stored.origin_ms,
                elapsed_ms,
                stored_id: Some(stored.id),
            })
            .await;
        if resumed.is_some()
            && alarm
                .last_fired_ms
                .is_none_or(|done| done < stored.origin_ms)
            && let Err(e) = self.store.mark_alarm_fired(&alarm, stored.origin_ms)
        {
            tracing::warn!(error = %e, "occurrence du réveil repris non mémorisée");
        }
        true
    }

    /// Éteint les lampes des pièces du couvre-feu. Pièces illisibles : rien n'est mémorisé, nouvel
    /// essai à la vérification suivante (dans la minute).
    async fn apply_curfew(&self, curfew: &StoredCurfew, due_ms: i64, now: Timestamp) {
        let rooms = match self.store.rooms() {
            Ok(rooms) => rooms,
            Err(e) => {
                tracing::warn!(error = %e, curfew = curfew.id, "pièces du couvre-feu illisibles");
                return;
            }
        };
        let devices: Vec<DeviceId> = rooms
            .into_iter()
            .filter(|room| curfew.definition.rooms.contains(&room.id))
            .flat_map(|room| room.devices)
            .collect();
        let lamps = devices.len();
        self.engine.switch_off(devices, due_ms).await;
        tracing::info!(
            curfew = curfew.id,
            lamps,
            late_ms = now.as_millisecond() - due_ms,
            "couvre-feu appliqué"
        );
        if let Err(e) = self.store.mark_curfew_fired(curfew.id, due_ms) {
            tracing::warn!(error = %e, "extinction du couvre-feu non mémorisée");
        }
        let _ = self.notices.send(Topic::Curfews);
    }
}

/// Capacités actuelles des appareils connus.
pub async fn capabilities(backend: &dyn MatterBackend) -> HashMap<DeviceId, Capabilities> {
    backend
        .devices()
        .await
        .map(|devices| {
            devices
                .into_iter()
                .map(|d| (d.id, d.capabilities))
                .collect()
        })
        .unwrap_or_default()
}

/// Lever de soleil du réveil sur `duration_ms`, adapté aux appareils présents.
pub async fn sunrise(
    backend: &dyn MatterBackend,
    alarm: &AlarmDefinition,
    duration_ms: u32,
) -> SceneDefinition {
    let caps = capabilities(backend).await;
    alarm.sunrise(duration_ms, |d| caps.get(d).copied())
}
