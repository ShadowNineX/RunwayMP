//! Authoritative race lifecycle, deliberately independent of ENet and HTTP.
//!
//! The transport owns authentication and packet fan-out.  This state machine
//! only accepts already-authenticated player IDs and deterministic clock ticks.

use std::collections::{HashMap, VecDeque};

const MAX_PLAYERS: usize = 8;
const MAX_COMMANDS: usize = 32;
const MAX_ABSOLUTE_POSITION_CM: f64 = 2_200_000_000.0;
const MANUAL_START_RECOVERY_MS: u64 = 25_000;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchPhase {
    Waiting = 0,
    Preparing = 1,
    Loading = 2,
    Staging = 3,
    Countdown = 4,
    Racing = 5,
    Results = 6,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Transform {
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub map_epoch: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MatchConfig {
    pub room_id: String,
    pub worker_id: String,
    pub mode: String,
    pub deleter_enabled: bool,
    pub allow_join_in_progress: bool,
    pub map_id: String,
    pub map_epoch: u32,
    pub start: Transform,
    pub finish_min: [f64; 3],
    pub finish_max: [f64; 3],
    pub has_finish_bounds: bool,
    pub manual_start: bool,
    pub min_players: usize,
    pub max_players: usize,
    pub race_limit_ms: u64,
    pub finish_grace_ms: u64,
    pub results_duration_ms: u64,
}

impl MatchConfig {
    pub fn normalize(&mut self) -> Result<(), &'static str> {
        if self.room_id.is_empty()
            || self.worker_id.is_empty()
            || !valid_map_id(&self.map_id)
            || !valid_transform(self.start)
        {
            return Err("invalid managed match configuration");
        }
        if self.min_players == 0 {
            self.min_players = 2;
        }
        if self.max_players == 0 {
            self.max_players = MAX_PLAYERS;
        }
        if self.max_players < self.min_players || self.max_players > MAX_PLAYERS {
            return Err("invalid managed player capacity");
        }
        if self.has_finish_bounds {
            for i in 0..3 {
                let low = self.finish_min[i];
                let high = self.finish_max[i];
                if !low.is_finite()
                    || !high.is_finite()
                    || low > high
                    || low.abs() > MAX_ABSOLUTE_POSITION_CM
                    || high.abs() > MAX_ABSOLUTE_POSITION_CM
                {
                    return Err("invalid finish bounds");
                }
            }
        }
        if self.finish_grace_ms == 0 {
            self.finish_grace_ms = 30_000;
        }
        if self.results_duration_ms == 0 {
            self.results_duration_ms = 30_000;
        }
        if self.map_epoch == 0 {
            self.map_epoch = 1;
        }
        self.start.map_epoch = self.map_epoch;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerState {
    pub steam_id: String,
    pub ready: bool,
    pub finished: bool,
    pub eliminated: bool,
    pub connected: bool,
    pub waiting_next: bool,
    late_join: bool,
    pub spawn_generation: u32,
    pub spawn_slot: u8,
    crash_reported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Prepare,
    Start(Vec<String>),
    CancelStart,
    Leave(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TickResult {
    pub changed: bool,
    pub grant_spawn: bool,
    pub map_changed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MatchState {
    pub phase: MatchPhase,
    pub round_id: u32,
    pub deadline_ms: Option<u64>,
    pub race_started_ms: Option<u64>,
    pub map_id: String,
    pub map_epoch: u32,
}

pub struct MatchRuntime {
    config: MatchConfig,
    phase: MatchPhase,
    round_id: u32,
    deadline_ms: Option<u64>,
    race_started_ms: Option<u64>,
    players: HashMap<u32, PlayerState>,
    commands: VecDeque<Command>,
    pending_map: Option<MatchConfig>,
    start_roster: Option<Vec<String>>,
    manual_start_requested_ms: Option<u64>,
    map_changed: bool,
}

impl MatchRuntime {
    pub fn new(mut config: MatchConfig) -> Result<Self, &'static str> {
        config.normalize()?;
        Ok(Self {
            config,
            phase: MatchPhase::Waiting,
            round_id: 0,
            deadline_ms: None,
            race_started_ms: None,
            players: HashMap::new(),
            commands: VecDeque::new(),
            pending_map: None,
            start_roster: None,
            manual_start_requested_ms: None,
            map_changed: false,
        })
    }

    pub fn queue(&mut self, command: Command) {
        if self.commands.len() < MAX_COMMANDS {
            self.commands.push_back(command);
        }
    }

    pub fn set_next_map(&mut self, mut config: MatchConfig) -> Result<(), &'static str> {
        config.normalize()?;
        if config.map_epoch <= self.config.map_epoch {
            config.map_epoch = self.config.map_epoch.wrapping_add(1).max(1);
            config.start.map_epoch = config.map_epoch;
        }
        self.pending_map = Some(config);
        Ok(())
    }

    pub fn consume_map_change(&mut self) -> Option<MatchConfig> {
        self.map_changed.then(|| {
            self.map_changed = false;
            self.config.clone()
        })
    }

    pub fn bind(&mut self, id: u32, steam_id: impl Into<String>) -> bool {
        let steam_id = steam_id.into();
        if steam_id.is_empty() {
            return false;
        }
        if let Some((&old_id, _)) = self
            .players
            .iter()
            .find(|(_, player)| player.steam_id == steam_id)
        {
            let Some(mut player) = self.players.remove(&old_id) else {
                return false;
            };
            if player.connected {
                self.players.insert(old_id, player);
                return false;
            }
            player.connected = true;
            if matches!(self.phase, MatchPhase::Waiting | MatchPhase::Loading) {
                player.waiting_next = false;
                player.ready = false;
            }
            self.players.insert(id, player);
            return true;
        }
        if self.players.len() >= self.config.max_players || self.players.contains_key(&id) {
            return false;
        }
        let spawn_slot = (0..MAX_PLAYERS as u8)
            .find(|slot| {
                self.players
                    .values()
                    .all(|player| player.spawn_slot != *slot)
            })
            .expect("the bounded roster has an available spawn slot");
        self.players.insert(
            id,
            PlayerState {
                steam_id,
                ready: false,
                finished: false,
                eliminated: false,
                connected: true,
                waiting_next: matches!(
                    self.phase,
                    MatchPhase::Staging
                        | MatchPhase::Countdown
                        | MatchPhase::Racing
                        | MatchPhase::Results
                ),
                late_join: matches!(
                    self.phase,
                    MatchPhase::Staging | MatchPhase::Countdown | MatchPhase::Racing
                ),
                spawn_generation: 0,
                spawn_slot,
                crash_reported: false,
            },
        );
        true
    }

    /// Marks a transport peer disconnected.  A One Life player who leaves or
    /// loses the connection during the race forfeits that life.  Returning
    /// true tells the worker to replicate the new spectator state.
    pub fn remove(&mut self, id: u32) -> bool {
        if let Some(player) = self.players.get_mut(&id) {
            let eliminated_now = self.phase == MatchPhase::Racing
                && self.config.mode == "one_life"
                && !player.finished
                && !player.eliminated;
            player.connected = false;
            player.ready = false;
            if self.phase == MatchPhase::Racing {
                player.waiting_next = true;
            }
            if eliminated_now {
                player.eliminated = true;
            }
            return eliminated_now;
        }
        false
    }

    /// Removes an identity that explicitly left the room.  An eliminated One
    /// Life racer stays in the round roster so reconnecting with the same
    /// authenticated identity cannot create another life.
    pub fn leave(&mut self, id: u32) -> bool {
        let eliminated_now = self.remove(id);
        let retain_terminal_state = matches!(self.phase, MatchPhase::Racing | MatchPhase::Results)
            && self.config.mode == "one_life"
            && self
                .players
                .get(&id)
                .is_some_and(|player| player.eliminated || player.finished);
        if !retain_terminal_state {
            self.forget(id);
        }
        eliminated_now
    }

    pub(crate) fn player_id_for_identity(&self, identity: &str) -> Option<u32> {
        self.players
            .iter()
            .find_map(|(&id, player)| (player.steam_id == identity).then_some(id))
    }

    pub fn forget(&mut self, id: u32) {
        self.players.remove(&id);
    }

    pub fn ready(&mut self, id: u32, round: u32) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if !player.connected
            || player.waiting_next
            || !matches!(self.phase, MatchPhase::Waiting | MatchPhase::Loading)
            || (round != 0 && round != self.round_id)
        {
            return false;
        }
        player.ready = true;
        true
    }

    pub fn admit_late_spawn(&mut self, id: u32, round: u32) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if !self.config.allow_join_in_progress
            || !matches!(
                self.phase,
                MatchPhase::Staging | MatchPhase::Countdown | MatchPhase::Racing
            )
            || round != self.round_id
            || !player.connected
            || !player.waiting_next
            || !player.late_join
            || player.spawn_generation != 0
        {
            return false;
        }
        player.ready = true;
        player.waiting_next = false;
        player.late_join = false;
        player.spawn_generation = 1;
        player.crash_reported = false;
        true
    }

    pub fn native_not_ready(&mut self, id: u32, round: u32, generation: u32) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if !player.connected || !player.ready {
            return false;
        }
        match self.phase {
            MatchPhase::Waiting | MatchPhase::Loading => {
                if generation != 0 || (round != 0 && round != self.round_id) {
                    return false;
                }
                player.ready = false;
                true
            }
            MatchPhase::Staging => {
                if round > self.round_id || generation > player.spawn_generation {
                    return false;
                }
                player.ready = false;
                self.phase = MatchPhase::Waiting;
                self.deadline_ms = None;
                true
            }
            MatchPhase::Racing => {
                if round > self.round_id || generation > player.spawn_generation {
                    return false;
                }
                player.ready = false;
                player.waiting_next = true;
                true
            }
            _ => false,
        }
    }

    pub fn retry(&mut self, id: u32, round: u32, generation: u32) -> Option<u32> {
        if self.config.mode == "one_life" {
            return None;
        }
        self.advance_spawn(id, round, generation)
    }

    pub(crate) fn advance_spawn(&mut self, id: u32, round: u32, generation: u32) -> Option<u32> {
        let player = self.players.get_mut(&id)?;
        if !player.connected
            || player.waiting_next
            || player.finished
            || player.eliminated
            || self.phase != MatchPhase::Racing
            || round != self.round_id
            || generation != player.spawn_generation
        {
            return None;
        }
        player.spawn_generation = player.spawn_generation.wrapping_add(1).max(1);
        player.crash_reported = false;
        Some(player.spawn_generation)
    }

    pub fn death(&mut self, id: u32, round: u32, generation: u32) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if !player.connected
            || player.waiting_next
            || player.finished
            || player.eliminated
            || self.phase != MatchPhase::Racing
            || round != self.round_id
            || generation != player.spawn_generation
            || player.crash_reported
        {
            return false;
        }
        player.crash_reported = true;
        if self.config.mode == "one_life" {
            player.eliminated = true;
        }
        true
    }

    pub fn finish(&mut self, id: u32, round: u32, generation: u32, now_ms: u64) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if !player.connected
            || player.waiting_next
            || player.finished
            || player.eliminated
            || player.crash_reported
            || self.phase != MatchPhase::Racing
            || round != self.round_id
            || generation != player.spawn_generation
        {
            return false;
        }
        player.finished = true;
        let grace = now_ms.saturating_add(self.config.finish_grace_ms);
        if self.deadline_ms.is_none_or(|deadline| grace < deadline) {
            self.deadline_ms = Some(grace);
        }
        true
    }

    pub fn transform_allowed(&self, id: u32, round: u32, generation: u32) -> bool {
        self.players.get(&id).is_some_and(|player| {
            player.connected
                && !player.waiting_next
                && !player.eliminated
                && !player.finished
                && !player.crash_reported
                && self.phase == MatchPhase::Racing
                && round == self.round_id
                && generation == player.spawn_generation
        })
    }

    pub fn tick(&mut self, now_ms: u64) -> TickResult {
        let can_apply_map = matches!(
            self.phase,
            MatchPhase::Waiting | MatchPhase::Loading | MatchPhase::Results | MatchPhase::Preparing
        );
        if can_apply_map && self.pending_map.is_some() {
            self.config = self.pending_map.take().expect("checked pending map");
            self.phase = MatchPhase::Waiting;
            self.start_roster = None;
            self.manual_start_requested_ms = None;
            self.deadline_ms = None;
            self.race_started_ms = None;
            self.players.retain(|_, player| player.connected);
            for player in self.players.values_mut() {
                player.ready = false;
                player.finished = false;
                player.eliminated = false;
                player.waiting_next = false;
                player.late_join = false;
                player.spawn_generation = 0;
                player.crash_reported = false;
            }
            self.map_changed = true;
            return TickResult {
                changed: true,
                grant_spawn: false,
                map_changed: true,
            };
        }

        let mut changed = false;
        while let Some(command) = self.commands.pop_front() {
            match command {
                Command::Prepare if self.phase == MatchPhase::Waiting => {
                    self.phase = MatchPhase::Loading;
                    changed = true;
                }
                Command::Start(roster)
                    if matches!(self.phase, MatchPhase::Waiting | MatchPhase::Loading)
                        && !roster.is_empty()
                        && roster.len() <= self.config.max_players =>
                {
                    self.start_roster = Some(roster);
                    self.manual_start_requested_ms = Some(now_ms);
                }
                Command::Leave(identity) => {
                    if let Some(roster) = &mut self.start_roster {
                        roster.retain(|racer| racer != &identity);
                    }
                }
                Command::CancelStart => {
                    self.start_roster = None;
                    self.manual_start_requested_ms = None;
                    if self.config.manual_start && self.phase == MatchPhase::Loading {
                        self.phase = MatchPhase::Waiting;
                        changed = true;
                    }
                }
                _ => {}
            }
        }
        if self.phase == MatchPhase::Waiting
            && ((self.config.manual_start && self.start_roster.is_some())
                || (!self.config.manual_start
                    && self.connected_racers() >= self.config.min_players))
        {
            self.phase = MatchPhase::Loading;
            changed = true;
        }
        if self.phase == MatchPhase::Loading
            && !self.config.manual_start
            && self.connected_racers() < self.config.min_players
        {
            self.phase = MatchPhase::Waiting;
            self.start_roster = None;
            changed = true;
        }
        if self.phase == MatchPhase::Loading
            && self.config.manual_start
            && self
                .manual_start_requested_ms
                .is_some_and(|started| now_ms.saturating_sub(started) >= MANUAL_START_RECOVERY_MS)
            && !self.ready_to_start()
            && self.recover_manual_start_loading()
        {
            changed = true;
        }
        if self.phase == MatchPhase::Loading
            && (!self.config.manual_start || self.start_roster.is_some())
            && self.ready_to_start()
        {
            self.begin_staging(now_ms);
            return TickResult {
                changed: true,
                grant_spawn: true,
                map_changed: false,
            };
        }
        if self.phase == MatchPhase::Staging && self.deadline_ms.is_some_and(|d| now_ms >= d) {
            if !self.ready_to_start() {
                self.phase = MatchPhase::Waiting;
                self.deadline_ms = None;
                self.start_roster = None;
                self.manual_start_requested_ms = None;
                return TickResult {
                    changed: true,
                    grant_spawn: false,
                    map_changed: false,
                };
            }
            self.phase = MatchPhase::Racing;
            self.start_roster = None;
            self.deadline_ms = (self.config.race_limit_ms != 0)
                .then(|| now_ms.saturating_add(self.config.race_limit_ms));
            self.race_started_ms = Some(now_ms);
            return TickResult {
                changed: true,
                grant_spawn: false,
                map_changed: false,
            };
        }
        if self.phase == MatchPhase::Racing {
            let active_racers = self.players.values().any(|player| {
                player.connected && !player.waiting_next && !player.finished && !player.eliminated
            });
            if !active_racers || self.deadline_ms.is_some_and(|d| now_ms >= d) {
                self.phase = MatchPhase::Results;
                self.deadline_ms = Some(now_ms.saturating_add(self.config.results_duration_ms));
                changed = true;
            }
        }
        if self.phase == MatchPhase::Results && self.deadline_ms.is_some_and(|d| now_ms >= d) {
            self.phase = MatchPhase::Preparing;
            for player in self.players.values_mut() {
                if player.connected {
                    player.ready = false;
                    player.waiting_next = false;
                }
            }
            changed = true;
        }
        TickResult {
            changed,
            grant_spawn: false,
            map_changed: false,
        }
    }

    pub fn state(&self) -> MatchState {
        MatchState {
            phase: self.phase,
            round_id: self.round_id,
            deadline_ms: self.deadline_ms,
            race_started_ms: self.race_started_ms,
            map_id: self.config.map_id.clone(),
            map_epoch: self.config.map_epoch,
        }
    }
    pub fn player(&self, id: u32) -> Option<&PlayerState> {
        self.players.get(&id)
    }
    pub fn config(&self) -> &MatchConfig {
        &self.config
    }

    fn begin_staging(&mut self, now_ms: u64) {
        self.phase = MatchPhase::Staging;
        self.manual_start_requested_ms = None;
        self.deadline_ms = Some(now_ms.saturating_add(3_000));
        self.round_id = self.round_id.wrapping_add(1).max(1);
        for player in self.players.values_mut() {
            if !player.connected {
                continue;
            }
            if !player.ready {
                player.waiting_next = true;
                continue;
            }
            player.spawn_generation = player.spawn_generation.wrapping_add(1).max(1);
            player.finished = false;
            player.eliminated = false;
            player.crash_reported = false;
        }
    }

    /// A manual start normally waits for every enrolled identity to complete
    /// native travel.  After a bounded grace period, release the ready
    /// survivors rather than leaving them in Loading forever. Failed racers
    /// remain eligible for a configured late join; an insufficient survivor
    /// set returns cleanly to the lobby for an explicit new Start.
    fn recover_manual_start_loading(&mut self) -> bool {
        let Some(roster) = self.start_roster.clone() else {
            return false;
        };
        let ready = roster
            .iter()
            .filter(|identity| {
                self.players.values().any(|player| {
                    &player.steam_id == *identity
                        && player.connected
                        && player.ready
                        && !player.waiting_next
                })
            })
            .cloned()
            .collect::<Vec<_>>();
        if ready.len() < self.config.min_players {
            self.phase = MatchPhase::Waiting;
            self.start_roster = None;
            self.manual_start_requested_ms = None;
            return true;
        }
        for player in self.players.values_mut() {
            if roster.contains(&player.steam_id) && !ready.contains(&player.steam_id) {
                player.ready = false;
                player.waiting_next = true;
                player.late_join = self.config.allow_join_in_progress;
            }
        }
        self.start_roster = Some(ready);
        true
    }
    fn ready_to_start(&self) -> bool {
        if self.config.manual_start {
            let Some(roster) = &self.start_roster else {
                return false;
            };
            if roster.len() < self.config.min_players
                || roster.iter().any(|identity| {
                    !self.players.values().any(|player| {
                        &player.steam_id == identity
                            && player.connected
                            && player.ready
                            && !player.waiting_next
                    })
                })
            {
                return false;
            }
        }
        let mut count = 0;
        for player in self.players.values() {
            if !player.connected || player.waiting_next {
                continue;
            }
            if !player.ready {
                if self.config.manual_start {
                    return false;
                }
                continue;
            }
            count += 1;
        }
        count >= self.config.min_players
    }
    fn connected_racers(&self) -> usize {
        self.players
            .values()
            .filter(|p| p.connected && !p.waiting_next)
            .count()
    }
}

fn valid_map_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn valid_transform(transform: Transform) -> bool {
    transform
        .position
        .iter()
        .chain(transform.rotation.iter())
        .all(|v| v.is_finite())
        && transform
            .position
            .iter()
            .all(|v| (*v as f64).abs() <= MAX_ABSOLUTE_POSITION_CM)
}
