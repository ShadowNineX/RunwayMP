//! Master and UDP room workers. Each worker owns its ENet host on one thread;
//! the mod and all Unreal code are outside this process.

use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener},
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{
    admission::{AdmissionIssuer, random_id},
    api::Api,
    auth::{Auth, Verifier},
    catalog::{ApprovedContent, Catalog},
    http,
    match_runtime::{MatchConfig, MatchPhase, Transform},
    platform::{
        MapRevision, Platform, RoomSettings, WorkerAssignment, WorkerCommand, WorkerSnapshot,
        Workers,
    },
    transport::TransportConfig,
    worker::{ManagedWorker, WorkerCommand as RaceCommand, WorkerConfig, WorkerEvent},
};

pub struct MasterConfig {
    pub address: SocketAddr,
    pub local_dev_auth: bool,
    pub advertise_host: String,
    pub worker_base_port: u16,
    pub max_rooms: usize,
    pub catalog_path: PathBuf,
    pub content_dir: Option<PathBuf>,
    pub content_origin: Option<String>,
    pub content_budget_bytes: u64,
    pub admission_key: PathBuf,
    pub steam_helper: Option<PathBuf>,
    pub tls: Option<(PathBuf, PathBuf)>,
}

pub fn run_master(config: MasterConfig) -> io::Result<()> {
    validate_master(&config)?;
    let tls = config
        .tls
        .as_ref()
        .map(|(cert, key)| http::load_tls(cert, key))
        .transpose()?;
    let listener = TcpListener::bind(config.address)?;
    let key = read_bounded(&config.admission_key, 4096)?;
    let issuer = AdmissionIssuer::new(key.trim_ascii()).map_err(io::Error::other)?;
    let json = read_bounded(&config.catalog_path, 8 * 1024 * 1024)?;
    let revisions: Vec<MapRevision> = serde_json::from_slice(&json).map_err(io::Error::other)?;
    let catalog = Catalog::new(revisions, config.local_dev_auth).map_err(io::Error::other)?;
    let content = config
        .content_dir
        .as_ref()
        .map(|path| ApprovedContent::load(path, &catalog, config.content_budget_bytes))
        .transpose()
        .map_err(io::Error::other)?;
    if content.is_none()
        && let Some(origin) = config.content_origin.as_deref()
    {
        let origin = url::Url::parse(origin).map_err(io::Error::other)?;
        if catalog.revisions().any(|map| {
            map.custom_content
                && url::Url::parse(&map.download_url).is_ok_and(|url| {
                    url.origin() == origin.origin() && url.path().starts_with("/v1/content/")
                })
        }) {
            return Err(invalid("owned content routes require --content-dir"));
        }
    }
    let verifier = if config.local_dev_auth {
        Verifier::Loopback
    } else {
        Verifier::steam_helper(
            config
                .steam_helper
                .ok_or_else(|| invalid("master requires --steam-helper"))?,
        )
    };
    let platform = Arc::new_cyclic(|master| {
        let pool = WorkerPool {
            workers: HashMap::new(),
            retiring: Vec::new(),
            master: master.clone(),
            issuer: issuer.clone(),
            advertise_host: config.advertise_host,
            bind: if config.local_dev_auth {
                Ipv4Addr::LOCALHOST
            } else {
                Ipv4Addr::UNSPECIFIED
            },
            #[cfg(feature = "dev-tools")]
            local_dev_auth: config.local_dev_auth,
            base_port: config.worker_base_port,
            max_rooms: config.max_rooms,
        };
        Mutex::new(Platform::with_issuer(
            pool,
            catalog.revisions().cloned(),
            config.max_rooms,
            issuer,
        ))
    });
    let write_timeout = Duration::from_secs(if content.is_some() { 90 } else { 15 });
    let api = Arc::new(Api::new(Auth::new(verifier), catalog, platform, content));
    let api_weak = Arc::downgrade(&api);
    thread::Builder::new()
        .name("runwaymp-master-maintenance".into())
        .spawn(move || {
            loop {
                thread::sleep(Duration::from_secs(1));
                let Some(api) = api_weak.upgrade() else {
                    break;
                };
                api.tick();
            }
        })?;
    eprintln!("[RunwayMP] Master listening on {}", listener.local_addr()?);
    http::serve(
        listener,
        tls,
        write_timeout,
        Arc::new(move |request| api.handle(request)),
    )
}

