//! Transport des intentions : un seul écrivain par lampe, toutes les sources confondues.
//!
//! L'admission est bornée et explicite. Les demandes manuelles sont journalisées avant envoi,
//! survivent à une déconnexion HTTP et sont dédupliquées. Une expiration borne tout rejeu.
//! Les étapes de scène restent éphémères : leur calendrier est déjà persisté par le moteur.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use localux_domain::{
    AccessoryEvent, AccessorySnapshot, Availability, DeviceEvent, DeviceId, DeviceSnapshot,
    LightCommand,
};
use localux_matter::{BackendError, MatterBackend};
use localux_store::{CommandPhase, Store, StoredCommand};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, mpsc, oneshot};
use tokio::time::{Instant, sleep, sleep_until, timeout_at};

#[derive(Clone)]
pub struct QueueConfig {
    pub capacity: usize,
    pub spacing: Duration,
    pub attempt_timeout: Duration,
    pub scene_lifetime: Duration,
    pub observation_timeout: Duration,
    pub retry_delay: Duration,
    pub attempts: u32,
    pub lifetime: Duration,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            capacity: 16,
            spacing: Duration::from_millis(100),
            // La première connexion après un redémarrage prend environ 15 s sur un Pi 3B.
            attempt_timeout: Duration::from_secs(20),
            scene_lifetime: Duration::from_secs(5),
            observation_timeout: Duration::from_secs(5),
            retry_delay: Duration::from_millis(500),
            attempts: 3,
            lifetime: Duration::from_secs(30),
        }
    }
}

type Reply = Result<DeviceSnapshot, BackendError>;

struct Job {
    commands: Vec<LightCommand>,
    record: Option<i64>,
    attempts: u32,
    accepted: Instant,
    deadline: Instant,
    reply: Option<oneshot::Sender<Reply>>,
    _slot: OwnedSemaphorePermit,
    state_read: bool,
}

#[derive(Clone)]
struct Lane {
    tx: mpsc::Sender<Job>,
    slots: Arc<Semaphore>,
}

pub struct PreparedCommand {
    device: DeviceId,
    commands: Vec<LightCommand>,
    key: Option<String>,
    existing: Option<StoredCommand>,
    admission: Option<(mpsc::OwnedPermit<Job>, OwnedSemaphorePermit)>,
    _claim: Option<Claim>,
}

