//! Game-worker composition: one ENet owner plus one authoritative match loop.
//!
//! HTTP/control-plane code never touches an ENet peer. It places bounded
//! commands here, while the supervisor repeatedly calls [`ManagedWorker::step`]
//! on this worker's owning thread.

use crate::{
    match_runtime::{Command, MatchConfig, MatchPhase, MatchRuntime},
    movement::{MovementAuthority, MovementOutcome},
    transport::{Transport, TransportConfig, TransportEvent},
};
use runwaymp_protocol as wire;
use std::{collections::HashMap, io};

const MAX_QUEUED_COMMANDS: usize = 32;
const LEVEL_CLOCK_INTERVAL_MS: u64 = 250;
const PENDING_FINISH_WINDOW_MS: u64 = 250;
#[cfg(feature = "dev-tools")]
const DEV_FINISH_STAGE_MAP: &str = "level2-05s";
// The installed stock finish marker's normal, 2,500 cm before its overlap
// plane. The marker center keeps the staged car inside the plane's vertical
// bounds while remaining outside the trigger until native physics moves it.
#[cfg(feature = "dev-tools")]
const DEV_FINISH_STAGE_POSITION: [f64; 3] = [238_858.174_344_622, 707.482_304_603_4, 1_157.209_961];
#[cfg(feature = "dev-tools")]
const DEV_FINISH_STAGE_YAW: f32 = 4.202_319;
#[cfg(feature = "dev-tools")]
const DEV_FINISH_STAGE_START_RADIUS_CM: f64 = 25_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingFinish {
    map_epoch: u32,
    round_id: u32,
    generation: u32,
    requested_ms: u64,
}

#[derive(Clone)]
pub struct WorkerConfig {
    pub transport: TransportConfig,
    pub match_config: MatchConfig,
    #[cfg(feature = "dev-tools")]
    pub dev_tools: bool,
}

