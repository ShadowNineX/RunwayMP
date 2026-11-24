#![allow(clippy::collapsible_if, clippy::too_many_arguments)]

use super::validation::{valid_camera_pose, valid_player_name_with_empty};
use super::{
    is_newer_sequence, valid_appearance, valid_map_id, valid_player_name, valid_transform,
    valid_vehicle_animation, validate_endpoint,
};
use crate::protocol::{
    self, CAR_BUMPS_ENABLED, CameraPose, CarBumpPacket, ClientTransformPacket, DEFAULT_RULES,
    PacketType, PlayerPacket, RemoteCrashPacket, SpawnGrantPacket, VALID_RULES_MASK,
    VehicleAnimation,
};
use rusty_enet::{EventNoRef, Host, HostSettings, Packet, PacketKind, PeerID};
use std::{
    collections::{HashMap, HashSet},
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    time::Instant,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Failed,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApprovedMapMetadata {
    pub id: String,
    pub revision: String,
    pub content_hash: String,
    pub cache_path: String,
    pub native_id: String,
    pub native_path: String,
    pub build_identifier: String,
    pub custom_content: bool,
    pub local_campaign: bool,
    pub content_verified: bool,
    pub start_anchor_verified: bool,
    pub expected_start_present: bool,
    pub expected_start_x: f32,
    pub expected_start_y: f32,
    pub expected_start_z: f32,
    pub expected_pitch: f32,
    pub expected_yaw: f32,
    pub expected_roll: f32,
    pub finish_hook_supported: bool,
}
pub struct NetworkManager {
    host: Option<Host<UdpSocket>>,
    peer: Option<PeerID>,
    state: State,
    started: Option<Instant>,
    local_player_id: u32,
    player_count: u32,
    next_sequence: u32,
    host_id: u32,
    session_epoch: u32,
    has_session: bool,
    rules: u8,
    session_map: String,
    roster: HashSet<u32>,
    names: HashMap<u32, String>,
    appearances: HashMap<u32, String>,
    display_name: String,
    display_appearance: String,
    appearance_sent: bool,
    local_correction: Option<PlayerPacket>,
    last_bump_sequence: Option<u32>,
    bumps: Vec<CarBumpPacket>,
    level_clock: Option<(u32, u32, u64, Instant)>,
    last_error: String,
    admission_token: String,
    managed_match: bool,
    #[cfg(feature = "dev-tools")]
    loopback_worker: bool,
    managed_state_seen: bool,
    match_phase: u8,
    match_mode: u8,
    round_id: u32,
    spawn_generation: u32,
    terminal_players: HashMap<u32, u8>,
    crashed_generations: HashMap<u32, u32>,
    remote_crashes: Vec<RemoteCrashPacket>,
    match_deadline_ms: u64,
    race_start_ms: u64,
    clock_offset_ms: i64,
    clock_received: Option<Instant>,
    clock_uncertainty_ms: u32,
    next_ping: Option<Instant>,
    last_ping_ms: u64,
    spawn_grant: Option<SpawnGrantPacket>,
    approved_map: ApprovedMapMetadata,
    native_ready_sent: bool,
    native_ready_round: u32,
    ready_intent: bool,
    clock_origin: Instant,
}
impl Default for NetworkManager {
    fn default() -> Self {
        Self {
            host: None,
            peer: None,
            state: State::Disconnected,
            started: None,
            local_player_id: 0,
            player_count: 0,
            next_sequence: 0,
            host_id: 0,
            session_epoch: 0,
            has_session: false,
            rules: DEFAULT_RULES,
            session_map: String::new(),
            roster: HashSet::new(),
            names: HashMap::new(),
            appearances: HashMap::new(),
            display_name: String::new(),
            display_appearance: String::new(),
            appearance_sent: false,
            local_correction: None,
            last_bump_sequence: None,
            bumps: vec![],
            level_clock: None,
            last_error: String::new(),
            admission_token: String::new(),
            managed_match: false,
            #[cfg(feature = "dev-tools")]
            loopback_worker: false,
            managed_state_seen: false,
            match_phase: 0,
            match_mode: 0,
            round_id: 0,
            spawn_generation: 0,
            terminal_players: HashMap::new(),
            crashed_generations: HashMap::new(),
            remote_crashes: Vec::new(),
            match_deadline_ms: 0,
            race_start_ms: 0,
            clock_offset_ms: 0,
            clock_received: None,
            clock_uncertainty_ms: u32::MAX,
            next_ping: None,
            last_ping_ms: 0,
            spawn_grant: None,
            approved_map: ApprovedMapMetadata::default(),
            native_ready_sent: false,
            native_ready_round: 0,
            ready_intent: false,
            clock_origin: Instant::now(),
        }
    }
}
impl NetworkManager {
    pub fn new() -> Self {
        Self::default()
    }
    fn now_ms(&self) -> u64 {
        self.clock_origin.elapsed().as_millis() as u64
    }
    fn reset_session(&mut self) {
        self.local_player_id = 0;
        self.player_count = 0;
        self.has_session = false;
        self.rules = DEFAULT_RULES;
        self.host_id = 0;
        self.session_epoch = 0;
        self.session_map.clear();
        self.roster.clear();
        self.names.clear();
        self.appearances.clear();
        self.appearance_sent = false;
        self.local_correction = None;
        self.last_bump_sequence = None;
        self.bumps.clear();
        self.level_clock = None;
        self.managed_match = false;
        #[cfg(feature = "dev-tools")]
        {
            self.loopback_worker = false;
        }
        self.managed_state_seen = false;
        self.admission_token.clear();
        self.ready_intent = false;
        self.native_ready_sent = false;
        self.spawn_grant = None;
        self.approved_map = ApprovedMapMetadata::default();
        self.match_phase = 0;
        self.match_mode = 0;
        self.round_id = 0;
        self.spawn_generation = 0;
        self.terminal_players.clear();
        self.crashed_generations.clear();
        self.remote_crashes.clear();
        self.match_deadline_ms = 0;
        self.race_start_ms = 0;
        self.clock_offset_ms = 0;
        self.clock_received = None;
        self.clock_uncertainty_ms = u32::MAX;
        self.next_ping = None;
        self.last_ping_ms = 0
    }
    fn fail(&mut self, message: impl Into<String>) {
        self.host = None;
        self.peer = None;
        self.reset_session();
        self.state = State::Failed;
        self.last_error = message.into()
    }
    pub fn initialize(&mut self, ip: &str, port: u16, display_name: &str, token: &str) -> bool {
        self.shutdown();
        if !valid_player_name_with_empty(display_name, true) {
            self.fail(
                "Player name must be valid UTF-8, at most 32 bytes, without control characters.",
            );
            return false;
        }
        if let Err(e) = validate_endpoint(ip, port) {
            self.fail(e);
            return false;
        }
        let host_name = if ip == "localhost" { "127.0.0.1" } else { ip };
        let Ok(addr) = format!("{host_name}:{port}").parse::<SocketAddr>() else {
            self.fail("Could not resolve server address");
            return false;
        };
        let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
            self.fail("Failed to create ENet client host");
            return false;
        };
        let settings = HostSettings {
            peer_limit: 1,
            channel_limit: 2,
            ..Default::default()
        };
        let Ok(mut host) = Host::new(socket, settings) else {
            self.fail("Failed to create ENet client host");
            return false;
        };
        let peer_id = match host.connect(addr, 2, protocol::VERSION as u32) {
            Ok(peer) => peer.id(),
            Err(_) => {
                self.fail("No available peer for server connection");
                return false;
            }
        };
        self.host = Some(host);
        self.peer = Some(peer_id);
        self.display_name = display_name.into();
        self.admission_token = token.into();
        self.managed_match = !token.is_empty();
        #[cfg(feature = "dev-tools")]
        {
            self.loopback_worker = addr.ip().is_loopback();
        }
        self.started = Some(Instant::now());
        self.state = State::Connecting;
        true
    }
    pub fn shutdown(&mut self) {
        // Preserve ENet's explicit disconnect so the relay can promptly prune
        // this roster entry instead of retaining it until its timeout.
        if let (Some(host), Some(peer)) = (self.host.as_mut(), self.peer) {
            if let Some(peer) = host.get_peer_mut(peer) {
                peer.disconnect(0);
                host.flush();
            }
        }
        self.host = None;
        self.peer = None;
        self.reset_session();
        self.next_sequence = 0;
        self.started = None;
        self.state = State::Disconnected;
        self.last_error.clear()
    }
    fn send(&mut self, channel: u8, data: Vec<u8>, reliable: bool, error: &str) -> bool {
        let Some(id) = self.peer else { return false };
        let Some(host) = self.host.as_mut() else {
            return false;
        };
        let p = if reliable {
            Packet::reliable(data)
        } else {
            Packet::unreliable(data)
        };
        if host
            .get_peer_mut(id)
            .is_none_or(|peer| peer.send(channel, &p).is_err())
        {
            self.fail(error);
            false
        } else {
            true
        }
    }
    fn send_reliable(&mut self, data: Vec<u8>, error: &str) -> bool {
        self.send(1, data, true, error)
    }
    pub fn update<F, L>(&mut self, mut on_remote: F, mut on_left: L)
    where
        F: FnMut(&PlayerPacket),
        L: FnMut(u32),
    {
        let mut events = Vec::new();
        if let Some(host) = self.host.as_mut() {
            for _ in 0..256 {
                match host.service() {
                    Ok(Some(e)) => events.push(e.no_ref()),
                    Ok(None) => break,
                    Err(_) => {
                        self.fail("Network socket failed. Check your connection and rejoin.");
                        return;
                    }
                }
            }
        } else {
            return;
        }
        for e in events {
            match e {
                EventNoRef::Connect { .. } => {
                    if self.managed_match {
                        let token = self.admission_token.clone();
                        match protocol::authenticate(&token) {
                            Some(p) => {
                                self.send_reliable(p, "Could not authenticate with match server.");
                            }
                            None => self.fail("Admission token is invalid."),
                        }
                    }
                }
                EventNoRef::Disconnect { .. } => {
                    self.peer = None;
                    self.reset_session();
                    self.state = State::Failed;
                    self.last_error = "Disconnected from server".into()
                }
                EventNoRef::Receive {
                    channel_id, packet, ..
                } => self.handle_packet(
                    channel_id,
                    packet.data(),
                    packet.kind() == PacketKind::Reliable,
                    &mut on_remote,
                    &mut on_left,
                ),
            }
        }
        if self.state == State::Connecting
            && self
                .started
                .is_some_and(|t| t.elapsed().as_millis() >= 10_000)
        {
            self.fail("Connection timed out. Check the server address, UDP port, and matching mod versions.")
        }
        if self.state == State::Connected
            && self.managed_match
            && self.next_ping.is_none_or(|t| Instant::now() >= t)
        {
            let n = self.now_ms();
            self.send(
                0,
                protocol::time_ping(n),
                false,
                "Could not synchronize clock.",
            );
            self.last_ping_ms = n;
            self.next_ping = Some(Instant::now() + std::time::Duration::from_secs(1));
        }
    }
    fn handle_packet<F, L>(
        &mut self,
        ch: u8,
        d: &[u8],
        reliable: bool,
        on_remote: &mut F,
        on_left: &mut L,
    ) where
        F: FnMut(&PlayerPacket),
        L: FnMut(u32),
    {
        let Some(h) = protocol::header(d) else { return };
        match h.packet_type {
            PacketType::Welcome if ch == 1 && self.state == State::Connecting => {
                if let Some((id, count)) = protocol::welcome(d) {
                    if id != 0 && count != 0 {
                        self.local_player_id = id;
                        self.player_count = count;
                        self.state = State::Connected;
                        let n = self.display_name.clone();
                        if !n.is_empty() {
                            self.set_player_name(&n)
                        }
                        let a = self.display_appearance.clone();
                        if !a.is_empty() {
                            self.set_appearance(&a)
                        }
                    }
                }
            }
            PacketType::PlayerJoined | PacketType::PlayerLeft if ch == 1 && self.is_connected() => {
                if let Some((id, count)) = protocol::player_event(d, h.packet_type) {
                    self.player_count = count;
                    if h.packet_type == PacketType::PlayerJoined {
                        self.roster.insert(id);
                    } else {
                        self.roster.remove(&id);
                        self.crashed_generations.remove(&id);
                        self.names.remove(&id);
                        self.appearances.remove(&id);
                        if id != self.local_player_id {
                            on_left(id)
                        }
                    }
                }
            }
            PacketType::SessionState if ch == 1 && self.is_connected() => {
                if let Some((host, count, epoch, map, rules)) = protocol::session_state(d) {
                    if host != 0
                        && count != 0
                        && rules & !VALID_RULES_MASK == 0
                        && valid_map_id(&map)
                        && (map.is_empty() || epoch != 0)
                    {
                        let changed = epoch != self.session_epoch;
                        self.host_id = host;
                        self.player_count = count;
                        self.session_epoch = epoch;
                        self.session_map = map;
                        self.rules = rules;
                        self.has_session = true;
                        if changed {
                            self.managed_state_seen = false;
                            self.ready_intent = false;
                            self.native_ready_sent = false;
                            self.local_correction = None;
                            self.level_clock = None;
                            self.last_bump_sequence = None;
                            self.bumps.clear();
                            // A map epoch starts a new managed round namespace.
                            // Keeping an old round here rejects the worker's
                            // fresh round-zero MatchState after map rotation.
                            self.match_phase = 0;
                            self.match_mode = 0;
                            self.round_id = 0;
                            self.spawn_generation = 0;
                            self.terminal_players.clear();
                            self.crashed_generations.clear();
                            self.remote_crashes.clear();
                            self.match_deadline_ms = 0;
                            self.race_start_ms = 0;
                            self.spawn_grant = None;
                        }
                    }
                }
            }
            PacketType::PlayerName if ch == 1 && self.is_connected() => {
                if let Some((id, name)) = protocol::player_name(d) {
                    if (id == self.local_player_id || self.roster.contains(&id))
                        && valid_player_name(&name)
                    {
                        self.names.insert(id, name);
                    }
                }
            }
            PacketType::PlayerAppearance if ch == 1 && self.is_connected() => {
                if let Some((id, a)) = protocol::player_appearance(d) {
                    if (id == self.local_player_id || self.roster.contains(&id))
                        && valid_appearance(&a)
                    {
                        self.appearances.insert(id, a);
                    }
                }
            }
            PacketType::LevelClock if ch == 1 && self.is_connected() => {
                if let Some(p) = protocol::LevelClockPacket::decode(d) {
                    if self.has_session
                        && !self.session_map.is_empty()
                        && p.map_epoch == self.session_epoch
                        && p.event_sequence != 0
                        && self
                            .level_clock
                            .is_none_or(|(_, s, _, _)| is_newer_sequence(p.event_sequence, s))
                    {
                        self.level_clock =
                            Some((p.map_epoch, p.event_sequence, p.elapsed_ms, Instant::now()))
                    }
                }
            }
            PacketType::CarBump if ch == 1 && self.is_connected() => {
                if let Some(p) = CarBumpPacket::decode(d) {
                    let valid = p.delta_velocity.iter().all(|x| x.is_finite())
                        && p.delta_velocity.iter().map(|x| x * x).sum::<f32>() <= 160000.;
                    // Bumps are tied to the level clock, not wall time. A
                    // delayed reliable packet must not kick a car after the
                    // collision is over, and a future timestamp must not
                    // schedule a fabricated impulse.
                    let clock_valid =
                        self.level_clock
                            .is_some_and(|(epoch, _, elapsed, received)| {
                                if epoch != self.session_epoch
                                    || received.elapsed().as_millis() > 1500
                                {
                                    return false;
                                }
                                let estimated = elapsed
                                    + received.elapsed().as_millis() as u64
                                    + (u64::from(self.get_ping_ms()) / 2).min(250);
                                if p.issued_ms >= estimated {
                                    p.issued_ms - estimated <= 250
                                } else {
                                    estimated - p.issued_ms <= 500
                                }
                            });
                    if self.has_session
                        && self.rules & CAR_BUMPS_ENABLED != 0
                        && p.map_epoch == self.session_epoch
                        && p.event_sequence != 0
                        && self
                            .last_bump_sequence
                            .is_none_or(|s| is_newer_sequence(p.event_sequence, s))
                        && valid
                        && clock_valid
                    {
                        self.last_bump_sequence = Some(p.event_sequence);
                        if self.bumps.len() == 32 {
                            self.bumps.remove(0);
                        }
                        self.bumps.push(p)
                    }
                }
            }
            PacketType::MatchState if ch == 1 && self.is_connected() => {
                if let Some((phase, mode, round, map_epoch, deadline, map_id, race)) =
                    protocol::match_state(d)
                {
                    if self.managed_match
                        && self.has_session
                        && !self.session_map.is_empty()
                        && phase <= 6
                        && mode <= 1
                        && round >= self.round_id
                        && map_epoch == self.session_epoch
                        && map_id == self.session_map
                        && deadline <= i64::MAX as u64
                        && race <= i64::MAX as u64
                    {
                        if self.round_id != round {
                            self.terminal_players.clear();
                            self.crashed_generations.clear();
                            self.remote_crashes.clear();
                        }
                        if self.match_phase >= 3 && phase <= 2 {
                            // NativeNotReady can cancel an already-granted
                            // staging countdown. Never let EntityManager
                            // consume that old teleport after this rollback.
                            self.spawn_generation = 0;
                            self.spawn_grant = None;
                        }
                        self.match_phase = phase;
                        self.managed_state_seen = true;
                        self.match_mode = mode;
                        self.round_id = round;
                        self.match_deadline_ms = deadline;
                        self.race_start_ms = race
                    }
                }
            }
            PacketType::TimePong if ch == 1 && self.is_connected() => {
                if let Some((client, server)) = protocol::time_sync(d, PacketType::TimePong) {
                    let now = self.now_ms();
                    if self.managed_match
                        && server != 0
                        && server <= i64::MAX as u64
                        && client == self.last_ping_ms
                        && client <= now
                        && now - client <= 5000
                    {
                        let rtt = now - client;
                        self.clock_offset_ms = server as i64 - (client + rtt / 2) as i64;
                        self.clock_uncertainty_ms = (rtt / 2 + 50).min(u32::MAX as u64) as u32;
                        self.clock_received = Some(Instant::now())
                    }
                }
            }
            PacketType::PlayerLifecycle if ch == 1 && reliable && self.is_connected() => {
                if let Some((id, round, _, event)) = protocol::decode_lifecycle(d)
                    && self.managed_match
                    && self.managed_state_seen
                    && round == self.round_id
                    && matches!(
                        event,
                        protocol::LIFECYCLE_ELIMINATED | protocol::LIFECYCLE_FINISHED
                    )
                    && (id == self.local_player_id || self.roster.contains(&id))
                {
                    self.terminal_players.insert(id, event);
                    if id == self.local_player_id {
                        self.spawn_grant = None;
                        self.local_correction = None;
                    } else {
                        on_left(id);
                    }
                }
            }
            PacketType::RemoteCrash if ch == 1 && reliable && self.is_connected() => {
                if let Some(crash) = RemoteCrashPacket::decode(d)
                    && self.managed_match
                    && self.managed_state_seen
                    && self.match_phase == 5
                    && crash.map_epoch == self.session_epoch
                    && crash.round_id == self.round_id
                    && crash.spawn_generation != 0
                    && crash.player_id != self.local_player_id
                    && self.roster.contains(&crash.player_id)
                    && !self.terminal_players.contains_key(&crash.player_id)
                    && !self.crashed_generation(crash.player_id, crash.spawn_generation)
                    && valid_transform(
                        crash.origin_x,
                        crash.origin_y,
                        crash.origin_z,
                        crash.pos_x,
                        crash.pos_y,
                        crash.pos_z,
                        crash.pitch,
                        crash.yaw,
                        crash.roll,
                    )
                {
                    self.crashed_generations
                        .insert(crash.player_id, crash.spawn_generation);
                    if self.remote_crashes.len() < 32 {
                        self.remote_crashes.push(crash);
                    }
                }
            }
            PacketType::SpawnGrant if ch == 1 && self.is_connected() => {
                if let Some(p) = SpawnGrantPacket::decode(d) {
                    if self.managed_match
                        && self.has_session
                        && !self.session_map.is_empty()
                        && p.round_id == self.round_id
                        && p.map_epoch == self.session_epoch
                        && p.spawn_generation != 0
                        && (!p.dev_teleport || self.dev_worker())
                        && valid_transform(
                            p.origin_x, p.origin_y, p.origin_z, p.pos_x, p.pos_y, p.pos_z, p.pitch,
                            p.yaw, p.roll,
                        )
                    {
                        if p.player_id == self.local_player_id {
                            if self.native_ready_sent
                                && !self.local_round_complete()
                                && p.spawn_generation > self.spawn_generation
                            {
                                self.spawn_generation = p.spawn_generation;
                                self.local_correction = None;
                                self.spawn_grant = Some(p);
                            }
                        } else if reliable
                            && self.match_phase == 5
                            && self.roster.contains(&p.player_id)
                            && !self.terminal_players.contains_key(&p.player_id)
                            && !self.crashed_generation(p.player_id, p.spawn_generation)
                        {
                            on_remote(&PlayerPacket {
                                player_id: p.player_id,
                                map_epoch: p.map_epoch,
                                round_id: p.round_id,
                                spawn_generation: p.spawn_generation,
                                origin_x: p.origin_x,
                                origin_y: p.origin_y,
                                origin_z: p.origin_z,
                                pos_x: p.pos_x,
                                pos_y: p.pos_y,
                                pos_z: p.pos_z,
                                pitch: p.pitch,
                                yaw: p.yaw,
                                roll: p.roll,
                                progress: -1.0,
                                ..PlayerPacket::default()
                            });
                        }
                    }
                }
            }
            PacketType::ServerTransform if ch == 0 && self.is_connected() => {
                if let Some(mut p) = PlayerPacket::decode(d) {
                    if self.has_session
                        && !self.session_map.is_empty()
                        && p.map_epoch == self.session_epoch
                        && p.player_id != 0
                        && (p.player_id == self.local_player_id
                            || self.roster.contains(&p.player_id))
                        && valid_transform(
                            p.origin_x, p.origin_y, p.origin_z, p.pos_x, p.pos_y, p.pos_z, p.pitch,
                            p.yaw, p.roll,
                        )
                        && valid_vehicle_animation(&p.animation)
                        && p.progress.is_finite()
                        && (p.progress == -1. || (0. ..=1.).contains(&p.progress))
                    {
                        p.camera = p.camera.filter(|camera| {
                            valid_camera_pose(
                                camera,
                                [p.origin_x, p.origin_y, p.origin_z],
                                [p.pos_x, p.pos_y, p.pos_z],
                            )
                        });
                        if self.terminal_players.contains_key(&p.player_id) {
                            return;
                        }
                        if p.player_id == self.local_player_id {
                            if reliable
                                && (!self.managed_match
                                    || (p.round_id == self.round_id
                                        && p.spawn_generation == self.spawn_generation))
                            {
                                self.local_correction = Some(p)
                            }
                        } else if !self.managed_match
                            || (p.round_id == self.round_id
                                && !self.crashed_generation(p.player_id, p.spawn_generation))
                        {
                            on_remote(&p)
                        }
                    }
                }
            }
            _ => {}
        }
    }
    pub fn select_map(&mut self, id: &str) {
        if self.is_host() && valid_map_id(id) {
            if let Some(p) = protocol::map_select(id) {
                self.send_reliable(p, "Could not select map; connection closed.");
            }
        }
    }
    pub fn set_rules(&mut self, r: u8) {
        if self.is_host() && r & !VALID_RULES_MASK == 0 {
            self.send_reliable(
                protocol::set_rules(r),
                "Could not update server rules; connection closed.",
            );
        }
    }
    pub fn set_player_name(&mut self, n: &str) {
        if !valid_player_name(n) {
            return;
        }
        self.display_name = n.into();
        if self.is_connected() {
            if let Some(p) = protocol::set_name(n) {
                self.send_reliable(p, "Could not send player name; connection closed.");
            }
        }
    }
    pub fn set_appearance(&mut self, a: &str) {
        if !valid_appearance(a) || (a == self.display_appearance && self.appearance_sent) {
            return;
        }
        self.display_appearance = a.into();
        if self.is_connected() {
            if let Some(p) = protocol::set_appearance(a) {
                self.appearance_sent =
                    self.send_reliable(p, "Could not send appearance; connection closed.");
            }
        }
    }
    fn action(&mut self, t: PacketType, g: u32, e: &str) -> bool {
        if self.managed_match {
            if let Some(p) = protocol::match_action(t, self.round_id, g) {
                return self.send_reliable(p, e);
            }
        }
        false
    }
    /// Withdraw the worker-side native readiness lease exactly once. The
    /// reliable control channel orders this before a later fresh `Ready`.
    fn revoke_native_ready(&mut self) -> bool {
        if !self.native_ready_sent {
            return false;
        }
        let generation = self.spawn_generation;
        self.native_ready_sent = false;
        if self.managed_match && self.is_connected() {
            let _ = self.action(
                PacketType::NativeNotReady,
                generation,
                "Could not withdraw native readiness.",
            );
        }
        // A staging grant is only valid while this native readiness lease is
        // live. Do not let a later world reset consume an old teleport after
        // the worker has cancelled the countdown.
        self.spawn_generation = 0;
        self.spawn_grant = None;
        true
    }
    pub fn request_retry(&mut self) {
        if self.is_one_life_match() || self.local_round_complete() {
            return;
        }
        let _ = self.action(
            PacketType::Retry,
            self.spawn_generation,
            "Could not request retry.",
        );
    }

    pub(crate) fn dev_worker(&self) -> bool {
        #[cfg(feature = "dev-tools")]
        {
            self.loopback_worker && self.managed_match && self.is_connected()
        }
        #[cfg(not(feature = "dev-tools"))]
        false
    }

    #[cfg(feature = "dev-tools")]
    pub fn request_dev_teleport(&mut self, target: u32) -> bool {
        if !self.dev_worker() || !self.start_allowed() || !self.roster.contains(&target) {
            return false;
        }
        self.send_dev_teleport(target)
    }

    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    pub(crate) fn request_dev_stage_finish(&mut self) -> bool {
        self.dev_worker()
            && self.start_allowed()
            && self.session_map == "level2-05s"
            && !self.is_one_life_match()
            && !self.is_deleter_enabled()
            && self.send_dev_teleport(0)
    }

    #[cfg(feature = "dev-tools")]
    fn send_dev_teleport(&mut self, target: u32) -> bool {
        let request = protocol::DevTeleportRequest {
            map_epoch: self.session_epoch,
            round_id: self.round_id,
            spawn_generation: self.spawn_generation,
            target,
        };
        self.send_reliable(request.encode(), "Could not request developer teleport.")
    }
    pub fn report_finish(&mut self) -> bool {
        self.approved_map.finish_hook_supported
            && self.action(
                PacketType::Finish,
                self.spawn_generation,
                "Could not report finish.",
            )
    }
    pub fn report_death(&mut self) -> bool {
        if self.local_round_complete() || self.match_phase != 5 || self.spawn_generation == 0 {
            return false;
        }
        self.action(
            PacketType::Death,
            self.spawn_generation,
            "Could not report death.",
        )
    }
    pub fn send_local_transform(
        &mut self,
        epoch: u32,
        ox: i32,
        oy: i32,
        oz: i32,
        x: f32,
        y: f32,
        z: f32,
        pitch: f32,
        yaw: f32,
        roll: f32,
        progress: f32,
        animation: VehicleAnimation,
    ) {
        self.send_transform_with_camera(
            epoch, ox, oy, oz, x, y, z, pitch, yaw, roll, progress, animation, None,
        );
    }
    pub fn send_transform_with_camera(
        &mut self,
        epoch: u32,
        ox: i32,
        oy: i32,
        oz: i32,
        x: f32,
        y: f32,
        z: f32,
        pitch: f32,
        yaw: f32,
        roll: f32,
        progress: f32,
        animation: VehicleAnimation,
        camera: Option<CameraPose>,
    ) {
        if !self.has_session()
            || self.session_map.is_empty()
            || epoch != self.session_epoch
            || !valid_transform(ox, oy, oz, x, y, z, pitch, yaw, roll)
        {
            return;
        }
        let packet = ClientTransformPacket {
            sequence: {
                self.next_sequence = self.next_sequence.wrapping_add(1);
                self.next_sequence
            },
            map_epoch: epoch,
            origin_x: ox,
            origin_y: oy,
            origin_z: oz,
            pos_x: x,
            pos_y: y,
            pos_z: z,
            pitch,
            yaw,
            roll,
            progress: if progress.is_finite() && (0. ..=1.).contains(&progress) {
                progress
            } else {
                -1.
            },
            animation: if valid_vehicle_animation(&animation) {
                animation
            } else {
                VehicleAnimation::default()
            },
            round_id: if self.managed_match { self.round_id } else { 0 },
            spawn_generation: if self.managed_match {
                self.spawn_generation
            } else {
                0
            },
            camera: camera.filter(|camera| valid_camera_pose(camera, [ox, oy, oz], [x, y, z])),
        };
        self.send(0, packet.encode(), false, "Could not send transform.");
    }
    pub fn take_local_correction(&mut self) -> Option<PlayerPacket> {
        self.local_correction.take()
    }
    fn crashed_generation(&self, id: u32, generation: u32) -> bool {
        self.crashed_generations.get(&id).is_some_and(|&crashed| {
            generation == crashed || !is_newer_sequence(generation, crashed)
        })
    }
    pub fn take_remote_crashes(&mut self) -> Vec<RemoteCrashPacket> {
        std::mem::take(&mut self.remote_crashes)
    }
    pub fn take_spawn_grant(&mut self) -> Option<SpawnGrantPacket> {
        self.spawn_grant.take()
    }
    pub fn take_car_bumps(&mut self) -> Vec<CarBumpPacket> {
        std::mem::take(&mut self.bumps)
    }
    pub fn set_approved_map(&mut self, m: ApprovedMapMetadata) {
        if self.approved_map != m {
            self.revoke_native_ready();
        }
        self.approved_map = m;
    }
    pub fn approved_map(&self) -> &ApprovedMapMetadata {
        &self.approved_map
    }
    pub fn set_ready_intent(&mut self, v: bool) {
        self.ready_intent = v;
        if !v {
            self.revoke_native_ready();
        }
    }
    pub fn set_native_start_anchor_verified(&mut self, v: bool) {
        self.approved_map.start_anchor_verified = v;
        if !v {
            self.revoke_native_ready();
        }
    }
    pub fn set_native_finish_hook_supported(&mut self, v: bool) {
        self.approved_map.finish_hook_supported = v;
        if !v {
            self.revoke_native_ready();
        }
    }
    fn native_ready_prerequisites_met(&self) -> bool {
        self.managed_match
            && self.ready_intent
            && (!self.native_ready_sent || self.native_ready_round != self.round_id)
            && !self.local_round_complete()
            && self.is_connected()
            // The worker grants a late arrival only after native readiness
            // for the current round. A map or round change invalidates that proof.
            && self.managed_state_seen
            && matches!(self.match_phase, 0 | 2..=5)
            && (self.match_phase <= 2 || self.spawn_generation == 0)
            && !self.session_map.is_empty()
            && self.approved_map.id == self.session_map
            && self.approved_map.content_verified
            && self.approved_map.start_anchor_verified
            && self.approved_map.finish_hook_supported
    }
    pub fn report_native_ready(&mut self) -> bool {
        if !self.native_ready_prerequisites_met() {
            return false;
        }
        if !self.action(PacketType::Ready, 0, "Could not mark player ready.") {
            return false;
        }
        self.native_ready_sent = true;
        self.native_ready_round = self.round_id;
        true
    }
    pub fn get_player_name(&self, id: u32) -> String {
        self.names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("Player {id}"))
    }
    pub fn get_player_appearance(&self, id: u32) -> String {
        self.appearances.get(&id).cloned().unwrap_or_default()
    }
    pub fn level_time_seconds(&self) -> f64 {
        let Some((epoch, _, elapsed, received)) = self.level_clock else {
            return -1.;
        };
        if epoch != self.session_epoch || received.elapsed().as_millis() > 1500 {
            return -1.;
        }
        (elapsed + received.elapsed().as_millis() as u64 + self.get_ping_ms() as u64 / 2)
            .min(elapsed + received.elapsed().as_millis() as u64 + 250) as f64
            / 1000.
    }
    pub fn get_local_player_id(&self) -> u32 {
        self.local_player_id
    }
    pub fn get_player_count(&self) -> u32 {
        self.player_count
    }
    pub fn get_ping_ms(&self) -> u32 {
        self.peer
            .and_then(|id| {
                self.host
                    .as_ref()
                    .map(|h| h.peer(id).round_trip_time().as_millis() as u32)
            })
            .unwrap_or(0)
    }
    pub fn get_host_id(&self) -> u32 {
        self.host_id
    }
    pub fn get_session_epoch(&self) -> u32 {
        self.session_epoch
    }
    pub fn get_session_map(&self) -> &str {
        &self.session_map
    }
    pub fn has_session(&self) -> bool {
        self.is_connected() && self.has_session
    }
    pub fn is_host(&self) -> bool {
        self.has_session() && self.host_id == self.local_player_id
    }
    pub fn is_deleter_enabled(&self) -> bool {
        self.rules & protocol::DELETER_ENABLED != 0
    }
    pub fn is_timer_enabled(&self) -> bool {
        self.rules & 2 != 0
    }
    pub fn is_car_bumps_enabled(&self) -> bool {
        self.rules & CAR_BUMPS_ENABLED != 0
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn get_state(&self) -> State {
        self.state
    }
    pub fn get_last_error(&self) -> &str {
        &self.last_error
    }
    pub fn is_connected(&self) -> bool {
        self.state == State::Connected
    }
    pub fn is_active(&self) -> bool {
        matches!(self.state, State::Connecting | State::Connected)
    }
    pub fn is_managed_match(&self) -> bool {
        self.managed_match
    }
    pub fn match_phase(&self) -> u8 {
        self.match_phase
    }
    pub fn is_one_life_match(&self) -> bool {
        self.match_mode == 1
    }
    pub fn is_eliminated(&self) -> bool {
        self.terminal_players.get(&self.local_player_id) == Some(&protocol::LIFECYCLE_ELIMINATED)
    }
    pub fn is_finished(&self) -> bool {
        self.terminal_players.get(&self.local_player_id) == Some(&protocol::LIFECYCLE_FINISHED)
    }
    pub fn local_round_complete(&self) -> bool {
        self.terminal_players.contains_key(&self.local_player_id)
    }
    pub fn round_id(&self) -> u32 {
        self.round_id
    }
    pub fn spawn_generation(&self) -> u32 {
        self.spawn_generation
    }
    pub fn clock_ready(&self) -> bool {
        self.clock_received
            .is_some_and(|t| t.elapsed().as_millis() <= 1500)
            && self.clock_uncertainty_ms <= 500
    }
    pub fn clock_uncertainty_ms(&self) -> u32 {
        self.clock_uncertainty_ms
    }
    pub fn start_allowed(&self) -> bool {
        self.managed_match
            && self.match_phase == 5
            && self.spawn_generation != 0
            && !self.local_round_complete()
            && self.native_ready_sent
            && self.clock_ready()
    }
    pub fn phase_remaining_seconds(&self) -> f64 {
        if !self.clock_ready() || self.match_deadline_ms == 0 {
            return 0.;
        }
        let rem = self.match_deadline_ms as i64 - (self.now_ms() as i64 + self.clock_offset_ms);
        rem.max(0) as f64 / 1000.
    }
    pub fn race_time_seconds(&self) -> f64 {
        if self.start_allowed() && self.race_start_ms != 0 {
            (self.now_ms() as i64 + self.clock_offset_ms - self.race_start_ms as i64) as f64 / 1000.
        } else {
            -1.
        }
    }
}

