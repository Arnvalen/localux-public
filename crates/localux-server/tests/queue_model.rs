//! Les théorèmes de `docs/THEORIE-FILE.md`, contrôlés sur la vraie file avec un réseau qui perd,
//! retarde et répète les messages, en temps virtuel. Chaque tirage est rejouable par sa graine.
//!
//! `LOCALUX_SEEDS=200000 cargo test --release --test queue_model` pour une longue campagne.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use localux_domain::{
    AccessoryEvent, AccessorySnapshot, Availability, DeviceEvent, DeviceId, DeviceSnapshot,
    LightCommand, Scope,
};
use localux_matter::{BackendError, MatterBackend, SimBackend};
use localux_server::commands::{CommandBus, QueueConfig};
use localux_store::{CommandPhase, Store};
use tokio::sync::broadcast;
use tokio::time::{Instant, sleep, sleep_until};

fn lamp_id() -> DeviceId {
    DeviceId::new("sim-e14")
}
fn ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

/// Tirages reproductibles (xorshift).
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        let mut rng = Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for _ in 0..8 {
            rng.below(2);
        }
        rng
    }
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }
}

/// État réel de la lampe : (allumée, luminosité, blanc).
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Bulb {
    on: bool,
    level: u8,
    white: u16,
}
impl Bulb {
    fn run(&mut self, command: &LightCommand) {
        match command {
            LightCommand::SetOn(on) => self.on = *on,
            LightCommand::SetBrightness { pct: 0, .. } => self.on = false,
            LightCommand::SetBrightness { pct, .. } => (self.on, self.level) = (true, *pct),
            LightCommand::SetColorTemperature { kelvin, .. } => self.white = *kelvin,
            LightCommand::SetColor { .. } => unreachable!("non tiré"),
        }
    }
    /// Les attributs de `scope` sont-ils ceux que `command` a fixés ?
    fn shows(&self, command: &LightCommand) -> bool {
        let mut wanted = *self;
        wanted.run(command);
        wanted == *self
    }
}

/// Un appel au backend, dans l'ordre d'envoi.
struct Call {
    command: LightCommand,
    acknowledged: bool,
    /// Avant l'arrêt brutal du tirage, s'il y en a un.
    before_crash: bool,
}

/// Comportement du réseau pour un tirage.
#[derive(Clone)]
struct Weather {
    /// Sur 100 messages : perdus, puis retardés.
    lost: u64,
    late: u64,
    /// Un message en retard arrive au plus après ce temps (hypothèse H2).
    latest: u64,
    /// Coupures radio, en millisecondes depuis le début.
    outages: Vec<(u64, u64)>,
    /// La lampe a redémarré : la session de la passerelle ne vaut plus rien.
    rebooted: bool,
    /// Ancienne bibliothèque : une demande abandonnée continue d'être envoyée.
    forgetful: bool,
}

struct Air {
    weather: Weather,
    rng: Mutex<Rng>,
    start: Instant,
    bulb: Arc<Mutex<Bulb>>,
    calls: Arc<Mutex<Vec<Call>>>,
    valid: Mutex<u32>,
    route: Mutex<Option<u32>>,
    connecting: tokio::sync::Mutex<()>,
}

/// Émissions d'une demande, puis abandon par la bibliothèque (MRP, 2 s de base, ×1,6).
const SENDS: [u64; 5] = [0, 2_200, 4_400, 7_900, 13_500];
const GIVE_UP: u64 = 22_500;
const CONNECT: u64 = 1_000;
/// `ABANDONED_SUSPECT_AFTER` de `vendor/matter-controller`.
const SUSPECT: u64 = 900;

impl Air {
    fn reachable(&self) -> bool {
        let t = u64::try_from(self.start.elapsed().as_millis()).unwrap();
        !self
            .weather
            .outages
            .iter()
            .any(|(from, to)| (*from..*to).contains(&t))
    }

    async fn session(&self) -> u32 {
        // Une connexion commencée va au bout, même si son demandeur est parti.
        let _one = self.connecting.lock().await;
        if let Some(session) = *self.route.lock().unwrap() {
            return session;
        }
        loop {
            sleep(ms(CONNECT)).await;
            if self.reachable() {
                break;
            }
        }
        let mut valid = self.valid.lock().unwrap();
        *valid += 1;
        *self.route.lock().unwrap() = Some(*valid);
        *valid
    }