fn validate_master(config: &MasterConfig) -> io::Result<()> {
    if !(1..=1024).contains(&config.max_rooms)
        || config.worker_base_port == 0
        || usize::from(config.worker_base_port) + config.max_rooms - 1 > u16::MAX as usize
    {
        return Err(invalid("invalid room count or worker port range"));
    }
    if config.advertise_host.is_empty()
        || config.advertise_host.len() > 253
        || !config
            .advertise_host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
    {
        return Err(invalid("master requires a valid advertised worker host"));
    }
    if config.local_dev_auth {
        if !config.address.ip().is_loopback()
            || config.tls.is_some()
            || config.advertise_host != "127.0.0.1"
        {
            return Err(invalid(
                "local development requires loopback HTTP and 127.0.0.1 workers",
            ));
        }
    } else if !config.address.ip().is_loopback() && config.tls.is_none() {
        return Err(invalid("public master control API requires TLS"));
    }
    Ok(())
}

fn read_bounded(path: &std::path::Path, limit: u64) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut out)?;
    if out.len() as u64 > limit {
        return Err(invalid("operator configuration input is too large"));
    }
    Ok(out)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

struct WorkerPool {
    workers: HashMap<String, WorkerHandle>,
    retiring: Vec<(u16, thread::JoinHandle<()>)>,
    master: Weak<Mutex<Platform<Self>>>,
    issuer: AdmissionIssuer,
    advertise_host: String,
    bind: Ipv4Addr,
    #[cfg(feature = "dev-tools")]
    local_dev_auth: bool,
    base_port: u16,
    max_rooms: usize,
}

struct WorkerHandle {
    port: u16,
    instance_id: String,
    commands: mpsc::SyncSender<RaceCommand>,
    stop: Arc<AtomicBool>,
    thread: thread::JoinHandle<()>,
}