type Claims = Arc<Mutex<HashSet<(DeviceId, String)>>>;
struct Claim {
    claims: Claims,
    key: (DeviceId, String),
}
impl Drop for Claim {
    fn drop(&mut self) {
        self.claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

impl PreparedCommand {
    pub fn is_replay(&self) -> bool {
        self.existing.is_some()
    }
}

pub struct CommandBus {
    backend: Arc<dyn MatterBackend>,
    store: Arc<Store>,
    config: QueueConfig,
    lanes: Mutex<HashMap<DeviceId, Lane>>,
    healthy: AtomicBool,
    events: broadcast::Sender<DeviceEvent>,
    claims: Claims,
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn journal<T>(r: localux_store::Result<T>) -> Result<T, BackendError> {
    r.map_err(|e| {
        tracing::error!(error = %e, "journal de commandes indisponible");
        BackendError::Journal
    })
}

impl CommandBus {
    pub fn new(
        backend: Arc<dyn MatterBackend>,
        store: Arc<Store>,
        config: QueueConfig,
    ) -> Arc<Self> {
        assert!(config.capacity > 0 && config.attempts > 0);
        let (events, _) = broadcast::channel(64);
        let mut source = backend.subscribe();
        let relay = events.clone();
        tokio::spawn(async move {
            loop {
                match source.recv().await {
                    Ok(event) => {
                        let _ = relay.send(event);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Arc::new(Self {
            backend,
            store,
            config,
            lanes: Mutex::new(HashMap::new()),
            healthy: AtomicBool::new(true),
            events,
            claims: Arc::new(Mutex::new(HashSet::new())),
        })
    }

    fn lane(&self, device: &DeviceId) -> Lane {
        let mut lanes = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        lanes
            .entry(device.clone())
            .or_insert_with(|| {
                let (tx, rx) = mpsc::channel(self.config.capacity);
                tokio::spawn(worker(
                    self.backend.clone(),
                    self.store.clone(),
                    device.clone(),
                    self.config.clone(),
                    rx,
                    self.events.clone(),
                ));
                Lane {
                    tx,
                    slots: Arc::new(Semaphore::new(self.config.capacity + 1)),
                }
            })
            .clone()
    }

    /// Aucune attente entre l'écriture du journal et l'envoi au travailleur : la disparition du
    /// client HTTP ne peut pas laisser une commande acceptée sans exécutant.
    pub async fn prepare(
        &self,
        device: &DeviceId,
        commands: Vec<LightCommand>,
        key: Option<&str>,
    ) -> Result<PreparedCommand, BackendError> {
        if !self.healthy.load(Ordering::Acquire) {
            return Err(BackendError::Journal);
        }
        self.backend.device(device).await?;
        if let Some(key) = key {
            if key.is_empty()
                || key.len() > 128
                || !key
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
            {
                return Err(BackendError::Rejected("Idempotency-Key invalide".into()));
            }
            if let Some(existing) = journal(self.store.command_by_key(device, key))? {
                if existing.commands != commands {
                    return Err(BackendError::Conflict);
                }
                return Ok(PreparedCommand {
                    device: device.clone(),
                    commands,
                    key: Some(key.into()),
                    existing: Some(existing),
                    admission: None,
                    _claim: None,
                });
            }
        }
        // Deux retries simultanés ne doivent pas préempter deux fois une scène avant que
        // la première demande ait fini son admission. Le second reçoit une contre-pression.
        let claim = if let Some(key) = key {
            let key = (device.clone(), key.to_string());
            if !self
                .claims
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key.clone())
            {
                return Err(BackendError::Busy);
            }
            Some(Claim {
                claims: self.claims.clone(),
                key,
            })
        } else {
            None
        };
        let lane = self.lane(device);
        let slot = lane
            .slots
            .try_acquire_owned()
            .map_err(|_| BackendError::Busy)?;
        let permit = lane
            .tx
            .try_reserve_owned()
            .map_err(|_| BackendError::Busy)?;
        Ok(PreparedCommand {
            device: device.clone(),
            commands,
            key: key.map(String::from),
            existing: None,
            admission: Some((permit, slot)),
            _claim: claim,
        })
    }

    /// `false` si le journal n'a pas pu être relu au démarrage : toute commande est alors refusée.
    pub fn healthy(&self) -> bool {
        self.healthy.load(Ordering::Acquire)
    }

    pub async fn submit(
        &self,
        device: &DeviceId,
        commands: Vec<LightCommand>,
        key: Option<&str>,
    ) -> Reply {
        self.submit_prepared(self.prepare(device, commands, key).await?)
            .await
    }

    pub async fn submit_prepared(&self, prepared: PreparedCommand) -> Reply {
        let PreparedCommand {
            device,
            commands,
            key,
            existing,
            admission,
            _claim,
        } = prepared;
        if let Some(existing) = existing {
            return self.existing(existing, &commands).await;
        }
        let (permit, slot) = admission.ok_or(BackendError::Journal)?;
        let created = now_ms();
        let expires = created
            .saturating_add(i64::try_from(self.config.lifetime.as_millis()).unwrap_or(i64::MAX));
        let (record, fresh) = journal(self.store.enqueue_command(
            &device,
            key.as_deref(),
            &commands,
            created,
            expires,
        ))?;
        if !fresh {
            drop(permit);
            drop(slot);
            return self.existing(record, &commands).await;
        }
        let (reply, receive) = oneshot::channel();
        let accepted = Instant::now();
        permit.send(Job {
            commands,
            record: Some(record.id),
            attempts: 0,
            accepted,
            deadline: accepted + self.config.lifetime,
            reply: Some(reply),
            _slot: slot,
            state_read: false,
        });
        receive.await.unwrap_or(Err(BackendError::Journal))
    }

    async fn existing(&self, mut record: StoredCommand, commands: &[LightCommand]) -> Reply {
        if record.commands != commands {
            return Err(BackendError::Conflict);
        }
        let deadline = Instant::now() + self.config.lifetime;
        loop {
            match record.phase {
                CommandPhase::Acknowledged => return record.result.ok_or(BackendError::Journal),
                CommandPhase::Expired => return Err(BackendError::Expired),
                CommandPhase::Superseded => return Err(BackendError::Superseded),
                CommandPhase::Failed => {
                    return Err(record
                        .error
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or(BackendError::Journal));
                }
                _ => {}
            }
            if Instant::now() >= deadline {
                return Err(BackendError::Expired);
            }
            sleep(Duration::from_millis(50)).await;
            record = journal(self.store.command(record.id))?.ok_or(BackendError::Journal)?;
        }
    }

    /// Reprise au moins une fois, uniquement de setters idempotents et encore valables. Une
    /// coupure entre l'ACK réseau et l'écriture locale peut entraîner un nouvel envoi identique.
    pub async fn recover(&self, time_trusted: bool) -> Result<(), BackendError> {
        self.healthy.store(false, Ordering::Release);
        for record in journal(self.store.take_pending_commands())? {
            let left = record.expires_ms.saturating_sub(now_ms());
            if !time_trusted
                || now_ms() < record.created_ms
                || left <= 0
                || left > i64::try_from(self.config.lifetime.as_millis()).unwrap_or(i64::MAX)
            {
                journal(self.store.update_command(
                    record.id,
                    CommandPhase::Expired,
                    record.attempts,
                    None,
                    None,
                    false,
                ))?;
                continue;
            }
            // Un appareil supprimé ne doit pas créer de file ni bloquer le démarrage.
            if let Err(e) = self.backend.device(&record.device).await {
                journal(self.store.update_command(
                    record.id,
                    CommandPhase::Failed,
                    record.attempts,
                    Some(&serde_json::to_string(&e).unwrap_or_default()),
                    None,
                    false,
                ))?;
                continue;
            }
            let accepted = Instant::now();
            let lane = self.lane(&record.device);
            let slot = lane
                .slots
                .acquire_owned()
                .await
                .map_err(|_| BackendError::Journal)?;
            lane.tx
                .send(Job {
                    commands: record.commands,
                    record: Some(record.id),
                    attempts: record.attempts,
                    accepted,
                    deadline: accepted + Duration::from_millis(left as u64),
                    reply: None,
                    _slot: slot,
                    state_read: false,
                })
                .await
                .map_err(|_| BackendError::Journal)?;
        }
        self.healthy.store(true, Ordering::Release);
        Ok(())
    }

    async fn ephemeral(&self, device: &DeviceId, commands: Vec<LightCommand>) -> Reply {
        if !self.healthy.load(Ordering::Acquire) {
            return Err(BackendError::Journal);
        }
        self.backend.device(device).await?;
        let lane = self.lane(device);
        let slot = lane
            .slots
            .try_acquire_owned()
            .map_err(|_| BackendError::Busy)?;
        let permit = lane
            .tx
            .try_reserve_owned()
            .map_err(|_| BackendError::Busy)?;
        let (reply, receive) = oneshot::channel();
        let accepted = Instant::now();
        permit.send(Job {
            commands,
            record: None,
            attempts: 0,
            accepted,
            deadline: accepted + self.config.scene_lifetime,
            reply: Some(reply),
            _slot: slot,
            state_read: false,
        });
        receive.await.unwrap_or(Err(BackendError::Journal))
    }
}

#[async_trait]
impl MatterBackend for CommandBus {
    async fn devices(&self) -> Result<Vec<DeviceSnapshot>, BackendError> {
        self.backend.devices().await
    }
    async fn device(&self, id: &DeviceId) -> Reply {
        self.backend.device(id).await
    }
    async fn apply(&self, id: &DeviceId, command: LightCommand) -> Reply {
        self.ephemeral(id, vec![command]).await
    }
    async fn apply_batch(&self, id: &DeviceId, commands: Vec<LightCommand>) -> Reply {
        self.ephemeral(id, commands).await
    }
    /// Diagnostic : simple lecture, hors file, qui ne change rien sur la lampe.
    async fn inspect(&self, id: &DeviceId) -> Result<Vec<(String, String)>, BackendError> {
        self.backend.inspect(id).await
    }
    fn subscribe(&self) -> broadcast::Receiver<DeviceEvent> {
        self.events.subscribe()
    }
    async fn accessories(&self) -> Result<Vec<AccessorySnapshot>, BackendError> {
        self.backend.accessories().await
    }
    fn subscribe_accessories(&self) -> broadcast::Receiver<AccessoryEvent> {
        self.backend.subscribe_accessories()
    }
}

fn cancelled(job: &Job) -> bool {
    job.record.is_none() && job.reply.as_ref().is_some_and(oneshot::Sender::is_closed)
}

fn update(
    store: &Store,
    job: &Job,
    phase: CommandPhase,
    error: Option<&BackendError>,
    result: Option<&DeviceSnapshot>,
) -> Result<(), BackendError> {
    if let Some(id) = job.record {
        journal(
            store.update_command(
                id,
                phase,
                job.attempts,
                error
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|_| BackendError::Journal)?
                    .as_deref(),
                result,
                job.state_read,
            ),
        )?;
    }
    Ok(())
}

fn scene_transition(command: LightCommand, elapsed: Duration) -> LightCommand {
    let shorten =
        |ms: u32| ms.saturating_sub(u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX));
    match command {
        LightCommand::SetBrightness { pct, transition_ms } => LightCommand::SetBrightness {
            pct,
            transition_ms: shorten(transition_ms),
        },
        LightCommand::SetColorTemperature {
            kelvin,
            transition_ms,
        } => LightCommand::SetColorTemperature {
            kelvin,
            transition_ms: shorten(transition_ms),
        },
        LightCommand::SetColor {
            color,
            transition_ms,
        } => LightCommand::SetColor {
            color,
            transition_ms: shorten(transition_ms),
        },
        other => other,
    }
}

async fn deliver(
    backend: &dyn MatterBackend,
    store: &Store,
    device: &DeviceId,
    config: &QueueConfig,
    job: &mut Job,
    next_send: &mut Instant,
) -> Reply {
    let mut snapshot = backend.device(device).await?;
    for command in job.commands.clone() {
        let limit = if job.record.is_some() {
            config.attempts
        } else {
            1
        };
        for attempt in 0..limit {
            sleep_until((*next_send).min(job.deadline)).await;
            if Instant::now() >= job.deadline || cancelled(job) {
                return Err(BackendError::Expired);
            }
            job.attempts = job.attempts.saturating_add(1);
            update(
                store,
                job,
                if attempt == 0 {
                    CommandPhase::Sending
                } else {
                    CommandPhase::Retrying
                },
                None,
                None,
            )?;
            let current = if job.record.is_none() {
                scene_transition(command.clone(), job.accepted.elapsed())
            } else {
                command.clone()
            };
            let result = timeout_at(
                job.deadline.min(Instant::now() + config.attempt_timeout),
                backend.apply(device, current),
            )
            .await
            .unwrap_or_else(|_| {
                Err(if Instant::now() >= job.deadline {
                    BackendError::Expired
                } else {
                    BackendError::Unavailable {
                        id: device.clone(),
                        availability: Availability::Disconnected,
                    }
                })
            });
            *next_send = Instant::now() + config.spacing;
            match result {
                Ok(value) => {
                    snapshot = value;
                    break;
                }
                Err(e @ (BackendError::Unavailable { .. } | BackendError::Busy))
                    if attempt + 1 < limit =>
                {
                    update(store, job, CommandPhase::Retrying, Some(&e), None)?;
                    sleep_until(
                        (Instant::now() + config.retry_delay * (1 << attempt.min(8)))
                            .min(job.deadline),
                    )
                    .await;
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(snapshot)
}

async fn worker(
    backend: Arc<dyn MatterBackend>,
    store: Arc<Store>,
    device: DeviceId,
    config: QueueConfig,
    mut rx: mpsc::Receiver<Job>,
    events: broadcast::Sender<DeviceEvent>,
) {
    let mut next_send = Instant::now();
    let mut waiting = VecDeque::new();
    loop {
        if waiting.is_empty() {
            match rx.recv().await {
                Some(job) => waiting.push_back(job),
                None => return,
            }
        }
        while let Ok(job) = rx.try_recv() {
            waiting.push_back(job);
        }
        waiting.retain(|job| !cancelled(job));
        // Une extinction acceptée passe après le lot déjà en vol, et remplace explicitement les
        // anciens lots encore en attente. Les commandes arrivées après elle gardent leur ordre.
        if let Some(off) = waiting.iter().rposition(|j| {
            j.deadline > Instant::now()
                && matches!(
                    j.commands.last(),
                    Some(LightCommand::SetOn(false) | LightCommand::SetBrightness { pct: 0, .. })
                )
        }) {
            for _ in 0..off {
                if let Some(mut old) = waiting.pop_front() {
                    let error = BackendError::Superseded;
                    let saved = update(&store, &old, CommandPhase::Superseded, Some(&error), None);
                    if let Some(reply) = old.reply.take() {
                        let _ = reply.send(Err(saved.err().unwrap_or(error)));
                    }
                }
            }
        }
        let Some(mut job) = waiting.pop_front() else {
            continue;
        };
        let result = deliver(
            backend.as_ref(),
            &store,
            &device,
            &config,
            &mut job,
            &mut next_send,
        )
        .await;
        let phase = match &result {
            Ok(_) => CommandPhase::Acknowledged,
            Err(BackendError::Expired) => CommandPhase::Expired,
            Err(_) => CommandPhase::Failed,
        };
        let saved = update(
            &store,
            &job,
            phase,
            result.as_ref().err(),
            result.as_ref().ok(),
        );
        let result = if let Err(e) = saved { Err(e) } else { result };
        // L'ACK durable libère le client. La relecture reste dans ce même travailleur :
        // elle ne peut pas s'entrelacer avec le lot suivant, mais ne retarde plus HTTP.
        let acknowledged = result.is_ok();
        if let Some(reply) = job.reply.take() {
            let _ = reply.send(result);
        }
        if let Ok(snapshot) = backend.device(&device).await {
            let _ = events.send(DeviceEvent::Changed { device: snapshot });
        }
        if acknowledged {
            // Un échec de lecture ne renvoie jamais des setters déjà acceptés.
            let observation_deadline = job
                .deadline
                .min(Instant::now() + config.observation_timeout);
            for read_attempt in 0..2 {
                match timeout_at(observation_deadline, backend.refresh(&device)).await {
                    Ok(Ok(observed)) => {
                        job.state_read = true;
                        if update(
                            &store,
                            &job,
                            CommandPhase::Acknowledged,
                            None,
                            Some(&observed),
                        )
                        .is_ok()
                        {
                            let _ = events.send(DeviceEvent::Changed { device: observed });
                        }
                        break;
                    }
                    Ok(Err(BackendError::Unavailable { .. } | BackendError::Busy))
                        if read_attempt == 0
                            && Instant::now() + Duration::from_millis(250)
                                < observation_deadline =>
                    {
                        tracing::warn!(operation = ?job.record, "lecture d'état à reprendre");
                        sleep(Duration::from_millis(250)).await;
                    }
                    _ => {
                        tracing::warn!(operation = ?job.record, "état non confirmé");
                        break;
                    }
                }
            }
        }
    }
}