    /// Une demande vue par la bibliothèque et la lampe : copies, doublons ignorés, accusés perdus.
    async fn request(
        self: Arc<Self>,
        command: LightCommand,
        reply: tokio::sync::oneshot::Sender<()>,
    ) {
        for _ in 0..2 {
            let session = self.session().await;
            let sent = Instant::now();
            let executed = Arc::new(Mutex::new(false));
            let (ack, mut acked) = tokio::sync::mpsc::unbounded_channel();
            for (i, at) in SENDS.iter().enumerate() {
                let next = SENDS.get(i + 1).copied().unwrap_or(GIVE_UP);
                if !self.weather.forgetful && reply.is_closed() {
                    return self.forget(session, sent);
                }
                debug_assert!(sent.elapsed() >= ms(*at));
                let draw = self.rng.lock().unwrap().below(100);
                if draw >= self.weather.lost {
                    let wait = if draw < self.weather.lost + self.weather.late {
                        self.rng.lock().unwrap().below(self.weather.latest)
                    } else {
                        50
                    };
                    let (air, executed, ack) = (self.clone(), executed.clone(), ack.clone());
                    let command = command.clone();
                    tokio::spawn(async move {
                        sleep(ms(wait)).await;
                        if !air.reachable() || *air.valid.lock().unwrap() != session {
                            return;
                        }
                        if !std::mem::replace(&mut *executed.lock().unwrap(), true) {
                            air.bulb.lock().unwrap().run(&command);
                        }
                        let lost = air.rng.lock().unwrap().below(100) < air.weather.lost;
                        sleep(ms(50)).await;
                        if !lost {
                            let _ = ack.send(());
                        }
                    });
                }
                let mut reply_gone = false;
                loop {
                    tokio::select! {
                        biased;
                        _ = acked.recv() => {
                            let _ = reply.send(());
                            return;
                        }
                        () = sleep_until(sent + ms(next)) => break,
                        // Le balayage suit l'abandon de peu : tour de boucle de la bibliothèque.
                        () = sleep(ms(5)), if !reply_gone && !self.weather.forgetful => {
                            reply_gone = reply.is_closed();
                            if reply_gone {
                                return self.forget(session, sent);
                            }
                        }
                    }
                }
            }
            self.evict(session);
        }
    }

    fn forget(&self, session: u32, sent: Instant) {
        if sent.elapsed() >= ms(SUSPECT) {
            self.evict(session);
        }
    }
    fn evict(&self, session: u32) {
        let mut route = self.route.lock().unwrap();
        if *route == Some(session) {
            *route = None;
        }
    }
}

struct Radio {
    sim: SimBackend,
    air: Arc<Air>,
}

