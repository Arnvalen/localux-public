//! Tests de transport avec pertes, délais, clients interrompus et reprise sur disque.
mod common;

use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use localux_domain::{
    AccessoryEvent, AccessorySnapshot, Availability, ColorXy, DeviceEvent, DeviceId,
    DeviceSnapshot, LightCommand,
};
use localux_matter::{BackendError, MatterBackend, SimBackend};
use localux_server::commands::{CommandBus, QueueConfig};
use localux_store::{CommandPhase, Store};
use serde_json::{Value, json};
use tokio::{
    sync::broadcast,
    time::{Instant, sleep, timeout},
};
use tower::ServiceExt;

type Log = Vec<(String, LightCommand, Instant)>;

struct Probe {
    sim: SimBackend,
    delay: Mutex<HashMap<String, Duration>>,
    active: Arc<Mutex<HashMap<String, usize>>>,
    overlap: AtomicBool,
    started: AtomicUsize,
    failures: AtomicUsize,
    pretend: AtomicBool,
    read_fails: AtomicBool,
    read_delay: Mutex<Duration>,
    read_failures: Mutex<usize>,
    read_attempts: AtomicUsize,
    log: Mutex<Log>,
}

impl Probe {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            sim: SimBackend::kajplats_pair(),
            delay: Mutex::new(HashMap::new()),
            active: Arc::new(Mutex::new(HashMap::new())),
            overlap: AtomicBool::new(false),
            started: AtomicUsize::new(0),
            failures: AtomicUsize::new(0),
            pretend: AtomicBool::new(false),
            read_fails: AtomicBool::new(false),
            read_delay: Mutex::new(Duration::ZERO),
            read_failures: Mutex::new(0),
            read_attempts: AtomicUsize::new(0),
            log: Mutex::new(Vec::new()),
        })
    }
    fn delay(&self, device: &str, ms: u64) {
        self.delay
            .lock()
            .unwrap()
            .insert(device.into(), Duration::from_millis(ms));
    }
    async fn started(&self, count: usize) {
        for _ in 0..1000 {
            if self.started.load(Ordering::SeqCst) >= count {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("aucun envoi démarré");
    }
    fn commands(&self) -> Vec<LightCommand> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .map(|(_, c, _)| c.clone())
            .collect()
    }
}

struct Active {
    map: Arc<Mutex<HashMap<String, usize>>>,
    id: String,
}
impl Drop for Active {
    fn drop(&mut self) {
        *self.map.lock().unwrap().get_mut(&self.id).unwrap() -= 1;
    }
}

#[async_trait]
impl MatterBackend for Probe {
    async fn devices(&self) -> Result<Vec<DeviceSnapshot>, BackendError> {
        self.sim.devices().await
    }
    async fn device(&self, id: &DeviceId) -> Result<DeviceSnapshot, BackendError> {
        self.sim.device(id).await
    }
    async fn apply(
        &self,
        id: &DeviceId,
        command: LightCommand,
    ) -> Result<DeviceSnapshot, BackendError> {
        let name = id.as_str().to_owned();
        {
            let mut active = self.active.lock().unwrap();
            let count = active.entry(name.clone()).or_default();
            *count += 1;
            if *count > 1 {
                self.overlap.store(true, Ordering::SeqCst);
            }
        }
        let _guard = Active {
            map: self.active.clone(),
            id: name.clone(),
        };
        self.log
            .lock()
            .unwrap()
            .push((name.clone(), command.clone(), Instant::now()));
        self.started.fetch_add(1, Ordering::SeqCst);
        let delay = self
            .delay
            .lock()
            .unwrap()
            .get(&name)
            .copied()
            .unwrap_or_default();
        sleep(delay).await;
        let mut count = self.failures.load(Ordering::SeqCst);
        let fail = loop {
            if count == 0 {
                break false;
            }
            match self.failures.compare_exchange_weak(
                count,
                count - 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break true,
                Err(actual) => count = actual,
            }
        };
        if fail {
            return Err(BackendError::Unavailable {
                id: id.clone(),
                availability: Availability::Disconnected,
            });
        }
        if self.pretend.load(Ordering::SeqCst) {
            self.sim.device(id).await
        } else {
            self.sim.apply(id, command).await
        }
    }
    async fn refresh(&self, id: &DeviceId) -> Result<DeviceSnapshot, BackendError> {
        self.read_attempts.fetch_add(1, Ordering::SeqCst);
        let delay = *self.read_delay.lock().unwrap();
        if !delay.is_zero() {
            sleep(delay).await;
        }
        let transient_failure = {
            let mut remaining = self.read_failures.lock().unwrap();
            if *remaining > 0 {
                *remaining -= 1;
                true
            } else {
                false
            }
        };
        if self.read_fails.load(Ordering::SeqCst) || transient_failure {
            Err(BackendError::Unavailable {
                id: id.clone(),
                availability: Availability::Disconnected,
            })
        } else {
            self.sim.device(id).await
        }
    }
    fn subscribe(&self) -> broadcast::Receiver<DeviceEvent> {
        self.sim.subscribe()
    }
    async fn accessories(&self) -> Result<Vec<AccessorySnapshot>, BackendError> {
        self.sim.accessories().await
    }
    fn subscribe_accessories(&self) -> broadcast::Receiver<AccessoryEvent> {
        self.sim.subscribe_accessories()
    }
}