impl crate::game::NetworkPort for NetworkManager {
    fn poll_game_packets(&mut self) -> (Vec<PlayerPacket>, Vec<u32>) {
        let mut packets = Vec::new();
        let mut departed = Vec::new();
        self.update(
            |packet| packets.push(*packet),
            |player_id| departed.push(player_id),
        );
        packets.retain(|packet| {
            self.roster.contains(&packet.player_id)
                && !self.terminal_players.contains_key(&packet.player_id)
                && !self.crashed_generation(packet.player_id, packet.spawn_generation)
        });
        (packets, departed)
    }
    fn connected(&self) -> bool {
        self.is_connected()
    }
    fn has_session(&self) -> bool {
        self.has_session()
    }
    fn managed_match(&self) -> bool {
        self.is_managed_match()
    }
    fn match_phase(&self) -> u8 {
        self.match_phase()
    }
    fn host(&self) -> bool {
        self.is_host()
    }
    fn session_epoch(&self) -> u32 {
        self.get_session_epoch()
    }
    fn session_map(&self) -> &str {
        self.get_session_map()
    }
    fn approved_map(&self) -> crate::game::ApprovedMap {
        use crate::game::{Anchor, ApprovedMap, Vec3};
        let map = self.approved_map();
        ApprovedMap {
            id: map.id.clone(),
            content_hash: map.content_hash.clone(),
            native_id: map.native_id.clone(),
            native_path: map.native_path.clone(),
            custom_content: map.custom_content,
            local_campaign: map.local_campaign,
            content_verified: map.content_verified,
            expected_start_present: map.expected_start_present,
            expected_start: map.expected_start_present.then_some(Anchor {
                position: Vec3 {
                    x: map.expected_start_x,
                    y: map.expected_start_y,
                    z: map.expected_start_z,
                },
                rotation: Vec3 {
                    x: map.expected_pitch,
                    y: map.expected_yaw,
                    z: map.expected_roll,
                },
            }),
        }
    }
    fn rules(&self) -> crate::game::RuleSet {
        crate::game::RuleSet {
            deleter_enabled: self.is_deleter_enabled(),
            timer_enabled: self.is_timer_enabled(),
            car_bumps_enabled: self.is_car_bumps_enabled(),
        }
    }
    fn start_allowed(&self) -> bool {
        self.start_allowed()
    }
    fn one_life_match(&self) -> bool {
        self.is_one_life_match()
    }
    fn round_id(&self) -> u32 {
        self.round_id()
    }
    fn spawn_generation(&self) -> u32 {
        self.spawn_generation()
    }
    fn level_time_seconds(&self) -> f64 {
        self.level_time_seconds()
    }
    fn take_local_correction(&mut self) -> Option<PlayerPacket> {
        self.take_local_correction()
    }
    fn take_spawn_grant(&mut self) -> Option<SpawnGrantPacket> {
        self.take_spawn_grant()
    }
    fn take_car_bumps(&mut self) -> Vec<CarBumpPacket> {
        self.take_car_bumps()
    }
    fn player_name(&self, player_id: u32) -> String {
        self.get_player_name(player_id)
    }
    fn player_appearance(&self, player_id: u32) -> String {
        self.get_player_appearance(player_id)
    }
    fn set_appearance(&mut self, appearance: String) {
        self.set_appearance(&appearance)
    }
    fn send_local_transform(
        &mut self,
        epoch: u32,
        origin: [i32; 3],
        pose: crate::game::Pose,
        progress: f32,
        animation: VehicleAnimation,
        camera: Option<CameraPose>,
    ) {
        self.send_transform_with_camera(
            epoch,
            origin[0],
            origin[1],
            origin[2],
            pose.position.x,
            pose.position.y,
            pose.position.z,
            pose.rotation.x,
            pose.rotation.y,
            pose.rotation.z,
            progress,
            animation,
            camera,
        )
    }
    fn select_map(&mut self, id: String) {
        self.select_map(&id)
    }
    fn set_native_start_anchor_verified(&mut self, verified: bool) {
        self.set_native_start_anchor_verified(verified)
    }
    fn set_native_finish_hook_supported(&mut self, supported: bool) {
        self.set_native_finish_hook_supported(supported)
    }
    fn report_native_ready(&mut self) -> bool {
        self.report_native_ready()
    }
    fn request_retry(&mut self) {
        self.request_retry()
    }
    fn report_death(&mut self) -> bool {
        self.report_death()
    }
    fn report_finish(&mut self) -> bool {
        self.report_finish()
    }
}

#[cfg(test)]
#[path = "../../tests/unit/network/manager.rs"]
mod tests;
