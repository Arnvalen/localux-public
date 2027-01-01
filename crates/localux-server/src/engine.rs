//! Moteur d'exécution des scènes et des réveils, et extinctions des couvre-feux.
//!
//! Une seule tâche planifie toutes les exécutions : elle dort jusqu'à la prochaine étape (aucune
//! boucle occupée) et n'envoie une commande qu'aux changements de segment, avec la durée du
//! segment comme transition native de l'ampoule.
//!
//! Priorités : la dernière exécution démarrée prend les appareils qu'elle vise (un réveil
//! reprend donc les lampes d'une scène en cours) ; une commande manuelle libère l'appareil de
//! toute exécution. Une exécution sans appareil s'arrête. Arrêter une exécution éteint ses lampes.
//!
//! Chaque appareil a sa file d'envoi : ses commandes partent dans l'ordre, et une lampe lente
//! ou injoignable ne retarde ni les autres lampes ni le moteur (un arrêt répond tout de suite).
//! Une étape qui n'a pas pu être transmise (radio ou lampe injoignable) est renvoyée pendant une
//! minute, tant qu'aucune commande plus récente ne la remplace.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use localux_domain::{AlarmId, DeviceId, Keyframe, Plan, PlanPosition, PlanStep, SceneId};
use localux_matter::{BackendError, MatterBackend};
use localux_store::{Store, StoredRun};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

/// Délai maximal accordé à une commande avant de passer à la suivante.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
/// Premier renvoi d'une étape non transmise ; le délai double ensuite jusqu'au plafond.
const RETRY_FIRST: Duration = Duration::from_secs(2);
const RETRY_MAX_DELAY: Duration = Duration::from_secs(16);
/// Au-delà, l'étape est abandonnée : une lampe revenue après une vraie coupure de courant ne
/// doit pas se rallumer longtemps après.
const RETRY_WINDOW: Duration = Duration::from_secs(60);

/// Exécution fictive des extinctions demandées hors de toute exécution (couvre-feu).
const NO_RUN: u64 = 0;
const ALARM_OFF_CATCH_UP_MS: i64 = 30 * 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmAutoOff {
    pub sunrise_end_ms: i64,
    pub at_ms: i64,
}

/// Origine d'une exécution. Les aperçus ne sont jamais repris après un redémarrage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunSource {
    Scene {
        scene_id: SceneId,
    },
    Alarm {
        alarm_id: AlarmId,
        start_ms: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_off: Option<AlarmAutoOff>,
    },
    Preview,
}

impl RunSource {
    fn persistent(&self) -> bool {
        !matches!(self, Self::Preview)
    }
}

/// Exécution en cours, telle que l'interface la voit.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunInfo {
    pub id: u64,
    pub name: String,
    pub source: RunSource,
    pub devices: Vec<DeviceId>,
    /// Activation (ms Unix).
    pub started_ms: i64,
    /// Fin prévue (ms Unix), absente pour une boucle.
    pub ends_ms: Option<i64>,
    #[serde(rename = "loop")]
    pub repeat: bool,
}

/// Demande de démarrage. `elapsed_ms` > 0 reprend une exécution en cours de route.
pub struct StartRun {
    pub name: String,
    pub source: RunSource,
    pub plan: Plan,
    /// Activation (ms Unix), conservée pour la reprise.
    pub origin_ms: i64,
    pub elapsed_ms: u64,
    /// Ligne déjà enregistrée (reprise après redémarrage).
    pub stored_id: Option<i64>,
}

type Matcher = Box<dyn Fn(&RunSource) -> bool + Send>;

enum Request {
    Start(Box<StartRun>, oneshot::Sender<Option<RunInfo>>),
    Stop(u64, oneshot::Sender<bool>),
    StopMatching(Matcher, oneshot::Sender<()>),
    Release(Vec<DeviceId>, oneshot::Sender<()>),
    SwitchOff(Vec<DeviceId>, i64, oneshot::Sender<()>),
    DiscardDeferred(i64),
}

/// Poignée vers la tâche du moteur (clonable).
#[derive(Clone)]
pub struct Engine {
    tx: mpsc::Sender<Request>,
    runs: watch::Receiver<Arc<Vec<RunInfo>>>,
}