fn id(s: &str) -> DeviceId {
    DeviceId::new(s)
}
fn config() -> QueueConfig {
    QueueConfig {
        spacing: Duration::ZERO,
        retry_delay: Duration::from_millis(10),
        ..Default::default()
    }
}
fn setup(config: QueueConfig) -> (Arc<CommandBus>, Arc<Probe>, Arc<Store>) {
    let probe = Probe::new();
    let store = Arc::new(Store::open_in_memory().unwrap());
    (
        CommandBus::new(probe.clone(), store.clone(), config),
        probe,
        store,
    )
}
fn brightness(pct: u8) -> LightCommand {
    LightCommand::SetBrightness {
        pct,
        transition_ms: 0,
    }
}
fn color(kelvin: u16) -> LightCommand {
    LightCommand::SetColorTemperature {
        kelvin,
        transition_ms: 0,
    }
}
fn phase(store: &Store, key: &str) -> CommandPhase {
    store
        .command_by_key(&id("sim-e14"), key)
        .unwrap()
        .unwrap()
        .phase
}
fn send(
    bus: &Arc<CommandBus>,
    key: &str,
    commands: Vec<LightCommand>,
) -> tokio::task::JoinHandle<Result<DeviceSnapshot, BackendError>> {
    let bus = bus.clone();
    let key = key.to_string();
    tokio::spawn(async move { bus.submit(&id("sim-e14"), commands, Some(&key)).await })
}

#[tokio::test(start_paused = true)]
async fn manual_and_scene_batches_never_overlap_or_interleave() {
    let (bus, probe, _) = setup(config());
    probe.delay("sim-e14", 30);
    let manual = vec![LightCommand::SetOn(true), brightness(20)];
    let scene = vec![
        LightCommand::SetColor {
            color: ColorXy::D65,
            transition_ms: 0,
        },
        brightness(80),
    ];
    let a = send(&bus, "manual", manual.clone());
    probe.started(1).await;
    let b = {
        let bus = bus.clone();
        let scene = scene.clone();
        tokio::spawn(async move { bus.apply_batch(&id("sim-e14"), scene).await })
    };
    a.await.unwrap().unwrap();
    b.await.unwrap().unwrap();
    assert!(!probe.overlap.load(Ordering::SeqCst));
    // La scène reprend la luminosité : celle de la demande manuelle, plus ancienne, ne part pas.
    assert_eq!(
        probe.commands(),
        [vec![LightCommand::SetOn(true)], scene].concat()
    );
}