#[async_trait]
impl MatterBackend for Radio {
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
        let place = {
            let mut calls = self.air.calls.lock().unwrap();
            calls.push(Call {
                command: command.clone(),
                acknowledged: false,
                before_crash: false,
            });
            calls.len() - 1
        };
        let (reply, answer) = tokio::sync::oneshot::channel();
        tokio::spawn(self.air.clone().request(command, reply));
        if answer.await.is_err() {
            return Err(BackendError::Unavailable {
                id: id.clone(),
                availability: Availability::Disconnected,
            });
        }
        self.air.calls.lock().unwrap()[place].acknowledged = true;
        self.sim.device(id).await
    }
    async fn refresh(&self, id: &DeviceId) -> Result<DeviceSnapshot, BackendError> {
        sleep(ms(100)).await;
        self.sim.device(id).await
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

type Shared = (Arc<Mutex<Bulb>>, Arc<Mutex<Vec<Call>>>);

fn radio(weather: Weather, rng: Rng, (bulb, calls): &Shared) -> Arc<Radio> {
    let valid = if weather.rebooted { 2 } else { 1 };
    Arc::new(Radio {
        sim: SimBackend::kajplats_pair(),
        air: Arc::new(Air {
            weather,
            rng: Mutex::new(rng),
            start: Instant::now(),
            bulb: bulb.clone(),
            calls: calls.clone(),
            valid: Mutex::new(valid),
            route: Mutex::new(Some(1)),
            connecting: tokio::sync::Mutex::new(()),
        }),
    })
}

/// Commande tirée au sort. Chaque valeur est unique dans un tirage, pour reconnaître son auteur.
fn command(rng: &mut Rng, number: u32) -> LightCommand {
    match rng.below(8) {
        0 | 1 => LightCommand::SetOn(false),
        2 => LightCommand::SetOn(true),
        3..=5 => LightCommand::SetBrightness {
            pct: u8::try_from(number).unwrap(),
            transition_ms: 0,
        },
        _ => LightCommand::SetColorTemperature {
            kelvin: 2200 + u16::try_from(number).unwrap(),
            transition_ms: 0,
        },
    }
}

fn scope_of(commands: &[LightCommand], of: fn(&LightCommand) -> Scope) -> Scope {
    commands.iter().fold(Scope::NONE, |all, c| all.union(of(c)))
}

/// Un tirage : plusieurs sources, clients coupés, pannes, et parfois un arrêt brutal suivi d'une
/// reprise. Renvoie le nombre d'états finaux vérifiés, ou la première règle violée.
fn run(seed: u64, config: &QueueConfig, forgetful: bool) -> Result<u64, String> {
    let mut rng = Rng::new(seed);
    let store = Arc::new(Store::open_in_memory().unwrap());
    let shared: Shared = Shared::default();
    let total = 4 + u32::try_from(rng.below(10)).unwrap();
    let crash = rng.below(4) == 0;
    let cut = 1 + u32::try_from(rng.below(u64::from(total))).unwrap();
    let parts = if crash {
        vec![(1, cut), (cut + 1, total)]
    } else {
        vec![(1, total)]
    };
    let count = parts.len();
    // (numéro, commandes, demande manuelle)
    let mut accepted: Vec<(u32, Vec<LightCommand>, bool)> = Vec::new();
    let mut crowded = None;
    for (part, (first, last)) in parts.into_iter().enumerate() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        runtime.block_on(async {
            let from = rng.below(20_000);
            let weather = Weather {
                lost: [0, 10, 30][usize::try_from(rng.below(3)).unwrap()],
                late: [0, 10, 30][usize::try_from(rng.below(3)).unwrap()],
                latest: 4_900,
                outages: vec![(from, from + rng.below(3) * rng.below(20_000))],
                rebooted: rng.below(3) == 0,
                forgetful,
            };
            let noise = Rng::new(rng.below(u64::MAX >> 12));
            let bus = CommandBus::new(
                radio(weather, noise, &shared),
                store.clone(),
                config.clone(),
            );
            bus.recover(true).await.unwrap();
            for number in first..=last {
                let pace = [1, 100, 2_000, 9_000][usize::try_from(rng.below(4)).unwrap()];
                sleep(ms(1 + rng.below(pace))).await;
                let mut commands = vec![command(&mut rng, number)];
                if rng.below(4) == 0 {
                    commands.push(command(&mut rng, number + 50));
                }
                let (bus, key) = (bus.clone(), number.to_string());
                if rng.below(5) == 0 {
                    // Étape de scène, parfois annulée.
                    let life = rng.below(8_000);
                    accepted.push((number, commands.clone(), false));
                    tokio::spawn(async move {
                        let id = lamp_id();
                        let step = bus.apply_batch(&id, commands);
                        let _ = tokio::time::timeout(ms(life), step).await;
                    });
                    continue;
                }
                let sent = commands.clone();
                let request =
                    tokio::spawn(
                        async move { bus.submit(&lamp_id(), sent, Some(&key)).await.is_ok() },
                    );
                sleep(Duration::from_micros(10)).await;
                accepted.push((number, commands, true));
                if rng.below(4) == 0 {
                    request.abort();
                }
                let pending = store
                    .recent_commands()
                    .unwrap()
                    .iter()
                    .filter(|c| !c.phase.terminal())
                    .count();
                if pending > 4 {
                    crowded = Some(pending);
                }
            }
            if crash && part + 1 < count {
                sleep(ms(rng.below(3_000))).await;
                return; // Le runtime disparaît avec toutes ses tâches : arrêt brutal.
            }
            sleep(Duration::from_secs(600)).await;
        });
        if part + 1 < count {
            let mut calls = shared.1.lock().unwrap();
            calls.iter_mut().for_each(|call| call.before_crash = true);
        }
    }
    if let Some(pending) = crowded {
        return Err(format!("T1, graine {seed} : {pending} demandes en cours"));
    }
    // T2 : toute demande acceptée se termine ; `superseded` veut dire reprise par plus récent.
    for (i, (number, commands, manual)) in accepted.iter().enumerate() {
        if !manual {
            continue;
        }
        let record = store
            .command_by_key(&lamp_id(), &number.to_string())
            .unwrap()
            .ok_or_else(|| format!("T2, graine {seed} : #{number} acceptée mais absente"))?;
        if !record.phase.terminal() {
            return Err(format!(
                "T2, graine {seed} : #{number} reste {:?}",
                record.phase
            ));
        }
        let newer = accepted[i + 1..]
            .iter()
            .fold(Scope::NONE, |all, (_, later, _)| {
                all.union(scope_of(later, LightCommand::claims))
            });
        if record.phase == CommandPhase::Superseded
            && !newer.covers(scope_of(commands, LightCommand::writes))
        {
            return Err(format!("T2, graine {seed} : #{number} remplacée à tort"));
        }
    }
    // T3 : une commande accusée que rien n'a contestée ensuite est l'état de la lampe. Sont exclus,
    // comme dans l'énoncé, une répétition restée sans réponse (H4) et un arrêt brutal alors qu'un
    // message abandonné pouvait encore arriver (H5).
    let bulb = *shared.0.lock().unwrap();
    let calls = shared.1.lock().unwrap();
    let mut checked = 0;
    for (i, call) in calls.iter().enumerate() {
        let meets = |other: &Call| other.command.writes().meets(call.command.writes());
        let last = !calls[i + 1..].iter().any(meets);
        let in_doubt = call.before_crash && calls[..i].iter().any(|c| !c.acknowledged && meets(c));
        if !call.acknowledged || !last || in_doubt {
            continue;
        }
        checked += 1;
        if !bulb.shows(&call.command) {
            return Err(format!(
                "T3, graine {seed} : {:?} accusée, mais la lampe est {bulb:?}",
                call.command
            ));
        }
    }
    Ok(checked)
}

