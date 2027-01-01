//! Transport des intentions : un seul écrivain par lampe, toutes les sources confondues.
//!
//! Chaque lampe a un registre de ce qui reste à lui faire faire. Une demande dont tous les effets
//! sont repris par des demandes plus récentes en sort aussitôt, et n'est ni envoyée ni reprise :
//! au plus trois demandes manuelles attendent (marche, luminosité, couleur), et aucune n'est
//! refusée faute de place. Une seule commande est en vol à la fois.
//!
//! Les demandes manuelles sont journalisées avant envoi, survivent à une déconnexion HTTP et sont
//! dédupliquées. Une expiration borne tout rejeu. Les étapes de scène restent éphémères : leur
//! calendrier est déjà persisté par le moteur.
//!
//! Modèle, théorèmes et preuves : `docs/THEORIE-FILE.md`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use localux_domain::{
    AccessoryEvent, AccessorySnapshot, Availability, DeviceEvent, DeviceId, DeviceSnapshot,
    LightCommand, Scope,
};
use localux_matter::{BackendError, MatterBackend};
use localux_store::{Admission, CommandPhase, Store, StoredCommand};
use tokio::sync::{broadcast, oneshot, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout_at};

#[derive(Clone)]
pub struct QueueConfig {
    /// Étapes de scène en attente par lampe. Les demandes manuelles n'ont pas besoin de limite.
    pub capacity: usize,
    pub spacing: Duration,
    /// Premier essai d'une commande. Une lampe qui a redémarré ne répond plus sur l'ancienne
    /// session : l'abandon de l'essai en fait ouvrir une nouvelle (`vendor/matter-controller`).
    pub first_attempt: Duration,
    /// Essais suivants. La première connexion après un redémarrage a pris 15 s sur un Pi 3B.
    pub attempt_timeout: Duration,
    /// Temps laissé à une commande en vol devenue inutile. Un accusé arrive en 0,13 s :
    /// au-delà, le message est perdu et la bibliothèque ne le répéterait qu'après 2,2 s.
    pub grace: Duration,
    /// Durée après laquelle un message abandonné n'est plus dans le réseau. Hypothèse : Thread
    /// garde 3 s un message dont il cherche le destinataire. À mesurer.
    pub drain: Duration,
    pub scene_lifetime: Duration,
    pub observation_timeout: Duration,
    pub retry_delay: Duration,
    /// Échecs explicites tolérés. Un silence n'est borné que par l'échéance de la demande.
    pub attempts: u32,
    pub lifetime: Duration,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            capacity: 16,
            spacing: Duration::from_millis(100),
            first_attempt: Duration::from_secs(6),
            attempt_timeout: Duration::from_secs(20),
            grace: Duration::from_secs(1),
            drain: Duration::from_secs(5),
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
    state_read: bool,
}

impl Job {
    fn writes(&self) -> Scope {
        scope(&self.commands, LightCommand::writes)
    }
    fn claims(&self) -> Scope {
        scope(&self.commands, LightCommand::claims)
    }
    /// Étape de scène dont le demandeur est parti.
    fn cancelled(&self) -> bool {
        self.record.is_none() && self.reply.as_ref().is_some_and(oneshot::Sender::is_closed)
    }
    fn live(&self) -> bool {
        !self.cancelled() && Instant::now() < self.deadline
    }
    fn answer(&mut self, result: Reply) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(result);
        }
    }
    /// Se termine quand le demandeur d'une étape de scène part.
    async fn abandoned(&mut self) {
        match &mut self.reply {
            Some(reply) if self.record.is_none() => reply.closed().await,
            _ => std::future::pending().await,
        }
    }
}

fn scope(commands: &[LightCommand], of: fn(&LightCommand) -> Scope) -> Scope {
    commands.iter().fold(Scope::NONE, |all, c| all.union(of(c)))
}

type Waiting = Arc<Mutex<VecDeque<Job>>>;

fn lock(waiting: &Waiting) -> MutexGuard<'_, VecDeque<Job>> {
    waiting.lock().unwrap_or_else(|e| e.into_inner())
}

/// Attributs repris par les demandes en attente, toutes plus récentes que celle en cours.
fn claimed(waiting: &Waiting) -> Scope {
    lock(waiting)
        .iter()
        .filter(|job| job.live())
        .fold(Scope::NONE, |all, job| all.union(job.claims()))
}