#[tokio::test(start_paused = true)]
async fn a_slow_e14_does_not_block_the_e27() {
    let (bus, probe, _) = setup(config());
    probe.delay("sim-e14", 1000);
    let slow = send(&bus, "slow", vec![LightCommand::SetOn(true)]);
    probe.started(1).await;
    timeout(
        Duration::from_millis(50),
        bus.submit(
            &id("sim-e27"),
            vec![LightCommand::SetOn(true)],
            Some("fast"),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!slow.is_finished());
    slow.await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_manual_request_is_never_refused_and_replaces_what_it_covers() {
    let (bus, probe, store) = setup(config());
    probe.delay("sim-e14", 300);
    let first = send(&bus, "first", vec![LightCommand::SetOn(true)]);
    probe.started(1).await;
    // Bien plus de demandes que l'ancienne file n'en acceptait (17).
    let mut others = Vec::new();
    for pct in 1..=40 {
        others.push(send(&bus, &format!("level-{pct}"), vec![brightness(pct)]));
        others.push(send(
            &bus,
            &format!("white-{pct}"),
            vec![color(2200 + u16::from(pct))],
        ));
        tokio::task::yield_now().await;
    }
    first.await.unwrap().unwrap();
    let mut results = Vec::new();
    for other in others {
        results.push(other.await.unwrap());
    }
    let last = results.len() - 2;
    assert!(
        results[..last]
            .iter()
            .all(|r| matches!(r, Err(BackendError::Superseded)))
    );
    assert!(results[last..].iter().all(Result::is_ok));
    assert_eq!(
        probe.commands(),
        vec![LightCommand::SetOn(true), brightness(40), color(2240)]
    );
    assert_eq!(phase(&store, "level-39"), CommandPhase::Superseded);
    assert_eq!(phase(&store, "level-40"), CommandPhase::Acknowledged);
}

#[tokio::test(start_paused = true)]
async fn waiting_scene_steps_stay_bounded() {
    let (bus, probe, _) = setup(QueueConfig {
        capacity: 1,
        ..config()
    });
    probe.delay("sim-e14", 300);
    let first = send(&bus, "first", vec![brightness(10)]);
    probe.started(1).await;
    let step = |pct| {
        let bus = bus.clone();
        tokio::spawn(async move { bus.apply(&id("sim-e14"), brightness(pct)).await })
    };
    let waiting = step(20);
    tokio::task::yield_now().await;
    assert!(matches!(step(30).await.unwrap(), Err(BackendError::Busy)));
    let manual = send(&bus, "manual", vec![color(3000)]);
    first.await.unwrap().unwrap();
    waiting.await.unwrap().unwrap();
    manual.await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn switch_off_does_not_wait_for_a_silent_setting() {
    let (bus, probe, store) = setup(config());
    probe.delay("sim-e14", 600_000);
    let start = Instant::now();
    let setting = send(&bus, "setting", vec![brightness(80)]);
    probe.started(1).await;
    sleep(Duration::from_secs(3)).await;
    probe.delay("sim-e14", 100);
    bus.submit(
        &id("sim-e14"),
        vec![LightCommand::SetOn(false)],
        Some("off"),
    )
    .await
    .unwrap();
    assert!(start.elapsed() < Duration::from_millis(3200));
    assert!(matches!(
        setting.await.unwrap(),
        Err(BackendError::Superseded)
    ));
    assert_eq!(phase(&store, "setting"), CommandPhase::Superseded);
    assert_eq!(
        probe.commands(),
        vec![brightness(80), LightCommand::SetOn(false)]
    );
}

#[tokio::test(start_paused = true)]
async fn a_slow_state_read_gives_way_to_the_next_request() {
    let (bus, probe, _) = setup(config());
    *probe.read_delay.lock().unwrap() = Duration::from_secs(4);
    bus.submit(&id("sim-e14"), vec![brightness(80)], Some("setting"))
        .await
        .unwrap();
    sleep(Duration::from_millis(200)).await;
    let asked = Instant::now();
    bus.submit(
        &id("sim-e14"),
        vec![LightCommand::SetOn(false)],
        Some("off"),
    )
    .await
    .unwrap();
    assert!(asked.elapsed() < Duration::from_millis(50));
}

/// Un message abandonné peut encore arriver : la commande accusée ensuite est répétée une fois ce
/// message éteint. Sans abandon, aucune répétition.
#[tokio::test(start_paused = true)]
async fn the_last_command_is_repeated_once_after_an_abandoned_message() {
    let (bus, probe, store) = setup(config());
    probe.delay("sim-e14", 600_000);
    let old = send(&bus, "old", vec![brightness(80)]);
    probe.started(1).await;
    sleep(Duration::from_secs(1)).await;
    probe.delay("sim-e14", 50);
    let start = Instant::now();
    send(&bus, "off", vec![LightCommand::SetOn(false)])
        .await
        .unwrap()
        .unwrap();
    assert!(old.await.unwrap().is_err());
    sleep(Duration::from_secs(60)).await;
    let log = probe.log.lock().unwrap().clone();
    assert_eq!(log.len(), 3, "une seule répétition : {log:?}");
    assert_eq!(log[2].1, LightCommand::SetOn(false));
    assert!(log[2].2 - start >= Duration::from_secs(5));
    assert_eq!(phase(&store, "off"), CommandPhase::Acknowledged);
    drop(log);
    send(&bus, "later", vec![brightness(30)])
        .await
        .unwrap()
        .unwrap();
    sleep(Duration::from_secs(60)).await;
    assert_eq!(probe.commands().len(), 4);
}

/// Une vieille couleur en retard ne doit pas réapparaître au prochain allumage : la couleur accusée
/// est répétée même si la lampe a été éteinte entre-temps, et rien ne la rallume.
#[tokio::test(start_paused = true)]
async fn a_color_is_repeated_even_after_a_switch_off() {
    let (bus, probe, _) = setup(config());
    probe.delay("sim-e14", 600_000);
    let old = send(&bus, "old", vec![color(2700)]);
    probe.started(1).await;
    sleep(Duration::from_secs(1)).await;
    probe.delay("sim-e14", 50);
    for (key, command) in [
        ("white", color(4000)),
        ("level", brightness(80)),
        ("off", LightCommand::SetOn(false)),
    ] {
        send(&bus, key, vec![command]).await.unwrap().unwrap();
    }
    assert!(old.await.unwrap().is_err());
    sleep(Duration::from_secs(60)).await;
    assert_eq!(
        probe.commands(),
        vec![
            color(2700),
            color(4000),
            brightness(80),
            LightCommand::SetOn(false),
            color(4000)
        ]
    );
}

/// Une commande plus récente, restée sans réponse, a peut-être été exécutée : rien de plus ancien
/// n'est répété par-dessus.
#[tokio::test(start_paused = true)]
async fn nothing_is_repeated_over_a_newer_unanswered_command() {
    let (bus, probe, store) = setup(QueueConfig {
        lifetime: Duration::from_secs(3),
        ..config()
    });
    probe.delay("sim-e14", 600_000);
    let first = send(&bus, "first", vec![brightness(80)]);
    probe.started(1).await;
    sleep(Duration::from_secs(1)).await;
    probe.delay("sim-e14", 50);
    send(&bus, "second", vec![brightness(40)])
        .await
        .unwrap()
        .unwrap();
    assert!(first.await.unwrap().is_err());
    probe.delay("sim-e14", 600_000);
    assert!(
        send(&bus, "off", vec![LightCommand::SetOn(false)])
            .await
            .unwrap()
            .is_err()
    );
    assert_eq!(phase(&store, "off"), CommandPhase::Expired);
    probe.delay("sim-e14", 50);
    sleep(Duration::from_secs(60)).await;
    assert_eq!(probe.commands().last(), Some(&LightCommand::SetOn(false)));
}

#[tokio::test(start_paused = true)]
async fn a_request_overtaken_by_its_client_is_not_executed_when_it_arrives_late() {
    let (bus, probe, store) = setup(config());
    let newer = bus
        .prepare(&id("sim-e14"), vec![brightness(20)], Some("newer"))
        .await
        .unwrap()
        .replacing(vec!["late".into()]);
    bus.submit_prepared(newer).await.unwrap();
    assert!(matches!(
        bus.submit(&id("sim-e14"), vec![brightness(90)], Some("late"))
            .await,
        Err(BackendError::Superseded)
    ));
    assert_eq!(probe.commands(), vec![brightness(20)]);
    assert_eq!(phase(&store, "late"), CommandPhase::Superseded);
}

/// Après un arrêt, seules repartent les demandes que le registre aurait gardées.
#[tokio::test(start_paused = true)]
async fn recovery_rebuilds_the_register() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let store = Arc::new(Store::open_in_memory().unwrap());
    for (key, command) in [
        ("white", color(3000)),
        ("level", brightness(70)),
        ("newer", brightness(30)),
    ] {
        store
            .enqueue_command(&id("sim-e14"), Some(key), &[command], now, now + 20_000)
            .unwrap();
    }
    let probe = Probe::new();
    let bus = CommandBus::new(probe.clone(), store.clone(), config());
    bus.recover(true).await.unwrap();
    sleep(Duration::from_secs(1)).await;
    assert_eq!(probe.commands(), vec![color(3000), brightness(30)]);
    assert_eq!(phase(&store, "level"), CommandPhase::Superseded);
    assert_eq!(phase(&store, "newer"), CommandPhase::Acknowledged);
}

#[tokio::test(start_paused = true)]
async fn accepted_command_survives_a_disconnected_client_and_is_deduplicated() {
    let (bus, probe, store) = setup(config());
    probe.delay("sim-e14", 200);
    let request = send(&bus, "lost-response", vec![LightCommand::SetOn(true)]);
    probe.started(1).await;
    request.abort();
    sleep(Duration::from_millis(300)).await;
    let result = bus
        .submit(
            &id("sim-e14"),
            vec![LightCommand::SetOn(true)],
            Some("lost-response"),
        )
        .await
        .unwrap();
    assert!(result.state.on);
    assert_eq!(probe.commands().len(), 1);
    let record = store
        .command_by_key(&id("sim-e14"), "lost-response")
        .unwrap()
        .unwrap();
    assert_eq!(record.phase, CommandPhase::Acknowledged);
    assert!(record.state_read);
    assert!(matches!(
        bus.submit(&id("sim-e14"), vec![brightness(90)], Some("lost-response"))
            .await,
        Err(BackendError::Conflict)
    ));
    assert_eq!(probe.commands().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn retries_are_bounded_spaced_and_recorded() {
    let (bus, probe, store) = setup(QueueConfig {
        spacing: Duration::from_millis(100),
        ..config()
    });
    probe.failures.store(2, Ordering::SeqCst);
    bus.submit(&id("sim-e14"), vec![brightness(60)], Some("retry"))
        .await
        .unwrap();
    let log = probe.log.lock().unwrap();
    assert_eq!(log.len(), 3);
    for pair in log.windows(2) {
        assert!(pair[1].2 - pair[0].2 >= Duration::from_millis(100));
    }
    assert_eq!(
        store
            .command_by_key(&id("sim-e14"), "retry")
            .unwrap()
            .unwrap()
            .attempts,
        3
    );
}

#[tokio::test(start_paused = true)]
async fn an_expired_command_is_not_sent_late() {
    let (bus, probe, store) = setup(QueueConfig {
        lifetime: Duration::from_millis(100),
        ..config()
    });
    probe.delay("sim-e14", 1000);
    let first = send(&bus, "first", vec![brightness(10)]);
    probe.started(1).await;
    let second = send(&bus, "expired", vec![color(3000)]);
    assert!(matches!(first.await.unwrap(), Err(BackendError::Expired)));
    assert!(matches!(second.await.unwrap(), Err(BackendError::Expired)));
    assert_eq!(
        store
            .command_by_key(&id("sim-e14"), "expired")
            .unwrap()
            .unwrap()
            .phase,
        CommandPhase::Expired
    );
    assert_eq!(probe.commands(), vec![brightness(10)]);
}

#[tokio::test(start_paused = true)]
async fn switch_off_supersedes_every_old_setting_and_yields_to_a_later_intent() {
    let (bus, probe, store) = setup(config());
    probe.delay("sim-e14", 100);
    let first = send(&bus, "active", vec![brightness(10)]);
    probe.started(1).await;
    let old = send(&bus, "old", vec![brightness(20)]);
    tokio::task::yield_now().await;
    let off = send(&bus, "off", vec![LightCommand::SetOn(false)]);
    tokio::task::yield_now().await;
    let newer = send(&bus, "newer", vec![brightness(80)]);
    first.await.unwrap().unwrap();
    assert!(matches!(old.await.unwrap(), Err(BackendError::Superseded)));
    assert!(matches!(off.await.unwrap(), Err(BackendError::Superseded)));
    newer.await.unwrap().unwrap();
    assert_eq!(
        store
            .command_by_key(&id("sim-e14"), "old")
            .unwrap()
            .unwrap()
            .phase,
        CommandPhase::Superseded
    );
    assert_eq!(probe.commands(), vec![brightness(10), brightness(80)]);
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_scene_off_does_not_erase_accepted_manual_work() {
    let (bus, probe, _) = setup(config());
    probe.delay("sim-e14", 100);
    let active = send(&bus, "active", vec![brightness(10)]);
    probe.started(1).await;
    let manual = send(&bus, "manual", vec![brightness(40)]);
    let scene = {
        let bus = bus.clone();
        tokio::spawn(async move { bus.apply(&id("sim-e14"), LightCommand::SetOn(false)).await })
    };
    tokio::task::yield_now().await;
    scene.abort();
    let _ = scene.await;
    active.await.unwrap().unwrap();
    manual.await.unwrap().unwrap();
    assert_eq!(probe.commands(), vec![brightness(10), brightness(40)]);
}

#[tokio::test(start_paused = true)]
async fn ack_is_distinct_from_the_reported_state_and_read_failure_does_not_resend() {
    let (bus, probe, store) = setup(config());
    probe.pretend.store(true, Ordering::SeqCst);
    let result = bus
        .submit(
            &id("sim-e14"),
            vec![LightCommand::SetOn(true)],
            Some("ack-only"),
        )
        .await
        .unwrap();
    assert!(
        !result.state.on,
        "l'ACK ne doit pas inventer un état allumé"
    );
    probe.read_fails.store(true, Ordering::SeqCst);
    bus.submit(&id("sim-e14"), vec![brightness(90)], Some("read-failure"))
        .await
        .unwrap();
    let record = store
        .command_by_key(&id("sim-e14"), "read-failure")
        .unwrap()
        .unwrap();
    assert_eq!(record.phase, CommandPhase::Acknowledged);
    assert!(!record.state_read);
    assert_eq!(probe.commands().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn disk_journal_recovers_only_unfinished_and_unexpired_setters() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let path = std::env::temp_dir().join(format!(
        "localux-commands-{}-{}.db",
        std::process::id(),
        now
    ));
    {
        let store = Store::open(&path).unwrap();
        let (pending, _) = store
            .enqueue_command(
                &id("sim-e14"),
                Some("recovered"),
                &[brightness(70)],
                now,
                now + 10_000,
            )
            .unwrap();
        store
            .update_command(pending.id, CommandPhase::Sending, 1, None, None, false)
            .unwrap();
        store
            .enqueue_command(
                &id("sim-e14"),
                Some("expired"),
                &[brightness(20)],
                now - 10_000,
                now - 1,
            )
            .unwrap();
    }
    let store = Arc::new(Store::open(&path).unwrap());
    let probe = Probe::new();
    let bus = CommandBus::new(probe.clone(), store.clone(), config());
    bus.recover(true).await.unwrap();
    let result = bus
        .submit(&id("sim-e14"), vec![brightness(70)], Some("recovered"))
        .await
        .unwrap();
    assert_eq!(result.state.brightness_pct, Some(70));
    assert_eq!(probe.commands(), vec![brightness(70)]);
    assert_eq!(
        store
            .command_by_key(&id("sim-e14"), "expired")
            .unwrap()
            .unwrap()
            .phase,
        CommandPhase::Expired
    );
    drop(bus);
    tokio::task::yield_now().await;
    drop(store);
    std::fs::remove_file(&path).unwrap();
}

async fn with_key(app: &Router, payload: Value, key: &str) -> (StatusCode, Value) {
    with_headers(app, payload, &[("Idempotency-Key", key)]).await
}

async fn with_headers(
    app: &Router,
    payload: Value,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(Method::PUT)
        .uri("/api/devices/sim-e14/state")
        .header("Content-Type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request.body(Body::from(payload.to_string())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test(start_paused = true)]
async fn api_deduplicates_requests_and_journal_requires_authentication() {
    let (app, sim) = common::app(None).await;
    let mut events = sim.subscribe();
    assert_eq!(
        with_key(&app, json!({"on":true}), "same").await.0,
        StatusCode::OK
    );
    assert_eq!(
        with_key(&app, json!({"on":true}), "same").await.0,
        StatusCode::OK
    );
    assert_eq!(
        with_key(&app, json!({"on":false}), "same").await.0,
        StatusCode::CONFLICT
    );
    let mut count = 0;
    while events.try_recv().is_ok() {
        count += 1;
    }
    assert_eq!(count, 1);
    let records = common::get(&app, "/api/commands").await;
    assert_eq!(records.as_array().unwrap().len(), 1);
    assert_eq!(records[0]["phase"], "acknowledged");
    let (protected, _) = common::app(Some(common::TOKEN)).await;
    assert_eq!(
        common::call(&protected, Method::GET, "/api/commands", None, None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
}

/// Le téléphone a doublé `old-1` et `old-2` sans savoir si elles étaient arrivées.
#[tokio::test(start_paused = true)]
async fn api_ignores_a_request_its_client_has_replaced() {
    let (app, sim) = common::app(None).await;
    let off = [
        ("Idempotency-Key", "off"),
        ("Replaces-Keys", "old-1, old-2"),
    ];
    let (status, _) = with_headers(&app, json!({"on": false}), &off).await;
    assert_eq!(status, StatusCode::OK);
    let mut events = sim.subscribe();
    for key in ["old-1", "old-2"] {
        let (status, body) = with_key(&app, json!({"brightness_pct": 80}), key).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "command_superseded");
    }
    assert!(events.try_recv().is_err(), "la lampe n'a rien reçu");
    assert_eq!(
        common::get(&app, "/api/devices/sim-e14").await["state"]["on"],
        false
    );
    let many = vec!["k"; 65].join(",");
    for invalid in ["", "a,,b", "é", many.as_str()] {
        let headers = [("Idempotency-Key", "other"), ("Replaces-Keys", invalid)];
        let (status, _) = with_headers(&app, json!({"on": true}), &headers).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_room_dispatches_to_healthy_bulbs_while_another_is_silent() {
    let (app, sim) = common::app(None).await;
    let (_, room) = common::send(
        &app,
        Method::POST,
        "/api/rooms",
        json!({"name":"Salon","devices":["sim-e14","sim-e27"]}),
    )
    .await;
    sim.set_delay(&id("sim-e14"), Duration::from_secs(60))
        .unwrap();
    let request = {
        let app = app.clone();
        tokio::spawn(async move {
            common::send(
                &app,
                Method::PUT,
                &format!("/api/rooms/{}/state", room["id"]),
                json!({"on":true}),
            )
            .await
        })
    };
    sleep(Duration::from_millis(200)).await;
    assert!(sim.device(&id("sim-e27")).await.unwrap().state.on);
    assert!(!request.is_finished());
    let (_, result) = request.await.unwrap();
    assert_eq!(result["updated"][0]["id"], "sim-e27");
    assert_eq!(result["errors"][0]["device"], "sim-e14");
}

#[tokio::test(start_paused = true)]
async fn replaying_an_old_http_request_does_not_stop_a_new_scene() {
    let (app, _) = common::app(None).await;
    assert_eq!(
        with_key(&app, json!({"on":true}), "old-tap").await.0,
        StatusCode::OK
    );
    let (_, scene) = common::send(
        &app,
        Method::POST,
        "/api/scenes",
        json!({
            "schema":1, "name":"Après", "fade_ms":500,
            "tracks":[{"device":"sim-e14","keyframes":[{"t_ms":0,"brightness_pct":60}]}]
        }),
    )
    .await;
    let (status, _) = common::call(
        &app,
        Method::POST,
        &format!("/api/scenes/{}/activate", scene["id"]),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        with_key(&app, json!({"on":true}), "old-tap").await.0,
        StatusCode::OK
    );
    assert_eq!(
        with_key(&app, json!({"on":false}), "old-tap").await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        common::get(&app, "/api/runs")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn recovery_does_not_replay_work_with_an_untrusted_or_rewound_clock() {
    for trusted in [false, true] {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let store = Arc::new(Store::open_in_memory().unwrap());
        let created = if trusted { now + 5000 } else { now };
        store
            .enqueue_command(
                &id("sim-e14"),
                Some("unsafe-clock"),
                &[LightCommand::SetOn(true)],
                created,
                created + 10_000,
            )
            .unwrap();
        let probe = Probe::new();
        let bus = CommandBus::new(probe.clone(), store.clone(), config());
        bus.recover(trusted).await.unwrap();
        assert_eq!(
            store
                .command_by_key(&id("sim-e14"), "unsafe-clock")
                .unwrap()
                .unwrap()
                .phase,
            CommandPhase::Expired
        );
        assert!(probe.commands().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn permanent_refusal_is_recorded_without_retries() {
    let (bus, probe, store) = setup(config());
    let color = vec![LightCommand::SetColor {
        color: ColorXy::D65,
        transition_ms: 0,
    }];
    assert!(matches!(
        bus.submit(&id("sim-e27"), color.clone(), Some("refused"))
            .await,
        Err(BackendError::Rejected(_))
    ));
    assert!(matches!(
        bus.submit(&id("sim-e27"), color, Some("refused")).await,
        Err(BackendError::Rejected(_))
    ));
    let record = store
        .command_by_key(&id("sim-e27"), "refused")
        .unwrap()
        .unwrap();
    assert_eq!(record.phase, CommandPhase::Failed);
    assert_eq!(record.attempts, 1);
    assert_eq!(probe.commands().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn simultaneous_duplicate_admissions_cannot_preempt_twice() {
    let (bus, probe, _) = setup(config());
    let first = bus
        .prepare(&id("sim-e14"), vec![brightness(10)], Some("same-admission"))
        .await
        .unwrap();
    assert!(matches!(
        bus.prepare(&id("sim-e14"), vec![brightness(10)], Some("same-admission"))
            .await,
        Err(BackendError::Busy)
    ));
    bus.submit_prepared(first).await.unwrap();
    bus.submit(&id("sim-e14"), vec![brightness(10)], Some("same-admission"))
        .await
        .unwrap();
    assert_eq!(probe.commands().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_slow_initial_connection_is_allowed_without_overlapping_retries() {
    let (bus, probe, store) = setup(config());
    // Le premier essai, limité à 6 s, ne suffit pas ; le suivant va au bout.
    probe.delay("sim-e14", 15_000);
    bus.submit(
        &id("sim-e14"),
        vec![brightness(55)],
        Some("first-connection"),
    )
    .await
    .unwrap();
    let record = store
        .command_by_key(&id("sim-e14"), "first-connection")
        .unwrap()
        .unwrap();
    assert_eq!(record.attempts, 2);
    assert!(!probe.overlap.load(Ordering::SeqCst));
}

#[tokio::test(start_paused = true)]
async fn durable_ack_does_not_wait_for_observation_and_does_not_fake_confirmation() {
    let (bus, probe, store) = setup(config());
    *probe.read_delay.lock().unwrap() = Duration::from_secs(3);
    let started = Instant::now();
    bus.submit(
        &id("sim-e14"),
        vec![brightness(55)],
        Some("async-observation"),
    )
    .await
    .unwrap();
    assert!(started.elapsed() < Duration::from_millis(50));
    let record = store
        .command_by_key(&id("sim-e14"), "async-observation")
        .unwrap()
        .unwrap();
    assert_eq!(record.phase, CommandPhase::Acknowledged);
    assert!(
        !record.state_read,
        "un ACK rapide ne doit pas prétendre avoir relu l'état"
    );
    sleep(Duration::from_millis(3100)).await;
    let record = store
        .command_by_key(&id("sim-e14"), "async-observation")
        .unwrap()
        .unwrap();
    assert!(record.state_read);
    assert_eq!(record.result.unwrap().state.brightness_pct, Some(55));
    assert_eq!(probe.commands().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_transient_observation_failure_retries_only_the_read() {
    let (bus, probe, store) = setup(config());
    *probe.read_failures.lock().unwrap() = 1;
    bus.submit(&id("sim-e14"), vec![brightness(55)], Some("read-retry"))
        .await
        .unwrap();
    sleep(Duration::from_millis(500)).await;
    let record = store
        .command_by_key(&id("sim-e14"), "read-retry")
        .unwrap()
        .unwrap();
    assert_eq!(record.phase, CommandPhase::Acknowledged);
    assert!(record.state_read);
    assert_eq!(record.attempts, 1);
    assert_eq!(probe.commands().len(), 1);
    assert_eq!(probe.read_attempts.load(Ordering::SeqCst), 2);
}

/// Service démarré sur une base modifiée par `sql` après l'admission d'une commande.
async fn app_after(name: &str, sql: &str) -> Router {
    let dir = std::env::temp_dir().join(format!("localux-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("localux.db");
    let store = Arc::new(Store::open(&path).unwrap());
    let device = DeviceId::new("sim-e14");
    store
        .enqueue_command(&device, None, &[LightCommand::SetOn(true)], 1, 2)
        .unwrap();
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch(sql).unwrap();
    drop(other);
    let clock = Arc::new(localux_server::clock::TestClock::new(common::local(
        "2026-11-09T21:00",
    )));
    let (app, _) = common::app_with(store, clock).await;
    std::fs::remove_dir_all(&dir).ok();
    app
}

#[tokio::test]
async fn an_unreadable_journal_row_does_not_block_the_lamps() {
    let app = app_after(
        "ligne-illisible",
        r#"UPDATE commands SET payload = '[{"type":"futur"}]'"#,
    )
    .await;
    for lamp in ["sim-e27", "sim-e14"] {
        let uri = format!("/api/devices/{lamp}/state");
        let (status, body) = common::send(&app, Method::PUT, &uri, json!({ "on": true })).await;
        assert_eq!(status, StatusCode::OK, "{lamp} : {body}");
    }
    common::get(&app, "/api/health").await;
    assert_eq!(
        common::get(&app, "/api/commands")
            .await
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[tokio::test]
async fn health_reports_an_unusable_journal() {
    let app = app_after("journal-absent", "DROP TABLE commands").await;
    let (status, body) = common::call(&app, Method::GET, "/api/health", None, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["status"], "command_journal");
}
