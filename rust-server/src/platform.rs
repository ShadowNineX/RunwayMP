//! Authoritative room and ballot control plane.
//!
//! This module deliberately has no HTTP or ENet dependency.  A server adapter
//! authenticates a player and calls these methods; a worker implementation
//! receives the resulting commands.  Keeping those boundaries explicit makes
//! the game-facing protocol and the public control API independently testable.

use crate::admission::{AdmissionClaims, AdmissionIssuer, random_id, unix_seconds};
use ring::rand::{SecureRandom, SystemRandom};
use runwaymp_protocol::CUSTOM_ROUND_LIMIT_MINUTES;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime};

pub const MAX_ROOM_PLAYERS: usize = 8;
pub const MAX_PARTY_PLAYERS: usize = 4;
pub const MAX_BALLOT_CANDIDATES: usize = 6;
const LOBBY_RECONNECT_GRACE: Duration = Duration::from_secs(15);

pub const WAITING: &str = "waiting";
pub const LOADING: &str = "loading";
pub const PREPARING: &str = "preparing";
pub const STAGING: &str = "staging";
pub const COUNTDOWN: &str = "countdown";
pub const RACING: &str = "racing";
pub const RESULTS: &str = "results";

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct MapRevision {
    pub id: String,
    pub revision: String,
    #[serde(default)]
    pub build_identifier: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub download_url: String,
    #[serde(default)]
    pub custom_content: bool,
    #[serde(default)]
    pub local_campaign: bool,
    #[serde(default)]
    pub max_bytes: u64,
    #[serde(default)]
    pub start: [f64; 3],
    #[serde(default)]
    pub rotation: [f32; 3],
    #[serde(default)]
    pub finish_min: [f64; 3],
    #[serde(default)]
    pub finish_max: [f64; 3],
    #[serde(default)]
    pub modes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct RoomSettings {
    pub name: String,
    pub custom: bool,
    pub public: bool,
    pub mode: String,
    pub deleter_enabled: bool,
    pub allow_join_in_progress: bool,
    pub round_limit_minutes: u8,
    pub playlist: Vec<MapRevision>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct WorkerAssignment {
    pub endpoint: String,
    pub ip: String,
    pub port: u16,
    pub instance_id: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct WorkerSnapshot {
    pub phase: String,
    pub round_generation: u64,
    #[serde(default)]
    pub ready_players: usize,
    #[serde(default)]
    pub deadline_unix_ms: u64,
    #[serde(default)]
    pub map_id: String,
    #[serde(default)]
    pub message: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WorkerCommand {
    Start {
        settings: RoomSettings,
        player_id: String,
        racers: Vec<String>,
    },
    CancelStart {
        player_id: String,
    },
    Leave {
        player_id: String,
    },
    Settings {
        settings: RoomSettings,
    },
    SetNextMap {
        settings: RoomSettings,
        selected: Box<MapRevision>,
    },
}

pub trait Workers {
    fn allocate(
        &mut self,
        room_id: &str,
        settings: &RoomSettings,
    ) -> std::result::Result<WorkerAssignment, String>;
    fn release(&mut self, room_id: &str);
    fn command(&mut self, room_id: &str, command: WorkerCommand)
    -> std::result::Result<(), String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformError {
    pub status: u16,
    pub message: String,
}
impl PlatformError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}
pub type Result<T> = std::result::Result<T, PlatformError>;

#[derive(Clone, Debug)]
struct Room {
    id: String,
    owner: String,
    invite_code: String,
    settings: RoomSettings,
    players: BTreeSet<String>,
    player_names: BTreeMap<String, String>,
    admitted: BTreeSet<String>,
    admitting: BTreeSet<String>,
    disconnected: BTreeMap<String, SystemTime>,
    one_life_round_members: BTreeSet<String>,
    lobby_ready: BTreeSet<String>,
    votes: BTreeMap<String, String>,
    ballot: Vec<MapRevision>,
    replay: Option<MapRevision>,
    ballot_generation: u64,
    reservations: BTreeMap<String, (AdmissionClaims, String)>,
    worker: WorkerAssignment,
    snapshot: WorkerSnapshot,
}

impl Room {
    fn remove_member(&mut self, player: &str) {
        self.players.remove(player);
        self.player_names.remove(player);
        self.admitted.remove(player);
        self.admitting.remove(player);
        self.disconnected.remove(player);
        self.reservations.remove(player);
        self.lobby_ready.remove(player);
        if self.owner == player {
            self.owner = self
                .admitted
                .first()
                .or_else(|| self.players.first())
                .cloned()
                .unwrap_or_default();
        }
    }

    fn holds_one_life_slots(&self) -> bool {
        self.settings.mode == "one_life" && matches!(self.snapshot.phase.as_str(), RACING | RESULTS)
    }

    fn held_slots(&self) -> usize {
        if self.holds_one_life_slots() {
            self.players.union(&self.one_life_round_members).count()
        } else {
            self.players.len()
        }
    }
}

#[derive(Clone, Debug)]
struct Party {
    id: String,
    leader: String,
    code: String,
    players: BTreeSet<String>,
    ready: BTreeSet<String>,
}

#[derive(Clone, Debug)]
struct QueueEntry {
    party_id: String,
    added: SystemTime,
}

/// HTTP-independent result for `POST /v1/queue`.
#[derive(Clone, Debug)]
pub struct QuickPlayOutcome {
    pub status: u16,
    pub value: Value,
}

/// Deterministic, in-process owner for room state. The HTTP adapter should
/// guard it with a mutex; operations never retain a borrow of `Workers`.
pub struct Platform<W> {
    workers: W,
    issuer: AdmissionIssuer,
    maps: BTreeMap<String, MapRevision>,
    rooms: BTreeMap<String, Room>,
    player_room: BTreeMap<String, String>,
    parties: BTreeMap<String, Party>,
    party_by_player: BTreeMap<String, String>,
    queued: BTreeMap<String, QueueEntry>,
    max_rooms: usize,
    sequence: u64,
}

impl<W: Workers> Platform<W> {
    pub fn new(
        workers: W,
        catalog: impl IntoIterator<Item = MapRevision>,
        max_rooms: usize,
    ) -> Self {
        Self::with_issuer(
            workers,
            catalog,
            max_rooms,
            AdmissionIssuer::random().expect("OS entropy for admission signing"),
        )
    }
    pub fn with_issuer(
        workers: W,
        catalog: impl IntoIterator<Item = MapRevision>,
        max_rooms: usize,
        issuer: AdmissionIssuer,
    ) -> Self {
        let mut maps = BTreeMap::new();
        for map in catalog {
            if valid_map(&map) {
                maps.insert(map_key(&map.id, &map.revision), map);
            }
        }
        Self {
            workers,
            issuer,
            maps,
            rooms: BTreeMap::new(),
            player_room: BTreeMap::new(),
            parties: BTreeMap::new(),
            party_by_player: BTreeMap::new(),
            queued: BTreeMap::new(),
            max_rooms: max_rooms.clamp(1, 1024),
            sequence: 0,
        }
    }

    pub fn catalog(&self, offset: usize, limit: usize) -> Value {
        let limit = limit.clamp(1, 256);
        let all = self.maps.values().cloned().collect::<Vec<_>>();
        let total = all.len();
        let end = offset.saturating_add(limit).min(total);
        json!({"items": if offset < total { all[offset..end].to_vec() } else { Vec::<MapRevision>::new() }, "offset": offset, "limit":limit, "total":total, "next_offset": (end < total).then_some(end)})
    }

    pub fn directory(&self, region: &str, player: Option<&str>) -> Value {
        let rooms = self
            .rooms
            .values()
            .filter(|room| room.settings.public)
            .map(|room| {
                let mut view = room_view(room);
                let phase = room.snapshot.phase.as_str();
                let may_return = player.is_some_and(|id| {
                    room.players.contains(id)
                        || (room.settings.mode == "one_life"
                            && matches!(phase, RACING | RESULTS)
                            && room.one_life_round_members.contains(id))
                });
                view["joinable"] = json!(
                    may_return
                        || (room.held_slots() < MAX_ROOM_PLAYERS
                            && (phase == WAITING
                                || (room.settings.allow_join_in_progress
                                    && matches!(phase, LOADING | STAGING | COUNTDOWN | RACING))))
                );
                view
            })
            .collect::<Vec<_>>();
        json!({"region":region,"rooms":rooms})
    }

    pub fn room(&mut self, player: &str, room_id: &str) -> Result<Value> {
        let room = self
            .rooms
            .get(room_id)
            .ok_or_else(|| PlatformError::new(404, "room not found"))?;
        if !room.settings.public && !room.players.contains(player) {
            return Err(PlatformError::new(404, "room not found"));
        }
        let member = room.players.contains(player);
        Ok(self.own_room_view(room_id, player, member))
    }

    /// Returns the authenticated player's room and party state for the native
    /// polling UI.  Only this player can receive an admission credential.
    pub fn me(&mut self, player: &str) -> Result<Value> {
        let mut result = json!({"player_id": player});
        if let Some(id) = self.party_by_player.get(player).cloned() {
            result["party"] = self.party_view(&id);
        }
        if let Some(id) = self.player_room.get(player).cloned() {
            let room = self.own_room_view(&id, player, true);
            let Value::Object(values) = room else {
                unreachable!("room views are objects")
            };
            let Value::Object(result_values) = &mut result else {
                unreachable!("me views are objects")
            };
            result_values.extend(values);
        }
        Ok(result)
    }

    /// Removes a departed authenticated player from both room and party
    /// state.  Session invalidation remains the responsibility of the HTTP
    /// admission layer.
    pub fn logout(&mut self, player: &str) {
        self.queued.remove(player);
        if let Some(room_id) = self.player_room.get(player).cloned() {
            let _ = self.leave(player, &room_id);
        }
        if self.party_by_player.contains_key(player) {
            let _ = self.leave_party(player);
        }
    }

    /// Performs bounded housekeeping.  Expired, unadmitted reservations lose
    /// their tentative room membership; pending map selections are retried
    /// while their worker remains in the preparing phase.
    pub fn tick(&mut self, now: SystemTime) {
        let now_unix = unix_seconds(now);
        let mut empty_rooms = Vec::new();
        let mut selection_retries = Vec::new();
        for room in self.rooms.values_mut() {
            let expired = room
                .reservations
                .iter()
                .filter(|(_, (claims, _))| claims.expires_unix <= now_unix)
                .map(|(player, _)| player.clone())
                .collect::<Vec<_>>();
            for player in expired {
                room.reservations.remove(&player);
                if !room.admitted.contains(&player) && !room.disconnected.contains_key(&player) {
                    room.remove_member(&player);
                    room.votes.remove(&player);
                    self.player_room.remove(&player);
                }
            }
            if room.players.is_empty() {
                empty_rooms.push(room.id.clone());
            } else if !room.players.contains(&room.owner) {
                room.owner = room.players.first().cloned().unwrap_or_default();
            }
            if selection_retries.len() < 64
                && room.snapshot.phase == PREPARING
                && (!room.ballot.is_empty() || room.replay.is_some())
            {
                selection_retries.push(room.id.clone());
            }
        }
        self.queued.retain(|_, entry| {
            let _ = &entry.party_id;
            now.duration_since(entry.added)
                .map_or(true, |age| age <= Duration::from_secs(120))
        });
        for room_id in empty_rooms {
            self.rooms.remove(&room_id);
            self.workers.release(&room_id);
        }
        let disconnected: Vec<_> = self
            .rooms
            .values()
            .filter(|room| room.snapshot.phase == WAITING)
            .flat_map(|room| {
                room.disconnected
                    .iter()
                    .filter(|&(player, since)| {
                        now.duration_since(*since)
                            .is_ok_and(|elapsed| elapsed >= LOBBY_RECONNECT_GRACE)
                            && !room.reservations.contains_key(player)
                            && !room.admitting.contains(player)
                    })
                    .map(|(player, _)| (room.id.clone(), player.clone()))
            })
            .collect();
        for (room_id, player) in disconnected {
            let _ = self.leave(&player, &room_id);
        }
        for room_id in selection_retries {
            let _ = self.dispatch_selection(&room_id);
        }
    }

    pub fn create_room(&mut self, player: &str, settings: RoomSettings) -> Result<Value> {
        self.create_room_for(player, vec![player.to_owned()], settings)
    }

    fn create_room_for(
        &mut self,
        player: &str,
        people: Vec<String>,
        mut settings: RoomSettings,
    ) -> Result<Value> {
        let custom = settings.custom;
        self.validate_settings(&mut settings, custom)?;
        self.require_unassigned_owned(&people)?;
        if self.rooms.len() >= self.max_rooms {
            return Err(PlatformError::new(503, "room capacity reached"));
        }
        let invite_code = self.new_join_code()?;
        let id = self.next_id("room_");
        let worker = self
            .workers
            .allocate(&id, &settings)
            .map_err(|e| PlatformError::new(503, format!("allocate match worker: {e}")))?;
        let mut players = BTreeSet::new();
        for member in people {
            self.player_room.insert(member.clone(), id.clone());
            players.insert(member);
        }
        self.rooms.insert(
            id.clone(),
            Room {
                id: id.clone(),
                owner: player.into(),
                invite_code,
                settings,
                players,
                player_names: BTreeMap::new(),
                admitted: BTreeSet::new(),
                admitting: BTreeSet::new(),
                disconnected: BTreeMap::new(),
                one_life_round_members: BTreeSet::new(),
                lobby_ready: BTreeSet::new(),
                votes: BTreeMap::new(),
                ballot: Vec::new(),
                replay: None,
                ballot_generation: 0,
                reservations: BTreeMap::new(),
                worker,
                snapshot: WorkerSnapshot {
                    phase: WAITING.into(),
                    ..WorkerSnapshot::default()
                },
            },
        );
        Ok(self.own_room_view(&id, player, true))
    }

    pub fn quick_play(&mut self, player: &str, mode: &str) -> Result<Value> {
        Ok(self.quick_play_outcome(player, mode)?.value)
    }

    pub fn quick_play_outcome(&mut self, player: &str, mode: &str) -> Result<QuickPlayOutcome> {
        validate_mode(mode)?;
        let people = self.party_players(player)?;
        self.require_unassigned_owned(&people)?;
        if let Some(id) = self
            .rooms
            .values()
            .find(|room| {
                room.settings.public
                    && room.settings.mode == mode
                    && (room.snapshot.phase == WAITING
                        || (room.snapshot.phase == LOADING && room.settings.allow_join_in_progress))
                    && room.players.len() + people.len() <= MAX_ROOM_PLAYERS
            })
            .map(|room| room.id.clone())
        {
            let value = self.join_room(player, &id, false)?;
            self.dequeue_people(&people);
            return Ok(QuickPlayOutcome { status: 200, value });
        }
        if self.rooms.len() >= self.max_rooms {
            let party_id = self
                .party_by_player
                .get(player)
                .cloned()
                .unwrap_or_default();
            for member in &people {
                self.queued.insert(
                    member.clone(),
                    QueueEntry {
                        party_id: party_id.clone(),
                        added: SystemTime::now(),
                    },
                );
            }
            return Ok(QuickPlayOutcome {
                status: 202,
                value: json!({"status":"queued"}),
            });
        }
        let map = self
            .quick_play_map(mode)
            .ok_or_else(|| PlatformError::new(503, "no approved map is available for this mode"))?;
        let value = self.create_room_for(
            player,
            people.clone(),
            RoomSettings {
                name: "Public race".into(),
                custom: false,
                public: true,
                mode: mode.into(),
                deleter_enabled: true,
                allow_join_in_progress: true,
                round_limit_minutes: 3,
                playlist: vec![map],
            },
        )?;
        self.dequeue_people(&people);
        Ok(QuickPlayOutcome { status: 201, value })
    }

    pub fn cancel_quick_play(&mut self, player: &str) -> Value {
        self.queued.remove(player);
        json!({"cancelled":true})
    }

    pub fn join_room(&mut self, player: &str, room_id: &str, by_code: bool) -> Result<Value> {
        let people = self.party_players(player)?;
        self.require_unassigned_or(&people, room_id)?;
        let room = self
            .rooms
            .get_mut(room_id)
            .ok_or_else(|| PlatformError::new(404, "room not found"))?;
        if !room.settings.public && !room.players.contains(player) && !by_code {
            return Err(PlatformError::new(404, "room not found"));
        }
        let newcomers = people
            .iter()
            .filter(|member| !room.players.contains(*member))
            .count();
        let phase = room.snapshot.phase.as_str();
        let joining_in_progress = matches!(phase, LOADING | STAGING | COUNTDOWN | RACING);
        let returning_one_life = room.holds_one_life_slots()
            && people.iter().all(|member| {
                room.players.contains(member) || room.one_life_round_members.contains(member)
            });
        if newcomers > 0
            && phase != WAITING
            && !(joining_in_progress && room.settings.allow_join_in_progress)
            && !returning_one_life
        {
            return Err(PlatformError::new(
                409,
                "This lobby is closed to new players during the round.",
            ));
        }
        let new_slots = people
            .iter()
            .filter(|member| {
                !room.players.contains(*member)
                    && !(room.holds_one_life_slots()
                        && room.one_life_round_members.contains(*member))
            })
            .count();
        if room.held_slots() + new_slots > MAX_ROOM_PLAYERS {
            return Err(PlatformError::new(409, "room is full"));
        }
        for member in people {
            if room.players.insert(member.clone()) && joining_in_progress {
                room.lobby_ready.insert(member.clone());
            }
            self.player_room.insert(member, room_id.into());
        }
        Ok(self.own_room_view(room_id, player, true))
    }

    pub fn join_code(&mut self, player: &str, code: &str) -> Result<Value> {
        let id = self
            .rooms
            .values()
            .find(|room| room.invite_code.eq_ignore_ascii_case(code.trim()))
            .map(|room| room.id.clone())
            .ok_or_else(|| PlatformError::new(404, "room not found"))?;
        self.join_room(player, &id, true)
    }

    pub fn reconnect(&mut self, player: &str, room_id: &str) -> Result<Value> {
        let room = self
            .rooms
            .get_mut(room_id)
            .ok_or_else(|| PlatformError::new(404, "room membership not found"))?;
        if !room.players.contains(player) {
            return Err(PlatformError::new(404, "room membership not found"));
        }
        if !matches!(
            room.snapshot.phase.as_str(),
            WAITING | LOADING | STAGING | COUNTDOWN | RACING | RESULTS
        ) {
            return Err(PlatformError::new(409, "room is rotating maps"));
        }
        room.reservations.remove(player);
        self.reserve_admission(room_id, player, true)?;
        Ok(self.own_room_view(room_id, player, true))
    }

    pub fn confirm_admission(&mut self, claims: &AdmissionClaims) -> Result<()> {
        let room = self
            .rooms
            .get_mut(&claims.room_id)
            .ok_or_else(|| PlatformError::new(404, "room not found"))?;
        if !room.players.contains(&claims.player_id)
            || room.worker.instance_id != claims.worker_id
            || claims.expires_unix <= unix_seconds(SystemTime::now())
        {
            return Err(PlatformError::new(403, "room membership not found"));
        }
        let Some((reserved, _)) = room.reservations.get(&claims.player_id) else {
            return Err(PlatformError::new(403, "room membership not found"));
        };
        if reserved != claims {
            return Err(PlatformError::new(403, "room membership not found"));
        }
        room.reservations.remove(&claims.player_id);
        room.admitting.insert(claims.player_id.clone());
        Ok(())
    }
    /// Used by the worker-pool callback after it has verified a signed token.
    /// The claim remains available only until `confirm_admission` consumes it.
    pub fn reservation_claims(&self, room_id: &str, player: &str) -> Option<AdmissionClaims> {
        self.rooms
            .get(room_id)?
            .reservations
            .get(player)
            .map(|(claims, _)| claims.clone())
    }

    pub fn set_ready(&mut self, player: &str, room_id: &str, ready: bool) -> Result<Value> {
        let (worker, command) = {
            let room = self.member_mut(player, room_id)?;
            // Retry has no lobby ready button. NativeReady remains a separate
            // game-protocol signal sent after each client loads the map.
            if room.settings.mode == "retry" {
                room.lobby_ready.remove(player);
                return Ok(json!({"status":"not_required"}));
            }
            if ready {
                room.lobby_ready.insert(player.into());
            } else {
                room.lobby_ready.remove(player);
            }
            (
                room.id.clone(),
                (!ready).then(|| WorkerCommand::CancelStart {
                    player_id: player.into(),
                }),
            )
        };
        if let Some(command) = command {
            self.workers
                .command(&worker, command)
                .map_err(|_| PlatformError::new(503, "worker start cancellation failed"))?;
        }
        Ok(json!({"status":"lobby_ready"}))
    }

    pub fn start(&mut self, player: &str, room_id: &str) -> Result<Value> {
        let (id, settings, racers) = {
            let room = self.member_mut(player, room_id)?;
            if !room.settings.custom || room.owner != player {
                return Err(PlatformError::new(403, "room owner required"));
            }
            if room.snapshot.phase != WAITING {
                return Err(PlatformError::new(
                    409,
                    "the round is already loading or in progress",
                ));
            }
            if !ready_to_start(room) {
                return Err(PlatformError::new(
                    409,
                    "all room members must join and be ready",
                ));
            }
            (
                room.id.clone(),
                room.settings.clone(),
                room.players.iter().cloned().collect(),
            )
        };
        self.workers
            .command(
                &id,
                WorkerCommand::Start {
                    settings,
                    player_id: player.into(),
                    racers,
                },
            )
            .map_err(|_| PlatformError::new(503, "worker command failed"))?;
        Ok(json!({"status":"accepted"}))
    }

    pub fn change_settings(
        &mut self,
        player: &str,
        room_id: &str,
        mut settings: RoomSettings,
        deleter_enabled: Option<bool>,
        allow_join_in_progress: Option<bool>,
        round_limit_minutes: Option<u8>,
    ) -> Result<Value> {
        self.validate_settings(&mut settings, true)?;
        let mode_changed = {
            let room = self.member_mut(player, room_id)?;
            if !room.settings.custom || room.owner != player {
                return Err(PlatformError::new(403, "room owner required"));
            }
            if !matches!(room.snapshot.phase.as_str(), WAITING | RESULTS)
                || (room.snapshot.phase == RESULTS && room.ballot_generation != 0)
            {
                return Err(PlatformError::new(409, "settings locked during a round"));
            }
            settings.deleter_enabled = deleter_enabled.unwrap_or(room.settings.deleter_enabled);
            settings.allow_join_in_progress =
                allow_join_in_progress.unwrap_or(room.settings.allow_join_in_progress);
            settings.round_limit_minutes =
                round_limit_minutes.unwrap_or(room.settings.round_limit_minutes);
            if !CUSTOM_ROUND_LIMIT_MINUTES.contains(&settings.round_limit_minutes) {
                return Err(PlatformError::new(400, "invalid round limit"));
            }
            settings.mode != room.settings.mode
        };
        self.workers
            .command(
                room_id,
                WorkerCommand::Settings {
                    settings: settings.clone(),
                },
            )
            .map_err(|_| PlatformError::new(503, "worker settings update failed"))?;
        let room = self.member_mut(player, room_id)?;
        room.settings = settings;
        if mode_changed {
            // A manual One Life vote must not silently carry through Retry
            // and become a future One Life vote again (or vice versa).
            room.lobby_ready.clear();
        }
        Ok(self.own_room_view(room_id, player, false))
    }

    pub fn vote(
        &mut self,
        player: &str,
        room_id: &str,
        id: &str,
        revision: &str,
        generation: u64,
    ) -> Result<Value> {
        let room = self.member_mut(player, room_id)?;
        if room.snapshot.phase != RESULTS {
            return Err(PlatformError::new(409, "voting is not open"));
        }
        if room.ballot_generation != generation {
            return Err(PlatformError::new(409, "stale ballot"));
        }
        if !room
            .ballot
            .iter()
            .chain(room.replay.iter())
            .any(|map| map.id == id && map.revision == revision)
        {
            return Err(PlatformError::new(400, "map is not in this room playlist"));
        }
        room.votes.insert(player.into(), map_key(id, revision));
        Ok(json!({"status":"recorded"}))
    }

    pub fn leave(&mut self, player: &str, room_id: &str) -> Result<Value> {
        let empty = self.member_mut(player, room_id)?.players.len() == 1;
        if !empty {
            self.workers
                .command(
                    room_id,
                    WorkerCommand::Leave {
                        player_id: player.into(),
                    },
                )
                .map_err(|_| PlatformError::new(503, "worker removal failed"))?;
        }
        let room = self.member_mut(player, room_id)?;
        room.remove_member(player);
        room.votes.remove(player);
        self.player_room.remove(player);
        if empty {
            self.rooms.remove(room_id);
            self.workers.release(room_id);
        }
        Ok(json!({"left":true}))
    }

    pub(crate) fn set_display_name(&mut self, room_id: &str, player: &str, name: String) {
        if let Some(room) = self.rooms.get_mut(room_id)
            && room.players.contains(player)
            && runwaymp_protocol::validation::valid_player_name(&name)
        {
            room.player_names.insert(player.to_owned(), name);
        }
    }

    pub fn mark_disconnected(&mut self, room_id: &str, player: &str, now: SystemTime) {
        if let Ok(room) = self.member_mut(player, room_id) {
            room.admitting.remove(player);
            room.admitted.remove(player);
            if !matches!(room.snapshot.phase.as_str(), LOADING | STAGING | COUNTDOWN) {
                room.lobby_ready.remove(player);
            }
            room.disconnected.entry(player.to_owned()).or_insert(now);
        }
    }

    /// Commits admission once the match worker has bound the peer.
    pub fn mark_connected(&mut self, room_id: &str, player: &str) {
        if let Ok(room) = self.member_mut(player, room_id) {
            room.admitting.remove(player);
            room.admitted.insert(player.to_owned());
            room.disconnected.remove(player);
            if room.settings.mode == "one_life" && room.snapshot.phase == RACING {
                room.one_life_round_members.insert(player.to_owned());
            }
        }
    }

    pub(crate) fn mark_admission_rejected(&mut self, room_id: &str, player: &str, now: SystemTime) {
        if let Ok(room) = self.member_mut(player, room_id) {
            room.admitting.remove(player);
            if !room.admitted.contains(player) {
                room.disconnected.entry(player.to_owned()).or_insert(now);
            }
        }
    }

    pub fn update_worker(&mut self, room_id: &str, snapshot: WorkerSnapshot) -> Result<()> {
        if !valid_phase(&snapshot.phase) {
            return Err(PlatformError::new(400, "invalid worker phase"));
        }
        {
            let room = self
                .rooms
                .get_mut(room_id)
                .ok_or_else(|| PlatformError::new(404, "room not found"))?;
            let prior = room.snapshot.phase.clone();
            room.snapshot = snapshot;
            if prior == RESULTS && room.snapshot.phase == PREPARING {
                // The finished round owns its reconnect history. After voting,
                // remove closed connections before the next lobby can start.
                let departed: Vec<_> = room
                    .disconnected
                    .keys()
                    .filter(|player| {
                        !room.reservations.contains_key(*player)
                            && !room.admitting.contains(*player)
                    })
                    .cloned()
                    .collect();
                for player in departed {
                    room.remove_member(&player);
                    self.player_room.remove(&player);
                }
            }
            if room.settings.mode == "one_life" && room.snapshot.phase == RACING && prior != RACING
            {
                room.one_life_round_members.clone_from(&room.admitted);
            }
            if matches!(room.snapshot.phase.as_str(), WAITING | LOADING | PREPARING) {
                room.one_life_round_members.clear();
            }
            if room.snapshot.phase == RESULTS && prior != RESULTS {
                room.replay = room
                    .settings
                    .playlist
                    .iter()
                    .find(|map| map.id == room.snapshot.map_id)
                    .or_else(|| room.settings.playlist.first())
                    .cloned();
                room.ballot = six_candidates(
                    &room.settings.playlist,
                    &self.maps,
                    &room.settings.mode,
                    room.replay.as_ref().map(|map| map.id.as_str()),
                );
                room.ballot_generation = room.ballot_generation.wrapping_add(1).max(1);
                room.votes.clear();
            }
        }
        if self
            .rooms
            .get(room_id)
            .is_some_and(|room| room.players.is_empty())
        {
            self.rooms.remove(room_id);
            self.workers.release(room_id);
            return Ok(());
        }
        if self.rooms.get(room_id).is_some_and(|room| {
            room.snapshot.phase == PREPARING && (!room.ballot.is_empty() || room.replay.is_some())
        }) {
            self.dispatch_selection(room_id)?;
        }
        Ok(())
    }

    pub fn create_party(&mut self, player: &str) -> Result<Value> {
        if self.party_by_player.contains_key(player) {
            return Err(PlatformError::new(409, "already in a party"));
        }
        let code = self.new_join_code()?;
        let id = self.next_id("party_");
        let mut players = BTreeSet::new();
        players.insert(player.into());
        let party = Party {
            id: id.clone(),
            leader: player.into(),
            code,
            players: players.clone(),
            ready: players,
        };
        self.party_by_player.insert(player.into(), id.clone());
        self.parties.insert(id.clone(), party);
        Ok(self.party_view(&id))
    }
    pub fn join_party(&mut self, player: &str, code: &str) -> Result<Value> {
        if self.party_by_player.contains_key(player) {
            return Err(PlatformError::new(409, "already in a party"));
        }
        let id = self
            .parties
            .values()
            .find(|party| party.code.eq_ignore_ascii_case(code.trim()))
            .map(|party| party.id.clone())
            .ok_or_else(|| PlatformError::new(404, "party not found"))?;
        let party = self.parties.get_mut(&id).expect("party found");
        if party.players.len() >= MAX_PARTY_PLAYERS {
            return Err(PlatformError::new(409, "party full"));
        }
        party.players.insert(player.into());
        self.party_by_player.insert(player.into(), id.clone());
        Ok(self.party_view(&id))
    }
    pub fn set_party_ready(&mut self, player: &str, ready: bool) -> Result<Value> {
        let id = self
            .party_by_player
            .get(player)
            .cloned()
            .ok_or_else(|| PlatformError::new(404, "party not found"))?;
        let party = self.parties.get_mut(&id).expect("party exists");
        if ready {
            party.ready.insert(player.into());
        } else {
            party.ready.remove(player);
        };
        Ok(self.party_view(&id))
    }
    pub fn leave_party(&mut self, player: &str) -> Result<Value> {
        let id = self
            .party_by_player
            .remove(player)
            .ok_or_else(|| PlatformError::new(404, "party not found"))?;
        let party = self.parties.get_mut(&id).expect("party exists");
        party.players.remove(player);
        party.ready.remove(player);
        if party.leader == player {
            party.leader = party.players.first().cloned().unwrap_or_default();
        }
        if party.players.is_empty() {
            self.parties.remove(&id);
        }
        Ok(json!({"left":true}))
    }

    fn member_mut(&mut self, player: &str, room_id: &str) -> Result<&mut Room> {
        let room = self
            .rooms
            .get_mut(room_id)
            .ok_or_else(|| PlatformError::new(404, "room not found"))?;
        if !room.players.contains(player) {
            return Err(PlatformError::new(404, "room not found"));
        }
        Ok(room)
    }
    fn validate_settings(&self, settings: &mut RoomSettings, custom: bool) -> Result<()> {
        validate_mode(&settings.mode)?;
        settings.name = settings.name.trim().into();
        if settings.name.is_empty() {
            settings.name = "Custom match".into();
        }
        if settings.name.len() > 80 {
            return Err(PlatformError::new(400, "invalid room name"));
        }
        let mut valid = Vec::new();
        for reference in &settings.playlist {
            let map = self
                .maps
                .get(&map_key(&reference.id, &reference.revision))
                .filter(|map| supports(map, &settings.mode))
                .cloned()
                .ok_or_else(|| PlatformError::new(400, "playlist contains unapproved map"))?;
            valid.push(map);
        }
        if valid.is_empty() {
            return Err(PlatformError::new(400, "playlist required"));
        }
        settings.playlist = valid;
        if custom {
            if !CUSTOM_ROUND_LIMIT_MINUTES.contains(&settings.round_limit_minutes) {
                return Err(PlatformError::new(400, "invalid round limit"));
            }
        } else {
            // Quick Play is intentionally always a three-minute race.
            settings.round_limit_minutes = 3;
        }
        settings.custom = custom;
        Ok(())
    }
    fn quick_play_map(&self, mode: &str) -> Option<MapRevision> {
        let mut maps = self
            .maps
            .values()
            .filter(|map| supports(map, mode))
            .cloned()
            .collect::<Vec<_>>();
        maps.sort_by_key(|map| {
            (
                map.id != "level1-01",
                !map.local_campaign,
                map.id.clone(),
                map.revision.clone(),
            )
        });
        maps.into_iter().next()
    }
    fn require_unassigned_owned(&self, players: &[String]) -> Result<()> {
        if players
            .iter()
            .any(|player| self.player_room.contains_key(player))
        {
            Err(PlatformError::new(
                403,
                "player is already assigned to a room",
            ))
        } else {
            Ok(())
        }
    }
    fn require_unassigned_or(&self, players: &[String], room_id: &str) -> Result<()> {
        if players.iter().any(|player| {
            self.player_room
                .get(player)
                .is_some_and(|current| current != room_id)
        }) {
            Err(PlatformError::new(
                409,
                "party member is already assigned to a room",
            ))
        } else {
            Ok(())
        }
    }
    fn party_players(&self, player: &str) -> Result<Vec<String>> {
        let Some(id) = self.party_by_player.get(player) else {
            return Ok(vec![player.into()]);
        };
        let party = self
            .parties
            .get(id)
            .ok_or_else(|| PlatformError::new(409, "party missing"))?;
        if party.leader != player {
            return Err(PlatformError::new(403, "only party leader can queue"));
        }
        if party.ready.len() != party.players.len() {
            return Err(PlatformError::new(403, "all party members must be ready"));
        }
        Ok(party.players.iter().cloned().collect())
    }
    fn dequeue_people(&mut self, people: &[String]) {
        for player in people {
            self.queued.remove(player);
        }
    }
    fn party_view(&self, id: &str) -> Value {
        let party = self.parties.get(id).expect("party exists");
        json!({"id":party.id,"leader":party.leader,"invite_code":party.code,"players":party.players,"ready":party.ready,"capacity":MAX_PARTY_PLAYERS})
    }
    fn own_room_view(&mut self, room_id: &str, player: &str, admission: bool) -> Value {
        if admission {
            let _ = self.reserve_admission(room_id, player, false);
        }
        let room = self.rooms.get(room_id).expect("room exists");
        let members = room.players.iter().enumerate().map(|(index, id)| {
            let name = room.player_names.get(id).cloned().unwrap_or_else(|| format!("Player {}", index + 1));
            json!({"player_id":id,"display_name":name,"lobby_ready":room.lobby_ready.contains(id),"admitted":room.admitted.contains(id)})
        }).collect::<Vec<_>>();
        let mut value = json!({"room":room_view(room),"owner_id":room.owner,"join_code":room.invite_code,"members":members,"can_start":room.settings.custom && room.owner==player && room.snapshot.phase==WAITING && ready_to_start(room),"own_ready":room.lobby_ready.contains(player)});
        if !room.ballot.is_empty() || room.replay.is_some() {
            let ballot=room.ballot.iter().map(|map| json!({"id":map.id,"revision":map.revision,"display_name":map.display_name,"votes":room.votes.values().filter(|v| **v==map_key(&map.id,&map.revision)).count()})).collect::<Vec<_>>();
            value["ballot"] = Value::Array(ballot);
            if let Some(map) = &room.replay {
                value["replay"] = json!({"id":map.id,"revision":map.revision,"display_name":map.display_name,"votes":room.votes.values().filter(|v| **v==map_key(&map.id,&map.revision)).count()});
            }
            value["ballot_generation"] = json!(room.ballot_generation);
            value["own_vote"] = json!(room.votes.get(player).cloned().unwrap_or_default());
        }
        if admission && let Some((_, token)) = room.reservations.get(player) {
            value["admission_token"] = json!(token);
        }
        value
    }
    fn reserve_admission(&mut self, room_id: &str, player: &str, reconnect: bool) -> Result<()> {
        let room = self
            .rooms
            .get(room_id)
            .ok_or_else(|| PlatformError::new(404, "room not found"))?;
        if (room.admitted.contains(player) && !reconnect)
            || room.reservations.contains_key(player)
            || room.admitting.contains(player)
        {
            return Ok(());
        }
        let claims = AdmissionClaims {
            player_id: player.into(),
            room_id: room_id.into(),
            worker_id: room.worker.instance_id.clone(),
            nonce: random_id("n_")
                .map_err(|_| PlatformError::new(503, "admission signing is unavailable"))?,
            expires_unix: unix_seconds(SystemTime::now() + Duration::from_secs(60)),
        };
        let token = self
            .issuer
            .issue(&claims)
            .map_err(|_| PlatformError::new(503, "admission signing is unavailable"))?;
        self.rooms
            .get_mut(room_id)
            .expect("room exists")
            .reservations
            .insert(player.into(), (claims, token));
        Ok(())
    }
    fn dispatch_selection(&mut self, room_id: &str) -> Result<()> {
        let (settings, selected) = {
            let room = self
                .rooms
                .get(room_id)
                .ok_or_else(|| PlatformError::new(404, "room not found"))?;
            if room.snapshot.phase != PREPARING {
                return Ok(());
            }
            let Some(selected) = ballot_winner(room) else {
                return Ok(());
            };
            let mut settings = room.settings.clone();
            settings.playlist = vec![selected.clone()];
            (settings, selected)
        };
        self.workers
            .command(
                room_id,
                WorkerCommand::SetNextMap {
                    settings: settings.clone(),
                    selected: Box::new(selected),
                },
            )
            .map_err(|_| PlatformError::new(503, "worker map selection failed"))?;
        let room = self.rooms.get_mut(room_id).expect("room remains allocated");
        room.settings = settings;
        room.ballot.clear();
        room.replay = None;
        room.votes.clear();
        room.lobby_ready.clear();
        Ok(())
    }
    fn next_id(&mut self, prefix: &str) -> String {
        self.sequence = self.sequence.wrapping_add(1);
        format!("{prefix}{:016x}", self.sequence)
    }
    fn new_join_code(&self) -> Result<String> {
        let random = SystemRandom::new();
        for _ in 0..16 {
            let mut bytes = [0_u8; 4];
            random
                .fill(&mut bytes)
                .map_err(|_| PlatformError::new(503, "join code generation is unavailable"))?;
            let code = format!("{:06X}", u32::from_le_bytes(bytes) & 0x00ff_ffff);
            if self.rooms.values().all(|room| room.invite_code != code)
                && self.parties.values().all(|party| party.code != code)
            {
                return Ok(code);
            }
        }
        Err(PlatformError::new(
            503,
            "could not assign a unique join code",
        ))
    }
}

fn map_key(id: &str, revision: &str) -> String {
    format!("{id}@{revision}")
}
fn supports(map: &MapRevision, mode: &str) -> bool {
    map.modes.iter().any(|candidate| candidate == mode)
}
fn valid_mode(mode: &str) -> bool {
    matches!(mode, "retry" | "one_life")
}
fn validate_mode(mode: &str) -> Result<()> {
    valid_mode(mode)
        .then_some(())
        .ok_or_else(|| PlatformError::new(400, "invalid mode"))
}
fn valid_phase(phase: &str) -> bool {
    matches!(
        phase,
        WAITING | LOADING | PREPARING | STAGING | COUNTDOWN | RACING | RESULTS
    )
}
fn valid_map(map: &MapRevision) -> bool {
    !map.id.is_empty()
        && map.id.len() <= 128
        && !map.revision.is_empty()
        && map.modes.iter().all(|mode| valid_mode(mode))
}
fn ready_to_start(room: &Room) -> bool {
    let minimum_players = if room.settings.mode == "retry" && !room.settings.custom {
        2
    } else {
        1
    };
    room.players.len() >= minimum_players
        && room.players.iter().all(|player| {
            room.admitted.contains(player)
                && (room.settings.mode == "retry" || room.lobby_ready.contains(player))
        })
}
fn room_view(room: &Room) -> Value {
    json!({"id":room.id,"name":room.settings.name,"public":room.settings.public,"mode":room.settings.mode,"deleter_enabled":room.settings.deleter_enabled,"allow_join_in_progress":room.settings.allow_join_in_progress,"round_limit_minutes":room.settings.round_limit_minutes,"players":room.players.len(),"capacity":MAX_ROOM_PLAYERS,"worker":room.worker,"phase":room.snapshot.phase,"round_generation":room.snapshot.round_generation,"playlist":room.settings.playlist})
}
fn six_candidates(
    playlist: &[MapRevision],
    maps: &BTreeMap<String, MapRevision>,
    mode: &str,
    current_id: Option<&str>,
) -> Vec<MapRevision> {
    let use_campaign = playlist.first().is_some_and(|map| map.local_campaign);
    let source = if use_campaign {
        maps.values()
            .filter(|map| map.local_campaign && supports(map, mode))
            .cloned()
            .collect::<Vec<_>>()
    } else {
        playlist.to_vec()
    };
    let mut by_id = BTreeMap::new();
    for candidate in source
        .into_iter()
        .filter(|map| current_id != Some(map.id.as_str()))
    {
        by_id.entry(candidate.id.clone()).or_insert(candidate);
    }
    let mut candidates = by_id.into_values().collect::<Vec<_>>();
    let random = SystemRandom::new();
    for slot in 0..candidates.len().min(MAX_BALLOT_CANDIDATES) {
        let mut bytes = [0; 8];
        if random.fill(&mut bytes).is_err() {
            break;
        }
        let remaining = candidates.len() - slot;
        let index = (u64::from_le_bytes(bytes) % remaining as u64) as usize;
        candidates.swap(slot, slot + index);
    }
    candidates.truncate(MAX_BALLOT_CANDIDATES);
    candidates
}
fn ballot_winner(room: &Room) -> Option<MapRevision> {
    room.ballot
        .iter()
        .chain(room.replay.iter())
        .enumerate()
        .max_by_key(|(index, map)| {
            (
                room.votes
                    .values()
                    .filter(|vote| **vote == map_key(&map.id, &map.revision))
                    .count(),
                std::cmp::Reverse(*index),
            )
        })
        .map(|(_, map)| map.clone())
}