/// Registre d'une lampe. L'ordre des demandes est celui de leur entrée sous ce verrou, le même
/// dans le journal et en mémoire.
struct Lane {
    waiting: Waiting,
    wake: watch::Sender<()>,
}

pub struct PreparedCommand {
    device: DeviceId,
    commands: Vec<LightCommand>,
    key: Option<String>,
    revoked: Vec<String>,
    existing: Option<StoredCommand>,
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

    /// Demandes que le client a doublées sans attendre leur réponse : si l'une n'est pas encore
    /// arrivée, elle ne sera pas exécutée.
    pub fn replacing(mut self, keys: Vec<String>) -> Self {
        self.revoked = keys;
        self
    }
}

pub(crate) fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

pub struct CommandBus {
    backend: Arc<dyn MatterBackend>,
    store: Arc<Store>,
    config: QueueConfig,
    lanes: Mutex<HashMap<DeviceId, Arc<Lane>>>,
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

    fn lane(&self, device: &DeviceId) -> Arc<Lane> {
        let mut lanes = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        lanes
            .entry(device.clone())
            .or_insert_with(|| {
                let (wake, woken) = watch::channel(());
                let waiting = Waiting::default();
                let worker = Worker {
                    backend: self.backend.clone(),
                    store: self.store.clone(),
                    device: device.clone(),
                    config: self.config.clone(),
                    events: self.events.clone(),
                    waiting: waiting.clone(),
                    wake: woken,
                    next_send: Instant::now(),
                    settled: Vec::new(),
                    doubts: Vec::new(),
                };
                tokio::spawn(worker.run());
                Arc::new(Lane { waiting, wake })
            })
            .clone()
    }

    /// Valide une demande sans encore rien écrire : l'appelant peut ensuite arrêter la scène en
    /// cours, sachant que la demande sera admise.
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
        let mut prepared = PreparedCommand {
            device: device.clone(),
            commands,
            key: key.map(String::from),
            revoked: Vec::new(),
            existing: None,
            _claim: None,
        };
        let Some(key) = key else {
            return Ok(prepared);
        };
        if !valid_key(key) {
            return Err(BackendError::Rejected("Idempotency-Key invalide".into()));
        }
        if let Some(existing) = journal(self.store.command_by_key(device, key))? {
            if existing.is_revoked() {
                return Err(BackendError::Superseded);
            }
            if existing.commands != prepared.commands {
                return Err(BackendError::Conflict);
            }
            prepared.existing = Some(existing);
            return Ok(prepared);
        }
        // Deux retries simultanés ne doivent pas préempter deux fois une scène avant que
        // la première demande ait fini son admission. Le second reçoit une contre-pression.
        let claim = (device.clone(), key.to_string());
        if !self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(claim.clone())
        {
            return Err(BackendError::Busy);
        }
        prepared._claim = Some(Claim {
            claims: self.claims.clone(),
            key: claim,
        });
        Ok(prepared)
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
            revoked,
            existing,
            _claim,
        } = prepared;
        if let Some(existing) = existing {
            return self.existing(existing, &commands).await;
        }
        let (reply, receive) = oneshot::channel();
        let admitted = self.admit(&device, commands.clone(), key.as_deref(), &revoked, reply)?;
        match admitted {
            None => receive.await.unwrap_or(Err(BackendError::Journal)),
            Some(existing) => self.existing(existing, &commands).await,
        }
    }

    /// Point d'ordre des demandes manuelles : écriture au journal et entrée au registre sous le
    /// même verrou, sans attente asynchrone. La disparition du client HTTP ne peut pas laisser une
    /// demande acceptée sans exécutant. Renvoie la demande déjà connue sous cet identifiant.
    fn admit(
        &self,
        device: &DeviceId,
        commands: Vec<LightCommand>,
        key: Option<&str>,
        revoked: &[String],
        reply: oneshot::Sender<Reply>,
    ) -> Result<Option<StoredCommand>, BackendError> {
        let lane = self.lane(device);
        let mut waiting = lock(&lane.waiting);
        let replaced = replaced_by(&waiting, scope(&commands, LightCommand::claims));
        let ids: Vec<i64> = replaced.iter().filter_map(|i| waiting[*i].record).collect();
        let now = now_ms();
        let lifetime = i64::try_from(self.config.lifetime.as_millis()).unwrap_or(i64::MAX);
        let (record, fresh) = journal(self.store.admit_command(&Admission {
            device,
            key,
            commands: &commands,
            now_ms: now,
            expires_ms: now.saturating_add(lifetime),
            replaced: &ids,
            revoked,
        }))?;
        if !fresh {
            return Ok(Some(record));
        }
        withdraw(&mut waiting, &replaced);
        let accepted = Instant::now();
        waiting.push_back(Job {
            commands,
            record: Some(record.id),
            attempts: 0,
            accepted,
            deadline: accepted + self.config.lifetime,
            reply: Some(reply),
            state_read: false,
        });
        drop(waiting);
        lane.wake.send_replace(());
        Ok(None)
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
            let lane = self.lane(&record.device);
            let mut waiting = lock(&lane.waiting);
            let replaced = replaced_by(&waiting, scope(&record.commands, LightCommand::claims));
            for i in &replaced {
                if let Some(id) = waiting[*i].record {
                    let attempts = waiting[*i].attempts;
                    journal(self.store.update_command(
                        id,
                        CommandPhase::Superseded,
                        attempts,
                        None,
                        None,
                        false,
                    ))?;
                }
            }
            withdraw(&mut waiting, &replaced);
            let accepted = Instant::now();
            waiting.push_back(Job {
                commands: record.commands,
                record: Some(record.id),
                attempts: record.attempts,
                accepted,
                deadline: accepted + Duration::from_millis(left as u64),
                reply: None,
                state_read: false,
            });
            drop(waiting);
            lane.wake.send_replace(());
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
        let (reply, receive) = oneshot::channel();
        {
            // Une étape de scène peut être annulée : elle ne fait sortir aucune demande du
            // registre en y entrant. Son effet est regardé au moment d'envoyer (`claimed`).
            let mut waiting = lock(&lane.waiting);
            waiting.retain(|job| !job.cancelled());
            if waiting.iter().filter(|job| job.record.is_none()).count() >= self.config.capacity {
                return Err(BackendError::Busy);
            }
            let accepted = Instant::now();
            waiting.push_back(Job {
                commands,
                record: None,
                attempts: 0,
                accepted,
                deadline: accepted + self.config.scene_lifetime,
                reply: Some(reply),
                state_read: false,
            });
        }
        lane.wake.send_replace(());
        receive.await.unwrap_or(Err(BackendError::Journal))
    }
}