impl Engine {
    pub fn spawn(
        backend: Arc<dyn MatterBackend>,
        store: Arc<Store>,
        saved_alarms: &[StoredRun],
    ) -> Self {
        let (tx, rx) = mpsc::channel(32);
        let (runs_tx, runs) = watch::channel(Arc::new(Vec::new()));
        let (outcomes_tx, outcomes) = mpsc::unbounded_channel();
        let task = Task {
            backend,
            store,
            rx,
            runs_tx,
            runs: Vec::new(),
            deferred: saved_alarms
                .iter()
                .filter_map(|row| {
                    let source = serde_json::from_str::<RunSource>(&row.source).ok()?;
                    Some((row.id, (source, row.devices.clone())))
                })
                .collect(),
            pending: BTreeMap::new(),
            in_flight: BTreeMap::new(),
            lanes: BTreeMap::new(),
            outcomes_tx,
            outcomes,
            next_id: 1,
            next_seq: 0,
        };
        tokio::spawn(task.run());
        Self { tx, runs }
    }

    /// Démarre une exécution ; `None` si elle est déjà terminée (reprise tardive) ou si le
    /// moteur est arrêté.
    pub async fn start(&self, run: StartRun) -> Option<RunInfo> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Request::Start(Box::new(run), reply))
            .await
            .ok()?;
        rx.await.ok().flatten()
    }

    pub async fn stop(&self, id: u64) -> bool {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(Request::Stop(id, reply)).await.is_err() {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    /// Arrête les exécutions dont l'origine satisfait `matcher` (scène supprimée ou modifiée…).
    pub async fn stop_matching(&self, matcher: impl Fn(&RunSource) -> bool + Send + 'static) {
        let (reply, rx) = oneshot::channel();
        if self
            .tx
            .send(Request::StopMatching(Box::new(matcher), reply))
            .await
            .is_ok()
        {
            let _ = rx.await;
        }
    }

    /// Libère des appareils de toute exécution, avant une commande manuelle. Au retour, le
    /// moteur ne leur enverra plus rien.
    pub async fn release(&self, devices: Vec<DeviceId>) {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(Request::Release(devices, reply)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// Éteint des appareils (couvre-feu) : ils sont repris à toute exécution, comme par une
    /// commande manuelle, et l'extinction est renvoyée pendant une minute si une lampe ne répond pas.
    /// Une commande manuelle envoyée entre-temps annule ce renvoi.
    pub async fn switch_off(&self, devices: Vec<DeviceId>, due_ms: i64) {
        let (reply, rx) = oneshot::channel();
        if self
            .tx
            .send(Request::SwitchOff(devices, due_ms, reply))
            .await
            .is_ok()
        {
            let _ = rx.await;
        }
    }

    pub async fn discard_deferred(&self, id: i64) {
        let _ = self.tx.send(Request::DiscardDeferred(id)).await;
    }

    pub fn runs(&self) -> Arc<Vec<RunInfo>> {
        self.runs.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<Vec<RunInfo>>> {
        self.runs.clone()
    }
}

/// État minimal d'une exécution : son plan compact, sa position, ses appareils.
struct Active {
    info: RunInfo,
    stored_id: Option<i64>,
    plan: Plan,
    owned: BTreeSet<DeviceId>,
    /// Instant de réception et temps déjà écoulé depuis l'activation à cet instant.
    received: Instant,
    elapsed0: u64,
    pos: PlanPosition,
    auto_off_ms: Option<u64>,
    auto_off_sent: bool,
}

impl Active {
    fn release(&mut self, devices: &[DeviceId]) -> bool {
        let before = self.owned.len();
        self.owned.retain(|device| !devices.contains(device));
        if self.owned.len() == before {
            return false;
        }
        self.info
            .devices
            .retain(|device| self.owned.contains(device));
        true
    }

    /// Temps du plan (ms depuis l'activation) de la prochaine étape.
    fn next_step_ms(&self) -> Option<u64> {
        self.plan
            .steps
            .get(self.pos.cursor)
            .map(|s| self.plan.intro_ms + self.pos.cycle * self.plan.cycle_ms + s.at_ms)
    }

    fn instant_of(&self, plan_ms: u64) -> Instant {
        self.received + Duration::from_millis(plan_ms.saturating_sub(self.elapsed0))
    }

    /// Prochaine échéance : une étape, ou la fin d'une exécution sans boucle.
    fn deadline(&self) -> Option<Instant> {
        match self.next_step_ms() {
            Some(ms) => Some(self.instant_of(ms)),
            None if self.auto_off_sent => None,
            None => self
                .auto_off_ms
                .or_else(|| self.plan.total_ms())
                .map(|ms| self.instant_of(ms)),
        }
    }

    fn advance(&mut self) {
        self.pos.cursor += 1;
        if self.pos.cursor >= self.plan.steps.len() && self.plan.repeat && self.plan.cycle_ms > 0 {
            self.pos.cursor = 0;
            self.pos.cycle += 1;
        }
    }

    fn finished(&self, now: Instant) -> bool {
        self.auto_off_ms.is_none()
            && self.next_step_ms().is_none()
            && self
                .plan
                .total_ms()
                .is_some_and(|ms| self.instant_of(ms) <= now)
    }
}

/// Étape non transmise, en attente de renvoi.
struct Pending {
    run: u64,
    step: PlanStep,
    /// Fin prévue de la transition d'origine : un renvoi ne la prolonge pas.
    ends: Instant,
    next_try: Instant,
    delay: Duration,
    give_up: Instant,
}

/// Dernière étape confiée à la file d'un appareil, en attente de son issue.
struct InFlight {
    seq: u64,
    run: u64,
    step: PlanStep,
    ends: Instant,
    /// Délai et limite du renvoi, pour une étape déjà renvoyée.
    retry: Option<(Duration, Instant)>,
}

/// Travail confié à la file d'un appareil.
enum Action {
    /// Étape d'une exécution ; sa transition est raccourcie pour finir à `ends`.
    Step {
        seq: u64,
        epoch: u64,
        step: PlanStep,
        ends: Instant,
    },
    /// Signale que tout ce qui précède est passé.
    Barrier(oneshot::Sender<()>),
}

/// Issue de l'envoi d'une étape, rapportée par la file de l'appareil.
struct Outcome {
    device: DeviceId,
    seq: u64,
    sent: Sent,
}

/// File d'envoi d'un appareil.
struct Lane {
    tx: mpsc::UnboundedSender<Action>,
    /// Change quand l'appareil change de main : ses étapes encore en file ne partent plus.
    epoch: watch::Sender<u64>,
}

impl Lane {
    fn send(&self, action: Action) {
        // La file ne s'arrête qu'avec le moteur.
        let _ = self.tx.send(action);
    }
}

/// Issue de l'envoi d'une étape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    Done,
    /// Refus définitif (étape invalide, appareil inconnu ou commande refusée) : pas de renvoi.
    Refused,
    Unreachable,
}

struct Task {
    backend: Arc<dyn MatterBackend>,
    store: Arc<Store>,
    rx: mpsc::Receiver<Request>,
    runs_tx: watch::Sender<Arc<Vec<RunInfo>>>,
    runs: Vec<Active>,
    /// Réveils en attente d'une heure fiable, avec les lampes qu'ils pilotent encore.
    deferred: BTreeMap<i64, (RunSource, Vec<DeviceId>)>,
    pending: BTreeMap<DeviceId, Pending>,
    in_flight: BTreeMap<DeviceId, InFlight>,
    lanes: BTreeMap<DeviceId, Lane>,
    outcomes_tx: mpsc::UnboundedSender<Outcome>,
    outcomes: mpsc::UnboundedReceiver<Outcome>,
    next_id: u64,
    next_seq: u64,
}

impl Task {
    async fn run(mut self) {
        loop {
            let deadline = self
                .runs
                .iter()
                .filter_map(Active::deadline)
                .chain(self.pending.values().map(|p| p.next_try))
                .min();
            tokio::select! {
                request = self.rx.recv() => match request {
                    Some(request) => self.handle(request),
                    None => break,
                },
                Some(outcome) = self.outcomes.recv() => self.settle(outcome),
                () = sleep_until(deadline) => self.fire_due(),
            }
        }
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Start(run, reply) => {
                let info = self.start(*run);
                let _ = reply.send(info);
            }
            Request::Stop(id, reply) => {
                let found = self.stop_where(|r| r.info.id == id);
                let _ = reply.send(found);
            }
            Request::StopMatching(matcher, reply) => {
                self.stop_where(|r| matcher(&r.info.source));
                let ids: Vec<_> = self
                    .deferred
                    .iter()
                    .filter_map(|(id, (source, _))| matcher(source).then_some(*id))
                    .collect();
                for id in ids {
                    self.deferred.remove(&id);
                    self.forget(id);
                }
                let _ = reply.send(());
            }
            Request::Release(devices, reply) => {
                self.release(&devices);
                // Réponse quand ces files n'ont plus rien à envoyer. L'étape en cours est lâchée :
                // le registre de la lampe (`commands.rs`) garde l'ordre des envois.
                let barriers: Vec<_> = devices
                    .iter()
                    .filter_map(|device| self.lanes.get(device))
                    .map(|lane| {
                        let (done, wait) = oneshot::channel();
                        lane.send(Action::Barrier(done));
                        wait
                    })
                    .collect();
                tokio::spawn(async move {
                    for wait in barriers {
                        let _ = wait.await;
                    }
                    let _ = reply.send(());
                });
            }
            Request::SwitchOff(mut devices, due_ms, reply) => {
                // Un couvre-feu rattrapé ne reprend pas les lampes d'un réveil plus récent.
                devices.retain(|device| {
                    !self.runs.iter().any(|run| {
                        matches!(&run.info.source, RunSource::Alarm { start_ms, .. } if *start_ms > due_ms)
                            && run.owned.contains(device)
                    })
                });
                self.release(&devices);
                let now = Instant::now();
                for device in devices {
                    self.dispatch(NO_RUN, off_step(device), now, None);
                }
                let _ = reply.send(());
            }
            Request::DiscardDeferred(id) => {
                if self.deferred.remove(&id).is_some() {
                    self.forget(id);
                }
            }
        }
        self.publish();
    }

    fn start(&mut self, mut run: StartRun) -> Option<RunInfo> {
        let mut saved_devices = None;
        let auto_off = match &run.source {
            RunSource::Alarm {
                alarm_id,
                start_ms,
                auto_off,
            } => {
                if let Some(id) = run.stored_id {
                    let (_, devices) = self.deferred.remove(&id)?;
                    run.plan = restrict_plan(run.plan, &devices);
                    saved_devices = Some(devices);
                } else {
                    let alarm = self.store.alarm(*alarm_id).ok().flatten()?;
                    if !alarm.definition.enabled
                        || alarm.last_fired_ms.is_some_and(|done| done >= *start_ms)
                        || self.runs.iter().any(|active| {
                            matches!(&active.info.source, RunSource::Alarm {
                                alarm_id: active_alarm, start_ms: active_start, ..
                            } if active_alarm == alarm_id && active_start == start_ms)
                        })
                    {
                        return None;
                    }
                }
                *auto_off
            }
            _ => None,
        };
        let devices = saved_devices
            .filter(|_| auto_off.is_some())
            .unwrap_or_else(|| run.plan.intro.iter().map(|s| s.device.clone()).collect());
        let auto_off_ms = auto_off.map(|timing| since_origin(timing.at_ms, run.origin_ms));
        let resumed = if let Some(timing) = auto_off
            && run.elapsed_ms >= since_origin(timing.sunrise_end_ms, run.origin_ms)
        {
            let latest = timing.at_ms.saturating_add(ALARM_OFF_CATCH_UP_MS);
            // Pendant le maintien et le rattrapage, seules les commandes d'extinction restent dues.
            (run.elapsed_ms <= since_origin(latest, run.origin_ms)).then_some((
                Vec::new(),
                PlanPosition {
                    cycle: 0,
                    cursor: run.plan.steps.len(),
                },
            ))
        } else {
            run.plan.resume_at(run.elapsed_ms)
        };
        let Some((immediate, pos)) = resumed.filter(|_| !devices.is_empty()) else {
            if let Some(id) = run.stored_id {
                self.forget(id);
            }
            return None;
        };
        // Les étapes de la nouvelle exécution remplacent celles de la précédente.
        self.release(&devices);

        let stored_id = match run.stored_id {
            Some(id) => Some(id),
            None if run.source.persistent() => self.persist(&run.source, run.origin_ms, &devices),
            None => None,
        };
        let started_ms = run.origin_ms;
        let info = RunInfo {
            id: self.next_id,
            name: run.name,
            source: run.source,
            devices: devices.clone(),
            started_ms,
            ends_ms: auto_off.map(|timing| timing.at_ms).or_else(|| {
                run.plan
                    .total_ms()
                    .map(|ms| started_ms.saturating_add(i64::try_from(ms).unwrap_or(i64::MAX)))
            }),
            repeat: run.plan.repeat,
        };
        self.next_id += 1;
        tracing::info!(run = info.id, name = %info.name, devices = devices.len(), "exécution démarrée");

        let now = Instant::now();
        self.runs.push(Active {
            info: info.clone(),
            stored_id,
            plan: run.plan,
            owned: devices.into_iter().collect(),
            received: now,
            elapsed0: run.elapsed_ms,
            pos,
            auto_off_ms,
            auto_off_sent: false,
        });
        for step in immediate {
            let ends = now + Duration::from_millis(u64::from(step.transition_ms));
            self.dispatch(info.id, step, ends, None);
        }
        Some(info)
    }

    fn fire_due(&mut self) {
        let now = Instant::now();
        let mut due = Vec::new();
        let mut auto_offs = Vec::new();
        for run in &mut self.runs {
            while let Some(ms) = run.next_step_ms() {
                let at = run.instant_of(ms);
                if at > now {
                    break;
                }
                let step = run.plan.steps[run.pos.cursor].clone();
                run.advance();
                if run.owned.contains(&step.device) {
                    let ends = at + Duration::from_millis(u64::from(step.transition_ms));
                    due.push((run.info.id, step, ends));
                }
            }
            if !run.auto_off_sent && run.auto_off_ms.is_some_and(|ms| run.instant_of(ms) <= now) {
                run.auto_off_sent = true;
                auto_offs.extend(run.owned.iter().map(|device| (run.info.id, device.clone())));
            }
        }
        let retries: Vec<DeviceId> = self
            .pending
            .iter()
            .filter(|(_, p)| p.next_try <= now)
            .map(|(device, _)| device.clone())
            .collect();
        for (run, step, ends) in due {
            self.dispatch(run, step, ends, None);
        }
        for (run, device) in auto_offs {
            self.forsake(&device);
            self.dispatch(run, off_step(device), now, None);
        }
        // Une étape plus récente pour cet appareil a déjà remplacé le renvoi.
        for device in retries {
            if let Some(p) = self.pending.remove(&device) {
                self.dispatch(p.run, p.step, p.ends, Some((p.delay, p.give_up)));
            }
        }
        let before = self.runs.len();
        self.remove_where(|r| r.finished(now));
        if self.runs.len() != before {
            self.publish();
        }
    }

    /// Une lampe dont l'extinction est terminée n'a plus d'échéance à reprendre en base.
    fn complete_auto_off(&mut self, run_id: u64, device: &DeviceId) {
        let Some(run) = self
            .runs
            .iter_mut()
            .find(|run| run.auto_off_sent && run.info.id == run_id)
        else {
            return;
        };
        if run.release(std::slice::from_ref(device)) {
            save_run_devices(&self.store, run);
            self.remove_where(|run| run.owned.is_empty());
            self.publish();
        }
    }

    /// Confie une étape à la file de son appareil ; elle remplace tout renvoi en attente.
    fn dispatch(
        &mut self,
        run: u64,
        step: PlanStep,
        ends: Instant,
        retry: Option<(Duration, Instant)>,
    ) {
        let device = step.device.clone();
        self.pending.remove(&device);
        self.next_seq += 1;
        let seq = self.next_seq;
        let lane = self.lane(&device);
        lane.send(Action::Step {
            seq,
            epoch: *lane.epoch.borrow(),
            step: step.clone(),
            ends,
        });
        self.in_flight.insert(
            device,
            InFlight {
                seq,
                run,
                step,
                ends,
                retry,
            },
        );
    }

    /// Issue d'une étape : une étape non transmise est gardée pour un renvoi.
    fn settle(&mut self, Outcome { device, seq, sent }: Outcome) {
        // Étape remplacée depuis, ou appareil qui a changé de main : issue sans effet.
        if !matches!(self.in_flight.get(&device), Some(f) if f.seq == seq) {
            return;
        }
        let Some(flight) = self.in_flight.remove(&device) else {
            return;
        };
        if sent != Sent::Unreachable {
            if flight.retry.is_some() && sent == Sent::Done {
                tracing::info!(%device, "étape de scène renvoyée");
            }
            self.complete_auto_off(flight.run, &device);
            return;
        }
        let now = Instant::now();
        let (delay, give_up) = match flight.retry {
            Some((delay, give_up)) => ((delay * 2).min(RETRY_MAX_DELAY), give_up),
            None => (RETRY_FIRST, now + RETRY_WINDOW),
        };
        let next_try = now + delay;
        if next_try > give_up {
            tracing::warn!(%device, "étape de scène abandonnée : appareil injoignable");
            self.complete_auto_off(flight.run, &device);
            return;
        }
        self.pending.insert(
            device,
            Pending {
                run: flight.run,
                step: flight.step,
                ends: flight.ends,
                next_try,
                delay,
                give_up,
            },
        );
    }

    /// File d'envoi d'un appareil, créée à sa première commande.
    fn lane(&mut self, device: &DeviceId) -> &Lane {
        let (backend, outcomes) = (&self.backend, &self.outcomes_tx);
        self.lanes.entry(device.clone()).or_insert_with(|| {
            let (tx, rx) = mpsc::unbounded_channel();
            let (epoch, owner) = watch::channel(0);
            tokio::spawn(drive(
                backend.clone(),
                device.clone(),
                rx,
                owner,
                outcomes.clone(),
            ));
            Lane { tx, epoch }
        })
    }

    /// L'appareil change de main : ses étapes en file, en cours d'envoi ou à renvoyer ne
    /// comptent plus.
    fn forsake(&mut self, device: &DeviceId) {
        self.pending.remove(device);
        self.in_flight.remove(device);
        if let Some(lane) = self.lanes.get(device) {
            lane.epoch.send_modify(|epoch| *epoch += 1);
        }
    }

    /// Arrête les exécutions visées et éteint leurs lampes. L'extinction est une étape comme les
    /// autres : renvoyée pendant une minute si la lampe ne répond pas (clé Thread qui décroche).
    fn stop_where(&mut self, predicate: impl Fn(&Active) -> bool) -> bool {
        let owned: Vec<(u64, DeviceId)> = self
            .runs
            .iter()
            .filter(|r| predicate(r))
            .flat_map(|r| r.owned.iter().map(|d| (r.info.id, d.clone())))
            .collect();
        let before = self.runs.len();
        self.remove_where(&predicate);
        if self.runs.len() == before {
            return false;
        }
        let now = Instant::now();
        for (run, device) in owned {
            self.forsake(&device);
            self.dispatch(run, off_step(device), now, None);
        }
        true
    }

    /// Libère des appareils de toute exécution.
    fn release(&mut self, devices: &[DeviceId]) {
        for device in devices {
            self.forsake(device);
        }
        for run in &mut self.runs {
            if run.release(devices) {
                save_run_devices(&self.store, run);
            }
        }
        self.remove_where(|r| r.owned.is_empty());
        self.deferred.retain(|id, (_, owned)| {
            let before = owned.len();
            owned.retain(|device| !devices.contains(device));
            if owned.len() == before {
                return true;
            }
            let result = if owned.is_empty() {
                self.store.delete_run(*id)
            } else {
                self.store.update_run_devices(*id, owned)
            };
            if let Err(e) = result {
                tracing::warn!(error = %e, "mise à jour d'un réveil en attente impossible");
            }
            !owned.is_empty()
        });
    }

    fn remove_where(&mut self, predicate: impl Fn(&Active) -> bool) {
        let (gone, kept): (Vec<_>, Vec<_>) = self.runs.drain(..).partition(|r| predicate(r));
        self.runs = kept;
        for run in gone {
            tracing::info!(run = run.info.id, name = %run.info.name, "exécution terminée");
            if let Some(id) = run.stored_id {
                self.forget(id);
            }
        }
    }

    fn persist(&self, source: &RunSource, origin_ms: i64, devices: &[DeviceId]) -> Option<i64> {
        let source = serde_json::to_string(source).ok()?;
        match self.store.insert_run(&source, origin_ms, devices) {
            Ok(id) => Some(id),
            Err(e) => {
                tracing::warn!(error = %e, "exécution non enregistrée : pas de reprise après redémarrage");
                None
            }
        }
    }

    fn forget(&self, id: i64) {
        if let Err(e) = self.store.delete_run(id) {
            tracing::warn!(error = %e, "suppression d'une exécution en base impossible");
        }
    }

    fn publish(&self) {
        let runs: Vec<RunInfo> = self.runs.iter().map(|r| r.info.clone()).collect();
        self.runs_tx.send_if_modified(|current| {
            if **current == runs {
                false
            } else {
                *current = Arc::new(runs);
                true
            }
        });
    }
}

fn since_origin(at_ms: i64, origin_ms: i64) -> u64 {
    u64::try_from(at_ms.saturating_sub(origin_ms)).unwrap_or(0)
}

fn save_run_devices(store: &Store, run: &Active) {
    if !run.owned.is_empty()
        && let Some(id) = run.stored_id
        && let Err(e) = store.update_run_devices(id, &run.info.devices)
    {
        tracing::warn!(error = %e, "mise à jour d'une exécution en base impossible");
    }
}

/// Extinction immédiate d'un appareil, sous forme d'étape (renvoyée comme les autres).
fn off_step(device: DeviceId) -> PlanStep {
    PlanStep {
        at_ms: 0,
        device,
        target: Keyframe {
            t_ms: 0,
            brightness_pct: 0,
            color_temperature_k: None,
            color: None,
        },
        transition_ms: 0,
    }
}

/// File d'envoi d'un appareil : exécute son travail dans l'ordre. Une étape d'une main
/// précédente, ou suivie en file d'une étape plus récente, ne part pas.
async fn drive(
    backend: Arc<dyn MatterBackend>,
    device: DeviceId,
    mut rx: mpsc::UnboundedReceiver<Action>,
    mut epoch: watch::Receiver<u64>,
    outcomes: mpsc::UnboundedSender<Outcome>,
) {
    let mut queue = VecDeque::new();
    loop {
        if queue.is_empty() {
            match rx.recv().await {
                Some(action) => queue.push_back(action),
                None => return,
            }
        }
        while let Ok(action) = rx.try_recv() {
            queue.push_back(action);
        }
        let Some(action) = queue.pop_front() else {
            continue;
        };
        match action {
            Action::Step {
                seq,
                epoch: owner,
                mut step,
                ends,
            } => {
                let current = *epoch.borrow_and_update();
                let replaced = queue
                    .iter()
                    .any(|a| matches!(a, Action::Step { epoch: e, .. } if *e == current));
                if owner != current || replaced {
                    continue;
                }
                let left = ends.saturating_duration_since(Instant::now());
                step.transition_ms = u32::try_from(left.as_millis()).unwrap_or(u32::MAX);
                // Une commande manuelle n'attend pas la réponse à cette étape : la file de la
                // lampe garde l'ordre, et cesse d'envoyer une étape abandonnée.
                let sent = tokio::select! {
                    biased;
                    sent = send_step(backend.as_ref(), &step) => sent,
                    Ok(()) = epoch.changed() => continue,
                };
                let _ = outcomes.send(Outcome {
                    device: device.clone(),
                    seq,
                    sent,
                });
            }
            Action::Barrier(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// Envoie une étape à son appareil, limitée à ses capacités.
async fn send_step(backend: &dyn MatterBackend, step: &PlanStep) -> Sent {
    let caps = match backend.device(&step.device).await {
        Ok(snapshot) => snapshot.capabilities,
        Err(e) => {
            tracing::warn!(device = %step.device, error = %e, "étape de scène ignorée");
            return Sent::Refused;
        }
    };
    let commands = match step
        .target
        .request(&caps, step.transition_ms)
        .into_commands(&caps)
    {
        Ok(commands) => commands,
        Err(e) => {
            tracing::warn!(device = %step.device, error = %e, "étape de scène invalide");
            return Sent::Refused;
        }
    };
    match tokio::time::timeout(COMMAND_TIMEOUT, backend.apply_batch(&step.device, commands)).await {
        // Reprise par une commande plus récente : plus rien à faire.
        Ok(Ok(_) | Err(BackendError::Superseded)) => {}
        Ok(Err(
            e @ (BackendError::Unavailable { .. } | BackendError::Busy | BackendError::Expired),
        )) => {
            tracing::warn!(device = %step.device, error = %e, "commande de scène non transmise");
            return Sent::Unreachable;
        }
        Ok(Err(e)) => {
            tracing::warn!(device = %step.device, error = %e, "commande de scène refusée");
            return Sent::Refused;
        }
        Err(_) => {
            tracing::warn!(device = %step.device, "commande de scène sans réponse");
            return Sent::Unreachable;
        }
    }
    Sent::Done
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// Garde, dans un plan, les seuls appareils encore pilotés (reprise après redémarrage).
pub fn restrict_plan(mut plan: Plan, devices: &[DeviceId]) -> Plan {
    plan.intro.retain(|s| devices.contains(&s.device));
    plan.steps.retain(|s| devices.contains(&s.device));
    plan
}
