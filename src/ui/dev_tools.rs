//! ImGui runs on UE4SS's render thread. Only copied status and bounded
//! requests cross to the game thread, where network and Unreal work belongs.
use std::{
    ffi::{CString, c_char, c_void},
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::PathBuf,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use crate::{game::EntityManager, network::NetworkManager, ui::MenuManager};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CampaignCommand {
    schema: u8,
    run_id: String,
    sequence: u32,
    map_id: String,
    revision: String,
    #[serde(default)]
    action: Option<QualificationAction>,
    #[serde(default)]
    qualification: Option<QualificationRoom>,
}

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum QualificationAction {
    GuestCrash,
    HostStageFinish,
    ObserveMotion,
}

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum QualificationRoom {
    OneLife,
    Retry,
}

pub(super) struct CampaignDriver {
    run_id: String,
    host: bool,
    current: Option<CampaignCommand>,
    next_read: Instant,
    status: &'static str,
    last_spawn: Option<(String, u32, u32)>,
    staged_finish: Option<(u32, u32, u32)>,
    events: std::sync::mpsc::Receiver<CampaignCommand>,
    receipts: std::sync::mpsc::SyncSender<String>,
    _stop: std::sync::mpsc::Sender<()>,
}

impl CampaignDriver {
    pub(super) fn from_environment() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("RUNWAYMP_CAMPAIGN_COMMAND")?);
        let run_id = std::env::var("RUNWAYMP_CAMPAIGN_RUN_ID").ok()?;
        if !path.is_absolute()
            || path.file_name()? != "command.json"
            || run_id.is_empty()
            || run_id.len() > 64
            || !run_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return None;
        }
        let host = match std::env::var("RUNWAYMP_CAMPAIGN_ROLE").ok()?.as_str() {
            "host" => true,
            "guest" => false,
            _ => return None,
        };
        let receipt_path = path.with_file_name(if host { "host.log" } else { "guest.log" });
        let (receipts, receipt_queue) = std::sync::mpsc::sync_channel::<String>(16);
        std::thread::Builder::new()
            .name("runwaymp-campaign-receipts".into())
            .spawn(move || {
                let mut file = None;
                while let Ok(line) = receipt_queue.recv() {
                    if file.is_none() {
                        file = OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&receipt_path)
                            .ok();
                    }
                    let Some(file) = &mut file else { break };
                    if file.write_all(line.as_bytes()).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        let (commands, events) = std::sync::mpsc::sync_channel(1);
        let (stop, stopping) = std::sync::mpsc::channel();
        let command_run_id = run_id.clone();
        std::thread::Builder::new()
            .name("runwaymp-campaign-command".into())
            .spawn(move || {
                let mut sequence = 0;
                loop {
                    let command = File::open(&path).ok().and_then(|file| {
                        let mut bytes = Vec::new();
                        file.take(4097).read_to_end(&mut bytes).ok()?;
                        (bytes.len() <= 4096)
                            .then(|| serde_json::from_slice::<CampaignCommand>(&bytes).ok())
                            .flatten()
                    });
                    if let Some(command) = command.filter(|c| c.valid(&command_run_id, sequence)) {
                        let next = command.sequence;
                        if commands.try_send(command).is_ok() {
                            sequence = next;
                        }
                    }
                    if !matches!(
                        stopping.recv_timeout(Duration::from_millis(250)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            run_id,
            host,
            current: None,
            next_read: Instant::now(),
            status: "",
            last_spawn: None,
            staged_finish: None,
            events,
            receipts,
            _stop: stop,
        })
    }

    pub(super) fn update(
        &mut self,
        menu: &mut MenuManager,
        net: &mut NetworkManager,
        entities: &mut EntityManager,
    ) {
        let now = Instant::now();
        if now < self.next_read {
            return;
        }
        self.next_read = now + Duration::from_millis(250);
        if let Ok(command) = self.events.try_recv() {
            self.current = Some(command);
            self.status = "";
        }
        let Some(command) = &self.current else {
            return;
        };
        if matches!(self.status, "error" | "stopped") {
            return;
        }
        if let Some(action) = command.action {
            let same_race = self
                .last_spawn
                .as_ref()
                .is_some_and(|(worker, epoch, round)| {
                    menu.dev_assignment()
                        .is_some_and(|(_, current)| current == worker)
                        && net.get_session_epoch() == *epoch
                        && net.round_id() == *round
                });
            if !same_race || !net.dev_worker() {
                return;
            }
            let applies = match action {
                QualificationAction::GuestCrash => !self.host,
                QualificationAction::HostStageFinish => self.host,
                QualificationAction::ObserveMotion => true,
            };
            if applies
                && (!net.start_allowed()
                    || !entities.dev_spawn_applied(net.round_id(), net.spawn_generation()))
            {
                return;
            }
            let race = (
                net.get_session_epoch(),
                net.round_id(),
                net.spawn_generation(),
            );
            let success = !applies
                || match action {
                    QualificationAction::GuestCrash => entities.dev_simulate_crash(),
                    QualificationAction::HostStageFinish => {
                        let sent = net.request_dev_stage_finish();
                        self.staged_finish = sent.then_some(race);
                        sent
                    }
                    QualificationAction::ObserveMotion => {
                        entities.dev_observe_motion();
                        true
                    }
                };
            self.status = if success { "stopped" } else { "error" };
            crate::unreal::log(&format!(
                "Native qualification action {} (pid {}, sequence {}, applied {}).",
                self.status,
                std::process::id(),
                command.sequence,
                applies
            ));
            return;
        }
        self.staged_finish = None;
        let room = if command.map_id.is_empty() {
            String::new()
        } else {
            format!("Q-{}-{}", command.run_id, command.sequence)
        };
        let result = menu.dev_campaign_step(
            net,
            self.host,
            &room,
            &command.map_id,
            &command.revision,
            command
                .qualification
                .map(|mode| matches!(mode, QualificationRoom::OneLife)),
        );
        let (state, error) = match result {
            Ok(true) if command.map_id.is_empty() => ("stopped", None),
            Ok(true) => ("ready", None),
            Ok(false) => return,
            Err(error) => ("error", Some(error)),
        };
        if self.status == state {
            return;
        }
        let payload = serde_json::json!({
            "schema":1, "run_id":command.run_id, "sequence":command.sequence, "pid":std::process::id(),
            "role":if self.host {"host"} else {"guest"}, "map_id":command.map_id, "state":state, "error":error,
        });
        if self.record_receipt(format!("Native campaign step: {payload}")) {
            self.status = state;
        }
    }

    fn record_receipt(&self, mut line: String) -> bool {
        line.push('\n');
        self.receipts.try_send(line).is_ok()
    }

    pub(super) fn drive_staged_finish(&mut self, net: &NetworkManager, entities: &EntityManager) {
        let Some((epoch, round, spawn)) = self.staged_finish else {
            return;
        };
        if !net.dev_worker() || net.get_session_epoch() != epoch || net.round_id() != round {
            self.staged_finish = None;
            return;
        }
        let Some(expected) = spawn.checked_add(1) else {
            self.staged_finish = None;
            return;
        };
        if net.spawn_generation() != expected || !entities.dev_spawn_applied(round, expected) {
            return;
        }
        self.staged_finish = None;
        let applied = entities.dev_cross_finish();
        crate::unreal::log(&format!(
            "Native finish approach (pid {}, epoch {epoch}, round {round}, generation {expected}, velocity applied {applied}).",
            std::process::id(),
        ));
    }

    pub(super) fn record_spawn(
        &mut self,
        net: &NetworkManager,
        entities: &EntityManager,
        assignment: Option<(&str, &str)>,
    ) {
        let (Some((room, worker)), Some(command)) = (assignment, self.current.as_ref()) else {
            return;
        };
        if !net.start_allowed() {
            return;
        }
        if command.action.is_some() {
            return;
        }
        let map = net.approved_map();
        let epoch = net.get_session_epoch();
        let round = net.round_id();
        if !net.dev_worker()
            || !map.local_campaign
            || !map.content_verified
            || map.id != command.map_id
            || map.revision != command.revision
            || !entities.dev_campaign_spawn_applied(epoch, round)
            || self
                .last_spawn
                .as_ref()
                .is_some_and(|(last, e, r)| last == worker && *e == epoch && *r == round)
        {
            return;
        }
        let Some(remote_id) = entities.dev_campaign_remote_car(epoch, round) else {
            return;
        };
        use windows_sys::Win32::{
            Foundation::SYSTEMTIME, System::SystemInformation::GetSystemTime,
        };
        let mut utc = SYSTEMTIME::default();
        // GetSystemTime initializes the fixed-size Windows SYSTEMTIME value.
        unsafe { GetSystemTime(&mut utc) };
        let utc = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            utc.wYear, utc.wMonth, utc.wDay, utc.wHour, utc.wMinute, utc.wSecond, utc.wMilliseconds,
        );
        let payload = serde_json::json!({
            "schema": 1, "kind": "native_campaign_spawn", "run_id": self.run_id, "sequence":command.sequence,
            "recorded_utc": utc, "pid": std::process::id(), "player_id": net.get_local_player_id(),
            "remote_player_id": remote_id,
            "room_id": room, "worker_instance_id": worker, "map_id": map.id,
            "revision": map.revision, "content_hash": map.content_hash, "native_id": map.native_id,
            "map_epoch": epoch, "round_id": round, "spawn_generation": 1, "server_phase": "racing",
            "content_verified": true, "start_anchor_verified": true,
            "finish_hook_supported": true, "gameplay_ready": true, "authorized_spawn_applied": true,
        });
        if self.record_receipt(format!("Native campaign spawn: {payload}")) {
            self.last_spawn = Some((worker.to_owned(), epoch, round));
        }
    }
}

impl CampaignCommand {
    fn valid(&self, run_id: &str, sequence: u32) -> bool {
        self.schema == 1
            && self.run_id == run_id
            && self.sequence > sequence
            && ((self.map_id.is_empty()
                && self.revision.is_empty()
                && self.qualification.is_none())
                || (self.action.is_none()
                    && crate::game::campaign::entry(&self.map_id).is_some()
                    && crate::services::content::ContentCache::valid_sha256(&self.revision)))
    }
}

type Allocate = unsafe extern "C" fn(usize, *mut c_void) -> *mut c_void;
type Release = unsafe extern "C" fn(*mut c_void, *mut c_void);

unsafe extern "C" {
    // Exact exports used by UE4SS_ENABLE_IMGUI in the pinned v3.0.1 SDK.
    #[link_name = "?get_current_imgui_context@UE4SSProgram@RC@@SAPEAUImGuiContext@@XZ"]
    fn ue4ss_imgui_context() -> *mut c_void;
    #[link_name = "?get_current_imgui_allocator_functions@UE4SSProgram@RC@@SAXPEAP6APEAX_KPEAX@ZPEAP6AX11@ZPEAPEAX@Z"]
    fn ue4ss_imgui_allocators(
        allocate: *mut Option<Allocate>,
        release: *mut Option<Release>,
        data: *mut *mut c_void,
    );
    fn rm_imgui_bind(context: *mut c_void, allocate: Allocate, release: Release, data: *mut c_void);
    fn rm_imgui_text(first: *const c_char, end: *const c_char);
    fn rm_imgui_separator();
    fn rm_imgui_button(label: *const c_char) -> bool;
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Race {
    epoch: u32,
    round: u32,
    spawn: u32,
}

#[derive(Clone, Copy)]
enum Action {
    Respawn,
    SimulateCrash,
    Teleport(u32),
    LogSnapshot,
}

#[derive(Clone)]
struct Player {
    id: u32,
    name: String,
    spawn: u32,
    age_ms: u64,
    rendered: bool,
}

#[derive(Clone)]
struct Snapshot {
    race: Race,
    summary: String,
    status: String,
    players: Vec<Player>,
    can_drive: bool,
    can_retry: bool,
    can_simulate_crash: bool,
    feedback: String,
}

#[derive(Default)]
struct Mailbox {
    snapshot: Option<Snapshot>,
    action: Option<(Race, Action)>,
}

static MAILBOX: LazyLock<Mutex<Mailbox>> = LazyLock::new(|| Mutex::new(Mailbox::default()));

#[derive(Default)]
pub(super) struct GameThreadState {
    next_publish: Option<Instant>,
    feedback: String,
    pending: Option<(Race, Instant)>,
}

impl GameThreadState {
    pub(super) fn update(
        &mut self,
        net: &mut NetworkManager,
        entities: &mut EntityManager,
        enabled: bool,
    ) {
        if !enabled || !net.dev_worker() {
            if self.next_publish.take().is_some() {
                *self = Self::default();
                *MAILBOX.lock().unwrap_or_else(|error| error.into_inner()) = Mailbox::default();
            }
            return;
        }
        let now = Instant::now();
        if self.next_publish.is_some_and(|next| now < next) {
            return;
        }
        self.next_publish = Some(now + Duration::from_millis(125));
        let action = MAILBOX
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .action
            .take();
        let race = Race {
            epoch: net.get_session_epoch(),
            round: net.round_id(),
            spawn: net.spawn_generation(),
        };
        if let Some((requested, at)) = self.pending {
            if race.epoch != requested.epoch || race.round != requested.round {
                self.pending = None;
                self.feedback.clear();
            } else if race.spawn > requested.spawn
                && entities.dev_spawn_applied(race.round, race.spawn)
            {
                self.pending = None;
                self.feedback = format!("Spawn {} applied.", race.spawn);
            } else if now.duration_since(at) > Duration::from_secs(10) {
                self.pending = None;
                self.feedback =
                    "The new spawn did not complete. Check the race status and try again.".into();
            }
        }
        let mut snapshot = Snapshot {
            race,
            summary: format!(
                "{}  |  Round {}  |  Spawn {}  |  {} ms ping  |  Deleter {}",
                net.get_session_map(),
                race.round,
                race.spawn,
                net.get_ping_ms(),
                if net.is_deleter_enabled() {
                    "on"
                } else {
                    "off"
                }
            ),
            status: entities.game_status().status.clone(),
            players: entities
                .dev_remote_players()
                .into_iter()
                .map(|(id, spawn, age_ms, rendered)| Player {
                    id,
                    name: net.get_player_name(id),
                    spawn,
                    age_ms,
                    rendered,
                })
                .collect(),
            can_drive: net.start_allowed()
                && entities.dev_spawn_applied(race.round, race.spawn)
                && self.pending.is_none(),
            can_retry: !net.is_one_life_match(),
            can_simulate_crash: net.is_one_life_match(),
            feedback: String::new(),
        };
        if let Some((requested, action)) = action
            && requested == race
        {
            match action {
                Action::LogSnapshot => {
                    let players = snapshot
                        .players
                        .iter()
                        .map(Player::status_line)
                        .collect::<Vec<_>>()
                        .join(" | ");
                    crate::unreal::log(&format!(
                        "Dev sync snapshot (pid {}): {} | {} | Remote players: {}",
                        std::process::id(),
                        snapshot.summary,
                        snapshot.status,
                        if players.is_empty() { "none" } else { &players }
                    ));
                    self.feedback = "Sync snapshot written to UE4SS.log.".into();
                }
                Action::Respawn if snapshot.can_drive && snapshot.can_retry => {
                    net.request_retry();
                    self.pending = Some((race, now));
                    self.feedback = "Respawn requested.".into();
                }
                Action::SimulateCrash if snapshot.can_drive && snapshot.can_simulate_crash => {
                    self.feedback = if entities.dev_simulate_crash() {
                        "Triggered the local car's native crash.".into()
                    } else {
                        "The local car could not be crashed in this state.".into()
                    };
                }
                Action::Teleport(id)
                    if snapshot.can_drive
                        && snapshot
                            .players
                            .iter()
                            .any(|player| player.id == id && player.age_ms <= 750)
                        && net.request_dev_teleport(id) =>
                {
                    self.pending = Some((race, now));
                    self.feedback = "Teleport requested.".into();
                }
                _ => self.feedback = "Action unavailable for the current race state.".into(),
            }
        }
        snapshot.feedback.clone_from(&self.feedback);
        snapshot.can_drive &= self.pending.is_none();
        MAILBOX
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot = Some(snapshot);
    }
}

impl Player {
    fn status_line(&self) -> String {
        format!(
            "{} (#{}): spawn {}, update {} ms ago, car {}",
            self.name,
            self.id,
            self.spawn,
            self.age_ms,
            if self.rendered { "present" } else { "missing" }
        )
    }
}

fn text(line: &str) {
    unsafe { rm_imgui_text(line.as_ptr().cast(), line.as_ptr().add(line.len()).cast()) };
}

fn button(label: &str) -> bool {
    CString::new(label).is_ok_and(|label| unsafe { rm_imgui_button(label.as_ptr()) })
}

fn queue(race: Race, action: Action) {
    let mut mailbox = MAILBOX.lock().unwrap_or_else(|error| error.into_inner());
    if mailbox
        .snapshot
        .as_ref()
        .is_some_and(|snapshot| snapshot.race == race)
        && mailbox.action.is_none()
    {
        mailbox.action = Some((race, action));
    }
}

#[unsafe(no_mangle)]
extern "C" fn runwaymp_debug_tab() {
    let _ = std::panic::catch_unwind(|| {
        let context = unsafe { ue4ss_imgui_context() };
        if context.is_null() {
            return;
        }
        let (mut allocate, mut release, mut data) = (None, None, std::ptr::null_mut());
        unsafe { ue4ss_imgui_allocators(&mut allocate, &mut release, &mut data) };
        let (Some(allocate), Some(release)) = (allocate, release) else {
            return;
        };
        unsafe { rm_imgui_bind(context, allocate, release, data) };
        let snapshot = MAILBOX
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot
            .clone();
        let Some(snapshot) = snapshot else {
            text("Join a room on a local RunwayMP development server.");
            return;
        };
        text(&snapshot.summary);
        text(&snapshot.status);
        if snapshot.can_drive && snapshot.can_retry && button("Respawn at start") {
            queue(snapshot.race, Action::Respawn);
        }
        if snapshot.can_drive && snapshot.can_simulate_crash && button("Simulate local crash") {
            queue(snapshot.race, Action::SimulateCrash);
        }
        if button("Log sync snapshot") {
            queue(snapshot.race, Action::LogSnapshot);
        }
        if !snapshot.feedback.is_empty() {
            text(&snapshot.feedback);
        }
        unsafe { rm_imgui_separator() };
        if snapshot.players.is_empty() {
            text("Waiting for updates from another racer.");
        }
        for player in &snapshot.players {
            text(&player.status_line());
            if snapshot.can_drive
                && player.age_ms <= 750
                && button(&format!("Teleport near player #{}", player.id))
            {
                queue(snapshot.race, Action::Teleport(player.id));
            }
        }
    });
}