#[derive(Clone, Debug)]
pub enum WorkerCommand {
    Prepare,
    Start(Vec<String>),
    CancelStart,
    /// Removes the exact admitted identity after HTTP leave/logout.
    RemovePlayer(String),
    SetNextMap(MatchConfig),
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WorkerEvent {
    Connected {
        player_id: u32,
        identity: String,
    },
    Disconnected {
        player_id: u32,
        identity: Option<String>,
    },
    PlayerName {
        identity: String,
        name: String,
    },
    Rejected {
        player_id: u32,
        identity: String,
    },
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerSnapshot {
    pub phase: MatchPhase,
    pub round_id: u32,
    pub map_epoch: u32,
    pub map_id: String,
    pub player_count: usize,
    pub ready_players: usize,
    pub deadline_ms: Option<u64>,
    pub stopped: bool,
}

pub struct ManagedWorker {
    transport: Transport,
    runtime: MatchRuntime,
    commands: Vec<WorkerCommand>,
    movement: MovementAuthority,
    pending_finishes: HashMap<u32, PendingFinish>,
    map_started_ms: u64,
    next_level_clock_ms: u64,
    level_clock_sequence: u32,
    stopped: bool,
    #[cfg(feature = "dev-tools")]
    dev_tools: bool,
}

impl ManagedWorker {
    pub fn bind(config: WorkerConfig) -> io::Result<Self> {
        #[cfg(feature = "dev-tools")]
        let dev_tools = config.dev_tools
            && config.transport.listen.ip().is_loopback()
            && config.transport.admission.is_some();
        let mut runtime = MatchRuntime::new(config.match_config)
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
        let mut transport = Transport::bind(config.transport)?;
        let initial = runtime.config().clone();
        let rules = session_rules(&initial);
        let _ = transport.set_managed_session(initial.map_id, rules, initial.map_epoch);
        let mut movement = MovementAuthority::new();
        movement.set_active_map(initial.map_epoch);
        // Tick once only to normalize the first observable snapshot; no packets
        // can exist before bind returns.
        let _ = runtime.tick(0);
        Ok(Self {
            transport,
            runtime,
            commands: Vec::new(),
            movement,
            pending_finishes: HashMap::new(),
            map_started_ms: 0,
            next_level_clock_ms: 0,
            level_clock_sequence: 0,
            stopped: false,
            #[cfg(feature = "dev-tools")]
            dev_tools,
        })
    }

    pub fn local_addr(&self) -> io::Result<std::net::SocketAddr> {
        self.transport.local_addr()
    }
    pub fn transport(&self) -> &Transport {
        &self.transport
    }
    pub fn runtime(&self) -> &MatchRuntime {
        &self.runtime
    }

    /// Bounded intake prevents a temporarily unavailable game worker from
    /// becoming an unbounded command queue under HTTP retry pressure.
    pub fn queue(&mut self, command: WorkerCommand) -> bool {
        if self.stopped || self.commands.len() >= MAX_QUEUED_COMMANDS {
            return false;
        }
        self.commands.push(command);
        true
    }

    pub fn snapshot(&self) -> WorkerSnapshot {
        let state = self.runtime.state();
        let ready_players = self
            .transport
            .players()
            .filter(|(id, _)| self.runtime.player(*id).is_some_and(|player| player.ready))
            .count();
        WorkerSnapshot {
            phase: state.phase,
            round_id: state.round_id,
            map_epoch: state.map_epoch,
            map_id: state.map_id,
            player_count: self.transport.player_count(),
            ready_players,
            deadline_ms: state.deadline_ms,
            stopped: self.stopped,
        }
    }

    /// Performs one non-blocking network and match-state iteration. Call this
    /// regularly from exactly one thread.
    pub fn step(&mut self) -> Vec<WorkerEvent> {
        if self.stopped {
            return vec![WorkerEvent::Stopped];
        }
        let now = self.transport.now_ms();
        let mut output = Vec::new();
        self.retain_pending_finishes(now);
        self.apply_commands(&mut output);
        for event in self.transport.poll() {
            self.apply_transport_event(event, now, &mut output);
        }
        let tick = self.runtime.tick(now);
        if tick.map_changed
            && let Some(config) = self.runtime.consume_map_change()
        {
            let rules = session_rules(&config);
            let _ = self
                .transport
                .set_managed_session(config.map_id, rules, config.map_epoch);
            self.movement.set_active_map(config.map_epoch);
            self.pending_finishes.clear();
            self.map_started_ms = now;
            self.next_level_clock_ms = now;
            self.level_clock_sequence = 0;
        }
        if tick.changed || tick.map_changed {
            self.broadcast_match_state();
        }
        // Clients validate a grant against their current MatchState, so this
        // ordering is wire-visible: state first, grants second.
        if tick.grant_spawn {
            self.grant_spawns();
        }
        self.retain_pending_finishes(now);
        if now >= self.next_level_clock_ms {
            self.next_level_clock_ms = now.saturating_add(LEVEL_CLOCK_INTERVAL_MS);
            self.level_clock_sequence = self.level_clock_sequence.wrapping_add(1).max(1);
            self.transport.broadcast_reliable(
                wire::LevelClockPacket {
                    map_epoch: self.runtime.config().map_epoch,
                    event_sequence: self.level_clock_sequence,
                    elapsed_ms: now.saturating_sub(self.map_started_ms),
                }
                .encode(),
            );
        }
        output
    }

    fn apply_commands(&mut self, output: &mut Vec<WorkerEvent>) {
        let commands = std::mem::take(&mut self.commands);
        for command in commands {
            match command {
                WorkerCommand::Prepare => self.runtime.queue(Command::Prepare),
                WorkerCommand::Start(racers) => self.runtime.queue(Command::Start(racers)),
                WorkerCommand::CancelStart => self.runtime.queue(Command::CancelStart),
                WorkerCommand::RemovePlayer(identity) => {
                    if let Some(player_id) = self.runtime.player_id_for_identity(&identity) {
                        let eliminated = self.runtime.leave(player_id);
                        self.movement.remove_player(player_id);
                        self.pending_finishes.remove(&player_id);
                        if eliminated {
                            self.broadcast_lifecycle(player_id, wire::LIFECYCLE_ELIMINATED);
                        }
                    }
                    if let Some(player_id) = self.transport.player_id_for_identity(&identity) {
                        self.transport.disconnect_player(player_id);
                    }
                    self.runtime.queue(Command::Leave(identity));
                }
                WorkerCommand::SetNextMap(config) => {
                    let _ = self.runtime.set_next_map(config);
                }
                WorkerCommand::Stop => {
                    self.stopped = true;
                    output.push(WorkerEvent::Stopped);
                }
            }
        }
    }

    fn apply_transport_event(
        &mut self,
        event: TransportEvent,
        now: u64,
        output: &mut Vec<WorkerEvent>,
    ) {
        let packet_source = match &event {
            TransportEvent::Transform { player_id, .. } => Some((*player_id, false)),
            TransportEvent::Ready { player_id, .. }
            | TransportEvent::Retry { player_id, .. }
            | TransportEvent::DevTeleport { player_id, .. }
            | TransportEvent::Finish { player_id, .. }
            | TransportEvent::Death { player_id, .. }
            | TransportEvent::NativeNotReady { player_id, .. }
            | TransportEvent::SetName { player_id, .. }
            | TransportEvent::SetAppearance { player_id, .. }
            | TransportEvent::MapSelect { player_id, .. }
            | TransportEvent::SetRules { player_id, .. }
            | TransportEvent::TimePing { player_id, .. } => Some((*player_id, true)),
            TransportEvent::Connected { .. } | TransportEvent::Disconnected { .. } => None,
        };
        if let Some((player_id, control)) = packet_source
            && !self.movement.allow_packet(player_id, control, now)
        {
            return;
        }
        match event {
            TransportEvent::Connected {
                player_id,
                identity,
            } => {
                if self.runtime.bind(player_id, identity.clone()) {
                    self.movement.add_player(player_id);
                    output.push(WorkerEvent::Connected {
                        player_id,
                        identity,
                    });
                    self.broadcast_match_state();
                    self.sync_lifecycle_snapshot(player_id);
                } else {
                    self.transport.disconnect_player(player_id);
                    output.push(WorkerEvent::Rejected {
                        player_id,
                        identity,
                    });
                }
            }
            TransportEvent::Disconnected { player_id } => {
                let identity = self
                    .runtime
                    .player(player_id)
                    .filter(|player| player.connected)
                    .map(|player| player.steam_id.clone());
                let eliminated = self.runtime.remove(player_id);
                self.movement.remove_player(player_id);
                self.pending_finishes.remove(&player_id);
                output.push(WorkerEvent::Disconnected {
                    player_id,
                    identity,
                });
                self.broadcast_match_state();
                if eliminated {
                    self.broadcast_lifecycle(player_id, wire::LIFECYCLE_ELIMINATED);
                }
            }
            TransportEvent::Transform { player_id, packet } => {
                if !self.runtime.transform_allowed(
                    player_id,
                    packet.round_id,
                    packet.spawn_generation,
                ) {
                    return;
                }
                match self.movement.apply(player_id, packet, now) {
                    MovementOutcome::Accepted { authoritative } => {
                        self.transport
                            .broadcast_unreliable_except(player_id, authoritative.encode());
                        self.try_pending_finish(player_id, now);
                    }
                    MovementOutcome::Rejected {
                        correction: Some(packet),
                    } => {
                        let _ = self
                            .transport
                            .send_gameplay_reliable(player_id, packet.encode());
                    }
                    MovementOutcome::Ignored | MovementOutcome::Rejected { correction: None } => {}
                }
            }
            TransportEvent::Ready {
                player_id,
                round_id,
                ..
            } => {
                if self.runtime.ready(player_id, round_id) {
                    self.broadcast_lifecycle(player_id, wire::LIFECYCLE_READY);
                    self.broadcast_match_state();
                } else if self.runtime.admit_late_spawn(player_id, round_id) {
                    self.grant_spawn_to(player_id);
                }
            }
            TransportEvent::NativeNotReady {
                player_id,
                round_id,
                generation,
            } => {
                if self
                    .runtime
                    .native_not_ready(player_id, round_id, generation)
                {
                    self.broadcast_match_state();
                }
            }
            TransportEvent::Retry {
                player_id,
                round_id,
                generation,
            } => {
                if self
                    .runtime
                    .retry(player_id, round_id, generation)
                    .is_some()
                {
                    self.pending_finishes.remove(&player_id);
                    self.grant_spawn_to(player_id);
                }
            }
            TransportEvent::DevTeleport {
                player_id: _player,
                request: _request,
            } => {
                #[cfg(feature = "dev-tools")]
                self.dev_teleport(_player, _request, now);
            }
            TransportEvent::Death {
                player_id,
                round_id,
                generation,
            } => {
                if self.runtime.death(player_id, round_id, generation) {
                    self.pending_finishes.remove(&player_id);
                    self.broadcast_remote_crash(player_id);
                    if self
                        .runtime
                        .player(player_id)
                        .is_some_and(|player| player.eliminated)
                    {
                        self.broadcast_lifecycle(player_id, wire::LIFECYCLE_ELIMINATED);
                    } else if self
                        .runtime
                        .retry(player_id, round_id, generation)
                        .is_some()
                    {
                        // Publish the old life's crash before issuing the new
                        // generation, so both events are visible in order.
                        self.grant_spawn_to(player_id);
                    }
                }
            }
            TransportEvent::Finish {
                player_id,
                round_id,
                generation,
            } => {
                let request = PendingFinish {
                    map_epoch: self.runtime.state().map_epoch,
                    round_id,
                    generation,
                    requested_ms: now,
                };
                if !self.finish_request_current(player_id, request) {
                    self.pending_finishes.remove(&player_id);
                } else if !self.accept_finish(player_id, request, now) {
                    self.pending_finishes
                        .entry(player_id)
                        .and_modify(|pending| {
                            if pending.map_epoch != request.map_epoch
                                || pending.round_id != request.round_id
                                || pending.generation != request.generation
                            {
                                *pending = request;
                            }
                        })
                        .or_insert(request);
                }
            }
            TransportEvent::SetName { player_id, name } => {
                if self.transport.set_player_name(player_id, name.clone())
                    && let Some(player) = self.runtime.player(player_id)
                {
                    output.push(WorkerEvent::PlayerName {
                        identity: player.steam_id.clone(),
                        name,
                    });
                }
            }
            TransportEvent::SetAppearance {
                player_id,
                appearance,
            } => {
                let _ = self.transport.set_player_appearance(player_id, appearance);
            }
            TransportEvent::MapSelect { .. } | TransportEvent::SetRules { .. } => { /* managed map/rules are HTTP-authoritative */
            }
            TransportEvent::TimePing {
                player_id,
                client_ms,
            } => {
                let _ = self.transport.send_time_pong(player_id, client_ms);
            }
        }
    }

    fn finish_pose_valid(&self, player_id: u32, round_id: u32, generation: u32, now: u64) -> bool {
        let config = self.runtime.config();
        config.has_finish_bounds
            && self.movement.finish_pose_valid(
                player_id,
                config.map_epoch,
                round_id,
                generation,
                (config.finish_min, config.finish_max),
                now,
            )
    }

    fn finish_request_current(&self, player_id: u32, request: PendingFinish) -> bool {
        self.runtime.state().map_epoch == request.map_epoch
            && self
                .runtime
                .transform_allowed(player_id, request.round_id, request.generation)
    }

    fn accept_finish(&mut self, player_id: u32, request: PendingFinish, now: u64) -> bool {
        if !self.finish_request_current(player_id, request)
            || !self.finish_pose_valid(player_id, request.round_id, request.generation, now)
            || !self.runtime.finish(
                player_id,
                request.round_id,
                request.generation,
                request.requested_ms,
            )
        {
            return false;
        }
        self.pending_finishes.remove(&player_id);
        #[cfg(feature = "dev-tools")]
        if self.dev_tools {
            let config = self.runtime.config();
            eprintln!(
                "[RunwayMP] finish_accepted room={} worker={} map={} map_epoch={} round={} player={} generation={} event_ms={} accepted_ms={}",
                config.room_id,
                config.worker_id,
                config.map_id,
                request.map_epoch,
                request.round_id,
                player_id,
                request.generation,
                request.requested_ms,
                now,
            );
        }
        self.broadcast_lifecycle(player_id, wire::LIFECYCLE_FINISHED);
        self.broadcast_match_state();
        true
    }

    fn try_pending_finish(&mut self, player_id: u32, now: u64) {
        let Some(request) = self.pending_finishes.remove(&player_id) else {
            return;
        };
        if now.saturating_sub(request.requested_ms) <= PENDING_FINISH_WINDOW_MS
            && self.finish_request_current(player_id, request)
            && !self.accept_finish(player_id, request, now)
        {
            self.pending_finishes.insert(player_id, request);
        }
    }

    fn retain_pending_finishes(&mut self, now: u64) {
        let state = self.runtime.state();
        let runtime = &self.runtime;
        self.pending_finishes.retain(|player_id, request| {
            now.saturating_sub(request.requested_ms) <= PENDING_FINISH_WINDOW_MS
                && state.phase == MatchPhase::Racing
                && state.map_epoch == request.map_epoch
                && runtime.transform_allowed(*player_id, request.round_id, request.generation)
        });
    }

    fn grant_spawns(&mut self) {
        let ids = self
            .transport
            .players()
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        for id in ids {
            self.grant_spawn_to(id);
        }
    }

    fn grant_spawn_to(&mut self, player_id: u32) {
        let Some(player) = self.runtime.player(player_id) else {
            return;
        };
        if !player.connected || player.waiting_next || player.spawn_generation == 0 {
            return;
        }
        let config = self.runtime.config();
        let state = self.runtime.state();
        let [offset_x, offset_y] =
            wire::spawn_grid_offset(player.spawn_slot, config.start.rotation[1]);
        self.send_spawn(wire::SpawnGrantPacket {
            player_id,
            round_id: state.round_id,
            spawn_generation: player.spawn_generation,
            map_epoch: state.map_epoch,
            origin_x: 0,
            origin_y: 0,
            origin_z: 0,
            pos_x: config.start.position[0] + offset_x,
            pos_y: config.start.position[1] + offset_y,
            pos_z: config.start.position[2],
            pitch: config.start.rotation[0],
            yaw: config.start.rotation[1],
            roll: config.start.rotation[2],
            dev_teleport: false,
            spawn_slot: player.spawn_slot,
            race_elapsed_ms: state
                .race_started_ms
                .map(|start| self.transport.now_ms().saturating_sub(start))
                .unwrap_or_default()
                .try_into()
                .unwrap_or(u32::MAX),
        });
    }

    #[cfg(feature = "dev-tools")]
    fn dev_teleport(&mut self, player: u32, request: wire::DevTeleportRequest, now: u64) {
        if !self.dev_tools || request.map_epoch != self.runtime.state().map_epoch {
            return;
        }
        if request.target == 0 {
            self.dev_stage_before_finish(player, request, now);
            return;
        }
        if player == request.target {
            return;
        }
        let Some(target) = self.movement.fresh_report(request.target, now) else {
            return;
        };
        if target.map_epoch != request.map_epoch
            || !self.runtime.transform_allowed(
                request.target,
                target.round_id,
                target.spawn_generation,
            )
        {
            return;
        }
        // Offset to the side of the target car so the two models do not overlap.
        let yaw = target.yaw.to_radians();
        let x = target.pos_x - yaw.sin() * 350.0;
        let y = target.pos_y + yaw.cos() * 350.0;
        if !wire::validation::valid_transform(
            target.origin_x,
            target.origin_y,
            target.origin_z,
            x,
            y,
            target.pos_z,
            target.pitch,
            target.yaw,
            target.roll,
        ) {
            return;
        }
        let Some(generation) =
            self.runtime
                .advance_spawn(player, request.round_id, request.spawn_generation)
        else {
            return;
        };
        self.pending_finishes.remove(&player);
        self.send_spawn(wire::SpawnGrantPacket {
            player_id: player,
            round_id: request.round_id,
            spawn_generation: generation,
            map_epoch: request.map_epoch,
            origin_x: target.origin_x,
            origin_y: target.origin_y,
            origin_z: target.origin_z,
            pos_x: x,
            pos_y: y,
            pos_z: target.pos_z,
            pitch: target.pitch,
            yaw: target.yaw,
            roll: target.roll,
            dev_teleport: true,
            spawn_slot: 0,
            race_elapsed_ms: self
                .runtime
                .state()
                .race_started_ms
                .map(|start| now.saturating_sub(start))
                .unwrap_or_default()
                .try_into()
                .unwrap_or(u32::MAX),
        });
    }

    #[cfg(feature = "dev-tools")]
    fn dev_stage_before_finish(
        &mut self,
        player: u32,
        request: wire::DevTeleportRequest,
        now: u64,
    ) {
        let config = self.runtime.config().clone();
        if config.mode != "retry"
            || config.deleter_enabled
            || config.map_id != DEV_FINISH_STAGE_MAP
            || request.map_epoch != config.map_epoch
            || !self
                .runtime
                .transform_allowed(player, request.round_id, request.spawn_generation)
        {
            return;
        }
        let (Some(source), Some(pose)) = (
            self.movement.fresh_report(player, now),
            self.movement.pose(player),
        ) else {
            return;
        };
        if source.map_epoch != request.map_epoch
            || source.round_id != request.round_id
            || source.spawn_generation != request.spawn_generation
        {
            return;
        }
        let start = config.start.position;
        let dx = pose.world[0] - f64::from(start[0]);
        let dy = pose.world[1] - f64::from(start[1]);
        let dz = pose.world[2] - f64::from(start[2]);
        if dx.mul_add(dx, dy * dy) > DEV_FINISH_STAGE_START_RADIUS_CM.powi(2)
            || dz.abs() > DEV_FINISH_STAGE_START_RADIUS_CM
        {
            return;
        }
        let stage = [
            (DEV_FINISH_STAGE_POSITION[0] - f64::from(source.origin_x)) as f32,
            (DEV_FINISH_STAGE_POSITION[1] - f64::from(source.origin_y)) as f32,
            (DEV_FINISH_STAGE_POSITION[2] - f64::from(source.origin_z)) as f32,
        ];
        if !wire::validation::valid_transform(
            source.origin_x,
            source.origin_y,
            source.origin_z,
            stage[0],
            stage[1],
            stage[2],
            0.0,
            DEV_FINISH_STAGE_YAW,
            0.0,
        ) {
            return;
        }
        let Some(generation) =
            self.runtime
                .advance_spawn(player, request.round_id, request.spawn_generation)
        else {
            return;
        };
        self.pending_finishes.remove(&player);
        eprintln!(
            "[RunwayMP] finish_stage_granted room={} worker={} map={} map_epoch={} round={} player={} generation={} world_x={:.3} world_y={:.3} world_z={:.3}",
            config.room_id,
            config.worker_id,
            config.map_id,
            request.map_epoch,
            request.round_id,
            player,
            generation,
            DEV_FINISH_STAGE_POSITION[0],
            DEV_FINISH_STAGE_POSITION[1],
            DEV_FINISH_STAGE_POSITION[2],
        );
        self.send_spawn(wire::SpawnGrantPacket {
            player_id: player,
            round_id: request.round_id,
            spawn_generation: generation,
            map_epoch: request.map_epoch,
            origin_x: source.origin_x,
            origin_y: source.origin_y,
            origin_z: source.origin_z,
            pos_x: stage[0],
            pos_y: stage[1],
            pos_z: stage[2],
            pitch: 0.0,
            yaw: DEV_FINISH_STAGE_YAW,
            roll: 0.0,
            dev_teleport: true,
            spawn_slot: 0,
            race_elapsed_ms: self
                .runtime
                .state()
                .race_started_ms
                .map(|start| now.saturating_sub(start))
                .unwrap_or_default()
                .try_into()
                .unwrap_or(u32::MAX),
        });
    }

    fn send_spawn(&mut self, grant: wire::SpawnGrantPacket) {
        // Seed the authoritative starting pose, but a finish still requires a
        // later accepted transform (enforced by MovementAuthority).
        let seed = wire::ClientTransformPacket {
            map_epoch: grant.map_epoch,
            round_id: grant.round_id,
            spawn_generation: grant.spawn_generation,
            origin_x: grant.origin_x,
            origin_y: grant.origin_y,
            origin_z: grant.origin_z,
            pos_x: grant.pos_x,
            pos_y: grant.pos_y,
            pos_z: grant.pos_z,
            pitch: grant.pitch,
            yaw: grant.yaw,
            roll: grant.roll,
            progress: -1.0,
            ..wire::ClientTransformPacket::default()
        };
        let _ = self
            .movement
            .seed_spawn(grant.player_id, seed, self.transport.now_ms());
        let _ = self
            .transport
            .send_reliable(grant.player_id, grant.encode());
        if self.runtime.state().phase == MatchPhase::Racing {
            let snapshot = grant.encode();
            let observers = self
                .transport
                .players()
                .map(|(id, _)| id)
                .filter(|&id| id != grant.player_id)
                .collect::<Vec<_>>();
            for id in observers {
                let _ = self.transport.send_reliable(id, snapshot.clone());
            }
        }
    }

    fn broadcast_lifecycle(&mut self, player_id: u32, event: u8) {
        let state = self.runtime.state();
        let Some(player) = self.runtime.player(player_id) else {
            return;
        };
        if let Some(packet) =
            wire::encode_lifecycle(player_id, state.round_id, player.spawn_generation, event)
        {
            self.transport.broadcast_reliable(packet);
        }
    }

    fn broadcast_remote_crash(&mut self, player_id: u32) {
        let state = self.runtime.state();
        let Some(pose) = self.movement.pose(player_id) else {
            return;
        };
        let source = pose.packet;
        if source.map_epoch != state.map_epoch
            || source.round_id != state.round_id
            || self
                .runtime
                .player(player_id)
                .is_none_or(|player| player.spawn_generation != source.spawn_generation)
        {
            return;
        }
        self.transport.broadcast_reliable(
            wire::RemoteCrashPacket {
                map_epoch: source.map_epoch,
                player_id,
                round_id: source.round_id,
                spawn_generation: source.spawn_generation,
                origin_x: source.origin_x,
                origin_y: source.origin_y,
                origin_z: source.origin_z,
                pos_x: source.pos_x,
                pos_y: source.pos_y,
                pos_z: source.pos_z,
                pitch: source.pitch,
                yaw: source.yaw,
                roll: source.roll,
            }
            .encode(),
        );
    }

    /// A reconnect receives the authoritative terminal state for every racer
    /// in the current round.  This includes its own elimination so the client
    /// stays in spectator state after a temporary disconnect or room leave.
    fn sync_lifecycle_snapshot(&mut self, recipient: u32) {
        let state = self.runtime.state();
        if !matches!(state.phase, MatchPhase::Racing | MatchPhase::Results) {
            return;
        }
        let terminal = self
            .transport
            .players()
            .filter_map(|(id, _)| {
                let player = self.runtime.player(id)?;
                let event = if player.eliminated {
                    wire::LIFECYCLE_ELIMINATED
                } else if player.finished {
                    wire::LIFECYCLE_FINISHED
                } else {
                    return None;
                };
                Some((id, player.spawn_generation, event))
            })
            .collect::<Vec<_>>();
        for (id, generation, event) in terminal {
            if let Some(packet) = wire::encode_lifecycle(id, state.round_id, generation, event) {
                let _ = self.transport.send_reliable(recipient, packet);
            }
        }
    }

    fn broadcast_match_state(&mut self) {
        let state = self.runtime.state();
        let mode = u8::from(self.runtime.config().mode == "one_life");
        if let Some(packet) = wire::encode_match_state(
            state.phase as u8,
            mode,
            state.round_id,
            state.map_epoch,
            state.deadline_ms.unwrap_or_default(),
            &state.map_id,
            state.race_started_ms.unwrap_or_default(),
        ) {
            self.transport.broadcast_reliable(packet);
        }
    }
}

fn session_rules(config: &MatchConfig) -> u8 {
    if config.deleter_enabled {
        wire::DEFAULT_RULES
    } else {
        wire::DEFAULT_RULES & !wire::DELETER_ENABLED
    }
}