/// Places des demandes en attente dont tous les effets sont repris par la nouvelle (`claims`) et
/// par les demandes manuelles qui les suivent. Une étape de scène ne compte pas : elle peut encore
/// être annulée. Il reste donc au plus une demande manuelle par attribut.
fn replaced_by(waiting: &VecDeque<Job>, claims: Scope) -> Vec<usize> {
    let mut newer = claims;
    let mut replaced = Vec::new();
    for (i, job) in waiting.iter().enumerate().rev() {
        if newer.covers(job.writes()) {
            replaced.push(i);
        } else if job.record.is_some() {
            newer = newer.union(job.claims());
        }
    }
    replaced
}

/// Retire ces demandes (places décroissantes) et prévient leurs demandeurs.
fn withdraw(waiting: &mut VecDeque<Job>, places: &[usize]) {
    for i in places {
        if let Some(mut job) = waiting.remove(*i) {
            job.answer(Err(BackendError::Superseded));
        }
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

/// Commande accusée, encore la dernière pour au moins un de ses attributs.
struct Settled {
    command: LightCommand,
    sent: Instant,
}

/// Message abandonné sans accusé : il peut encore arriver à la lampe jusqu'à `until`.
struct Doubt {
    command: LightCommand,
    since: Instant,
    until: Instant,
}

/// Fin d'un essai.
enum Outcome {
    Answer(Reply),
    /// Aucune réponse dans le temps accordé.
    Silence,
    /// Commande devenue inutile, ou demandeur parti.
    Useless,
}

/// Seul exécutant d'une lampe.
struct Worker {
    backend: Arc<dyn MatterBackend>,
    store: Arc<Store>,
    device: DeviceId,
    config: QueueConfig,
    events: broadcast::Sender<DeviceEvent>,
    waiting: Waiting,
    wake: watch::Receiver<()>,
    next_send: Instant,
    settled: Vec<Settled>,
    doubts: Vec<Doubt>,
}

impl Worker {
    async fn run(mut self) {
        loop {
            self.wake.borrow_and_update();
            if let Some(job) = self.next() {
                self.process(job).await;
                continue;
            }
            let closing = self.closing();
            tokio::select! {
                changed = self.wake.changed() => if changed.is_err() { return },
                () = sleep_until(closing.unwrap_or_else(Instant::now)), if closing.is_some() => {
                    self.repeat().await;
                }
            }
        }
    }

    fn next(&self) -> Option<Job> {
        let mut waiting = lock(&self.waiting);
        while let Some(job) = waiting.pop_front() {
            if !job.cancelled() {
                return Some(job);
            }
        }
        None
    }

    async fn process(&mut self, mut job: Job) {
        let result = self.deliver(&mut job).await;
        let phase = match &result {
            Ok(_) => CommandPhase::Acknowledged,
            Err(BackendError::Expired) => CommandPhase::Expired,
            Err(BackendError::Superseded) => CommandPhase::Superseded,
            Err(_) => CommandPhase::Failed,
        };
        let saved = self.save(&job, phase, result.as_ref().err(), result.as_ref().ok());
        let result = if let Err(e) = saved { Err(e) } else { result };
        let acknowledged = result.is_ok();
        // L'ACK durable libère le client. La relecture ne retarde ni HTTP ni la demande suivante.
        job.answer(result);
        if let Ok(snapshot) = self.backend.device(&self.device).await {
            let _ = self.events.send(DeviceEvent::Changed { device: snapshot });
        }
        if acknowledged {
            self.observe(Some(&mut job)).await;
        }
    }

    fn save(
        &self,
        job: &Job,
        phase: CommandPhase,
        error: Option<&BackendError>,
        result: Option<&DeviceSnapshot>,
    ) -> Result<(), BackendError> {
        let Some(id) = job.record else {
            return Ok(());
        };
        let error = error
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| BackendError::Journal)?;
        journal(self.store.update_command(
            id,
            phase,
            job.attempts,
            error.as_deref(),
            result,
            job.state_read,
        ))
    }

    /// Envoie les commandes d'une demande dans l'ordre, sans celles que des demandes plus récentes
    /// ont reprises entre-temps.
    async fn deliver(&mut self, job: &mut Job) -> Reply {
        let mut snapshot = self.backend.device(&self.device).await?;
        let (mut sent, mut skipped) = (false, false);
        for command in job.commands.clone() {
            match self.deliver_one(job, command).await? {
                Some(value) => (snapshot, sent) = (value, true),
                None => skipped = true,
            }
        }
        if skipped && !sent {
            return Err(BackendError::Superseded);
        }
        Ok(snapshot)
    }

    /// `None` si la commande est devenue inutile avant son accusé.
    async fn deliver_one(
        &mut self,
        job: &mut Job,
        command: LightCommand,
    ) -> Result<Option<DeviceSnapshot>, BackendError> {
        let mut not_before = self.next_send;
        let (mut tries, mut refusals) = (0_u32, 0_u32);
        loop {
            self.pause(not_before.min(job.deadline), job, &command)
                .await;
            if job.cancelled() {
                return Err(BackendError::Expired);
            }
            if claimed(&self.waiting).covers(command.writes()) {
                return Ok(None);
            }
            let started = Instant::now();
            if started >= job.deadline {
                return Err(BackendError::Expired);
            }
            job.attempts = job.attempts.saturating_add(1);
            let current = if job.record.is_none() {
                scene_transition(command.clone(), job.accepted.elapsed())
            } else {
                command.clone()
            };
            let allowed = if tries == 0 {
                self.config.first_attempt
            } else {
                self.config.attempt_timeout
            };
            let limit = job.deadline.min(started + allowed);
            let outcome = self.attempt(current, started, limit, Some(job)).await;
            tries += 1;
            let error = match outcome {
                Outcome::Answer(Ok(snapshot)) => {
                    self.next_send = Instant::now() + self.config.spacing;
                    self.settle(command, started);
                    return Ok(Some(snapshot));
                }
                Outcome::Answer(Err(e)) => {
                    self.next_send = Instant::now() + self.config.spacing;
                    if !matches!(e, BackendError::Unavailable { .. } | BackendError::Busy) {
                        return Err(e);
                    }
                    self.contest(&command);
                    self.doubt(command.clone());
                    refusals += 1;
                    if job.record.is_none() || refusals >= self.config.attempts {
                        return Err(e);
                    }
                    not_before = self
                        .next_send
                        .max(started + self.config.retry_delay * (1 << refusals.min(8)));
                    e
                }
                // Rien n'a été reçu depuis longtemps : inutile d'espacer davantage.
                Outcome::Silence => {
                    self.contest(&command);
                    self.doubt(command.clone());
                    (self.next_send, not_before) = (Instant::now(), Instant::now());
                    if job.record.is_none() || Instant::now() >= job.deadline {
                        return Err(BackendError::Expired);
                    }
                    BackendError::Unavailable {
                        id: self.device.clone(),
                        availability: Availability::Disconnected,
                    }
                }
                Outcome::Useless => {
                    self.contest(&command);
                    self.doubt(command.clone());
                    self.next_send = Instant::now();
                    if job.cancelled() {
                        return Err(BackendError::Expired);
                    }
                    return Ok(None);
                }
            };
            self.save(job, CommandPhase::Retrying, Some(&error), None)?;
        }
    }

    /// Attend `until`, moins longtemps si la commande devient inutile.
    async fn pause(&mut self, until: Instant, job: &mut Job, command: &LightCommand) {
        while Instant::now() < until
            && !job.cancelled()
            && !claimed(&self.waiting).covers(command.writes())
        {
            tokio::select! {
                () = sleep_until(until) => {}
                Ok(()) = self.wake.changed() => {}
                () = job.abandoned() => {}
            }
        }
    }

    /// Un envoi, jusqu'à sa réponse ou à `limit`. Une commande devenue inutile n'a plus que
    /// `grace` depuis son départ : d'ordinaire la réponse arrive avant, et il n'y a aucun doute sur
    /// son exécution. Sans `job`, l'envoi est une répétition, qui cède à toute demande.
    async fn attempt(
        &mut self,
        command: LightCommand,
        started: Instant,
        limit: Instant,
        mut job: Option<&mut Job>,
    ) -> Outcome {
        let writes = command.writes();
        let (backend, device) = (self.backend.clone(), self.device.clone());
        let send = backend.apply(&device, command);
        tokio::pin!(send);
        loop {
            let useless = match &job {
                Some(job) => job.cancelled() || claimed(&self.waiting).covers(writes),
                None => !lock(&self.waiting).is_empty(),
            };
            let until = if useless {
                limit.min(started + self.config.grace)
            } else {
                limit
            };
            let left = async {
                match &mut job {
                    Some(job) if !job.cancelled() => job.abandoned().await,
                    _ => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                result = &mut send => return Outcome::Answer(result),
                () = sleep_until(until) => {
                    return if useless { Outcome::Useless } else { Outcome::Silence };
                }
                Ok(()) = self.wake.changed() => {}
                () = left => {}
            }
        }
    }

    /// Retient une commande accusée, et oublie celles dont elle a réécrit tous les attributs. Une
    /// extinction fait aussi oublier ce qui allumait la lampe, mais pas sa couleur.
    fn settle(&mut self, command: LightCommand, sent: Instant) {
        self.settled.push(Settled { command, sent });
        let (mut newer, mut off) = (Scope::NONE, false);
        let mut kept: Vec<Settled> = Vec::new();
        while let Some(last) = self.settled.pop() {
            let writes = last.command.writes();
            if !newer.covers(writes) && !(off && writes.meets(Scope::ON)) {
                newer = newer.union(writes);
                off |= last.command.is_off();
                kept.push(last);
            }
        }
        kept.reverse();
        self.settled = kept;
    }

    /// Note un message abandonné sans accusé.
    fn doubt(&mut self, command: LightCommand) {
        let since = Instant::now();
        self.doubts
            .retain(|d| since < d.until || self.settled.iter().any(|s| risks(d, s)));
        self.doubts.push(Doubt {
            command,
            since,
            until: since + self.config.drain,
        });
    }

    /// Une demande plus récente est restée sans accusé : les commandes accusées qui fixaient les
    /// mêmes attributs ne sont plus la dernière volonté connue. Les répéter pourrait défaire ce que
    /// ce message a fait.
    fn contest(&mut self, command: &LightCommand) {
        self.settled
            .retain(|s| s.command == *command || !s.command.writes().meets(command.writes()));
    }

    /// Moment de répéter les commandes accusées qu'un message abandonné a pu défaire.
    fn closing(&self) -> Option<Instant> {
        self.doubts
            .iter()
            .filter(|d| self.settled.iter().any(|s| risks(d, s)))
            .map(|d| d.until)
            .max()
    }

    /// Répète, une fois les messages abandonnés éteints, les commandes accusées qu'ils ont pu
    /// défaire. Ce sont des valeurs absolues : sans incident, la répétition ne change rien. Chacune
    /// a `attempts` essais, à tour de rôle ; une demande qui arrive passe devant.
    async fn repeat(&mut self) {
        let mut due: Vec<usize> = (0..self.settled.len())
            .filter(|i| self.doubts.iter().any(|d| risks(d, &self.settled[*i])))
            .collect();
        for _ in 0..self.config.attempts {
            let mut silent = Vec::new();
            for i in due {
                sleep_until(self.next_send).await;
                if !lock(&self.waiting).is_empty() {
                    return; // La répétition attendra, si elle a encore un sens.
                }
                let started = Instant::now();
                let original = self.settled[i].command.clone();
                let command = scene_transition(original.clone(), self.settled[i].sent.elapsed());
                let limit = started + self.config.first_attempt;
                let outcome = self.attempt(command, started, limit, None).await;
                self.next_send = Instant::now() + self.config.spacing;
                if matches!(outcome, Outcome::Answer(Ok(_))) {
                    self.settled[i].sent = started;
                } else {
                    self.doubt(original);
                    silent.push(i);
                }
            }
            due = silent;
        }
        if !lock(&self.waiting).is_empty() {
            return;
        }
        let now = Instant::now();
        self.doubts.retain(|d| now < d.until);
        if due.is_empty() {
            tracing::info!(device = %self.device, "dernières commandes répétées après un envoi sans réponse");
            self.observe(None).await;
        } else {
            tracing::warn!(device = %self.device, "dernières commandes non répétées : lampe sans réponse");
        }
    }

    /// Relit l'état de la lampe, sauf si une demande attend : c'est elle qui le changera. Un échec
    /// de lecture ne renvoie jamais des commandes déjà acceptées.
    async fn observe(&mut self, mut job: Option<&mut Job>) {
        let now = Instant::now();
        let limit = job
            .as_ref()
            .map_or(now + self.config.observation_timeout, |job| {
                job.deadline.min(now + self.config.observation_timeout)
            });
        let record = job.as_ref().and_then(|job| job.record);
        for read_attempt in 0..2 {
            let read = tokio::select! {
                biased;
                () = arrival(&self.waiting, &mut self.wake) => return,
                read = timeout_at(limit, self.backend.refresh(&self.device)) => read,
            };
            match read {
                Ok(Ok(observed)) => {
                    let saved = match &mut job {
                        Some(job) => {
                            job.state_read = true;
                            self.save(job, CommandPhase::Acknowledged, None, Some(&observed))
                        }
                        None => Ok(()),
                    };
                    if saved.is_ok() {
                        let _ = self.events.send(DeviceEvent::Changed { device: observed });
                    }
                    return;
                }
                Ok(Err(BackendError::Unavailable { .. } | BackendError::Busy))
                    if read_attempt == 0 && Instant::now() + Duration::from_millis(250) < limit =>
                {
                    tracing::warn!(operation = ?record, "lecture d'état à reprendre");
                    sleep(Duration::from_millis(250)).await;
                }
                _ => {
                    tracing::warn!(operation = ?record, "état non confirmé");
                    return;
                }
            }
        }
    }
}

/// Le message abandonné `d` a pu être exécuté après la commande accusée `s`, plus récente, et
/// toucher à ce qu'elle fixe.
fn risks(d: &Doubt, s: &Settled) -> bool {
    d.since <= s.sent
        && s.sent < d.until
        && d.command != s.command
        && d.command.writes().meets(s.command.writes())
}

/// Se termine dès qu'une demande attend.
async fn arrival(waiting: &Waiting, wake: &mut watch::Receiver<()>) {
    while lock(waiting).is_empty() {
        if wake.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}