fn seeds(default: u64) -> u64 {
    std::env::var("LOCALUX_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// États vérifiés, et tirages en défaut.
fn campaign(seeds: u64, config: &QueueConfig, forgetful: bool) -> (u64, Vec<String>) {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2)) as u64;
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|k| {
                scope.spawn(move || {
                    let (mut checked, mut broken) = (0, Vec::new());
                    for i in 0..seeds / threads {
                        match run(1 + k + threads * i, config, forgetful) {
                            Ok(states) => checked += states,
                            Err(rule) => broken.push(rule),
                        }
                    }
                    (checked, broken)
                })
            })
            .collect();
        let mut total = (0, Vec::new());
        for worker in workers {
            let (checked, broken) = worker.join().unwrap();
            total.0 += checked;
            total.1.extend(broken);
        }
        total
    })
}

#[test]
fn every_random_run_ends_in_the_last_acknowledged_state() {
    let seeds = seeds(2_000);
    let (checked, broken) = campaign(seeds, &QueueConfig::default(), false);
    println!("{seeds} tirages, {checked} états vérifiés");
    assert!(checked > seeds / 2);
    assert!(
        broken.is_empty(),
        "{} tirages en défaut, dont : {:#?}",
        broken.len(),
        &broken[..broken.len().min(5)]
    );
}