impl Workers for WorkerPool {
    fn allocate(
        &mut self,
        room_id: &str,
        settings: &RoomSettings,
    ) -> Result<WorkerAssignment, String> {
        let map = settings.playlist.first().ok_or("playlist is empty")?;
        self.retiring.retain(|(_, thread)| !thread.is_finished());
        let port = (0..self.max_rooms)
            .map(|index| self.base_port + index as u16)
            .find(|port| {
                !self.workers.values().any(|worker| worker.port == *port)
                    && !self.retiring.iter().any(|(retiring, _)| retiring == port)
            })
            .ok_or("worker capacity reached")?;
        let instance_id = random_id("worker_").map_err(|error| error.to_string())?;
        let config = match_config(room_id, &instance_id, settings, map);
        let master = self.master.clone();
        let issuer = self.issuer.clone();
        let (bound_tx, bound_rx) = mpsc::sync_channel(1);
        let (commands, incoming) = mpsc::sync_channel(32);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let listen = SocketAddr::V4(SocketAddrV4::new(self.bind, port));
        let room = room_id.to_owned();
        let assigned_worker = instance_id.clone();
        #[cfg(feature = "dev-tools")]
        let dev_tools = self.local_dev_auth && listen.ip().is_loopback();
        let thread = thread::Builder::new()
            .name(format!("runwaymp-room-{port}"))
            .spawn(move || {
                let admission_master = master.clone();
                let admission_room = room.clone();
                let admission = Arc::new(move |token: &str| {
                    let claims = issuer
                        .verify_worker(token, &admission_room, &assigned_worker, SystemTime::now())
                        .ok()?;
                    let master = admission_master.upgrade()?;
                    master.lock().ok()?.confirm_admission(&claims).ok()?;
                    Some(claims.player_id)
                });
                let worker = ManagedWorker::bind(WorkerConfig {
                    transport: TransportConfig {
                        listen,
                        max_players: 8,
                        admission: Some(admission),
                    },
                    match_config: config,
                    #[cfg(feature = "dev-tools")]
                    dev_tools,
                });
                match worker {
                    Ok(worker) => {
                        if bound_tx.send(Ok(())).is_ok() {
                            eprintln!("[RunwayMP] Room worker listening on {listen}");
                            run_worker(worker, incoming, master, &room, stop_worker);
                        }
                    }
                    Err(error) => {
                        let _ = bound_tx.send(Err(error.to_string()));
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        bound_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| "room worker did not start".to_owned())??;
        self.workers.insert(
            room_id.to_owned(),
            WorkerHandle {
                port,
                instance_id: instance_id.clone(),
                commands,
                stop,
                thread,
            },
        );
        Ok(WorkerAssignment {
            endpoint: format!("{}:{port}", self.advertise_host),
            ip: self.advertise_host.clone(),
            port,
            instance_id,
        })
    }

    fn release(&mut self, room_id: &str) {
        if let Some(handle) = self.workers.remove(room_id) {
            handle.stop.store(true, Ordering::Release);
            self.retiring.push((handle.port, handle.thread));
        }
    }

    fn command(&mut self, room_id: &str, command: WorkerCommand) -> Result<(), String> {
        let worker = self.workers.get(room_id).ok_or("room worker unavailable")?;
        let command = match command {
            WorkerCommand::Start { racers, .. } => RaceCommand::Start(racers),
            WorkerCommand::CancelStart { .. } => RaceCommand::CancelStart,
            WorkerCommand::Leave { player_id } => RaceCommand::RemovePlayer(player_id),
            WorkerCommand::Settings { settings } => {
                let map = settings.playlist.first().ok_or("playlist is empty")?;
                RaceCommand::SetNextMap(match_config(room_id, &worker.instance_id, &settings, map))
            }
            WorkerCommand::SetNextMap { settings, selected } => RaceCommand::SetNextMap(
                match_config(room_id, &worker.instance_id, &settings, &selected),
            ),
        };
        worker
            .commands
            .try_send(command)
            .map_err(|_| "worker command queue unavailable".into())
    }
}

fn run_worker(
    mut worker: ManagedWorker,
    incoming: mpsc::Receiver<RaceCommand>,
    master: Weak<Mutex<Platform<WorkerPool>>>,
    room: &str,
    stop: Arc<AtomicBool>,
) {
    let mut previous = None;
    while !stop.load(Ordering::Acquire) {
        for _ in 0..32 {
            match incoming.try_recv() {
                Ok(command) => {
                    let _ = worker.queue(command);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }
        let events = worker.step();
        let state = worker.snapshot();
        if state.stopped {
            return;
        }
        if !events.is_empty() || previous.as_ref() != Some(&state) {
            let deadline = state.deadline_ms.map(|deadline| {
                let remaining = deadline.saturating_sub(worker.transport().now_ms());
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64;
                now.saturating_add(remaining)
            });
            let snapshot = WorkerSnapshot {
                phase: phase_name(state.phase).into(),
                round_generation: u64::from(state.round_id),
                ready_players: state.ready_players,
                deadline_unix_ms: deadline.unwrap_or_default(),
                map_id: state.map_id.clone(),
                message: String::new(),
            };
            let Some(master) = master.upgrade() else {
                return;
            };
            let Ok(mut platform) = master.lock() else {
                return;
            };
            for event in events {
                match event {
                    WorkerEvent::Connected { identity, .. } => {
                        platform.mark_connected(room, &identity);
                    }
                    WorkerEvent::PlayerName { identity, name } => {
                        platform.set_display_name(room, &identity, name);
                    }
                    WorkerEvent::Disconnected {
                        identity: Some(identity),
                        ..
                    } => {
                        platform.mark_disconnected(room, &identity, SystemTime::now());
                    }
                    WorkerEvent::Rejected { identity, .. } => {
                        platform.mark_admission_rejected(room, &identity, SystemTime::now());
                    }
                    _ => {}
                }
            }
            if previous.as_ref() != Some(&state) {
                let _ = platform.update_worker(room, snapshot);
                previous = Some(state);
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn phase_name(phase: MatchPhase) -> &'static str {
    match phase {
        MatchPhase::Waiting => "waiting",
        MatchPhase::Preparing => "preparing",
        MatchPhase::Loading => "loading",
        MatchPhase::Staging => "staging",
        MatchPhase::Countdown => "countdown",
        MatchPhase::Racing => "racing",
        MatchPhase::Results => "results",
    }
}

fn match_config(
    room_id: &str,
    worker_id: &str,
    settings: &RoomSettings,
    map: &MapRevision,
) -> MatchConfig {
    MatchConfig {
        room_id: room_id.into(),
        worker_id: worker_id.into(),
        mode: settings.mode.clone(),
        deleter_enabled: settings.deleter_enabled,
        allow_join_in_progress: settings.allow_join_in_progress,
        map_id: map.id.clone(),
        map_epoch: 0,
        start: Transform {
            position: map.start.map(|value| value as f32),
            rotation: map.rotation,
            map_epoch: 0,
        },
        finish_min: map.finish_min,
        finish_max: map.finish_max,
        has_finish_bounds: true,
        manual_start: settings.custom,
        min_players: if settings.custom { 1 } else { 2 },
        max_players: 8,
        race_limit_ms: u64::from(settings.round_limit_minutes) * 60_000,
        finish_grace_ms: 0,
        results_duration_ms: 0,
    }
}