/// Témoins : sans la répétition de clôture, ou avec l'ancienne bibliothèque, la même campagne voit
/// des lampes dans un état périmé. Un succès ci-dessus veut donc dire quelque chose.
#[test]
fn the_campaign_detects_stale_states() {
    let without_repeat = QueueConfig {
        drain: Duration::ZERO,
        ..QueueConfig::default()
    };
    for (name, config, forgetful) in [
        ("sans répétition", without_repeat, false),
        ("ancienne bibliothèque", QueueConfig::default(), true),
    ] {
        let (_, broken) = campaign(2_000, &config, forgetful);
        println!("{name} : {} tirages en défaut sur 2000", broken.len());
        assert!(!broken.is_empty(), "{name}");
    }
}

/// T4 : lampe de nouveau joignable. Une extinction aboutit vite, quoi qu'il y ait devant elle.
#[test]
fn switch_off_is_bounded_once_the_lamp_answers() {
    for seed in 1..=200 {
        let mut rng = Rng::new(seed);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        runtime.block_on(async {
            let shared = Shared::default();
            let weather = Weather {
                lost: 0,
                late: 0,
                latest: 1,
                outages: vec![],
                rebooted: rng.below(2) == 0,
                forgetful: false,
            };
            let store = Arc::new(Store::open_in_memory().unwrap());
            let config = QueueConfig::default();
            let noise = Rng::new(seed);
            let bus = CommandBus::new(radio(weather, noise, &shared), store, config.clone());
            for number in 1..=20 {
                let (bus, c) = (bus.clone(), command(&mut rng, number));
                tokio::spawn(async move { bus.submit(&lamp_id(), vec![c], None).await.is_ok() });
                sleep(ms(rng.below(300))).await;
            }
            let asked = Instant::now();
            bus.submit(&lamp_id(), vec![LightCommand::SetOn(false)], None)
                .await
                .unwrap();
            // Session morte : un essai abandonné après `first_attempt`, une connexion, un envoi.
            let bound = config.first_attempt + ms(CONNECT) + 2 * (ms(100) + config.spacing);
            assert!(asked.elapsed() <= bound, "{:?}", asked.elapsed());
            sleep(Duration::from_secs(60)).await;
            assert!(!shared.0.lock().unwrap().on);
        });
    }
}

/// T5 : durée d'envoi constante. Chaque réglage, ou un plus récent, est sur la lampe au plus tard
/// un cycle (accusé + espacement) après ce qu'aurait fait un ordonnanceur connaissant l'avenir, et
/// cette borne est atteinte.
#[test]
fn the_regret_never_exceeds_one_cycle() {
    let mut worst = Duration::ZERO;
    let config = QueueConfig::default();
    let (service, cycle) = (ms(100), ms(100) + config.spacing);
    for seed in 1..=200 {
        let mut rng = Rng::new(seed);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        runtime.block_on(async {
            let shared = Shared::default();
            let weather = Weather {
                lost: 0,
                late: 0,
                latest: 1,
                outages: vec![],
                rebooted: false,
                forgetful: false,
            };
            let store = Arc::new(Store::open_in_memory().unwrap());
            let bus = CommandBus::new(
                radio(weather, Rng::new(seed), &shared),
                store,
                config.clone(),
            );
            let pace = 1 + rng.below(400);
            let mut requests = Vec::new();
            for pct in 1..=60 {
                let (bus, asked) = (bus.clone(), Instant::now());
                let c = LightCommand::SetBrightness {
                    pct,
                    transition_ms: 0,
                };
                requests.push(tokio::spawn(async move {
                    // `superseded` arrive tout de suite : seule compte la valeur qui l'a remplacé.
                    let ok = bus.submit(&lamp_id(), vec![c], None).await.is_ok();
                    (asked, ok.then(Instant::now))
                }));
                sleep(ms(rng.below(pace))).await;
            }
            let mut done = Instant::now() + Duration::from_secs(3600);
            let mut results = Vec::new();
            for request in requests {
                results.push(request.await.unwrap());
            }
            for (asked, acknowledged) in results.into_iter().rev() {
                done = acknowledged.map_or(done, |at| at.min(done));
                worst = worst.max(done - asked - service);
            }
        });
    }
    assert!(worst <= cycle, "{worst:?}");
    assert!(
        worst >= cycle - ms(10),
        "la borne n'est pas serrée : {worst:?}"
    );
}
